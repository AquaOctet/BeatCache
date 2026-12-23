---
title: Sample Organizer - Plan
type: feat
date: 2026-09-13
topic: sample-organizer
artifact_contract: ce-unified-plan/v1
artifact_readiness: implementation-ready
product_contract_source: ce-brainstorm
execution: code
deepened: 2026-09-14
---

# Sample Organizer - Plan

## Goal Capsule

- **Objective:** A producer with thousands of audio samples can browse, auto-categorize, find similar sounds, preview, and drag samples into Ableton (or, on Linux, another DAW) from one fast desktop tool on macOS and Linux, replacing Waves Cosmos and Sononym in their own sessions.
- **Means:** A reusable Rust engine crate with a Tauri 2 desktop app as its first client (KTD1, KTD2).
- **Product authority:** This plan owns the sample library organizer only. The sample editor, the Ableton bridge plugin, and the Ableton copilot are future areas described under How This Work Fits Together and are not active scope.
- **Authority hierarchy:** Requirements win on product behavior. Key Technical Decisions win on mechanism within their cited requirements. Units override neither.
- **Execution profile:** Solo owner, greenfield repo, macOS primary development machine; a Linux machine is needed for SC3. Each unit lands as one merge request on the GitLab project.
- **Stop conditions:** Stop and surface a blocker if the drag-out spike (U2) fails on either platform, if the embedding model cannot be exported to ONNX with numeric parity (U6), or if any dependency needed for a unit is GPL or AGPL licensed (KTD9).
- **Tail ownership:** The implementer owns tests, clippy, and the merge request per unit. The owner runs the manual acceptance passes (AE5, SC1, SC3).
- **Platform change (owner, 2026-12-22):** the targets are macOS and Linux; Windows is parked, not removed. R2, SC3, AE7 and U12 now say Linux where they said Windows. Windows code stays, and Windows-specific steps recorded in U2 and U4 are history, not open work. GitLab runner minutes cost money, so pipelines only start by hand; `scripts/linux.sh` checks and builds in local Docker, and where this plan asks for green CI, that script must pass instead. IDs are unchanged.
- **Product Contract preservation:** changed: R21, R22 added, Dependencies and Outstanding Questions resolved in place — confirmed with the owner during planning synthesis; all original R-IDs, flows, and acceptance examples keep their meaning.

---

## Product Contract

### Summary

Build a desktop sample organizer whose engine lives in a standalone Rust library and whose window is a Tauri app. It indexes chosen folders in the background, assigns categories and similarity vectors with an on-device pretrained audio model plus classic descriptors, and lets the producer drill folders, filter by category, find similar sounds, preview instantly, and drag results into Ableton. Version one is done only when its grouping matches the owner's judgment on a hand-checked slice of their real library.

### Problem Frame

The owner currently splits every song between two tools. Waves Cosmos groups samples intelligently by type and sound character, so it wins early in a song when the producer is hunting for a palette. Its indexing is rough and it cannot drill into arbitrary directories. Sononym drills directories well and finds close matches, so it wins later when the producer needs one more sound like the one already in the track. Its grouping is less intelligent. Resonic, the preferred editor, does not run on macOS. Bouncing between tools costs context every session, and neither tool is code the owner can extend.

Ableton Live 12 now ships similarity search in its own browser, so "find similar" alone is no longer a reason to open another tool. Grouping quality, deep directory browsing, speed at scale, and ownership of the code are.

### Key Decisions

- **Rust engine plus Tauri window, not JUCE or a native Rust UI.** Ownership with no licence revenue cap, fast UI iteration, and the engine stays reusable for the plugin. (session-settled: user-approved — chosen over JUCE and egui/iced: JUCE Personal carries a revenue limit and splash screen, native Rust widgets are less mature for custom list and map views.) Governs R1, R2, R15.
- **Pretrained on-device audio embeddings plus computed descriptors, not custom training or cloud analysis.** Grouping ships now, works offline, and custom training remains a later upgrade on top. (session-settled: user-approved — chosen over training a custom model first and over a cloud API: training delays anything useful by months, cloud fails the ownership and offline goals.) Governs R6, R7, R8.
- **Category filters plus similarity search, not a similarity map alone or taxonomy alone.** Reproduces Cosmos grouping and Sononym drilling in one browser. (session-settled: user-approved — chosen over a map-only or taxonomy-only browser: map-only is hard for targeted picks, taxonomy-only drops "more like this".) Governs R8, R13, R14.
- **Engine as a standalone library from day one, app as its first client.** The future Ableton plugin reads the same index without a rewrite. (session-settled: user-approved — chosen over building the app directly: extraction later is a rewrite.) Governs R1, R15.
- **Full browser replacement with a quality gate, not engine-first or palette-aware.** Something usable in real sessions soon, with the ML risk covered by an acceptance criterion instead of a separate phase. (session-settled: user-approved — chosen over an engine-first slice with a plain UI and over adding usage tracking now: engine-first delays daily use, palette tracking is carrying cost before basics work.) Governs SC1, SC2.
- **The tool never moves, renames, or rewrites source sample files.** Trust at scale requires the library on disk to be untouched. Governs R5.
- **Personal tool first.** No licensing, installers, code signing, or onboarding in version one. Governs the Scope Boundaries.

<!-- ce-section: work-relationships -->
### How This Work Fits Together

This plan owns the **sample library organizer**. The breakdown below is the current understanding of the surrounding product, not a committed roadmap. Later plans may revise, split, merge, or discard these areas and should cite this plan at `docs/plans/2026-09-13-2345-feat-sample-organizer-plan.md`.

- **Sample editor** (Resonic-style trim, fade, normalize, pitch, slice, export)
  - Can proceed independently of the organizer.
  - Shares the engine's audio decoding and playback.
  - Still to decide: whether it ships inside the organizer window or as its own surface.
- **Ableton bridge plugin** (VST3 and AU window onto the same library, with audition and drag into the session)
  - Depends on this plan's engine crate and index (R1, R15).
  - Enables the copilot.
  - Ableton Live 12.4 loads VST3 and AU only, not CLAP. The likely path is a CLAP-first Rust plugin wrapped to VST3 and AU with clap-wrapper, which also avoids the GPL VST3 bindings.
  - Still to decide: plugin UI approach and how the plugin process reaches the shared index (KTD5 sets the database up for this).
- **Ableton copilot** (context-aware sample suggestions inside a session)
  - Depends on the bridge plugin plus a data channel out of Ableton, likely Max for Live or control-surface scripting, since the plugin API exposes little session context.
  - Depends on usage tracking, the "palette" idea deferred from this plan.
  - Still to decide: whether the value is real. Highest uncertainty of all areas.
- **Palette tracking** (which samples the owner actually drags into projects, surfaced as recent palette and never-used)
  - Depends on this plan's drag flow (R18).
  - Enables the copilot.
  - Planned as the next slice after version one.
- **Free-text sound search** (type "punchy 808 with distortion" and get matches)
  - Depends on adding a CLAP-family text-audio model beside the tagger model chosen in KTD3.
  - Can proceed independently of the plugin.
- **Custom model training** (a classifier tuned on the owner's own labeled library)
  - Depends on the embeddings and the labels this plan produces (R6, R7, KTD4).
  - The category head in KTD4 is the first step; a larger fine-tune is a later decision.

### Actors

- A1. **The producer** (the owner). Chooses folders, browses, filters, previews, drags, corrects categories, and judges category quality.
- A2. **The engine.** Scans folders, analyzes audio, maintains the index, answers searches, plays previews. Runs in the background and never blocks A1.
- A3. **Ableton Live.** External drop target for samples. Not controlled by this plan.

### Requirements

**Platform and engine**

- R1. The engine (scan, analyze, index, search, playback) is a standalone library the desktop app calls, with no UI dependency.
- R2. The desktop app runs on macOS and Linux from the same codebase.
- R3. The app runs fully offline with no account or network dependency.
- R4. The producer chooses one or more root folders to index and can add or remove roots at any time. Nested or overlapping roots are rejected with a message.
- R5. The tool never moves, renames, deletes, or rewrites source sample files.

**Analysis and indexing**

- R6. Every indexed sample receives a similarity vector from an on-device pretrained audio model.
- R7. Every indexed sample receives computed descriptors: duration, BPM where detectable, musical key where detectable, loudness, and brightness.
- R8. Every indexed sample receives an automatic category from a fixed taxonomy covering at least kick, snare, clap, hi-hat, cymbal, percussion, bass, lead, pad, chord, vocal, FX, loop, and one-shot versus loop. The producer can correct a category, and corrections persist.
- R9. Indexing runs in the background, is incremental, and resumes after a restart without re-analyzing unchanged files.
- R10. Files added, removed, or changed inside a root folder are picked up without a manual rescan.
- R11. Browsing, filtering, and preview stay responsive while indexing runs.
- R21. The producer can trigger a manual rescan of a root as a safety net when automatic watching misses changes.
- R22. Every sample shows its analysis state (waiting, analyzed, failed, missing) and every root shows whether it is available or offline, so partial results are never silent. Waiting covers the internal Listed, Described, and Embedded states; analyzed is Categorized; failed and missing map directly.

**Browsing and search**

- R12. The producer can drill into any folder under a root, and the folder tree is a first-class navigation surface.
- R13. Category filters and descriptor filters (BPM range, key, duration, loudness) apply within the currently selected folder scope. Filters persist across folder and root changes within a session.
- R14. From any sample the producer can request similar sounds, ranked by similarity, within the current folder scope or across the whole library. Missing samples are excluded, and identical files collapse into one result.
- R15. The index is stored locally in a form the future plugin can read concurrently with the app.
- R16. Text search matches file names and paths.

**Preview and drag**

- R17. Selecting a sample starts playback within a perceptible instant, with a waveform view and a stop control.
- R18. The producer can drag one or more samples from the app into Ableton Live and have them land as a normal file drop.
- R19. The producer can drag a sample into any other application that accepts file drops.

**Scale**

- R20. A library of at least twenty thousand samples browses, filters, and searches without visible lag.

### Key Flows

- F1. First index
  - **Trigger:** A1 adds a root folder.
  - **Actors:** A1, A2
  - **Steps:** A2 lists files and shows them in the tree at once. A2 analyzes files in the background, filling in categories, descriptors, and vectors as it goes. Progress is visible. A1 can browse and preview while this runs.
  - **Outcome:** The full root is analyzed; the app shows it as complete. Files that failed analysis are listed as failed, not retried forever.
  - **Covered by:** R4, R6, R7, R8, R9, R11, R22

- F2. Early-stage palette hunt (the Cosmos moment)
  - **Trigger:** A1 starts a new song and wants a set of drums.
  - **Actors:** A1, A2, A3
  - **Steps:** A1 selects a root or folder, filters to kick, narrows by BPM or brightness, previews candidates, drags a pick into Ableton.
  - **Outcome:** Samples land in the Ableton session as file drops.
  - **Covered by:** R12, R13, R17, R18

- F3. Late-stage match (the Sononym moment)
  - **Trigger:** A1 has a snare in the track and wants a layer that matches.
  - **Actors:** A1, A2, A3
  - **Steps:** A1 drills to a folder or stays library-wide, selects the reference snare, asks for similar sounds, previews the ranked list, drags a pick into Ableton.
  - **Outcome:** A matching sample lands in the session.
  - **Covered by:** R12, R14, R17, R18

- F4. Library changes while running
  - **Trigger:** A1 unzips a new sample pack into a root folder.
  - **Actors:** A1, A2
  - **Steps:** A2 notices the new files, shows them in the tree, analyzes them in the background. If the watcher overflows, A2 reconciles the root by rescanning it.
  - **Outcome:** New samples are categorized and searchable without a manual rescan.
  - **Covered by:** R9, R10, R11, R21

### Acceptance Examples

- AE1. **Covers R9.** Given a root with ten thousand analyzed samples, when the app is closed and reopened, then no previously analyzed file is re-analyzed and browsing is available immediately.
- AE2. **Covers R10, R11.** Given indexing is running, when the producer previews and filters samples, then playback starts on demand and the list updates without freezing.
- AE3. **Covers R13.** Given the producer has drilled into a folder and set the kick filter, when they switch to a sibling folder, then the kick filter stays applied and results come only from the new folder.
- AE4. **Covers R14.** Given a selected snare and the scope set to the whole library, when the producer asks for similar sounds, then results come from every root and the closest match is first.
- AE5. **Covers R18.** Given Ableton Live is open, when the producer drags a sample from the app onto an audio track, then Ableton creates a clip from that file.
- AE6. **Covers R5.** Given any operation in the app, when the producer inspects the root folder on disk, then every original file is unchanged in name, location, and content.
- AE7. **Covers R17.** Given a sample is selected, when the producer presses play, then audio begins within a perceptible instant on both macOS and Linux.
- AE8. **Covers R10, R22.** Given a sample was deleted on disk while the app runs, when the producer filters or searches, then that sample is hidden from results and, if shown in the tree, is marked missing.
- AE9. **Covers R4, R22.** Given a root on an external drive that is not mounted at startup, when the app opens, then the root shows as offline, its samples stay in the index, and nothing is re-analyzed when the drive returns.
- AE10. **Covers R14, R22.** Given a reference sample that has no vector yet, when the producer asks for similar sounds, then the action is unavailable with an "analyze now" option that moves the sample to the front of the queue.

### Success Criteria

- SC1. **Grouping quality gate.** On a hand-labeled slice of at least three hundred samples drawn evenly across the taxonomy from the owner's real library, the automatic category matches the owner's label for at least 85 percent of samples, and the loop versus one-shot decision matches for at least 95 percent. Measured by the evaluation command in U7.
- SC2. The owner completes one full song using only this tool for sample browsing, with Cosmos and Sononym closed.
- SC3. The same feature set works on both macOS and Linux, verified on a real Linux machine, not only by compiling.

### Scope Boundaries

**Deferred for later**

- Sample editing (trim, fade, normalize, pitch, slice, export).
- The Ableton bridge plugin and any in-DAW browsing.
- The Ableton copilot and any session-aware suggestion.
- Palette tracking of which samples the owner uses.
- Free-text sound search with a text-audio model.
- Larger custom model training on the owner's labeled library.
- Manual tagging beyond category correction, favorites, and collections.
- A 2D similarity map view of the whole library.
- Installers, code signing, notarization, auto-update, licensing, and onboarding for other users.

**Outside this product's identity**

- Cloud storage, sync, or cloud-side analysis.
- A sample marketplace or bundled content.
- Managing or launching Ableton itself; Ableton stays an external drop target.

**Deferred to follow-up work**

- GPU execution providers (CoreML, DirectML) for faster first index. CPU throughput is enough at 20k samples.
- Approximate nearest-neighbor indexing. Brute-force search in SQLite is single-digit milliseconds at this scale (KTD5).
- Hardware-accelerated waveform rendering.

### Dependencies / Assumptions

- EfficientAT mn10_as (MIT) exports to ONNX with its mel frontend inside the graph and runs at roughly 50 ms per clip on one CPU core. Verified by two independent ports; U6 re-verifies parity locally.
- Zero-shot text prompts are not good enough for the drum taxonomy. Research found no evidence for sub-second one-shots, so categories come from a trained head (KTD4). SC1 is the check.
- Ableton Live accepts native OS file drops produced by the drag plugin on both platforms. Not confirmed by public evidence; U2 is the spike that settles it before UI work.
- Ableton Live 12 ships its own similarity search and sample swapping, so this tool competes on grouping, drilling, speed, and ownership.
- The owner develops primarily on macOS; SC3 needs a Linux desktop.
- Node.js is available through nvm on the owner's machine for the Tauri toolchain. Cargo 1.88 and glab are installed.
- A one-time Python 3 environment with torch, torchaudio, onnx, and the EfficientAT checkout is needed for the U6 model export and parity reference, with versions pinned in `crates/engine/models/EXPORT.md`.
- The smallest version that fills the gap is grouping plus deep drilling plus instant preview at scale; the owner stated flexible expectations beyond that.

### Sources / Research

- Ableton Sound Similarity Search FAQ: https://help.ableton.com/hc/en-us/articles/11386675465628-Sound-Similarity-Search-FAQ (analyzes first two seconds, skips samples over sixty seconds, about 80 files per second background indexing).
- EfficientAT models and ONNX export: https://github.com/fschmid56/EfficientAT and https://github.com/rjmendez/dama-hear/pull/30 (mn10_as, 24 MB ONNX, mel baked into graph, 48 ms per clip).
- EfficientAT in Rust with mel parity checks: https://lorenzschmidt.com/rust-inference/
- CLAP zero-shot pitfalls: https://arxiv.org/abs/2409.09213 and https://arxiv.org/abs/2607.03806 (prompt sensitivity, timbre needs non-linear probes).
- ONNX Runtime for Rust: https://github.com/pykeio/ort
- sqlite-vec from Rust: https://alexgarcia.xyz/sqlite-vec/rust.html and https://github.com/asg017/sqlite-vec/issues/186 (brute-force speed at scale).
- Native drag-out from Tauri: https://github.com/crabnebula-dev/drag-rs (tauri-plugin-drag 2.1.1, Windows modal drag issue #94, long path crash #76).
- Tauri progress channels: https://v2.tauri.app/develop/calling-frontend/
- File watching: https://docs.rs/notify (8.2.0) and https://docs.rs/notify-debouncer-full (0.7.0, NoCache for large trees).
- Audio decoding: https://github.com/pdeljanov/symphonia (0.6.1, AIFF behind the aiff feature).
- Pure-Rust BPM and key: https://github.com/HLLMR/stratum-dsp (1.0.0, MIT/Apache) and https://docs.rs/beat-track-rs
- Loudness: https://coaxion.net/blog/2020/09/porting-ebu-r128-audio-loudness-analysis-from-c-to-rust/ (ebur128 crate parity with libebur128).
- Sononym descriptors and loop/one-shot classes: https://www.sononym.net/docs/manual/descriptors/
- Plugin future: https://github.com/blepfx/clap-wrapper-rs and https://codeberg.org/BillyDM/nih-plug (nice-plug fork); Ableton 12.4 lacks CLAP.
- SQLite WAL across processes: https://www.sqlite.org/wal.html
- Existing Tauri sample manager for schema ideas: https://github.com/vincehi/pulp
- JUCE 8 licence tiers: https://juce.com/legal/juce-8-licence/

---

## Planning Contract

### Key Technical Decisions

- KTD1. **Cargo workspace with `crates/engine` as a pure library and `apps/desktop` as the Tauri 2 client.** The engine exposes a synchronous API plus a progress channel; the app owns no analysis or database code. (session-settled: user-approved — inherits the engine-as-library Key Decision; chosen over a single Tauri crate: the plugin needs the engine without Tauri.) Governs R1, R15.
- KTD2. **Frontend is React 19 with TypeScript, Vite, and TanStack Virtual.** Largest ecosystem and best virtualized-list support for a solo owner. (session-settled: user-approved — chosen over Svelte and Solid: equal capability, more examples and libraries.) Governs R2, R20.
- KTD3. **Embedding model is EfficientAT mn10_as via the `ort` crate, mel frontend baked into the ONNX graph, first two seconds of audio at 32 kHz.** MIT licence, 24 MB, about 50 ms per clip on CPU, 960-dimensional penultimate features. Chosen over LAION CLAP (heavier, fixed 10 s input, zero-shot unproven on drums) and distilled CLAP (AGPL). Governs R6.
- KTD4. **Categories come from a small softmax head trained inside the engine on mn10_as features plus descriptors.** Seed labels come from folder and filename hints matched against a keyword table, the owner corrects labels in the app, and the head retrains on demand. (session-settled: user-approved — chosen over zero-shot CLAP prompts: no evidence they work on sub-second hits.) Governs R8, SC1.
- KTD5. **One SQLite database in the platform app-data directory, WAL mode, `rusqlite` bundled, vectors in a `sqlite-vec` table, brute-force KNN.** Concurrent readers are free under WAL, writes stay in the app, and 20k vectors search in single-digit milliseconds. Chosen over a sidecar per folder and over an ANN library. Governs R9, R14, R15, R20.
- KTD6. **Sample identity is a content hash (file size plus BLAKE3 of the first 4 MB and last 64 KB), stored as a unique column beside an integer primary key, with paths as mutable attributes.** Moves and renames are metadata updates, duplicates share one analysis row. Governs R9, R10, R14.
- KTD7. **Watching uses `notify` with `notify-debouncer-full` and `NoCache`, treating events as hints and a startup reconcile scan (path, size, mtime) as truth.** Buffer overflow on Windows triggers a root rescan. Governs R10, R21.
- KTD8. **Native drag-out uses `tauri-plugin-drag` (on Linux, our own GTK drag, because the library drops the files there) started from the pointer-down handler on the main thread, with a Windows watchdog that cancels a stuck modal drag.** Chosen over HTML5 dataTransfer, which DAWs do not accept. Governs R18, R19.
- KTD9. **All engine dependencies must be MIT, Apache-2.0, MPL-2.0, BSD, ISC, or CC0-1.0, enforced by `cargo-deny` in CI.** CC0-1.0 is admitted because the `notify` watcher crate requires it. Keeps the future plugin distributable. Rules out aubio, bliss-audio, libkeyfinder, and Essentia. Governs R1.
- KTD10. **Descriptors are pure Rust: `symphonia` decode, `rubato` resample, `ebur128` loudness, spectral centroid over `rustfft` for brightness, `stratum-dsp` for BPM and key on loops only, and an onset-envelope heuristic for loop versus one-shot.** Governs R7, R8.
- KTD11. **Preview playback uses `rodio` with one persistent output stream opened at app start, one-shots decoded fully into memory on a worker, and long files streamed.** A dedicated audio thread owns the output stream because the stream type cannot be sent across threads; the engine's player is a thread-safe handle that sends play, stop, and set-source commands over a channel. Chosen over raw cpal for simplicity; swap to cpal only if AE7 fails. Governs R17.
- KTD12. **Analysis runs on a fixed worker pool of cores minus one, in three stages per sample (descriptors, embedding, category), each stage committed transactionally so a crash resumes from the last stage.** Workers run the descriptors and category stages; one dedicated embedding thread owns the model session, drains Described samples in batches of up to 16, and commits each vector individually. The session's intra-op threads are set so the workers are not oversubscribed. Playback decoding has its own thread. Governs R9, R11.
- KTD13. **Paths are stored as root id plus a UTF-8 relative path with forward slashes, NFC-normalized, compared case-insensitively.** Amended 2026-12-22 for Linux: the comparison key is always NFC, but off macOS the stored path keeps the Unicode form it has on disk, because Linux cannot open the file otherwise. Known limit there: two files in one folder whose names differ only in case count as one. Governs R2, R12, R16.

### High-Level Technical Design

Component topology:

```mermaid
flowchart TB
  UI[React UI\nTanStack Virtual list, tree, filters, waveform]
  Cmd[Tauri commands + progress Channel]
  Eng[engine crate API\nLibrary, Search, Player]
  Scan[Scanner + Watcher]
  Pipe[Analysis pipeline\nworker pool]
  Desc[Descriptors\nsymphonia, ebur128, stratum-dsp]
  Emb[Embedding\nort + mn10_as ONNX]
  Head[Category head\nsoftmax on features]
  DB[(SQLite WAL\nsamples, paths, roots, vec0)]
  Play[Player\nrodio persistent stream]
  Drag[tauri-plugin-drag]
  Ableton[Ableton Live]
  UI --> Cmd --> Eng
  Eng --> Scan --> DB
  Scan --> Pipe
  Pipe --> Desc --> DB
  Pipe --> Emb --> DB
  Pipe --> Head --> DB
  Eng --> Play
  UI --> Drag --> Ableton
  Eng --> DB
```

Per-sample analysis state machine (KTD12, R22):

```mermaid
stateDiagram-v2
  [*] --> Listed: scanner sees file
  Listed --> Described: descriptors stage commits
  Described --> Embedded: embedding stage commits
  Embedded --> Categorized: head assigns category
  Listed --> Failed: decode error
  Described --> Failed: analysis error
  Categorized --> Missing: content changed (a new hash row enters Listed)
  Listed --> Missing: path gone
  Described --> Missing: path gone
  Embedded --> Missing: path gone
  Failed --> Missing: path gone
  Categorized --> Missing: path gone
  Missing --> Categorized: path reappears with same hash
  Failed --> Listed: size or mtime changed
```

Per-root state: `available`, `offline` (root path unreachable at startup or unmount), `removed` (owner removed it, rows dropped). Offline keeps rows and hides them from search.

First index sequence (F1):

```mermaid
sequenceDiagram
  participant P as Producer
  participant A as App
  participant E as Engine
  participant W as Worker pool
  P->>A: add root
  A->>E: add_root(path)
  E->>E: walk tree, insert Listed rows
  E-->>A: tree ready (Channel)
  A-->>P: tree visible, badges show waiting
  E->>W: enqueue Listed samples
  loop per sample
    W->>W: descriptors, commit
    W->>W: embedding, commit
    W->>W: category, commit
    W-->>A: progress (Channel, batched)
  end
  A-->>P: root complete, failed count shown
```

### Output Structure

```
Cargo.toml                      workspace
deny.toml                       licence allowlist (KTD9)
crates/engine/
  Cargo.toml
  src/lib.rs                    public API: Library, Search, Player, Progress
  src/db/                       schema, migrations, queries, vec0 access
  src/scan/                     walker, watcher, reconcile
  src/analyze/                  pipeline, descriptors, embedding, category, taxonomy
  src/player/                   rodio playback, waveform peaks
  src/path.rs                   KTD13 normalization
  models/mn10_as.onnx           embedding model (git LFS)
  tests/fixtures/               small audio fixture library
  tests/                        integration tests
apps/desktop/
  src-tauri/                    Tauri 2 shell, commands, drag plugin
  src/                          React UI
  package.json
docs/plans/                     this plan
.gitlab-ci.yml                  test, clippy, deny, build
```

### Assumptions

- SC3 can be checked with the `.deb` or `.AppImage` from `scripts/linux.sh build`, so the Linux machine needs no toolchain.
- Sample packs name files informatively enough that folder and filename hints produce a usable seed label for most drum one-shots; where they do not, the owner's corrections fill the gap before SC1 is measured.

### Risks & Dependencies

| Risk | Likelihood | Mitigation | Owner unit |
|---|---|---|---|
| Ableton rejects the native drop or the Windows modal drag wedges the app | Medium | U2 spike before UI work; Windows watchdog per KTD8; stop condition if a platform fails | U2, U11 |
| Category accuracy misses SC1 because seed labels are noisy | Medium | Owner corrections outrank seeds; retrain on demand; descriptors added as head features; if still short, add per-class keyword tuning before considering a larger model | U7, U12 |
| ONNX export of mn10_as with the mel frontend drifts from PyTorch | Low | Parity test against a Python reference is the first U6 test; `EXPORT.md` pins opset and checksum | U6 |
| Watcher drops events on large trees or external drives | High | Events are hints only; startup reconcile and overflow-triggered rescan are truth; manual rescan (R21) | U4 |
| First index of 20k files feels slow | Medium | Tree appears before analysis; three-stage commits show progress; batching in U6; GPU providers deferred | U8 |
| BPM and key from `stratum-dsp` are weak on short loops | Medium | Confidence stored and shown; BPM only on loops; half-time flagged not failed; swap to `beat-track-rs` cross-check if fixture accuracy is poor | U5 |
| SQLite WAL misbehaves if the database lands on a synced or network folder | Low | Database fixed to the platform app-data directory, never inside a root (KTD5) | U3 |
| A GPL crate slips into the tree and blocks the future plugin | Low | `cargo deny` in CI from U1 (KTD9) | U1 |
| Preview latency through `rodio` is not "instant" on Windows | Low | Persistent stream and in-memory one-shots; AE7 manual check; fallback to raw cpal named in KTD11 | U10 |
| Node toolchain not loaded in the automation shell | High for agents | Verification Contract notes the nvm step; CI image bundles Node | U1 |

Material dependencies: EfficientAT weights (MIT, downloaded once and committed through LFS), ONNX Runtime binaries pulled by `ort`, `tauri-plugin-drag` from CrabNebula, and a Linux machine for SC3.

### Sequencing

U1 first. U2 runs immediately after U1 and before any UI investment. U3 through U10 are engine units in dependency order and can be tested without the app. U11 is the app and depends on all engine units. U12 closes with Linux parity and the quality gate.

---

## Implementation Units

### Unit Index

| U-ID | Title | Key files | Depends on |
|---|---|---|---|
| U1 | Workspace scaffold and CI | `Cargo.toml`, `deny.toml`, `.gitlab-ci.yml`, `apps/desktop/package.json` | — |
| U2 | Drag-out spike into Ableton | `apps/desktop/src-tauri/src/drag.rs`, `docs/plans/spikes/drag-out.md` | U1 |
| U3 | Library store and identity | `crates/engine/src/db/`, `crates/engine/src/path.rs` | U1 |
| U4 | Scanner, watcher, reconcile | `crates/engine/src/scan/` | U3 |
| U5 | Decode and descriptors | `crates/engine/src/analyze/descriptors.rs` | U3 |
| U6 | Embedding via ONNX | `crates/engine/src/analyze/embedding.rs`, `crates/engine/models/mn10_as.onnx` | U5 |
| U7 | Taxonomy, category head, evaluation | `crates/engine/src/analyze/category.rs`, `crates/engine/src/analyze/taxonomy.rs` | U6 |
| U8 | Analysis pipeline | `crates/engine/src/analyze/pipeline.rs` | U4, U5, U6, U7 |
| U9 | Search API | `crates/engine/src/search.rs` | U3, U7 |
| U10 | Preview player and waveform | `crates/engine/src/player/` | U5 |
| U11 | Desktop app | `apps/desktop/src-tauri/src/`, `apps/desktop/src/` | U2, U8, U9, U10 |
| U12 | Linux parity and quality gate | `apps/desktop/src-tauri/tauri.conf.json`, `docs/plans/spikes/quality-gate.md` | U11 |

### U1. Workspace scaffold and CI

- **Goal:** A building, testing, licence-checked workspace with an empty engine crate and a Tauri 2 app shell.
- **Requirements:** R1, R2, R3, KTD1, KTD2, KTD9
- **Dependencies:** none
- **Files:**
  - `Cargo.toml` (workspace members `crates/engine`, `apps/desktop/src-tauri`)
  - `deny.toml` (licence allowlist per KTD9)
  - `crates/engine/Cargo.toml`
  - `crates/engine/src/lib.rs`
  - `apps/desktop/package.json`
  - `apps/desktop/src-tauri/Cargo.toml`
  - `apps/desktop/src-tauri/tauri.conf.json`
  - `apps/desktop/src/main.tsx`
  - `.gitlab-ci.yml`
  - `.gitattributes` (git LFS for `crates/engine/models/*.onnx`)
  - `README.md`
- **Approach:**
  1. Create the workspace with `cargo tauri init`-style layout, React plus TypeScript plus Vite template, pnpm as the package manager.
  2. Add `cargo-deny` configuration allowing MIT, Apache-2.0, MPL-2.0, BSD-2/3, ISC, Unicode, Zlib, and CC0-1.0 (required by `notify`); deny GPL and AGPL.
  3. Extend the existing `.gitlab-ci.yml` (keep the SAST include) with jobs: `cargo test --workspace`, `cargo clippy --workspace -- -D warnings`, `cargo deny check licenses`, `pnpm --dir apps/desktop build`. Use a Rust image with Node, pnpm, and git-lfs available, and install the Tauri 2 Linux prerequisites before the workspace jobs: `libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev`.
  4. Enable git LFS for ONNX model files.
  4b. Add a Windows job on a GitLab shared Windows runner that pulls LFS and runs `cargo test -p engine`; macOS verification is the owner's local run, not CI.
  5. Replace the GitLab template README with a short project description and dev setup (nvm, pnpm, cargo tauri dev).
- **Execution note:** This is scaffolding; prefer a runtime smoke check (the empty app opens on macOS) over unit coverage.
- **Patterns to follow:** Tauri 2 official React template layout.
- **Test scenarios:**
  - Test expectation: none -- scaffolding only. CI must pass all four jobs on the first merge request.
- **Verification:** `cargo test --workspace` and `cargo deny check licenses` pass locally and in CI; `pnpm --dir apps/desktop tauri dev` opens a window on macOS.

### U2. Drag-out spike into Ableton

- **Goal:** Proof that a file dragged from the Tauri window lands in Ableton Live as a clip on macOS and Windows, with findings recorded.
- **Requirements:** R18, R19, AE5, KTD8
- **Dependencies:** U1
- **Files:**
  - `apps/desktop/src-tauri/src/drag.rs`
  - `apps/desktop/src-tauri/Cargo.toml` (add `tauri-plugin-drag` 2.x)
  - `apps/desktop/src/DragSpike.tsx` (temporary)
  - `docs/plans/spikes/drag-out.md`
- **Approach:**
  1. Register `tauri-plugin-drag` and expose one command that starts a native drag with a hard-coded WAV path and a generated icon.
  2. Call it from `onPointerDown` on a single element, never from a later async step (macOS requires an active mouse session).
  3. On Windows, add a watchdog that posts an Escape to the capture window if a drag has been active for more than a few seconds without a drop event.
  4. Test drops onto: Ableton arrangement, an audio track in session view, Simpler, and Finder or Explorer. Also test a multi-file payload and a path over 260 characters on Windows.
  5. Record results, failures, and the chosen mitigation in the spike note. Remove the spike component after U11 adopts the mechanism.
- **Execution note:** Throwaway proof. Stop the plan and report if any platform cannot deliver a drop into Ableton.
- **Patterns to follow:** drag-rs README examples.
- **Test scenarios:**
  - Manual: single WAV dropped onto an Ableton audio track creates a clip on macOS.
  - Manual: same on Windows.
  - Manual: two files dropped at once create two clips, or the note records single-file as a version-one limit.
  - Manual: a drag released outside any drop target leaves the app responsive on Windows.
  - Manual: a path longer than 260 characters on Windows does not crash the app, or the note records a mitigation.
- **Verification:** The spike note lists a pass for AE5 on both platforms and names any limits carried into U11.

### U3. Library store and identity

- **Goal:** The engine opens a WAL-mode SQLite database in the app-data directory with the schema for roots, samples, paths, analysis state, descriptors, categories, corrections, and vectors.
- **Requirements:** R4, R5, R9, R15, R22, KTD5, KTD6, KTD13
- **Dependencies:** U1
- **Files:**
  - `crates/engine/src/db/mod.rs`
  - `crates/engine/src/db/schema.sql`
  - `crates/engine/src/db/migrations.rs`
  - `crates/engine/src/db/queries.rs`
  - `crates/engine/src/path.rs`
  - `crates/engine/src/hash.rs`
  - `crates/engine/tests/db.rs`
- **Approach:**
  1. Tables: `roots` (id, path, state), `samples` (id integer primary key, content_hash unique, size, duration, analysis_state, failure_reason, descriptors columns, category, category_confidence, corrected_category), `paths` (sample_id, root_id, rel_path, mtime, present), `vec_samples` as a `vec0` virtual table keyed by the integer sample id (its rowid) with a 960-float column, so similarity queries can pre-filter with `rowid IN (...)`.
  2. Open with `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout` set, and register `sqlite-vec` through the auto-extension hook before the first connection.
  3. Content hash per KTD6 in `hash.rs`; path normalization per KTD13 in `path.rs`.
  4. Reject nested or overlapping roots at `add_root` (R4). `remove_root` deletes its paths and any samples with no remaining path.
  5. Expose typed query functions; no SQL outside `db/`.
- **Execution note:** Implement test-first around the identity rules, since every later unit depends on them.
- **Patterns to follow:** rusqlite bundled feature with `sqlite-vec` per the sqlite-vec Rust guide.
- **Test scenarios:**
  - Two files with identical content in different folders produce one `samples` row and two `paths` rows.
  - Renaming a file (same hash, new path) updates the path row and leaves analysis state untouched.
  - A file whose content changes gets a new sample row in `Listed`; the old row loses its path and becomes `Missing`, purged by the same orphan rule `remove_root` uses.
  - Adding `/Samples/Drums` when `/Samples` is a root is rejected with a message.
  - Removing a root deletes its paths and orphaned samples but not samples still referenced by another root.
  - Windows-style path `C:\Packs\Kick 01.WAV` and macOS `/Packs/kick 01.wav` normalize to comparable forms; NFD and NFC Unicode names compare equal.
  - Opening the database from a second connection while the first holds a write transaction succeeds for reads.
- **Verification:** `cargo test -p engine db` passes; a manual check confirms the database file lives under the platform app-data directory, not inside any root.

### U4. Scanner, watcher, reconcile

- **Goal:** Roots are walked, watched, and reconciled so the index reflects disk within seconds and never silently drifts.
- **Requirements:** R4, R10, R21, R22, KTD7
- **Dependencies:** U3
- **Files:**
  - `crates/engine/src/scan/walker.rs`
  - `crates/engine/src/scan/watcher.rs`
  - `crates/engine/src/scan/reconcile.rs`
  - `crates/engine/src/scan/mod.rs`
  - `crates/engine/tests/scan.rs`
- **Approach:**
  1. Walker: recursive walk with an extension allowlist (wav, aif, aiff, flac, mp3, ogg, m4a, caf), skipping hidden entries, `.asd` sidecars, `Ableton Project Info` folders, and symlinks. Inserts `Listed` rows and marks previously present paths as missing when absent.
  2. Watcher: `notify` recommended backend with `notify-debouncer-full` and `NoCache`, 500 ms debounce. Create and modify become reconcile-one-path; remove becomes mark-missing. An overflow or error event schedules a full reconcile of that root.
  3. Reconcile: compare (rel_path, size, mtime) against the store; rehash only changed or new files. Runs at startup for every available root and on manual rescan (R21).
  4. Root availability: at startup a root whose path is unreachable becomes `offline`; a later successful reconcile returns it to `available` without re-analysis when hashes match (AE9).
- **Patterns to follow:** notify-debouncer-full documentation for `NoCache` setup.
- **Test scenarios:**
  - Walking a fixture tree of mixed extensions lists only allowlisted audio files.
  - Hidden files, `.asd` files, and symlinked folders are skipped.
  - Copying a new file into a watched root produces a `Listed` row within two seconds.
  - Deleting a file marks its path missing and the sample missing when no other path remains.
  - Moving a file within a root results in one path row updated and no re-analysis.
  - Simulated overflow event triggers a full root reconcile that finds a file added during the gap.
  - Startup with a root path that does not exist marks the root offline and keeps its rows.
  - Manual rescan after changing a file's content re-hashes only that file.
- **Verification:** `cargo test -p engine scan` passes on Linux and Windows CI and on the owner's macOS machine.

### U5. Decode and descriptors

- **Goal:** Any supported audio file decodes to mono float PCM and yields duration, loudness, brightness, loop versus one-shot, and BPM and key for loops.
- **Requirements:** R7, R8, KTD10
- **Dependencies:** U3
- **Files:**
  - `crates/engine/src/analyze/decode.rs`
  - `crates/engine/src/analyze/descriptors.rs`
  - `crates/engine/src/analyze/loopness.rs`
  - `crates/engine/tests/descriptors.rs`
  - `crates/engine/tests/fixtures/` (short synthetic and Creative Commons samples)
- **Approach:**
  1. Decode with `symphonia` with the `aiff`, `mp3`, `flac`, `wav`, `pcm`, `alac`, `isomp4`, `aac`, `ogg`, `vorbis`, `caf` features. Downmix to mono. Stream in chunks so long files never load fully.
  2. Analysis windows: first 60 seconds for descriptors, matching Ableton's cap; files over 60 seconds still get duration and loudness from the full stream.
  3. Loudness: integrated LUFS and true peak with `ebur128`. Brightness: mean spectral centroid over 2048-sample frames via `rustfft`, mapped to a 0–100 scale.
  4. Loop versus one-shot heuristic: onset count in the analysis window, decay-to-silence test, and onset-envelope autocorrelation for a bar-length lag consistent with the BPM estimate. Emit a confidence.
  5. BPM and key with `stratum-dsp` only when classified as loop; store confidence values. Validate on the fixture loops and record accuracy in the test output.
- **Execution note:** Test-first against fixture files with known values; keep expected values in a table next to the fixtures.
- **Patterns to follow:** ebur128 crate usage example; stratum-dsp README.
- **Test scenarios:**
  - A 1-second kick fixture is classified one-shot with confidence above 0.8 and gets no BPM.
  - A 2-bar 120 BPM drum loop fixture is classified loop and BPM lands within 2 BPM, allowing the half-time or double-time value to be flagged rather than failed.
  - A C-major pad loop fixture returns key C major or its relative minor.
  - A -14 LUFS test tone measures within 0.5 LU.
  - A white-noise fixture has brightness above a sine fixture at 200 Hz.
  - A truncated WAV returns a decode error, not a panic.
  - A 10-minute file yields duration and loudness without exceeding a bounded memory ceiling.
  - AIFF, FLAC, and MP3 fixtures all decode to the same duration within 10 ms as their WAV source.
- **Verification:** `cargo test -p engine descriptors` passes; the loop fixture accuracy table is printed and reviewed.

### U6. Embedding via ONNX

- **Goal:** Each sample gets a 960-dimensional feature vector from EfficientAT mn10_as through ONNX Runtime, numerically matching the reference PyTorch output.
- **Requirements:** R6, KTD3
- **Dependencies:** U5
- **Files:**
  - `crates/engine/models/mn10_as.onnx` (git LFS)
  - `crates/engine/models/EXPORT.md` (how the model was exported, opset, checksum)
  - `crates/engine/src/analyze/embedding.rs`
  - `crates/engine/tests/embedding.rs`
  - `crates/engine/tests/fixtures/embedding_reference.npy`
- **Approach:**
  1. Export mn10_as from the EfficientAT repo with the mel frontend inside the graph, input shape (batch, samples at 32 kHz), output the penultimate 960-dimensional features and the 527 AudioSet logits. Document the exact commands and Python package versions in `EXPORT.md`. The Rust parity test reads the reference with the `npyz` crate (MIT).
  2. Resample decoded audio to 32 kHz with `rubato`; take the first two seconds, zero-pad shorter clips.
  3. Load the session once with `ort` (features `download-binaries` for dev, `load-dynamic` optional), run batches of 16, L2-normalize the feature vector, and write it to `vec_samples`.
  4. Store the top three AudioSet labels as a debug aid for the category head.
- **Execution note:** Parity first: the reference `.npy` produced in Python for two fixture clips must match to 1e-4 before any other work.
- **Patterns to follow:** the Rust EfficientAT port linked in Sources.
- **Test scenarios:**
  - Fixture clip embeddings match the Python reference within 1e-4 cosine distance.
  - A clip shorter than two seconds pads and returns a finite vector.
  - A batch of 16 clips returns 16 vectors in input order.
  - Throughput on the dev machine is at least 10 clips per second single-threaded, printed in test output.
  - A missing model file returns an error naming the expected path.
- **Verification:** `cargo test -p engine embedding` passes on Linux and Windows CI and on the owner's macOS machine.

### U7. Taxonomy, category head, evaluation

- **Goal:** Every embedded sample receives a category with confidence from a trainable head, corrections persist, and one command reports SC1 numbers.
- **Requirements:** R8, SC1, KTD4
- **Dependencies:** U6
- **Files:**
  - `crates/engine/src/analyze/taxonomy.rs`
  - `crates/engine/src/analyze/seed_labels.rs`
  - `crates/engine/src/analyze/category.rs`
  - `crates/engine/src/analyze/train.rs`
  - `crates/engine/src/bin/evaluate.rs`
  - `crates/engine/tests/category.rs`
- **Approach:**
  1. Taxonomy: the R8 list as an enum with display names and a keyword table (for example "kick", "bd", "808" map to kick; "hh", "hat", "hihat" map to hi-hat), applied to the filename first and then to parent folder names.
  2. Seed labels: keyword hit with a confidence tier, else unknown. Seeds feed initial training only and are never shown as the final category.
  3. Head: multinomial logistic regression over the 960 features plus normalized descriptors (duration, brightness, loudness, loop flag), trained with SGD in pure Rust. Weights are stored in the database with a version.
  4. Training set: owner corrections outrank seed labels; retrain runs on demand and when corrections exceed a threshold. Predictions below a confidence floor are shown as "uncertain".
  5. `evaluate` binary: reads a labels CSV (path, category, loop flag), reports per-category precision and recall, overall accuracy, and loop accuracy against SC1 thresholds.
- **Execution note:** Implement the head test-first with a synthetic separable dataset before touching real embeddings.
- **Patterns to follow:** none in repo; keep the trainer under 300 lines.
- **Test scenarios:**
  - "Kick_808_Hard.wav" seeds kick; "Drums/HiHats/closed_01.wav" seeds hi-hat from the folder.
  - A filename with no keyword seeds unknown.
  - Training on a synthetic 5-class separable set reaches 99 percent training accuracy in under a second.
  - A correction on a sample changes the stored category immediately and is used by the next retrain.
  - Predictions below the confidence floor are marked uncertain rather than assigned.
  - The evaluate binary on a 20-row labeled CSV prints per-category numbers and a pass or fail line against SC1.
- **Verification:** `cargo test -p engine category` passes; `cargo run -p engine --bin evaluate -- --labels <csv>` produces a report.

### U8. Analysis pipeline

- **Goal:** Samples move from listed to categorized in the background on a bounded worker pool, resumable after a crash, with batched progress and an "analyze now" priority path.
- **Requirements:** R9, R11, R22, AE1, AE2, AE10, KTD12
- **Dependencies:** U4, U5, U6, U7
- **Files:**
  - `crates/engine/src/analyze/pipeline.rs`
  - `crates/engine/src/analyze/queue.rs`
  - `crates/engine/src/progress.rs`
  - `crates/engine/tests/pipeline.rs`
- **Approach:**
  1. Queue backed by the database: any sample not in `Categorized`, `Failed`, or `Missing` is work. A priority flag lets the app push one sample to the front (AE10).
  2. Worker pool of cores minus one threads using `rayon` or a manual pool. Workers run the descriptors stage and, once a vector exists, the category stage, committing after each and marking `Failed` with a reason on error. Failures are retried only when size or mtime changes.
  3. One dedicated embedding thread owns the `ort` session with intra-op threads set to 1, drains `Described` samples in batches of up to 16, and commits each sample's vector individually so per-stage resume holds (KTD12).
  4. Progress: counts per root (waiting, done, failed) emitted at most every 250 ms through a channel the app forwards to the UI.
  5. Startup: re-queue everything not terminal; nothing is re-analyzed if its stage already committed (AE1).
  6. Cancellation token stops workers between stages on app exit.
- **Patterns to follow:** stage functions from U5, U6, U7 unchanged; the pipeline only orchestrates.
- **Test scenarios:**
  - 200 fixture-derived files on a 2-worker pool all reach `Categorized` and progress reports monotonic counts.
  - Killing the pipeline after the descriptors stage and restarting continues from the embedding stage without recomputing descriptors.
  - A corrupt file lands in `Failed` with a reason and does not block others.
  - A file marked `Failed` is not retried until its mtime changes.
  - Priority request moves a sample to the next available worker ahead of the queue.
  - Cancellation stops within one stage duration and leaves the database consistent.
  - Progress events arrive no more often than every 250 ms under load.
- **Verification:** `cargo test -p engine pipeline` passes; a manual run on 5,000 real files completes with a failed count shown and the app responsive.

### U9. Search API

- **Goal:** The engine answers folder-scoped listing, filtering, text search, and similarity queries fast enough for a 20k library.
- **Requirements:** R12, R13, R14, R16, R20, AE3, AE4, AE8, KTD5
- **Dependencies:** U3, U7
- **Files:**
  - `crates/engine/src/search.rs`
  - `crates/engine/src/db/queries.rs`
  - `crates/engine/tests/search.rs`
- **Approach:**
  1. Scope is a root id plus optional folder prefix; every query takes a scope and a filter set (categories, loop flag, BPM range, key set, duration range, loudness range, analysis states, text).
  2. Listing returns paged rows (offset and limit) with sort options; missing samples are excluded unless the filter asks for them.
  3. Text search is a case-insensitive LIKE over the normalized relative path with tokens ANDed; FTS5 is deferred.
  4. Similarity: KNN over `vec_samples` for the reference vector, pre-filtered with `rowid IN (select sample_id from paths where root_id = ? and rel_path like ? and present)` before the k cut, excluding the reference id in the same subquery, collapsing duplicates by hash, returning distance. Pre-filtering matters because the vector extension applies k before any join. Reports how many in-scope samples lack vectors.
  5. Folder tree query returns child folders with sample counts and analysis-state counts (R22).
- **Patterns to follow:** sqlite-vec KNN with a metadata join.
- **Test scenarios:**
  - Listing a subfolder returns only its descendants.
  - Kick filter applied in one folder then the sibling folder returns only sibling kicks (AE3).
  - Similarity library-wide on a fixture returns its near-duplicate first and excludes the reference (AE4).
  - Similarity in a folder scope returns no results from other folders.
  - A missing sample never appears in listing or similarity (AE8).
  - Two identical files return one similarity result.
  - Text query "kick hard" matches "Drums/Kick_Hard_01.wav" and not "Kick_Soft.wav".
  - On a generated 20k-row database, listing, filtering, and similarity each return under 50 ms in a release-mode benchmark.
- **Verification:** `cargo test -p engine search` passes and the benchmark output is under threshold.

### U10. Preview player and waveform

- **Goal:** One-shot previews start within tens of milliseconds through a persistent output stream, long files stream, and a peaks array is available for the waveform view.
- **Requirements:** R17, AE7, KTD11
- **Dependencies:** U5
- **Files:**
  - `crates/engine/src/player/mod.rs`
  - `crates/engine/src/player/peaks.rs`
  - `crates/engine/src/player/output.rs` (`AudioOutput` trait, rodio and null implementations)
  - `crates/engine/tests/player.rs`
- **Approach:**
  1. Spawn a dedicated audio thread at engine start that creates and owns the `rodio` output stream. The `Player` handle holds a command channel (play, stop, set-source) and a state reply channel, so it is safe to store in Tauri managed state. Preview is a single voice; a new play stops the previous one.
  2. Files under 30 seconds are decoded fully on a worker and handed to the sink as an in-memory source; longer files use a streaming decoder.
  3. `peaks` returns min and max per bucket for a requested width, computed from the decoded buffer and cached in memory by sample id.
  4. Playback decoding runs on its own thread, independent of the analysis pool (KTD12).
  5. The output backend sits behind a small `AudioOutput` trait with a null implementation used in tests, since CI runners have no audio device; real-device playback is covered only by the manual AE7 pass.
- **Patterns to follow:** rodio persistent `OutputStream` plus `Sink`.
- **Test scenarios:**
  - Play then play again within 50 ms leaves exactly one voice audible against the null output (verified by a state reply from the audio thread, not audio capture).
  - Peaks for a 1-second fixture at width 200 return 200 pairs within the sample range.
  - Playing a file that has gone missing returns an error, not a panic.
  - Manual: AE7 on macOS and Windows with a stopwatch judgment of "instant".
- **Verification:** `cargo test -p engine player` passes; manual AE7 pass recorded on both platforms.

### U11. Desktop app

- **Goal:** The Tauri app exposes the engine through commands and a React UI covering tree, list, filters, similarity, preview, waveform, state badges, corrections, and native drag-out.
- **Requirements:** R2, R11, R12, R13, R14, R16, R17, R18, R19, R21, R22, F1, F2, F3, F4, AE2, AE3, AE5, KTD2, KTD8
- **Dependencies:** U2, U8, U9, U10
- **Files:**
  - `apps/desktop/src-tauri/src/main.rs`
  - `apps/desktop/src-tauri/src/commands.rs`
  - `apps/desktop/src-tauri/src/state.rs`
  - `apps/desktop/src-tauri/src/drag.rs`
  - `apps/desktop/src/App.tsx`
  - `apps/desktop/src/components/FolderTree.tsx` (owns root management: add-root button in the header opening a native folder picker, per-root remove and rescan actions)
  - `apps/desktop/src/components/SampleList.tsx`
  - `apps/desktop/src/components/FilterBar.tsx`
  - `apps/desktop/src/components/Waveform.tsx`
  - `apps/desktop/src/components/SimilarPanel.tsx`
  - `apps/desktop/src/components/ProgressBar.tsx`
  - `apps/desktop/src/lib/api.ts`
  - `apps/desktop/src/lib/api.test.ts`
  - `apps/desktop/src/components/SampleList.test.tsx`
- **Approach:**
  1. Commands map one-to-one onto engine API calls: add and remove root, rescan root, list folder, query samples, similar, play, stop, peaks, correct category, retrain, analyze now. Progress uses a Tauri `Channel` passed into a long-running command.
  2. State: engine handle in `tauri::State`; the app never touches SQLite directly.
  3. UI layout: left folder tree with state counts and a header control for adding roots plus per-root remove and rescan actions, top filter bar with a text search box (R16) that ANDs with the active category and descriptor filters, center virtualized list with category, BPM, key, duration, loudness, brightness, state badge, and a category dropdown for corrections; an uncertain prediction renders as a distinct "uncertain" badge in the category column, different from an unanalyzed sample, with the dropdown still available; a "Retrain now" control sits beside the category column header; bottom waveform with play and stop; right similar panel with scope toggle. Filters live in app state and persist across folder and root changes (R13).
  4. Drag-out per KTD8 from the list row's pointer-down, with multi-select producing a multi-file payload if U2 proved it.
  5. Empty and partial states: "N of M analyzed in this scope", offline root banner, failed count with reasons list, missing samples hidden by default with a toggle.
  6. Keyboard: arrow keys move selection and auto-preview, space stops.
- **Patterns to follow:** Tauri channel example from the official docs; TanStack Virtual row virtualization.
- **Test scenarios:**
  - Vitest: api wrapper serializes filter state into the query shape the engine expects.
  - Vitest: SampleList renders 20,000 rows with only the visible window in the DOM.
  - Vitest: switching folders keeps the active category filter in state (AE3 at UI level).
  - Manual: F1 on a real 5,000-file root shows the tree immediately and progress climbing while previews work (AE2).
  - Manual: F2 and F3 end-to-end into Ableton on macOS (AE5).
  - Manual: correcting a category updates the row and survives restart.
  - Manual: removing a drive shows the offline banner and no crash.
- **Verification:** `pnpm --dir apps/desktop test` and `cargo clippy` pass; manual flows F1 through F4 recorded as passing on macOS.

### U12. Linux parity and quality gate

- **Goal:** The same build works on a real Linux machine and the grouping quality gate is measured and passed on the owner's library.
- **Requirements:** R2, SC1, SC2, SC3, AE5, AE7
- **Dependencies:** U11
- **Files:**
  - `apps/desktop/src-tauri/tauri.conf.json`
  - `.gitlab-ci.yml` (pipelines by hand only)
  - `scripts/linux.sh` (Linux checks, bundles and smoke test in local Docker)
  - `docs/plans/spikes/quality-gate.md`
  - `docs/plans/spikes/labels.csv` (owner's labeled slice)
- **Approach:**
  1. Build the app for Linux (`scripts/linux.sh`) and run the manual acceptance pass: F1 on a real root, AE5, AE7, watcher on an external drive, path with Unicode and spaces.
  2. Fix parity bugs found; add regression tests to the engine where the bug was in engine code.
  3. Owner labels at least 300 samples across the taxonomy using the correction dropdown; export labels to CSV; run the evaluate binary; iterate on seed keywords and head training until SC1 passes; record the numbers.
  4. Owner completes one song using only this tool (SC2) and notes friction for the next slice.
- **Execution note:** Parity and gate are evidence steps; prefer recorded manual results over new unit tests except for parity regressions.
- **Patterns to follow:** none.
- **Test scenarios:**
  - Manual: full acceptance checklist on Linux with each AE marked pass or fail.
  - Manual: evaluate report shows category accuracy at or above 85 percent and loop accuracy at or above 95 percent.
  - Regression tests added for any Linux-only engine bug.
- **Verification:** The quality-gate note records passing SC1 numbers, the Linux checklist has no open fails, and SC2 is noted as done.

---

## Verification Contract

| Gate | Command | Applies to | Pass signal |
|---|---|---|---|
| Engine tests | `cargo test --workspace` | U3–U10 | all green on Linux and Windows CI, and on the owner's macOS machine |
| Lint | `cargo clippy --workspace -- -D warnings` | all Rust units | no warnings |
| Licence policy | `cargo deny check licenses` | every unit adding a dependency | no GPL or AGPL in the tree (KTD9) |
| Frontend tests | `pnpm --dir apps/desktop test` | U11 | all green |
| App build | `pnpm --dir apps/desktop tauri build` | U1, U11, U12 | produces a runnable bundle on both platforms |
| Search performance | `cargo bench -p engine` or release-mode test in U9 | U9 | listing, filter, similarity under 50 ms at 20k rows |
| Embedding parity | `cargo test -p engine embedding` | U6 | cosine distance to Python reference under 1e-4 |
| Manual acceptance | checklist in `docs/plans/spikes/quality-gate.md` | U2, U10, U11, U12 | AE5, AE7, F1–F4 pass on both platforms |
| Quality gate | `cargo run -p engine --bin evaluate -- --labels docs/plans/spikes/labels.csv` | U12 | SC1 thresholds met |

Node must be loaded through nvm in the shell before pnpm and Tauri commands run; the Claude Code shell snapshot does not load it automatically.

---

## Definition of Done

**Global**

- Every unit merged through its own merge request with CI green.
- All requirements R1–R22 are traceable to a merged unit or an explicit deferred entry.
- SC1, SC2, SC3 recorded as passed in `docs/plans/spikes/quality-gate.md`.
- No source sample file was modified during any test or manual pass (AE6 spot-checked).
- Spike code from U2 removed; no dead-end or experimental code remains in the tree.
- README describes setup on both platforms.

**Per unit**

- U1: CI runs four jobs green; app window opens.
- U2: spike note records AE5 pass on both platforms or a stop-condition report.
- U3: identity and path tests pass; database location confirmed.
- U4: scan tests pass on both CI platforms.
- U5: descriptor tests pass; loop accuracy table reviewed.
- U6: parity test passes; throughput printed.
- U7: head tests pass; evaluate binary runs.
- U8: pipeline tests pass; 5,000-file manual run completes.
- U9: search tests and benchmark pass.
- U10: player tests pass; AE7 manual pass.
- U11: frontend tests pass; F1–F4 manual pass on macOS.
- U12: Linux checklist clean; SC1 numbers recorded.
