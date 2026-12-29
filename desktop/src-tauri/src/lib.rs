mod assistant;
mod bridge;
mod llm;
mod pairing;
mod settings;

use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

use assistant::{Assistant, AssistantState};
use bridge::{Bridge, BridgeState};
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
            let bridge = Bridge::new(
                code,
                move |state| {
                    let _ = handle.emit("bridge-changed", state);
                },
                move |page| assistant.ask(page, || store.target()),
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
            get_settings,
            save_settings,
            remove_key,
            list_models
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
