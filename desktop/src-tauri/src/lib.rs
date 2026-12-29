mod assistant;
mod bridge;
mod llm;
mod pairing;
mod settings;

use std::sync::Arc;

use tauri::{Emitter, Manager, State};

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
fn get_settings(store: State<'_, Arc<Store>>) -> SettingsView {
    store.view()
}

#[tauri::command]
fn save_settings(store: State<'_, Arc<Store>>, input: SettingsInput) -> Result<SettingsView, String> {
    store.save(input)
}

#[tauri::command]
fn remove_key(store: State<'_, Arc<Store>>, provider: Provider) -> Result<SettingsView, String> {
    store.remove_key(provider)
}

#[tauri::command]
async fn list_models(store: State<'_, Arc<Store>>, provider: Provider) -> Result<Vec<String>, String> {
    let (address, key) = store.connection(provider)?;
    llm::list_models(provider, &address, key.as_deref()).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let store = Arc::new(Store::load(&data_dir)?);
            app.manage(store.clone());
            let handle = app.handle().clone();
            let assistant = Assistant::new(move |state| {
                let _ = handle.emit("assistant-changed", state);
            });
            app.manage(assistant.clone());
            let code = pairing::load_or_create(&data_dir)?;
            let handle = app.handle().clone();
            let bridge = Bridge::new(
                code,
                move |state| {
                    let _ = handle.emit("bridge-changed", state);
                },
                move |page| assistant.ask(page, store.target()),
            );
            app.manage(bridge.clone());
            tauri::async_runtime::spawn(bridge.run());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            bridge_state,
            assistant_state,
            get_settings,
            save_settings,
            remove_key,
            list_models
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
