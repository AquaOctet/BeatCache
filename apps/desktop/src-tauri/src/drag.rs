//! Native drag-out (KTD8, R18, R19): a real OS file drag started while the
//! mouse button is held on a list row so DAWs such as Ableton Live receive a
//! normal file drop. Platform trade-offs: docs/plans/spikes/drag-out.md.
//!
//! Mechanism: the frontend arms the drag on pointer-down and calls
//! [`start_drag`] from the first pointer move past a small threshold, so a
//! plain click never opens a drag session; the
//! command hops to the main thread and hands the absolute paths to
//! `drag::start_drag` (the engine behind `tauri-plugin-drag`). On macOS the
//! drag session is asynchronous and the command returns as soon as it starts.
//! On Windows `DoDragDrop` is a modal loop on the main thread, so a watchdog
//! thread synthesizes an Escape key if no drop or cancel arrives in time
//! (drag-rs issue #94 describes the wedge this guards against).

use std::{path::PathBuf, sync::mpsc, time::Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Runtime, Window};

/// Preview image shown under the cursor while dragging (the app icon).
const DRAG_ICON_PNG: &[u8] = include_bytes!("../icons/32x32.png");

/// Event name the drop result is emitted on.
const RESULT_EVENT: &str = "drag-result";

/// Payload emitted on [`RESULT_EVENT`] when the OS reports the drag ended.
#[derive(Serialize, Clone)]
struct DragResult {
    result: String,
    x: i32,
    y: i32,
    elapsed_ms: u128,
}

/// Starts a native file drag for `paths` (one or many). Must be invoked
/// while the mouse button is held (from a pointer-down or pointer-move
/// handler); macOS needs the live mouse session to attach the dragging
/// session to.
#[tauri::command]
pub async fn start_drag<R: Runtime>(
    app: AppHandle<R>,
    window: Window<R>,
    paths: Vec<String>,
) -> Result<usize, String> {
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
    eprintln!("[drag] starting drag of {count} file(s)");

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
            let payload = DragResult {
                result: format!("{result:?}"),
                x: pos.x,
                y: pos.y,
                elapsed_ms: started.elapsed().as_millis(),
            };
            eprintln!(
                "[drag] drag ended: {} at ({}, {}) after {} ms",
                payload.result, payload.x, payload.y, payload.elapsed_ms
            );
            let _ = emitter.emit(RESULT_EVENT, payload);
        };
        let item = drag::DragItem::Files(files);
        let image = drag::Image::Raw(DRAG_ICON_PNG.to_vec());
        let options = drag::Options::default();
        // On Linux the `drag` crate's GTK backend takes the GTK window rather
        // than a raw window handle. Linux is not a target platform; this keeps
        // the crate compiling on the Linux CI runners.
        #[cfg(target_os = "linux")]
        let r = window
            .gtk_window()
            .map_err(|e| e.to_string())
            .and_then(|gtk| {
                drag::start_drag(&gtk, item, image, on_end, options).map_err(|e| e.to_string())
            });
        #[cfg(not(target_os = "linux"))]
        let r = drag::start_drag(&window, item, image, on_end, options).map_err(|e| e.to_string());
        let _ = started_tx.send(r);
    })
    .map_err(|e| e.to_string())?;

    started_rx
        .recv()
        .map_err(|_| "main thread dropped the drag request".to_string())??;
    Ok(count)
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
                eprintln!("[drag] watchdog: no drop after {TIMEOUT:?}, sending Escape");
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
                "[drag] watchdog: SendInput sent {sent} of {} events",
                inputs.len()
            );
        }
    }
}
