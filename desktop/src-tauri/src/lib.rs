mod bridge;
mod pairing;

use tauri::{Emitter, Manager, State};

use bridge::{Bridge, BridgeState};

#[tauri::command]
fn bridge_state(bridge: State<'_, Bridge>) -> BridgeState {
    bridge.state()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let code = pairing::load_or_create(&app.path().app_data_dir()?)?;
            let handle = app.handle().clone();
            let bridge = Bridge::new(code, move |state| {
                let _ = handle.emit("bridge-changed", state);
            });
            app.manage(bridge.clone());
            tauri::async_runtime::spawn(bridge.run());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![bridge_state])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
