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
//! (drag-rs issue #94 describes the wedge this guards against). Linux uses
//! its own GTK drag, see [`crate::drag_linux`].

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Instant,
};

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

/// Most files one drag may carry. macOS prepares every file on the main
/// thread, about 0.15 ms each, and the window stands still meanwhile. Same as
/// MAX_DRAG_FILES in the frontend's api.ts.
const MAX_FILES: usize = 2000;

/// What [`start_drag`] tells the frontend.
#[derive(Serialize, Debug)]
pub struct DragStarted {
    /// Files being dragged; 0 when the press ended before the start.
    count: usize,
    /// Requested files that are not on disk and were left out.
    skipped: Vec<String>,
}

/// Splits `paths` into the files that can be dragged and the ones that are
/// gone (deleted since they were listed, or on an unplugged drive). An error
/// when nothing is left to drag, or for more than [`MAX_FILES`].
fn split_existing(paths: Vec<String>) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    if paths.len() > MAX_FILES {
        return Err(format!(
            "{} files are selected, and at most {MAX_FILES} can be dragged at once",
            paths.len()
        ));
    }
    let (found, skipped): (Vec<String>, Vec<String>) = paths.into_iter().partition(|p| {
        let p = Path::new(p);
        p.is_absolute() && p.is_file()
    });
    if found.is_empty() {
        return Err(match skipped.as_slice() {
            [] => "no files to drag".into(),
            [one] => format!("file not found: {one}"),
            [first, ..] => format!("none of the {} files was found: {first}, …", skipped.len()),
        });
    }
    Ok((found.into_iter().map(PathBuf::from).collect(), skipped))
}

/// The highest press that has ended. The frontend numbers its presses upwards,
/// so a drag request of this press or an earlier one is out of date, in
/// whichever order the two commands arrive.
#[derive(Default)]
struct EndedPresses(AtomicU64);

impl EndedPresses {
    fn end(&self, press: u64) {
        self.0.fetch_max(press, Ordering::SeqCst);
    }

    fn has_ended(&self, press: u64) -> bool {
        press <= self.0.load(Ordering::SeqCst)
    }
}

static ENDED: EndedPresses = EndedPresses(AtomicU64::new(0));

/// Calls off the drag of a press that has ended, if it has not started yet:
/// checking the files can take long on a sleeping drive, and the drag must not
/// start under a later press.
#[tauri::command]
pub fn cancel_drag(press: u64) {
    ENDED.end(press);
}

/// Whether the primary mouse button is down now. The user may have let go
/// while the files were checked, and a drag started then would hang on the
/// pointer until the next click. Must run on the main thread.
#[cfg(target_os = "macos")]
fn button_held<R: Runtime>(_: &Window<R>) -> bool {
    objc2_app_kit::NSEvent::pressedMouseButtons() & 1 != 0
}

#[cfg(target_os = "linux")]
fn button_held<R: Runtime>(window: &Window<R>) -> bool {
    window
        .gtk_window()
        .map_or(true, |w| crate::drag_linux::button_held(&w))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn button_held<R: Runtime>(_: &Window<R>) -> bool {
    true
}

/// Tells the web view that the mouse button is up. The drag session swallowed
/// the real release, and without one WebKit takes the next press for part of
/// the old one, so every second drag would be lost.
#[cfg(target_os = "macos")]
fn release_button<R: Runtime>(window: &Window<R>) {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSResponder, NSWindow};
    use objc2_foundation::{NSPoint, NSProcessInfo};
    use tauri::Manager;

    let released = window
        .get_webview_window(window.label())
        .ok_or(tauri::Error::WindowNotFound)
        .and_then(|w| {
            w.with_webview(|webview| {
                // SAFETY: Tauri runs this on the main thread, with pointers to
                // the live WKWebView, which is an NSResponder, and its NSWindow.
                let (view, ns_window) = unsafe {
                    (
                        &*webview.inner().cast::<NSResponder>(),
                        &*webview.ns_window().cast::<NSWindow>(),
                    )
                };
                let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    NSEventType::LeftMouseUp,
                    // Outside the page, so nothing there counts as clicked.
                    NSPoint::new(-1.0, -1.0),
                    NSEventModifierFlags::empty(),
                    NSProcessInfo::processInfo().systemUptime(),
                    ns_window.windowNumber(),
                    None,
                    0,
                    1,
                    0.0,
                );
                if let Some(event) = event {
                    view.mouseUp(&event);
                }
            })
        });
    if let Err(e) = released {
        eprintln!("[drag] could not release the button in the page: {e}");
    }
}

/// Starts a native file drag for `paths` (one or many), without the files
/// that are not on disk. Must be invoked
/// while the mouse button is held (from a pointer-down or pointer-move
/// handler); macOS needs the live mouse session to attach the dragging
/// session to.
#[tauri::command]
pub async fn start_drag<R: Runtime>(
    app: AppHandle<R>,
    window: Window<R>,
    paths: Vec<String>,
    press: u64,
) -> Result<DragStarted, String> {
    let (files, skipped) = split_existing(paths)?;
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

    let (started_tx, started_rx) = mpsc::channel::<Result<bool, String>>();
    let emitter = window.clone();
    app.run_on_main_thread(move || {
        if ENDED.has_ended(press) || !button_held(&window) {
            let _ = started_tx.send(Ok(false));
            return;
        }
        let on_end = move |result: String, x: i32, y: i32| {
            let _ = end_tx.send(());
            #[cfg(target_os = "macos")]
            release_button(&emitter);
            let payload = DragResult {
                result,
                x,
                y,
                elapsed_ms: started.elapsed().as_millis(),
            };
            eprintln!(
                "[drag] drag ended: {} at ({}, {}) after {} ms",
                payload.result, payload.x, payload.y, payload.elapsed_ms
            );
            let _ = emitter.emit(RESULT_EVENT, payload);
        };
        #[cfg(target_os = "linux")]
        let r = window
            .gtk_window()
            .map_err(|e| e.to_string())
            .and_then(|w| crate::drag_linux::start(&w, &files, DRAG_ICON_PNG, on_end));
        #[cfg(not(target_os = "linux"))]
        let r = drag::start_drag(
            &window,
            drag::DragItem::Files(files),
            drag::Image::Raw(DRAG_ICON_PNG.to_vec()),
            move |result: drag::DragResult, pos: drag::CursorPosition| {
                on_end(format!("{result:?}"), pos.x, pos.y);
            },
            drag::Options::default(),
        )
        .map_err(|e| e.to_string());
        let _ = started_tx.send(r.map(|()| true));
    })
    .map_err(|e| e.to_string())?;

    let dragging = started_rx
        .recv()
        .map_err(|_| "main thread dropped the drag request".to_string())??;
    if !dragging {
        eprintln!("[drag] the press ended before the drag could start");
        return Ok(DragStarted {
            count: 0,
            skipped: Vec::new(),
        });
    }
    Ok(DragStarted { count, skipped })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drag_ends_with_its_press_in_either_order() {
        let ended = EndedPresses::default();
        assert!(!ended.has_ended(7));
        ended.end(7);
        assert!(ended.has_ended(7) && ended.has_ended(6));
        // The next press is not affected, also by a late end of an older one.
        ended.end(5);
        assert!(!ended.has_ended(8) && ended.has_ended(7));
    }

    #[test]
    fn missing_files_are_left_out_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        // Names that need care elsewhere in the drag must pass unchanged.
        let (a, b, gone) = (path("a kick.wav"), path("bass C#.wav"), path("gone.wav"));
        std::fs::write(&a, b"").unwrap();
        std::fs::write(&b, b"").unwrap();

        let (files, skipped) = split_existing(vec![
            a.clone(),
            gone.clone(),
            b.clone(),
            "a kick.wav".into(),
        ])
        .unwrap();
        assert_eq!(files, [PathBuf::from(a), PathBuf::from(b)]);
        assert_eq!(skipped, [gone.clone(), "a kick.wav".into()]);

        assert!(split_existing(vec![gone.clone()])
            .unwrap_err()
            .contains(&gone));
        assert!(split_existing(Vec::new()).is_err());

        let too_many = split_existing(vec![path("a kick.wav"); MAX_FILES + 1]).unwrap_err();
        assert!(
            too_many.contains("2001") && too_many.contains("2000"),
            "{too_many}"
        );
        let (files, _) = split_existing(vec![path("a kick.wav"); MAX_FILES]).unwrap();
        assert_eq!(files.len(), MAX_FILES);
    }
}
