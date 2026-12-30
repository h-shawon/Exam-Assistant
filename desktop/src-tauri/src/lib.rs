mod assistant;
mod bridge;
mod capture;
mod export;
mod llm;
mod pairing;
mod settings;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{
    AppHandle, Emitter, Manager, State, UserAttentionType, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder, WindowEvent,
};
use tokio::sync::oneshot;
use tauri_plugin_dialog::DialogExt;

use assistant::{Assistant, AssistantState, Source};
use bridge::{Bridge, BridgeState, Desktop, Page};
use settings::{Provider, SettingsInput, SettingsView, Store};

#[tauri::command]
fn bridge_state(bridge: State<'_, Bridge>) -> BridgeState {
    bridge.state()
}

#[tauri::command]
fn assistant_state(assistant: State<'_, Assistant>) -> AssistantState {
    assistant.state()
}

#[tauri::command]
fn cancel_request(assistant: State<'_, Assistant>) {
    assistant.cancel();
}

/// Opens the window for a long list of answers, or brings it forward.
/// Async, because creating a window in a sync command deadlocks on Windows.
#[tauri::command]
async fn show_results(app: AppHandle) -> Result<(), String> {
    // Tauri notes a new window only after creating it, so two calls at once
    // would open two. React in development makes such a pair of calls.
    static OPENING: Mutex<()> = Mutex::new(());
    let _turn = OPENING.lock().unwrap_or_else(|e| e.into_inner());
    let fail = |e: tauri::Error| format!("Can't open the results window: {e}");
    if let Some(window) = app.get_webview_window("results") {
        window.unminimize().map_err(fail)?;
        return window.set_focus().map_err(fail);
    }
    WebviewWindowBuilder::new(&app, "results", WebviewUrl::default())
        .title("Results")
        .inner_size(700.0, 800.0)
        .build()
        .map_err(fail)?;
    Ok(())
}

/// Async so that the request can start its task on the runtime.
#[tauri::command]
async fn retry_request(
    assistant: State<'_, Assistant>,
    store: State<'_, Arc<Store>>,
) -> Result<(), String> {
    assistant.retry(|| store.target());
    Ok(())
}

/// Asks where to save the answers as Markdown. The window sends no text, so it
/// can't choose what is written or where.
#[tauri::command]
async fn export_markdown(
    window: WebviewWindow,
    assistant: State<'_, Assistant>,
) -> Result<(), String> {
    // Taken now, so that a page that arrives while the dialog is open changes nothing.
    let state = assistant.state();
    let text = export::markdown(&state).ok_or("There are no answers to export.")?;
    let (chosen, choice) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter("Markdown", &["md"])
        .set_file_name(export::file_name(&state))
        .save_file(move |path| {
            let _ = chosen.send(path);
        });
    // `None` means that the user closed the dialog.
    let Ok(Some(path)) = choice.await else {
        return Ok(());
    };
    let fail = |e: &dyn std::fmt::Display| format!("Can't save the file: {e}");
    let path = path.into_path().map_err(|e| fail(&e))?;
    std::fs::write(path, text).map_err(|e| fail(&e))
}

/// Brings the main window forward, where captures are allowed and sent.
fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        // The system may refuse some of these, and then the others still help.
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.request_user_attention(Some(UserAttentionType::Informational));
    }
}

/// Windows that are hidden while the screen is captured, so that the app and its
/// pairing code are not in the picture. They come back when this is dropped.
struct Hidden(Vec<WebviewWindow>);

impl Hidden {
    fn all(app: &AppHandle) -> Self {
        let mut windows: Vec<_> = app.webview_windows().into_values().collect();
        windows.retain(|window| window.is_visible().unwrap_or(false));
        for window in &windows {
            let _ = window.hide();
        }
        Self(windows)
    }
}

impl Drop for Hidden {
    fn drop(&mut self) {
        for window in &self.0 {
            let _ = window.show();
        }
    }
}

/// Captures the screen into memory and shows it. Nothing is uploaded. Blocks.
fn capture_to_window(app: &AppHandle, assistant: &Assistant, store: &Store) {
    let shot = {
        let _hidden = Hidden::all(app);
        // Gives the system time to take the windows off the screen.
        std::thread::sleep(Duration::from_millis(400));
        capture::capture_primary()
    };
    match shot {
        Ok(image) => assistant.offer(image, store.target()),
        Err(message) => assistant.capture_failed(message),
    }
    show_main(app);
}

/// The window's own button. The click is the approval.
#[tauri::command]
async fn capture_screen(
    app: AppHandle,
    assistant: State<'_, Assistant>,
    store: State<'_, Arc<Store>>,
) -> Result<(), String> {
    let (assistant, store) = (assistant.inner().clone(), store.inner().clone());
    tauri::async_runtime::spawn_blocking(move || capture_to_window(&app, &assistant, &store))
        .await
        .map_err(|e| format!("Can't capture the screen: {e}"))
}

/// Allow or Deny, for a capture that the extension asked for.
#[tauri::command]
fn decide_capture(assistant: State<'_, Assistant>, id: u64, allowed: bool) {
    assistant.decide(id, allowed);
}

#[tauri::command]
fn capture_image(assistant: State<'_, Assistant>, id: u64) -> Option<String> {
    assistant.picture_url(id)
}

/// Send: the only way a picture leaves. Async so that the request can start.
#[tauri::command]
async fn send_capture(
    assistant: State<'_, Assistant>,
    store: State<'_, Arc<Store>>,
    id: u64,
) -> Result<(), String> {
    assistant.send(id, || store.target());
    Ok(())
}

#[tauri::command]
fn discard_capture(assistant: State<'_, Assistant>, id: u64) {
    assistant.discard(id);
}

/// How many screenshots earlier versions left on disk.
#[tauri::command]
fn saved_captures(app: AppHandle) -> Result<usize, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(capture::saved(&dir).len())
}

#[tauri::command]
fn delete_captures(app: AppHandle) -> Result<(), String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    capture::delete_saved(&dir)
}

/// What the extension's requests do.
struct App {
    handle: AppHandle,
    assistant: Assistant,
    store: Arc<Store>,
}

impl Desktop for App {
    fn page(&self, page: Page) {
        self.assistant.ask(page, || self.store.target());
    }

    fn ask_capture(&self, source: Source) -> Result<(u64, oneshot::Receiver<bool>), String> {
        let asked = self.assistant.ask_capture(source)?;
        show_main(&self.handle);
        Ok(asked)
    }

    fn withdraw(&self, ask: u64) {
        self.assistant.withdraw(ask);
    }

    fn capture(&self) {
        capture_to_window(&self.handle, &self.assistant, &self.store);
    }

    fn picture(&self, image: Vec<u8>) {
        self.assistant.offer(image, self.store.target());
        show_main(&self.handle);
    }
}

/// Opens the system's print dialog, which can save the window as a PDF.
#[tauri::command]
fn print_results(window: WebviewWindow) -> Result<(), String> {
    window.print().map_err(|e| format!("Can't open the print dialog: {e}"))
}

#[tauri::command]
fn get_settings(store: State<'_, Arc<Store>>) -> SettingsView {
    store.view()
}

#[tauri::command]
fn save_settings(
    store: State<'_, Arc<Store>>,
    assistant: State<'_, Assistant>,
    input: SettingsInput,
) -> Result<SettingsView, String> {
    let view = store.save(input)?;
    assistant.review(|sent| store.stop_reason(sent));
    assistant.retarget(store.target());
    Ok(view)
}

#[tauri::command]
fn remove_key(
    store: State<'_, Arc<Store>>,
    assistant: State<'_, Assistant>,
    provider: Provider,
) -> Result<SettingsView, String> {
    let result = store.remove_key(provider);
    // The key may be gone even if something after that failed.
    assistant.review(|sent| store.stop_reason(sent));
    assistant.retarget(store.target());
    result
}

#[tauri::command]
async fn list_models(store: State<'_, Arc<Store>>, provider: Provider) -> Result<Vec<String>, String> {
    let (address, key) = store.connection(provider)?;
    llm::list_models(provider, &address, key.as_deref()).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(|window, event| {
            // Without the main window there is no pairing code or settings, so
            // closing it also closes the results.
            if window.label() == "main" && matches!(event, WindowEvent::Destroyed) {
                window.app_handle().exit(0);
            }
        })
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let store = Arc::new(Store::load(&data_dir));
            app.manage(store.clone());
            let handle = app.handle().clone();
            let assistant = Assistant::new(move |state| {
                let _ = handle.emit("assistant-changed", state);
            });
            app.manage(assistant.clone());
            // Without a code nothing may connect, so the server is not started.
            let (code, pairing_error) = match pairing::load_or_create(&data_dir) {
                Ok(code) => (code, None),
                Err(e) => {
                    let message = format!(
                        "Can't read or create the pairing code in {}: {e}. The browser \
                         extension can't connect until you fix it and restart the app.",
                        data_dir.display()
                    );
                    (String::new(), Some(message))
                }
            };
            let handle = app.handle().clone();
            let desktop = App {
                handle: app.handle().clone(),
                assistant,
                store,
            };
            let bridge = Bridge::new(
                code,
                move |state| {
                    let _ = handle.emit("bridge-changed", state);
                },
                desktop,
            );
            app.manage(bridge.clone());
            match pairing_error {
                Some(message) => bridge.fail(message),
                None => {
                    tauri::async_runtime::spawn(bridge.run());
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bridge_state,
            assistant_state,
            cancel_request,
            retry_request,
            show_results,
            capture_screen,
            decide_capture,
            capture_image,
            send_capture,
            discard_capture,
            saved_captures,
            delete_captures,
            export_markdown,
            print_results,
            get_settings,
            save_settings,
            remove_key,
            list_models
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
