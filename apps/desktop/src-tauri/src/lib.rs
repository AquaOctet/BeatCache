//! Tauri 2 shell for BeatCache. All domain logic lives in the
//! `engine` crate; this crate only exposes commands to the React frontend.
//!
//! Startup opens the library at its default path, starts the preview player
//! (KTD11), the filesystem watcher, and the analysis pipeline, wires the
//! scanner into the pipeline, and then reconciles every root on a background
//! thread so the window is usable at once (F1, AE2).

mod commands;
mod drag;
#[cfg(target_os = "linux")]
mod drag_linux;
mod state;

use std::path::PathBuf;
use std::sync::Arc;

use engine::analyze::embedding::{default_model_path, MODEL_FILE};
use engine::db::Library;
use engine::player::{files, Player};
use engine::scan::Watcher;
use engine::{Pipeline, PipelineConfig};
use tauri::Manager;

use state::AppState;

/// The bundled model, with the workspace copy as a dev fallback.
fn model_path(app: &tauri::AppHandle) -> PathBuf {
    if let Ok(dir) = app.path().resource_dir() {
        let bundled = dir.join("models").join(MODEL_FILE);
        if bundled.is_file() {
            return bundled;
        }
    }
    default_model_path()
}

fn start_engine(app: &tauri::AppHandle) -> Result<(), String> {
    let library = Arc::new(Library::open_default().map_err(|e| e.to_string())?);
    eprintln!("[app] library at {}", library.path().display());

    let render_folder = files::default_folder();
    if let Some(folder) = &render_folder {
        library.skip_folder(folder.clone());
    }

    let player = Player::start_default().map_err(|e| e.to_string())?;
    eprintln!("[app] preview player started");

    let (watcher, scan_rx) = Watcher::start(Arc::clone(&library)).map_err(|e| e.to_string())?;

    let model = model_path(app);
    eprintln!("[app] embedding model at {}", model.display());
    let (pipeline, progress_rx) = Pipeline::start(
        Arc::clone(&library),
        PipelineConfig {
            model_path: model,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let scan_rx = pipeline.attach_scanner(scan_rx);
    pipeline.report_unreachable_roots(watcher.root_checker());
    eprintln!("[app] analysis pipeline started");

    let state = Arc::new(AppState::new(
        library,
        pipeline,
        watcher,
        player,
        render_folder,
    ));
    state::spawn_forwarder(Arc::clone(&state.subscribers), progress_rx, scan_rx);
    app.manage(Arc::clone(&state));

    // Reconcile every root off the main thread; the tree fills in through
    // scan events and the queue through `enqueue_pending`.
    std::thread::Builder::new()
        .name("app-startup-scan".into())
        .spawn(move || {
            match state.watcher.startup() {
                Ok(reports) => eprintln!("[app] startup reconciled {} root(s)", reports.len()),
                Err(e) => state
                    .subscribers
                    .report_error(format!("Could not scan the folders: {e}")),
            }
            match state.handle.enqueue_pending() {
                Ok(n) => eprintln!("[app] queued {n} pending sample(s)"),
                Err(e) => state
                    .subscribers
                    .report_error(format!("Could not queue samples for analysis: {e}")),
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_drag::init())
        .setup(|app| {
            start_engine(app.handle())?;
            #[cfg(target_os = "linux")]
            for window in app.webview_windows().values() {
                drag_linux::watch_presses(&window.gtk_window()?);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::engine_version,
            commands::add_root,
            commands::remove_root,
            commands::list_roots,
            commands::rescan_root,
            commands::rescan_all,
            commands::folder_tree,
            commands::search,
            commands::listing_all,
            commands::listing_range,
            commands::listing_gone,
            commands::scope_summary,
            commands::similar,
            commands::sample_detail,
            commands::failed_samples,
            commands::play,
            commands::change_heard,
            commands::prepare_loop,
            commands::cancel_prepare,
            commands::stop,
            commands::player_state,
            commands::set_volume,
            commands::take_peaks,
            commands::peaks,
            commands::hits,
            commands::categories,
            commands::correct_category,
            commands::correct_bpm,
            commands::retrain,
            commands::analyze_now,
            commands::subscribe_progress,
            drag::start_drag,
            drag::cancel_drag
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<Arc<AppState>>() {
                    state.shutdown();
                }
            }
        });
}
