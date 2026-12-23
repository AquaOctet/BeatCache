# U12 quality gate: Linux parity (SC3) and grouping quality (SC1, SC2)

Status: tooling built; every owner row below is **PENDING owner** until the
owner runs it on the real machines and library. Fill the tables in place and
commit this file with the numbers. Governs SC1, SC2, SC3, AE5, AE7, R2.

How to read the status column: `PENDING owner` means nobody has run it yet;
`PASS`/`FAIL` plus a date and a one-line note once it has been run. A FAIL in
the Linux table is a parity bug: fix it, add an engine regression test when
the bug was in engine code, and re-run the row.

## 0. Where things are

| Item | macOS | Linux |
| --- | --- | --- |
| Default library DB (`Library::default_db_path`, `directories::ProjectDirs::from("", "", "SampleOrganizer").data_local_dir()/library.db`) | `~/Library/Application Support/SampleOrganizer/library.db` | `~/.local/share/sampleorganizer/library.db` |
| Dev launch | `pnpm --dir apps/desktop tauri dev` | same, with the packages from the README |
| Release build | `pnpm --dir apps/desktop tauri build` -> `target/release/bundle/{macos,dmg}` | same command -> `target/release/bundle/{deb,appimage}` |
| CI build | n/a | `scripts/linux.sh build` in local Docker writes the bundles to `dist-linux/`; GitLab pipelines are started by hand only |
| Evaluate binary | `cargo run -p engine --bin evaluate -- ...` | same |

Windows was the second platform until 2026-12-22, when the owner parked it in
favour of Linux. Its CI jobs still exist but only run when started by hand.

## 1. Linux acceptance pass (SC3) - PENDING owner

Run on a real Linux desktop (not only a compile or a container).
Install the `.deb` or run the `.AppImage` that `ARCH=amd64 scripts/linux.sh
build` writes to `dist-linux/` (leave out `ARCH` for an ARM machine).
`scripts/linux.sh smoke` already covers start-up, analysis and dragging on a bare
Ubuntu with a virtual X11 display. Ableton Live does not run on Linux, so rows that drag into a DAW
use a native one (Bitwig, REAPER, Ardour). Note the desktop and whether the
session is X11 or Wayland.

Rehearsed in containers on 2026-12-23 (ARM, virtual display, recorded sound), so
these rows are expected to pass but still need the real desktop:
`scripts/linux.sh load DIR` covers F1, AE2, AE7 and dragging. By hand, the owner's
139,634-file library showed rows 1.0 s after launch, answered searches and sorts in
under 60 ms and library-wide similar in 0.24 s; 300 files copied into it were listed
in 1.2 s, and deleting them showed in 1.1 s (AE1, AE4, F4, AE8). Dragging and sound
also passed on native Wayland (sway) with the `.deb`, and on X11 with the AppImage.

Open the app, add a real root (the same library used for SC1 is fine).

| Row | What to do | Pass condition | Status | Date / note |
| --- | --- | --- | --- | --- |
| F1 First index | Add a real root with at least 5,000 files. | Tree appears at once; progress climbs; previews and filters work while it runs; the root ends as complete with failed files listed, not retried forever. | PENDING owner | |
| F2 Palette hunt | Select a folder, filter to kick, narrow by BPM or brightness, preview, drag a pick into the DAW. | The sample lands in the DAW as a file drop. | PENDING owner | |
| F3 Late-stage match | Select a reference snare, ask for similar sounds (folder and whole library), preview the ranked list, drag a pick into the DAW. | Ranked list appears; the pick lands in the DAW. | PENDING owner | |
| F4 Library changes while running | Unzip a new pack into the root while the app runs. | New files show in the tree and get analyzed without a manual rescan; a watcher overflow triggers a reconcile rescan. | PENDING owner | |
| AE1 Reopen | Close and reopen the app with a root of about ten thousand analyzed samples. | Nothing is re-analyzed; browsing works immediately. | PENDING owner | |
| AE2 Responsive during indexing | Preview and filter while indexing runs. | Playback starts on demand; the list updates without freezing. | PENDING owner | |
| AE3 Filter survives folder switch | Drill into a folder, set the kick filter, switch to a sibling folder. | Kick filter stays applied; results come only from the new folder. | PENDING owner | |
| AE4 Library-wide similar | Select a snare, scope = whole library, ask for similar. | Results come from every root; the closest match is first. | PENDING owner | |
| AE5 Drag into a DAW | With the DAW open, drag a sample onto an audio track, then one with `#`, `%` or a space in its name (`Bass C#.wav`). | The DAW creates a clip from each file. | PENDING owner | |
| AE6 Files untouched | After the above, inspect the root on disk. | Every original file unchanged in name, location, and content. | PENDING owner | |
| AE7 Instant playback | Select a sample and press play. | Audio starts within a perceptible instant. | PENDING owner | |
| AE8 Deleted on disk | Delete a sample on disk while the app runs, then filter or search. | The sample is hidden from results and marked missing in the tree. | PENDING owner | |
| AE9 Offline external drive | Register a root on an external drive, eject it, restart the app, reattach. | Root shows offline; samples stay in the index; nothing re-analyzes when the drive returns. | PENDING owner | |
| AE10 Similar without vector | Pick a sample that has no vector yet and ask for similar. | Action is unavailable with an "analyze now" option that moves it to the front of the queue. | PENDING owner | |
| Watcher on an external drive | Root on an external (USB) drive; add and delete files on it while the app runs. | Additions and deletions are picked up like on an internal drive. | PENDING owner | |
| Unicode and space path | Root or subfolder such as `~/Samples/Drüm Löops (2024)/ünïcode kick 01.wav`. | Scans, previews, searches, and drags out correctly; path shown intact. | PENDING owner | |
| Many folders | A root with thousands of subfolders; add a file deep inside while the app runs. | It is picked up. An error about watches means `fs.inotify.max_user_watches` is too low for the library. | PENDING owner | |

## 2. macOS rows (development machine)

| Row | Command / action | Status | Date / note |
| --- | --- | --- | --- |
| AE7 real-output player test | `cargo test -p engine --test player -- --ignored real_output` (plays the kick fixture through the default output device) | PASS | 2026-09-14, run in the U12 verification on the dev Mac; see the U12 report |
| App launch smoke | `pnpm --dir apps/desktop tauri dev` opens the window with the real engine started (library path, player, model, pipeline logged); no roots existed on this machine, so adding a root and seeing the tree fill is still PENDING owner | PASS (window and engine startup, 2026-09-14) | add-root and tree fill pending owner |
| F1-F4 on macOS | recorded in U11 | see U11 | |
| AE5 drag into Ableton | Drag a sample from the app into Ableton Live | PASS | 2026-11-18, owner: "Drag works"; the kind of drop target was not noted |

## 3. SC1 grouping quality gate - PENDING owner

Thresholds (from `crates/engine/src/analyze/evaluate.rs`): category accuracy
>= 85 percent, loop versus one-shot accuracy >= 95 percent. Both must pass.

Procedure, no coding required:

1. Index the real library in the app and let analysis finish (every sample
   you will label must be categorized, or it counts as wrong).
2. Correct at least 300 samples with the category dropdown, spread evenly
   across the taxonomy (kick, snare, clap, hi-hat, cymbal, percussion, bass,
   lead, pad, chord, vocal, fx, loop: about 25 each). Correct a sample even
   when the prediction is already right: setting the dropdown to the right
   category records it as a label. Only samples with a correction are
   exported.
3. Export the corrections as the labels CSV (absolute paths, one row per
   present path of each corrected sample):

   ```text
   cargo run -p engine --bin evaluate -- export-labels --out docs/plans/spikes/labels.csv
   ```

   Add `--db <path>` only when the app uses a non-default database; the
   default paths are in section 0. The command prints how many rows it
   wrote. Samples that were corrected but never analyzed (no loop flag) are
   skipped.
4. Check the `is_loop` column. It is the engine's loop verdict, not your
   judgement, so the loop measure is only meaningful after you fix the rows
   that are wrong: open the CSV in a text editor or spreadsheet and change
   `true`/`false` where the engine got it wrong. Save as plain CSV.
5. Run the evaluation:

   ```text
   cargo run -p engine --bin evaluate -- --labels docs/plans/spikes/labels.csv
   ```

   (again `--db <path>` for a non-default database). Exit status 0 means
   PASS, 1 means FAIL, 2 means the CSV or database could not be read.
   Categories are scored on held-out predictions: the labels are split into
   five parts and each part is predicted by a head trained without it.
   Scoring what the app shows would compare each correction with itself.
6. Below threshold: adjust seed keywords in
   `crates/engine/src/analyze/seed_labels.rs`, retrain the head from the app
   (or keep correcting: every `RETRAIN_CORRECTIONS_THRESHOLD` corrections
   trigger a retrain), and repeat steps 3 to 5. Do not edit the labels to make
   the numbers pass.
7. Paste the report into the results block, commit `labels.csv` and this
   file.

Results (paste the full report; leave the placeholders until run):

```text
labels: <n> rows from docs/plans/spikes/labels.csv
library: <db path>

category     support precision  recall   tp/fp/fn
<per-category lines>

category accuracy: <x>% (<correct>/<total>, <missing> missing)  threshold 85%
loop accuracy:     <y>% (<loop_correct>/<total>)  threshold 95%
SC1: <PASS|FAIL> (category <PASS|FAIL>, loop <PASS|FAIL>)
```

| Measure | Threshold | Result | Status | Date |
| --- | --- | --- | --- | --- |
| Labeled rows | >= 300, evenly across the taxonomy | | PENDING owner | |
| Category accuracy | >= 85% | | PENDING owner | |
| Loop accuracy | >= 95% | | PENDING owner | |
| Iterations needed (seed keyword or retrain rounds) | n/a | | PENDING owner | |

## 4. SC2: one song with only this tool - PENDING owner

Complete one full song using only this app for sample browsing, with Cosmos
and Sononym closed.

| Field | Value |
| --- | --- |
| Status | PENDING owner |
| Date started / finished | |
| Platform | |
| Friction notes (what made you want to open Cosmos or Sononym, what was missing, what was slow) | |
| Follow-ups for the next slice | |

## 5. Exit criteria for U12

- Section 1 has no `PENDING owner` and no open `FAIL` rows.
- Section 3 shows SC1 PASS with at least 300 rows.
- Section 4 status is done with friction notes recorded.
