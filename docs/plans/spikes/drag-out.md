# U2 spike: native drag-out into Ableton Live

Status: built and launched on macOS; every drop row below is **PENDING owner**.
Decision honored: KTD8 (native drag via `tauri-plugin-drag`, started from the
pointer-down handler on the main thread, Windows watchdog for a stuck modal
drag). Covers R18, R19, AE5. Stop condition from the Goal Capsule: if a drop
fails on either platform, stop and surface it before U11.

> **2026-12-22:** Windows is parked and Linux is the second target. The Windows
> rows below are kept for reference only. Linux drag-out is covered by AE5 in
> `quality-gate.md`.

## What was built (throwaway)

| Piece | Where | Notes |
| --- | --- | --- |
| Plugin registration | `apps/desktop/src-tauri/src/lib.rs` | `tauri_plugin_drag::init()`; permission `drag:default` in `capabilities/default.json`. |
| `start_spike_drag(paths)` | `apps/desktop/src-tauri/src/drag.rs` | Validates absolute existing files, hops to the main thread with `run_on_main_thread`, calls `drag::start_drag` with `DragItem::Files` and the bundled 32x32 PNG as the preview image. Emits `spike-drag-result` (`Dropped`/`Cancel`, cursor position, elapsed ms) when the OS ends the drag and prints `[drag-spike] ...` lines to stderr. |
| Windows watchdog | `drag.rs`, `mod watchdog` behind `#[cfg(windows)]` | Thread spawned per drag; if no drop/cancel arrives within 8 s it synthesizes Escape (`SendInput`, key down + key up). OLE's drag loop turns that into `QueryContinueDrag(fEscapePressed=true)`, which `drag` answers with `DRAGDROP_S_CANCEL`, so `DoDragDrop` returns and the main thread is released. |
| `spike_fixture_path(name)` | `drag.rs` | Writes a valid 1 s, 44.1 kHz, mono, 16-bit PCM sine WAV under `<app cache>/drag-spike/<name>` and returns the absolute path. `name` may contain `/`, which the long-path button uses. |
| `spike_icon_data_uri()` | `drag.rs` | Same PNG as a `data:image/png;base64,` URI for the plugin's JS API. |
| `DragSpike` | `apps/desktop/src/DragSpike.tsx`, mounted in `App.tsx` | Four buttons, each starting the drag synchronously inside `onPointerDown` (fixtures and icon are resolved on mount, so no `await` sits between the pointer event and the native call). Log panel shows command results and native results. |

Buttons:

1. **Drag 1 file** - Rust command, `spike-a.wav`.
2. **Drag 2 files** - Rust command, `spike-a.wav` + `spike-b.wav`.
3. **Drag long path** - Rust command, a `spike-long.wav` nested six directories deep (428 characters on the macOS dev machine; well over 260 on Windows too).
4. **Drag 1 file (plugin JS API)** - `startDrag` from `@crabnebula/tauri-plugin-drag`, bypassing `drag.rs` and the watchdog; a control to separate plugin behaviour from spike-code behaviour.

Dependencies added: `tauri-plugin-drag 2.1.1`, `drag 2.1.1` (called directly so the watchdog can observe the drag lifecycle; the plugin does not re-export it), `base64 0.22` (icon data URI), `windows 0.52` on Windows only (same major as `drag`, features `Win32_Foundation`, `Win32_UI_Input_KeyboardAndMouse`); npm `@crabnebula/tauri-plugin-drag ^2.1.0`. `cargo deny check licenses` passes with them (all MIT/Apache-2.0).

## How to run

```sh
pnpm --dir apps/desktop install
pnpm --dir apps/desktop tauri dev   # stderr shows [drag-spike] lines
```

The section "Drag-out spike (U2)" appears under the engine version. Fixtures are written on mount; the first log line shows the path of `spike-a.wav`.

## Manual test steps (owner)

Perform each row on macOS and on the Windows machine. Press and hold the button, move the pointer out of the window, release over the target. Watch the in-app log and the terminal for `native result: Dropped` / `Cancel`.

### macOS

1. Open Ableton Live with a new Set. Open Finder next to it.
2. **Arrangement**: drag "Drag 1 file" onto an empty area of the Arrangement view. Expect an audio track with a clip named `spike-a`.
3. **Session audio track**: switch to Session view, drag "Drag 1 file" onto an empty clip slot of an audio track. Expect a clip in that slot.
4. **Simpler**: add Simpler to a MIDI track, drag "Drag 1 file" onto the Simpler sample drop area. Expect the waveform to load.
5. **Finder**: drag "Drag 1 file" onto the Desktop or a Finder window. Expect a copy of `spike-a.wav` (mode is Copy).
6. **Two files**: drag "Drag 2 files" onto Session view. Expect two clips (Ableton places the second on the next slot or track) and two files when dropped on Finder.
7. **Plugin JS API**: repeat step 3 with "Drag 1 file (plugin JS API)". Expect the same result; this tells us whether any failure is in `drag.rs` or in the plugin.
8. **Cancel**: press "Drag 1 file", release inside the window. Expect `native result: Cancel` and a responsive app.
9. Note the elapsed ms in the log for each drop.

### Windows

1. Same as macOS steps 2 to 8 with Explorer in place of Finder.
2. **Long path**: drag "Drag long path" onto Explorer and onto Session view. Expect either a successful drop or a `command error:` line in the log. drag-rs issue #76 predicts `ILCreateFromPathW` fails for paths over 260 characters; record whether the app crashes, the command errors, or the drop succeeds. If Windows long-path support is off on the machine, also note whether `spike_fixture_path` itself failed to write the file (the log will say `fixture error:` on mount).
3. **Watchdog**: press "Drag 1 file" and, without moving, release the mouse very quickly (or press the button with a pen/touch input if available). If the app becomes unresponsive, wait up to 8 s. Expect the terminal line `[drag-spike] watchdog: no drop after 8s, sending Escape` followed by `drag ended: Cancel`, and the app responsive again. If the app stays wedged past 10 s, the watchdog approach (synthesized Escape via `SendInput`) is insufficient and the alternative from #94 (posting `WM_KEYDOWN`/`WM_KEYUP` `VK_ESCAPE` to the capture window, or a synthesized left-button-up) must be tried in U11.
4. Also note: holding a legitimate drag for longer than 8 s cancels it. That is acceptable for the spike; U11 should extend the watchdog with a "mouse button still down" check (`GetAsyncKeyState(VK_LBUTTON)`) before cancelling.

## Results

| # | Platform | Target | Payload | Result | Notes |
| --- | --- | --- | --- | --- | --- |
| 1 | macOS | Ableton Arrangement | 1 file | PENDING owner | |
| 2 | macOS | Ableton Session audio track | 1 file | PENDING owner | |
| 3 | macOS | Ableton Simpler | 1 file | PENDING owner | |
| 4 | macOS | Finder | 1 file | PENDING owner | |
| 5 | macOS | Ableton Session | 2 files | PENDING owner | |
| 6 | macOS | Finder | 2 files | PENDING owner | |
| 7 | macOS | Ableton Session (plugin JS API) | 1 file | PENDING owner | |
| 8 | macOS | Cancel inside window | 1 file | PENDING owner | |
| 9 | Windows | Ableton Arrangement | 1 file | PENDING owner | |
| 10 | Windows | Ableton Session audio track | 1 file | PENDING owner | |
| 11 | Windows | Ableton Simpler | 1 file | PENDING owner | |
| 12 | Windows | Explorer | 1 file | PENDING owner | |
| 13 | Windows | Ableton Session | 2 files | PENDING owner | |
| 14 | Windows | Explorer / Session | > 260 char path | PENDING owner | see #76 |
| 15 | Windows | Watchdog recovery | 1 file | PENDING owner | see #94 |
| 16 | Windows | Cancel inside window | 1 file | PENDING owner | |

### Automated observations (macOS, 2026-09-14, implementer)

- `cargo build -p desktop --locked`: pass. `cargo clippy --workspace --locked -- -D warnings`: pass. `cargo deny check licenses`: pass. `pnpm --dir apps/desktop build` (tsc + vite): pass.
- `pnpm tauri dev` launched the app (process `target/debug/desktop`) without panic. On mount the frontend invoked `spike_fixture_path` three times and `spike_icon_data_uri` once: `spike-a.wav`, `spike-b.wav` and the 428-character `spike-long.wav` path were written under `~/Library/Caches/com.beatcache.sample-organizer/drag-spike/`. Header check of `spike-a.wav`: `RIFF`/`WAVE`, `fmt ` size 16, PCM, 1 channel, 44100 Hz, 88200 B/s, block align 2, 16 bit, `data` 88200 bytes - a valid 1 s mono file.
- The drag itself was **not** exercised automatically: it needs a held pointer, and `osascript`/System Events has no assistive access on this machine (`-1719`). `start_spike_drag` is registered and callable (it is in `generate_handler!` and the frontend compiles against it), but its first real invocation is owner step 2 above.
- Windows watchdog compile check: the full crate cannot be cross-checked from macOS because `tauri-build`/`tauri-winres` requires `llvm-rc` to embed the Windows resource (`NotAttempted("llvm-rc")`), so the `watchdog` module was checked verbatim in a scratch crate with `cargo check` and `cargo clippy -D warnings` for `x86_64-pc-windows-msvc`: pass. The `windows 0.52` feature set in `Cargo.toml` is therefore known to resolve `SendInput`, `INPUT`, `KEYBDINPUT`, `VK_ESCAPE`, `KEYEVENTF_KEYUP`.

## Known risks (from drag-rs source and issues)

- **Windows modal `DoDragDrop` wedge, drag-rs #94 (open).** `DoDragDrop` is a blocking message loop on the main thread. If mouse capture is held while no button is down (the release was never observed, e.g. the button came up before OLE took capture), the loop never returns: tray, shortcuts, and logging all stop while the OS still reports the process as responding. The reporter's workaround, and this spike's, is a watchdog with a timeout that forces the Escape path; PR #95 proposes a timeout option in `Options`. Because the plugin's own command waits on the main thread's result, the JS API path has no such guard.
- **Long paths crash on Windows, drag-rs #76 (open).** The shell-item pipeline uses `ILCreateFromPathW`, which fails (returns null) for paths over `MAX_PATH` even with the `\\?\` prefix; the current code unwraps the result. Proposed fixes are `SHCreateItemFromParsingName` + `SHGetIDListFromObject`, or the plain `CF_HDROP` `DataObject` path. Mitigation for the product if row 14 fails: copy or hard-link long-path samples to a short staging path before dragging (the issue reporter's workaround), or fork the crate.
- **macOS main-thread and mouse-session requirement.** `start_drag` calls `MainThreadMarker::new_unchecked()` and `NSApp.currentEvent()`, then `beginDraggingSessionWithItems:event:source:` on the window's content view with a synthesized `LeftMouseDragged` event at `mouseLocationOutsideOfEventStream`. It must run on the main thread (the command uses `run_on_main_thread`) and while the mouse button is held; starting it after an `await` or from a click handler yields an immediately cancelled or absent session. The spike therefore resolves fixtures up front and calls the command straight from `onPointerDown`.
- **Data-only drags are not portable.** `DragItem::Data` is unsupported on Windows and Linux (dummy drag); the product must always drag real file paths, which it does.
- **Preview image.** On macOS the image is required (`NSImage::initWithData` is unwrapped with `expect`); a corrupt or empty icon would panic on the main thread. The spike ships a known-good PNG; U11 should keep a bundled fallback.

## Recommendation for U11

Keep `drag.rs` as the pattern (main-thread hop, path validation, result event), extend the watchdog with a button-state check before cancelling, and drop the JS-API button and `spike_*` commands. If row 14 fails, stage long-path samples to a short path before dragging until #76 is fixed upstream.
