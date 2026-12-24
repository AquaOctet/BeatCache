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
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc, Arc,
    },
    time::Instant,
};

use engine::db::{Library, SampleId};
use engine::path::RelPath;
use engine::player::{files, PlayerError, Quantize, Renders, TempoChange};
use engine::tempo;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime, State, Window};

use crate::commands::{ModeDto, QuantizeDto};
use crate::state::AppState;

/// Preview image shown under the cursor while dragging (the app icon).
#[cfg(not(target_os = "linux"))]
const DRAG_ICON: &[u8] = include_bytes!("../icons/32x32.png");
#[cfg(target_os = "linux")]
const DRAG_ICON: tauri::image::Image = tauri::include_image!("icons/32x32.png");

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

/// Most loops one drag may render: they stay on disk, and take a moment.
const MAX_RENDERED: usize = 200;

/// What [`start_drag`] tells the frontend.
#[derive(Serialize, Debug, Default)]
pub struct DragStarted {
    /// Files being dragged; 0 when the press ended before the start.
    count: usize,
    /// Requested files that are not on disk and were left out.
    skipped: Vec<String>,
    /// Loops that could not be rendered and were left out, with the reasons.
    unreadable: Vec<String>,
    /// The press ended while loops were still being rendered.
    unfinished: bool,
}

/// How loops are dragged.
#[derive(Deserialize, Clone, Debug)]
pub struct ProjectDto {
    bpm: f64,
    mode: ModeDto,
    quantize: Option<QuantizeDto>,
    /// Tempos chosen for samples in this session, saved or not; `None` is the
    /// automatic one.
    choices: HashMap<i64, Option<f64>>,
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

/// The change for each file: `None` for those that are dragged as they are,
/// which is all without a BPM, and those too long to be quantized when nothing
/// else is to change.
fn tempo_changes(
    lib: &Library,
    paths: &[PathBuf],
    project: &ProjectDto,
) -> Result<Vec<Option<TempoChange>>, String> {
    let roots = lib.list_roots().map_err(|e| e.to_string())?;
    let quantize = project.quantize.map(QuantizeDto::to_quantize).transpose()?;
    let change = |path: &PathBuf| {
        let found = roots
            .iter()
            .find_map(|r| Some((r.id, RelPath::relative_to(&r.path, path)?)));
        let Some((root, rel)) = found else {
            return Ok(None);
        };
        let Some(id) = lib
            .sample_id_by_path(root, rel.as_str())
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let Some(sample) = lib.get_sample(id).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let SampleId(id) = id;
        let chosen = project.choices.get(&id).copied();
        let is_loop = sample.descriptors.is_loop == Some(true);
        let corrected = chosen.unwrap_or(sample.corrected_bpm);
        let quantize = quantize.filter(|_| Quantize::fits(sample.duration));
        if quantize.is_none() && matches!(project.mode, ModeDto::Original) {
            return Ok(None);
        }
        tempo::resolve(rel.as_str(), sample.duration, is_loop, corrected)
            .map(|t| {
                let change = project.mode.to_change(t.bpm, project.bpm)?;
                let one_shot = !is_loop && t.auto.is_none();
                Ok(change.of_one_shot(one_shot).quantized(quantize))
            })
            .transpose()
    };
    paths.iter().map(change).collect()
}

/// The files to drag, and the loops left out with the reasons.
type ReadyFiles = (Vec<PathBuf>, Vec<String>);

/// Puts rendered loops in place of the originals among `paths`; `None` when it
/// was cancelled.
fn render_loops(
    lib: &Library,
    renders: &Renders,
    folder: Option<&Path>,
    paths: Vec<PathBuf>,
    project: &ProjectDto,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Result<Option<ReadyFiles>, String> {
    let changes = tempo_changes(lib, &paths, project)?;
    let loops: Vec<(PathBuf, TempoChange)> = paths
        .iter()
        .zip(&changes)
        .filter_map(|(path, change)| Some((path.clone(), (*change)?)))
        .collect();
    if loops.len() > MAX_RENDERED {
        return Err(format!(
            "{} loops would have to be made into new files, and at most {MAX_RENDERED} can be in one drag",
            loops.len()
        ));
    }
    if loops.is_empty() {
        return Ok(Some((paths, Vec::new())));
    }
    let folder = folder.ok_or("there is no music folder to save the loops in")?;
    let rendered = match files::render_files(renders, folder, &loops, is_cancelled) {
        Err(PlayerError::Cancelled) => return Ok(None),
        result => result.map_err(|e| e.to_string())?,
    };
    let mut rendered = rendered.into_iter();
    let (mut ready, mut unreadable) = (Vec::new(), Vec::new());
    for (path, change) in paths.into_iter().zip(changes) {
        match change.and_then(|_| rendered.next()) {
            None => ready.push(path),
            Some(Ok(file)) => ready.push(file),
            Some(Err(e)) => unreadable.push(format!("{}: {e}", path.display())),
        }
    }
    if ready.is_empty() {
        return Err(unreadable.swap_remove(0));
    }
    Ok(Some((ready, unreadable)))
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
/// that are not on disk. With a `project`, loops go as new files at its tempo;
/// see [`render_loops`]. Must be invoked
/// while the mouse button is held (from a pointer-down or pointer-move
/// handler); macOS needs the live mouse session to attach the dragging
/// session to.
#[tauri::command]
pub async fn start_drag<R: Runtime>(
    app: AppHandle<R>,
    window: Window<R>,
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
    press: u64,
    project: Option<ProjectDto>,
) -> Result<DragStarted, String> {
    let (mut files, skipped) = split_existing(paths)?;
    let mut unreadable = Vec::new();
    if let Some(project) = project {
        let st = Arc::clone(state.inner());
        let render = move || {
            render_loops(
                &st.library,
                st.player.renders(),
                st.render_folder.as_deref(),
                files,
                &project,
                &|| ENDED.has_ended(press),
            )
        };
        let rendered = tauri::async_runtime::spawn_blocking(render)
            .await
            .map_err(|e| e.to_string())??;
        let Some((ready, left_out)) = rendered else {
            eprintln!("[drag] the press ended before the loops were rendered");
            return Ok(DragStarted {
                unfinished: true,
                ..Default::default()
            });
        };
        (files, unreadable) = (ready, left_out);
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
            .and_then(|w| crate::drag_linux::start(&w, &files, &DRAG_ICON, on_end));
        #[cfg(not(target_os = "linux"))]
        let r = drag::start_drag(
            &window,
            drag::DragItem::Files(files),
            drag::Image::Raw(DRAG_ICON.to_vec()),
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
        return Ok(DragStarted::default());
    }
    Ok(DragStarted {
        count,
        skipped,
        unreadable,
        unfinished: false,
    })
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

    /// A library over real files: loops at 120 BPM and a one-shot.
    struct Fixture {
        dir: tempfile::TempDir,
        lib: Library,
        renders: Renders,
    }

    impl Fixture {
        fn new(loops: usize) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let lib = Library::open(&dir.path().join("library.db")).unwrap();
            let samples = dir.path().join("Samples");
            std::fs::create_dir(&samples).unwrap();
            let root = lib.add_root(&samples).unwrap();
            let names = (0..loops).map(|i| format!("loop {i} 120bpm.wav"));
            for name in names.chain(["kick.wav".into()]) {
                let path = samples.join(&name);
                // One bar of silence at 8 kHz, 16 bit, mono.
                let data = vec![0; 16_000 * 2];
                let mut wav = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
                wav.extend(8000u32.to_le_bytes());
                wav.extend(16_000u32.to_le_bytes());
                wav.extend(b"\x02\0\x10\0data");
                wav.extend((data.len() as u32).to_le_bytes());
                wav.extend(data);
                std::fs::write(&path, wav).unwrap();
                let observed = lib.observe(&engine::db::Observation {
                    root,
                    rel_path: &name,
                    hash: engine::hash::content_hash_bytes(name.as_bytes()),
                    mtime: 0,
                });
                let engine::db::ObserveOutcome::Added { sample } = observed.unwrap() else {
                    panic!("{name} is new");
                };
                let descriptors = engine::db::Descriptors {
                    is_loop: Some(name != "kick.wav"),
                    ..Default::default()
                };
                lib.set_descriptors(sample, Some(2.0), &descriptors)
                    .unwrap();
            }
            Self {
                dir,
                lib,
                renders: Renders::default(),
            }
        }

        fn sample(&self, name: &str) -> PathBuf {
            self.dir.path().join("Samples").join(name)
        }

        fn out(&self) -> PathBuf {
            self.dir.path().join("Out")
        }

        fn render(
            &self,
            paths: Vec<PathBuf>,
            project: &ProjectDto,
        ) -> Result<Option<ReadyFiles>, String> {
            let out = self.out();
            render_loops(
                &self.lib,
                &self.renders,
                Some(&out),
                paths,
                project,
                &|| false,
            )
        }
    }

    fn project(bpm: f64) -> ProjectDto {
        ProjectDto {
            mode: ModeDto::Repitch,
            bpm,
            quantize: None,
            choices: HashMap::new(),
        }
    }

    #[test]
    fn loops_are_rendered_and_everything_else_is_dragged_as_it_is() {
        let f = Fixture::new(2);
        let stranger = f.dir.path().join("elsewhere 120bpm.wav");
        let paths = vec![
            f.sample("kick.wav"),
            f.sample("loop 1 120bpm.wav"),
            stranger.clone(),
            f.sample("loop 0 120bpm.wav"),
        ];
        let (files, unreadable) = f.render(paths, &project(128.0)).unwrap().unwrap();
        let expected = [
            f.sample("kick.wav"),
            f.out().join("loop 1 120bpm [128 BPM].wav"),
            stranger,
            f.out().join("loop 0 120bpm [128 BPM].wav"),
        ];
        assert_eq!(files, expected);
        assert!(unreadable.is_empty());

        // One-shots alone need no folder.
        let kick = vec![f.sample("kick.wav")];
        let as_it_is = render_loops(
            &f.lib,
            &f.renders,
            None,
            kick.clone(),
            &project(128.0),
            &|| false,
        );
        assert_eq!(as_it_is.unwrap().unwrap().0, kick);
    }

    #[test]
    fn only_what_can_be_quantized_is_when_it_keeps_its_tempo() {
        let f = Fixture::new(2);
        let quantize = serde_json::from_str(r#"{"to":"1/8T","strength":75}"#).unwrap();
        let mut project = ProjectDto {
            mode: ModeDto::Original,
            quantize: Some(quantize),
            // Off, so it does not count.
            ..project(128.0)
        };
        let long = f.sample("loop 1 120bpm.wav");
        f.lib
            .set_descriptors(
                SampleId(2),
                Some(30.0),
                &engine::db::Descriptors {
                    is_loop: Some(true),
                    ..Default::default()
                },
            )
            .unwrap();
        let paths = vec![f.sample("loop 0 120bpm.wav"), long, f.sample("kick.wav")];
        let (files, _) = f.render(paths.clone(), &project).unwrap().unwrap();
        let name = "loop 0 120bpm quantized 1-8T 75% [120 BPM].wav";
        assert_eq!(files[0], f.out().join(name));
        assert_eq!(files[1..], paths[1..]);

        // At the project's tempo the long one is still made to fit.
        project.mode = ModeDto::Repitch;
        let changes = tempo_changes(&f.lib, &paths, &project).unwrap();
        let quantized = |i: usize| changes[i].map(|c: TempoChange| c.quantize().is_some());
        assert_eq!([0, 1, 2].map(quantized), [Some(true), Some(false), None]);

        project.quantize = serde_json::from_str(r#"{"to":"1/8","strength":0}"#).unwrap();
        assert!(tempo_changes(&f.lib, &paths, &project).is_err());
    }

    #[test]
    fn a_choice_that_is_not_saved_yet_counts() {
        let f = Fixture::new(1);
        let paths = [f.sample("loop 0 120bpm.wav")];
        let id = SampleId(1);
        let changes = |choice: Option<Option<f64>>| {
            let choices = choice.map(|c| (id.0, c)).into_iter().collect();
            let project = ProjectDto {
                mode: ModeDto::Stretch,
                choices,
                ..project(90.0)
            };
            tempo_changes(&f.lib, &paths, &project).unwrap()[0]
        };
        let at = |bpm| Some(TempoChange::stretch(bpm, 90.0).unwrap());
        assert_eq!(changes(None), at(120.0));
        assert_eq!(changes(Some(Some(60.0))), at(60.0));
        f.lib.correct_bpm(id, Some(240.0)).unwrap();
        assert_eq!(changes(None), at(240.0));
        // Reset, but not saved yet.
        assert_eq!(changes(Some(None)), at(120.0));
        // What no owner's choice can be is not used.
        assert_eq!(changes(Some(Some(9e9))), at(120.0));

        // A one-shot is stretched as one, as it is when it is played.
        let kick = [f.sample("kick.wav")];
        f.lib.correct_bpm(SampleId(2), Some(70.0)).unwrap();
        let project_90 = ProjectDto {
            mode: ModeDto::Stretch,
            ..project(90.0)
        };
        let change = tempo_changes(&f.lib, &kick, &project_90).unwrap()[0];
        assert_eq!(change, Some(at(70.0).unwrap().of_one_shot(true)));

        let odd = tempo_changes(&f.lib, &paths, &project(f64::NAN));
        assert!(odd.unwrap_err().contains("40 to 250"));
    }

    #[test]
    fn too_many_loops_are_refused_before_any_is_rendered() {
        let f = Fixture::new(MAX_RENDERED + 1);
        let mut paths: Vec<PathBuf> = (0..=MAX_RENDERED)
            .map(|i| f.sample(&format!("loop {i} 120bpm.wav")))
            .collect();
        let error = f.render(paths.clone(), &project(128.0)).unwrap_err();
        assert!(error.contains("201") && error.contains("200"), "{error}");
        assert!(!f.out().exists());
        // One-shots do not count.
        paths[0] = f.sample("kick.wav");
        let (files, _) = f.render(paths, &project(128.0)).unwrap().unwrap();
        assert_eq!(files.len(), MAX_RENDERED + 1);
    }

    #[test]
    fn a_loop_that_cannot_be_read_is_left_out_with_the_reason() {
        let f = Fixture::new(2);
        let broken = f.sample("loop 0 120bpm.wav");
        std::fs::write(&broken, b"junk").unwrap();
        let both = vec![broken.clone(), f.sample("loop 1 120bpm.wav")];
        let (files, unreadable) = f.render(both, &project(128.0)).unwrap().unwrap();
        assert_eq!(files, [f.out().join("loop 1 120bpm [128 BPM].wav")]);
        assert_eq!(unreadable.len(), 1);
        assert!(unreadable[0].contains("loop 0 120bpm.wav: "));
        assert!(f.render(vec![broken], &project(128.0)).is_err());
    }
}
