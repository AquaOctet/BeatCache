//! U2 drag-out spike (KTD8). Throwaway proof that a native OS file drag can
//! be started from the Tauri window so DAWs such as Ableton Live receive a
//! real file drop. Not production code: the real drag surface is built in U11.
//!
//! Mechanism: the frontend calls [`start_spike_drag`] from `onPointerDown`;
//! the command hops to the main thread and hands the absolute paths to
//! `drag::start_drag` (the engine behind `tauri-plugin-drag`). On macOS the
//! drag session is asynchronous and the command returns as soon as it starts.
//! On Windows `DoDragDrop` is a modal loop on the main thread, so a watchdog
//! thread synthesizes an Escape key if no drop or cancel arrives in time
//! (drag-rs issue #94 describes the wedge this guards against).

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc,
    time::Instant,
};

use base64::Engine;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime, Window};

/// Preview image shown under the cursor while dragging. Reuses the bundled
/// app icon so the spike needs no image encoder.
const DRAG_ICON_PNG: &[u8] = include_bytes!("../icons/32x32.png");

/// Event name the drop result is emitted on, so the frontend can log it.
const RESULT_EVENT: &str = "spike-drag-result";

/// Payload emitted on [`RESULT_EVENT`] when the OS reports the drag ended.
#[derive(Serialize, Clone)]
struct SpikeDragResult {
    result: String,
    x: i32,
    y: i32,
    elapsed_ms: u128,
}

/// Starts a native file drag for `paths`. Must be invoked from a pointer-down
/// handler while the mouse button is held; macOS needs the live mouse session
/// to attach the dragging session to.
#[tauri::command]
pub async fn start_spike_drag<R: Runtime>(
    app: AppHandle<R>,
    window: Window<R>,
    paths: Vec<String>,
) -> Result<String, String> {
    if paths.is_empty() {
        return Err("no paths given".into());
    }
    let files: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    for f in &files {
        if !f.is_absolute() || !f.is_file() {
            return Err(format!("not an absolute existing file: {}", f.display()));
        }
    }
    let count = files.len();
    let started = Instant::now();
    eprintln!("[drag-spike] starting drag of {count} file(s)");

    // `end_tx` fires when the OS reports drop or cancel; the Windows watchdog
    // waits on the receiving end. On macOS the receiver is simply dropped.
    let (end_tx, end_rx) = mpsc::channel::<()>();
    #[cfg(windows)]
    watchdog::spawn(end_rx);
    #[cfg(not(windows))]
    drop(end_rx);

    let (started_tx, started_rx) = mpsc::channel::<Result<(), String>>();
    let emitter = window.clone();
    app.run_on_main_thread(move || {
        let on_end = move |result: drag::DragResult, pos: drag::CursorPosition| {
            let _ = end_tx.send(());
            let payload = SpikeDragResult {
                result: format!("{result:?}"),
                x: pos.x,
                y: pos.y,
                elapsed_ms: started.elapsed().as_millis(),
            };
            eprintln!(
                "[drag-spike] drag ended: {} at ({}, {}) after {} ms",
                payload.result, payload.x, payload.y, payload.elapsed_ms
            );
            let _ = emitter.emit(RESULT_EVENT, payload);
        };
        let r = drag::start_drag(
            &window,
            drag::DragItem::Files(files),
            drag::Image::Raw(DRAG_ICON_PNG.to_vec()),
            on_end,
            drag::Options::default(),
        )
        .map_err(|e| e.to_string());
        let _ = started_tx.send(r);
    })
    .map_err(|e| e.to_string())?;

    started_rx
        .recv()
        .map_err(|_| "main thread dropped the drag request".to_string())??;
    Ok(format!("drag started with {count} file(s)"))
}

/// Returns the bundled drag icon as a PNG data URI, for the plugin's JS API.
#[tauri::command]
pub fn spike_icon_data_uri() -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(DRAG_ICON_PNG);
    format!("data:image/png;base64,{b64}")
}

/// Writes a valid 1-second 44.1 kHz mono 16-bit WAV named `name` into the app
/// cache directory (temp dir as fallback) and returns its absolute path.
/// `name` may contain `/` to create nested directories, so the owner can
/// build a > 260 character path for the Windows long-path check.
#[tauri::command]
pub fn spike_fixture_path<R: Runtime>(app: AppHandle<R>, name: String) -> Result<String, String> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
        && !name.split('/').any(|seg| seg.is_empty() || seg == "..");
    if !valid {
        return Err(format!("invalid fixture name: {name:?}"));
    }
    let base = app
        .path()
        .app_cache_dir()
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("drag-spike");
    let path = base.join(&name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_sine_wav(&path).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

/// 1 s of a 440 Hz sine with a short fade, PCM16 mono at 44.1 kHz.
fn write_sine_wav(path: &Path) -> std::io::Result<()> {
    const RATE: u32 = 44_100;
    const FRAMES: u32 = RATE;
    let data_len = FRAMES * 2;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    let fade = (RATE / 100) as f32; // 10 ms fade in and out
    for i in 0..FRAMES {
        let t = i as f32 / RATE as f32;
        let env = (i as f32 / fade).min((FRAMES - i) as f32 / fade).min(1.0);
        let s = (t * 440.0 * std::f32::consts::TAU).sin() * env * 0.5;
        out.extend_from_slice(&((s * i16::MAX as f32) as i16).to_le_bytes());
    }
    std::fs::File::create(path)?.write_all(&out)
}

/// Windows-only watchdog for the modal `DoDragDrop` loop (drag-rs #94): if the
/// drag has not reported drop or cancel within the timeout, synthesize an
/// Escape key press. OLE's drag loop turns that into `QueryContinueDrag`
/// with `fEscapePressed`, which `drag` answers with `DRAGDROP_S_CANCEL`.
#[cfg(windows)]
mod watchdog {
    use std::{sync::mpsc, thread, time::Duration};

    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP,
        VK_ESCAPE,
    };

    const TIMEOUT: Duration = Duration::from_secs(8);

    pub fn spawn(end_rx: mpsc::Receiver<()>) {
        thread::spawn(move || match end_rx.recv_timeout(TIMEOUT) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // The sender was dropped without firing: start_drag failed or
                // the request never reached the main thread. Nothing to cancel.
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                eprintln!("[drag-spike] watchdog: no drop after {TIMEOUT:?}, sending Escape");
                press_escape();
            }
        });
    }

    fn press_escape() {
        let key = |flags: KEYBD_EVENT_FLAGS| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VK_ESCAPE,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
        // SAFETY: `inputs` is a valid, fully initialised array of INPUT and the
        // size argument matches the struct the array holds.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent != inputs.len() as u32 {
            eprintln!(
                "[drag-spike] watchdog: SendInput sent {sent} of {} events",
                inputs.len()
            );
        }
    }
}
