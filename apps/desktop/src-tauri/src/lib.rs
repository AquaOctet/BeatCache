//! Tauri 2 shell for the sample organizer. All domain logic lives in the
//! `engine` crate; this crate only exposes commands to the React frontend.

mod drag;

/// Reports the engine version so the frontend can confirm the bridge works.
#[tauri::command]
fn engine_version() -> String {
    engine::version().to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_drag::init())
        .invoke_handler(tauri::generate_handler![
            engine_version,
            drag::start_spike_drag,
            drag::spike_fixture_path,
            drag::spike_icon_data_uri
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
