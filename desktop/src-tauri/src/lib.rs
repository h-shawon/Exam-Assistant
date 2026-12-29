mod bridge;
mod llm;
mod pairing;
mod settings;

use tauri::{Emitter, Manager, State};

use bridge::{Bridge, BridgeState};
use settings::{Provider, SettingsInput, SettingsView, Store};

#[tauri::command]
fn bridge_state(bridge: State<'_, Bridge>) -> BridgeState {
    bridge.state()
}

#[tauri::command]
fn get_settings(store: State<'_, Store>) -> SettingsView {
    store.view()
}

#[tauri::command]
fn save_settings(store: State<'_, Store>, input: SettingsInput) -> Result<SettingsView, String> {
    store.save(input)
}

#[tauri::command]
fn remove_key(store: State<'_, Store>, provider: Provider) -> Result<SettingsView, String> {
    store.remove_key(provider)
}

#[tauri::command]
async fn list_models(store: State<'_, Store>, provider: Provider) -> Result<Vec<String>, String> {
    let (address, key) = store.connection(provider)?;
    llm::list_models(provider, &address, key.as_deref()).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            app.manage(Store::load(&data_dir)?);
            let code = pairing::load_or_create(&data_dir)?;
            let handle = app.handle().clone();
            let bridge = Bridge::new(code, move |state| {
                let _ = handle.emit("bridge-changed", state);
            });
            app.manage(bridge.clone());
            tauri::async_runtime::spawn(bridge.run());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bridge_state,
            get_settings,
            save_settings,
            remove_key,
            list_models
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
