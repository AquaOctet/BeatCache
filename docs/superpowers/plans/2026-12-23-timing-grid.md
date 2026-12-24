# Timing Grid Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development.

**Goal:** Show a correct beat grid, length and snap in the player.
**Architecture:** The engine resolves a loop's tempo from name, folder, length or the owner's choice and sends it with each row. The frontend turns tempo, length and width into lines with pure functions and draws them over the waveform.
**Spec:** docs/superpowers/specs/2026-12-23-timing-grid-design.md (values there are binding)

## Global Constraints
- macOS and Linux. No new dependencies. No network, no paid CI. Never open the owner's library (`~/Library/Application Support/sampleorganizer`).
- Comments short, plain, only where the code does not say it. Match the surrounding style.
- Checks: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`; `npx tsc --noEmit`, `npx vitest run` in apps/desktop.

## Review Focus
- NaN, zero, negative or missing length or BPM: no tempo, no crash, no endless line loop.
- Very long files (hours) with 1/64: number of drawn lines stays bounded by the width.
- The same audio under two names: each row uses its own name; a ÷2 / ×2 choice applies to both.
- A ÷2 / ×2 choice survives rescans, re-analysis and a restart; an old library upgrades without losing data.
- Fast sample switching: a late reply never puts one sample's tempo on another.

### Task 1: Tempo in the engine and commands (Rust)
**Files:** create `crates/engine/src/tempo.rs`; modify `crates/engine/src/lib.rs`, `crates/engine/src/db/{migrations.rs,mod.rs,queries.rs}`, `crates/engine/src/search.rs`, `apps/desktop/src-tauri/src/{commands.rs,lib.rs}`; create `crates/engine/src/db/schema_v7_corrected_bpm.sql`.

**Produces:**
```rust
pub enum TempoSource { You, Name, Folder, Length }
pub struct Tempo { pub bpm: f64, pub source: TempoSource, /// what the rules give without the owner's choice
                   pub auto: Option<f64> }
/// `None` unless `is_loop`; `rel_path` has forward slashes.
pub fn resolve(rel_path: &str, duration: Option<f64>, is_loop: bool, corrected: Option<f64>) -> Option<Tempo>
Library::correct_bpm(&self, id: SampleId, bpm: Option<f64>) -> Result<()>   // finite, 20..=500, else error; None clears
```
Column `samples.corrected_bpm REAL`, in `SampleRow` and `Sample`. Every `SampleRowDto` (listing, similar, any other producer) gets `tempo: Option<TempoDto>` = `{ bpm, source: "you"|"name"|"folder"|"length", auto }`. Command `correct_bpm(sample: i64, bpm: Option<f64>) -> Result<(), String>`.

- [ ] Failing tests in `tempo.rs`, then `resolve`:
  - `"a/Break 130bpm.wav"`, `"a/bpm_130 x.wav"`, `"a/Break_130_BPM.wav"`: 130, Name. `"x 92.5 BPM.wav"`: 92.5.
  - `"Loop_128_Am.wav"`, 7.5 s: 128, Name. Same name, 6.1 s: not Name. `"kick 120 90.wav"` where both fit (8 s and 90 does not): 120; two fitting numbers: not Name.
  - `"TR909_x.wav"`, `"C#120x.wav"`: digits glued to letters are ignored.
  - `"Loops 174 BPM/fill.wav"`: 174, Folder; the nearest folder wins; the file name wins over folders.
  - `"x.wav"`, 4.0 s: 120, Length. 3.692 s: about 130, Length. 0.1 s: none.
  - NaN, 0, negative, infinite or missing length: no Length result and no panic; a named BPM still works.
  - not a loop: `None`, also when corrected. Corrected 65 with name 130: 65, You, auto Some(130).
- [ ] Failing tests, then the column, migration, `correct_bpm`, rows and command: stored, cleared, rejected (NaN, 0, 1000), unknown sample; kept through re-analysis (`set_descriptors`) and reconcile; a version 6 library upgrades with its rows intact.
- [ ] All Rust checks pass.

### Task 2: Grid in the player (TypeScript)
**Files:** create `apps/desktop/src/lib/grid.ts`, `grid.test.ts`; modify `lib/api.ts`, `components/Waveform.tsx`, `Waveform.test.tsx`, `App.tsx`, `App.interaction.test.tsx`, `styles.css`, and fixtures that build a `SampleRow`.

**Consumes:** `SampleRow.tempo: Tempo | null`, `interface Tempo { bpm: number; source: "you" | "name" | "folder" | "length"; auto: number | null }`; `api.correctBpm(sample: number, bpm: number | null)` calling `correct_bpm` with `{ sample, bpm }`.

**Produces:**
```ts
type Division = 1 | 2 | 4 | 8 | 16 | 32 | 64;      type GridChoice = "auto" | Division;
interface GridLine { at: number /* fraction 0..1 */; kind: "bar" | "beat" | "sub"; label?: string }
gridLines(duration: number, bpm: number, choice: GridChoice, width: number): GridLine[]
timeLines(duration: number, width: number): GridLine[]       // 1/2/5 steps, at least 60 px apart, labels in seconds
snap(fraction: number, duration: number, bpm: number, choice: GridChoice, width: number): number
```
- [ ] Failing tests, then `grid.ts`: 4 s at 120 has 2 bars, 8 beats; Auto picks the finest at 12 px or more; a too dense choice is thinned to 4 px or more, and when even bars are too dense, every 2nd, 4th, ... bar; snap uses the chosen value, not the thinned one; snap never returns the end; bad input gives no lines and an unchanged fraction; one hour at 1/64 stays under `width / 4 + 2` lines.
- [ ] Failing tests, then the player: length/bars/BPM/source text, ÷2 / ×2 / Reset (sending `null` when the result equals `auto`; disabled outside 20 to 500), grid menu, Snap, seconds scale without tempo, redraw on resize, choices kept in `localStorage` (and working when it throws).
- [ ] Failing tests, then `App.tsx`: a ÷2 / ×2 choice updates every shown copy of that sample at once (list, player, similar), a failed call shows the error and puts the old value back. Rapid clicks end on the last choice.
- [ ] All frontend checks pass; the existing seek, playhead and drag tests are unchanged and pass.

### Task 3: Review and real test
- [ ] Fresh reviewer on the whole branch; fix findings; review again.
- [ ] Packaged Mac app on a copy, and the Linux checks in Docker.
