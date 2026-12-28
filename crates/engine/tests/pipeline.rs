//! Integration tests for the analysis pipeline (U8, KTD12): a bounded worker
//! pool plus one embedding thread move samples from `Listed` through
//! `Described` and `Embedded` to `Categorized`, every stage commits on its
//! own so a restart resumes where it stopped (AE1), failures are isolated
//! and retried only on an mtime change, a priority request jumps the queue
//! (AE10), cancellation is prompt, and progress is rate limited.

mod fixtures;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::analyze::analyze_descriptors;
use engine::analyze::category::{correct, recategorize, CategoryHead};
use engine::analyze::embedding::default_model_path;
use engine::analyze::pipeline::{Pipeline, PipelineConfig};
use engine::analyze::taxonomy::Category;
use engine::db::{AnalysisState, Library, RootId, RootState, Sample, SampleId, VECTOR_DIM};
use engine::path::RelPath;
use engine::progress::Progress;
use engine::scan::{reconcile_path, reconcile_root, ScanEvent, Watcher};
use engine::search::Scope;
use fixtures::{drum_loop, kick, sine, white_noise, write_wav, RATE};
use tempfile::TempDir;

const ALL_STATES: [AnalysisState; 6] = [
    AnalysisState::Listed,
    AnalysisState::Described,
    AnalysisState::Embedded,
    AnalysisState::Categorized,
    AnalysisState::Failed,
    AnalysisState::Missing,
];

struct Fixture {
    _tmp: TempDir,
    root_dir: PathBuf,
    lib: Arc<Library>,
    root: RootId,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("appdata").join("library.db");
    let root_dir = tmp.path().join("Samples");
    fs::create_dir_all(&root_dir).unwrap();
    let lib = Arc::new(Library::open(&db_path).unwrap());
    let root = lib.add_root(&root_dir).unwrap();
    Fixture {
        _tmp: tmp,
        root_dir,
        lib,
        root,
    }
}

impl Fixture {
    /// Reopens the database as a fresh handle, as a restarted app would.
    fn reopen(&self) -> Arc<Library> {
        Arc::new(Library::open(self.lib.path()).unwrap())
    }
}

/// Writes `n` short, distinct one-shots whose folder and file names carry
/// seed keywords (kick, bass, fx, lead) so a category head can be seeded.
fn write_seeded_clips(root_dir: &Path, n: usize) -> Vec<String> {
    let mut rels = Vec::with_capacity(n);
    for i in 0..n {
        let amp = 0.5 + (i % 7) as f32 * 0.05;
        let (rel, samples) = match i % 4 {
            0 => (
                format!("Kicks/kick_{i:03}.wav"),
                scale(kick(RATE, 0.4 + 0.002 * i as f64), amp),
            ),
            1 => (
                format!("Bass/bass_{i:03}.wav"),
                pluck(sine(50.0 + (i % 11) as f64, amp, 0.5, RATE)),
            ),
            2 => (
                format!("FX/fx_{i:03}.wav"),
                white_noise(amp * 0.5, 0.4, RATE, 1000 + i as u64),
            ),
            _ => (
                format!("Leads/lead_{i:03}.wav"),
                pluck(sine(440.0 + 3.0 * (i % 13) as f64, amp, 0.5, RATE)),
            ),
        };
        let full = root_dir.join(&rel);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        write_wav(&full, RATE, &samples);
        rels.push(rel);
    }
    rels
}

/// An exponential decay so a tone reads as a one-shot, not a loop (loops
/// run tempo and key estimation, which is slow in debug builds).
fn pluck(mut v: Vec<f32>) -> Vec<f32> {
    for (i, x) in v.iter_mut().enumerate() {
        *x *= (-(i as f64) / (0.12 * RATE as f64)).exp() as f32;
    }
    v
}

fn scale(mut v: Vec<f32>, amp: f32) -> Vec<f32> {
    for x in &mut v {
        *x *= amp;
    }
    v
}

fn config(workers: usize) -> PipelineConfig {
    PipelineConfig {
        workers,
        model_path: default_model_path(),
        progress_interval: Duration::from_millis(250),
    }
}

/// Polls `cond` until it holds or `timeout` elapses; returns whether it held.
fn wait_for(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn state_counts(lib: &Library) -> HashMap<AnalysisState, usize> {
    let mut out = HashMap::new();
    for s in lib.samples_in_states(&ALL_STATES).unwrap() {
        *out.entry(s.analysis_state).or_insert(0) += 1;
    }
    out
}

fn count(lib: &Library, state: AnalysisState) -> usize {
    lib.samples_in_states(&[state]).unwrap().len()
}

/// Whether the head was trained on enough of `embedded` samples that an idle
/// pipeline leaves it alone (growth of a fifth retrains it).
fn head_is_current(lib: &Library, embedded: usize) -> bool {
    let then = lib.vectors_at_training().unwrap();
    then > 0 && (embedded as u64) < then + then.div_ceil(5)
}

fn all_samples(lib: &Library) -> Vec<Sample> {
    lib.samples_in_states(&ALL_STATES).unwrap()
}

fn sample_at(lib: &Library, root: RootId, rel: &str) -> SampleId {
    lib.sample_id_by_path(root, rel).unwrap().expect("listed")
}

/// Drains progress events that have already arrived.
fn drain(rx: &Receiver<Progress>, into: &mut Vec<Progress>) {
    while let Ok(p) = rx.try_recv() {
        into.push(p);
    }
}

/// Every sample is in a state whose committed artifacts are present: a
/// `Described` sample has a duration, an `Embedded` one a vector, and a
/// `Categorized` one both plus a confidence.
fn assert_consistent(lib: &Library) {
    for s in all_samples(lib) {
        let has_vector = lib.get_vector(s.id).unwrap().is_some();
        match s.analysis_state {
            AnalysisState::Listed => {}
            AnalysisState::Described => {
                assert!(
                    s.duration.is_some(),
                    "{:?} described without duration",
                    s.id
                );
            }
            AnalysisState::Embedded => {
                assert!(s.duration.is_some(), "{:?} embedded without duration", s.id);
                assert!(has_vector, "{:?} embedded without vector", s.id);
            }
            AnalysisState::Categorized => {
                assert!(
                    s.duration.is_some(),
                    "{:?} categorized without duration",
                    s.id
                );
                assert!(has_vector, "{:?} categorized without vector", s.id);
                assert!(
                    s.category_confidence.is_some(),
                    "{:?} categorized without confidence",
                    s.id
                );
            }
            AnalysisState::Failed => {
                assert!(
                    s.failure_reason.as_deref().is_some_and(|r| !r.is_empty()),
                    "{:?} failed without a reason",
                    s.id
                );
            }
            AnalysisState::Missing => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Throughput, completion, progress
// ---------------------------------------------------------------------------

#[test]
fn two_hundred_files_reach_categorized_with_monotonic_rate_limited_progress() {
    const N: usize = 200;
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, N);
    reconcile_root(&fx.lib, fx.root).unwrap();
    assert_eq!(count(&fx.lib, AnalysisState::Listed), N);
    assert!(
        fx.lib.load_head().unwrap().is_none(),
        "no head before the run"
    );

    let started = Instant::now();
    let (pipeline, rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    assert_eq!(pipeline.enqueue_pending().unwrap(), N);

    let mut events = Vec::new();
    let done = wait_for(Duration::from_secs(120), || {
        drain(&rx, &mut events);
        count(&fx.lib, AnalysisState::Categorized) == N
    });
    let elapsed = started.elapsed();
    assert!(done, "not all categorized: {:?}", state_counts(&fx.lib));
    assert!(
        wait_for(Duration::from_secs(5), || pipeline.is_idle()),
        "pipeline still busy"
    );
    pipeline.stop();
    drain(&rx, &mut events);
    eprintln!(
        "pipeline: {N} files categorized in {elapsed:.2?} with {} progress events",
        events.len()
    );

    assert!(events.len() >= 2, "expected several progress events");
    let mut prev_done = 0;
    let mut prev_waiting = u64::MAX;
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e.roots.len(), 1, "one root");
        assert_eq!(e.roots[0].root, fx.root);
        let t = e.totals();
        assert!(t.done >= prev_done, "done went backwards at event {i}");
        assert!(t.waiting <= prev_waiting, "waiting rose at event {i}");
        assert_eq!(t.failed, 0);
        assert_eq!(t.waiting + t.done, N as u64, "counts cover every sample");
        prev_done = t.done;
        prev_waiting = t.waiting;
    }
    let last = events.last().unwrap().totals();
    assert_eq!(last.done, N as u64);
    assert_eq!(last.waiting, 0);
    for w in events.windows(2) {
        let gap = w[1].at.duration_since(w[0].at);
        assert!(
            gap >= Duration::from_millis(245),
            "progress events {gap:?} apart, expected >= 250 ms"
        );
    }

    assert!(fx.lib.load_head().unwrap().is_some(), "a head was seeded");
    assert_consistent(&fx.lib);
    for s in all_samples(&fx.lib) {
        assert_eq!(s.analysis_state, AnalysisState::Categorized);
        assert_eq!(fx.lib.get_vector(s.id).unwrap().unwrap().len(), VECTOR_DIM);
    }
}

#[test]
fn progress_interval_is_configurable_and_respected() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 40);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let cfg = PipelineConfig {
        progress_interval: Duration::from_millis(60),
        ..config(2)
    };
    let (pipeline, rx) = Pipeline::start(Arc::clone(&fx.lib), cfg).unwrap();
    pipeline.enqueue_pending().unwrap();
    let mut events = Vec::new();
    assert!(wait_for(Duration::from_secs(60), || {
        drain(&rx, &mut events);
        count(&fx.lib, AnalysisState::Categorized) == 40
    }));
    pipeline.stop();
    drain(&rx, &mut events);
    assert!(events.len() >= 3, "got {} events", events.len());
    for w in events.windows(2) {
        let gap = w[1].at.duration_since(w[0].at);
        assert!(gap >= Duration::from_millis(55), "gap {gap:?}");
    }
}

// ---------------------------------------------------------------------------
// The category head follows the library
// ---------------------------------------------------------------------------

/// Samples whose predicted category is the one their folder names.
fn right_categories(lib: &Library, root: RootId, rels: &[String]) -> usize {
    rels.iter()
        .filter(|rel| {
            let s = lib.get_sample(sample_at(lib, root, rel)).unwrap().unwrap();
            let want = match rel.split('/').next().unwrap() {
                "Kicks" => "kick",
                "Bass" => "bass",
                "FX" => "fx",
                _ => "lead",
            };
            s.category.as_deref() == Some(want)
        })
        .count()
}

#[test]
fn head_is_retrained_as_the_library_outgrows_the_folder_it_was_seeded_on() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 60);
    // Only kicks and basses exist at first, so the first head knows no more.
    let hidden = fx.root_dir.parent().unwrap().join("later");
    fs::create_dir_all(&hidden).unwrap();
    for dir in ["FX", "Leads"] {
        fs::rename(fx.root_dir.join(dir), hidden.join(dir)).unwrap();
    }
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    // Not necessarily all 30: a head trained on 26 is still current at 30.
    assert!(wait_for(Duration::from_secs(60), || {
        fx.lib.vectors_at_training().unwrap() > 0 && pipeline.is_idle()
    }));

    for dir in ["FX", "Leads"] {
        fs::rename(hidden.join(dir), fx.root_dir.join(dir)).unwrap();
    }
    reconcile_root(&fx.lib, fx.root).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(
        wait_for(Duration::from_secs(60), || {
            fx.lib.vectors_at_training().unwrap() >= 50 && pipeline.is_idle()
        }),
        "head last applied at {} samples",
        fx.lib.vectors_at_training().unwrap()
    );
    pipeline.stop();
    let right = right_categories(&fx.lib, fx.root, &rels);
    assert!(right >= 54, "{right}/60 categories right");
}

#[test]
fn a_folder_without_recognizable_names_finishes_and_is_categorized_later() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 60);
    let hidden = fx.root_dir.parent().unwrap().join("later");
    fs::create_dir_all(&hidden).unwrap();
    for dir in ["Kicks", "Bass", "FX", "Leads"] {
        fs::rename(fx.root_dir.join(dir), hidden.join(dir)).unwrap();
    }
    let kick = rels.iter().find(|r| r.starts_with("Kicks/")).unwrap();
    fs::create_dir_all(fx.root_dir.join("Misc")).unwrap();
    // Different content, or it would be the same sample as the kick.
    let mut bytes = fs::read(hidden.join(kick)).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(fx.root_dir.join("Misc/001.wav"), bytes).unwrap();

    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(
        wait_for(Duration::from_secs(60), || {
            count(&fx.lib, AnalysisState::Categorized) == 1
        }),
        "still waiting: {:?}",
        state_counts(&fx.lib)
    );
    let id = sample_at(&fx.lib, fx.root, "Misc/001.wav");
    let category = || fx.lib.get_sample(id).unwrap().unwrap().category;
    assert_eq!(category(), None);

    for dir in ["Kicks", "Bass", "FX", "Leads"] {
        fs::rename(hidden.join(dir), fx.root_dir.join(dir)).unwrap();
    }
    reconcile_root(&fx.lib, fx.root).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(wait_for(Duration::from_secs(60), || {
        category().as_deref() == Some("kick")
    }));
    pipeline.stop();
}

#[test]
fn a_head_never_applied_to_the_whole_library_is_replaced_on_start() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 40);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(wait_for(Duration::from_secs(60), || {
        count(&fx.lib, AnalysisState::Categorized) == 40 && pipeline.is_idle()
    }));
    pipeline.stop();

    // What a library written by an earlier version looks like: everything
    // categorized, by a head from the start of the scan.
    let lib = fx.reopen();
    for s in all_samples(&lib) {
        lib.set_prediction(s.id, None, 0.2).unwrap();
    }
    lib.mark_head_applied(0).unwrap();
    let before = lib.load_head().unwrap().unwrap().version;
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&lib), config(2)).unwrap();
    assert_eq!(pipeline.enqueue_pending().unwrap(), 0, "nothing to analyze");
    assert!(wait_for(Duration::from_secs(30), || {
        lib.vectors_at_training().unwrap() == 40
    }));
    let right = right_categories(&lib, fx.root, &rels);
    assert!(right >= 36, "{right}/40 categories right");
    let after = lib.load_head().unwrap().unwrap().version;
    assert_eq!(after, before + 1);

    // Up to date now: no further training while nothing changes.
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(lib.load_head().unwrap().unwrap().version, after);

    // An explicit retrain also reaches samples categorized long ago.
    let id = sample_at(&lib, fx.root, &rels[0]);
    lib.set_prediction(id, None, 0.2).unwrap();
    pipeline.retrain().unwrap();
    assert_eq!(
        lib.get_sample(id).unwrap().unwrap().category.as_deref(),
        Some("kick")
    );
    pipeline.stop();
}

/// Moves the clips of `rels` whose folder is not `keep` into `Misc/` under
/// names without keywords.
fn anonymize_all_but(root_dir: &Path, rels: &[String], keep: &str) {
    fs::create_dir_all(root_dir.join("Misc")).unwrap();
    for (i, rel) in rels.iter().enumerate() {
        if !rel.starts_with(keep) {
            fs::rename(
                root_dir.join(rel),
                root_dir.join(format!("Misc/{i:03}.wav")),
            )
            .unwrap();
        }
    }
}

#[test]
fn labels_in_a_single_category_do_not_seed_a_head() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 40);
    anonymize_all_but(&fx.root_dir, &rels, "Kicks/");
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(
        wait_for(Duration::from_secs(60), || {
            count(&fx.lib, AnalysisState::Categorized) == 40
        }),
        "still waiting: {:?}",
        state_counts(&fx.lib)
    );
    pipeline.stop();
    let labeled = all_samples(&fx.lib)
        .iter()
        .filter(|s| s.category.is_some())
        .count();
    assert_eq!(labeled, 0, "categories learned from kicks alone");
    assert!(fx.lib.load_head().unwrap().is_none());
}

#[test]
fn retraining_on_one_category_is_refused_with_a_message_and_keeps_the_label() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 20);
    anonymize_all_but(&fx.root_dir, &rels, "nothing");
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(wait_for(Duration::from_secs(60), || {
        count(&fx.lib, AnalysisState::Categorized) == 20
    }));

    let (kick, bass) = (
        sample_at(&fx.lib, fx.root, "Misc/000.wav"),
        sample_at(&fx.lib, fx.root, "Misc/001.wav"),
    );
    correct(&fx.lib, kick, Some(Category::Kick)).unwrap();
    let message = pipeline.retrain().unwrap_err().to_string();
    assert!(message.contains("at least two categories"), "{message}");
    assert!(fx.lib.load_head().unwrap().is_none());
    for s in all_samples(&fx.lib) {
        assert_eq!(s.category, None, "{:?}", s.id);
        let label = (s.id == kick).then_some("kick");
        assert_eq!(s.corrected_category.as_deref(), label);
    }

    correct(&fx.lib, bass, Some(Category::Bass)).unwrap();
    pipeline.retrain().unwrap();
    pipeline.stop();
    let found: std::collections::HashSet<_> = all_samples(&fx.lib)
        .into_iter()
        .filter_map(|s| s.category)
        .collect();
    assert!(
        found.contains("kick") && found.contains("bass"),
        "{found:?}"
    );
}

/// What v0.1.0 left behind after one unusable vector reached training.
/// The head is healthy and the library does not grow, so nothing is trained.
#[test]
fn nan_vectors_of_an_earlier_version_are_repaired_without_a_retrain() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 40);
    write_float_wav_with(&fx.root_dir.join("Misc/a.wav"), 0.0);
    write_float_wav_with(&fx.root_dir.join("Misc/b.wav"), 0.1);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(wait_for(Duration::from_secs(60), || {
        pipeline.is_idle() && head_is_current(&fx.lib, 42)
    }));
    pipeline.stop();
    let without_tone = fx.lib.samples_without_tone(fx.root).unwrap();
    assert_eq!(without_tone, [], "stored with the vectors");
    let [sound, damaged] = ["Misc/a.wav", "Misc/b.wav"].map(|r| sample_at(&fx.lib, fx.root, r));
    let good = sample_at(&fx.lib, fx.root, "Kicks/kick_000.wav");
    let gone = sample_at(&fx.lib, fx.root, "Kicks/kick_004.wav");
    for id in [sound, damaged, gone] {
        fx.lib.store_vector(id, &[f32::NAN; VECTOR_DIM]).unwrap();
    }
    fx.lib
        .mark_path_missing(fx.root, "Kicks/kick_004.wav")
        .unwrap();
    write_float_wav_with(&fx.root_dir.join("Misc/b.wav"), 1e20);
    // Back to the schema of v0.1.0.
    rusqlite::Connection::open(fx.lib.path())
        .unwrap()
        .execute_batch(
            "UPDATE schema_version SET version = 5;
             ALTER TABLE samples DROP COLUMN corrected_bpm;",
        )
        .unwrap();
    let version = fx.lib.load_head().unwrap().unwrap().version;

    let lib = fx.reopen();
    let found = lib.similar(good, &Scope::Library, 50).unwrap().unwrap();
    assert_eq!(found.neighbors.len(), 38, "every other sound sample");
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(
        wait_for(Duration::from_secs(60), || {
            count(&lib, AnalysisState::Categorized) == 40 && count(&lib, AnalysisState::Failed) == 1
        }),
        "{:?}",
        state_counts(&lib)
    );
    pipeline.stop();
    let s = lib.get_sample(damaged).unwrap().unwrap();
    assert!(s.failure_reason.unwrap().contains("invalid audio samples"));
    let v = lib.get_vector(sound).unwrap().unwrap();
    assert!(v.iter().all(|x| x.is_finite()));
    assert_eq!(lib.load_head().unwrap().unwrap().version, version);

    // The missing one is embedded again if its file returns.
    reconcile_root(&lib, fx.root).unwrap();
    let s = lib.get_sample(gone).unwrap().unwrap();
    assert_eq!(s.analysis_state, AnalysisState::Described);
}

/// v0.1.0 trained a head on one category alone, which then named everything.
#[test]
fn a_one_category_head_of_an_earlier_version_is_withdrawn_on_start() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 40);
    anonymize_all_but(&fx.root_dir, &rels, "Kicks/");
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(wait_for(Duration::from_secs(60), || {
        count(&fx.lib, AnalysisState::Categorized) == 40
    }));
    pipeline.stop();
    let labeled = all_samples(&fx.lib)[0].id;
    correct(&fx.lib, labeled, Some(Category::Kick)).unwrap();
    let head = CategoryHead::train_from_library(&fx.lib).unwrap();
    head.save(&fx.lib).unwrap();
    recategorize(&fx.lib, &head, || true).unwrap();
    fx.lib.mark_head_applied(40).unwrap();
    let kicks = |lib: &Library| {
        let samples = all_samples(lib);
        let named = samples.iter().filter(|s| s.category.is_some()).count();
        (samples.len(), named)
    };
    assert_eq!(kicks(&fx.lib), (40, 40), "as v0.1.0 left it");

    let lib = fx.reopen();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(
        wait_for(Duration::from_secs(60), || {
            count(&lib, AnalysisState::Categorized) == 40 && kicks(&lib) == (40, 0)
        }),
        "{:?} {:?}",
        kicks(&lib),
        state_counts(&lib)
    );
    assert!(lib.load_head().unwrap().is_none());
    let s = lib.get_sample(labeled).unwrap().unwrap();
    assert_eq!(s.corrected_category.as_deref(), Some("kick"));

    // A label of a second kind is all it takes.
    let other = all_samples(&lib).last().unwrap().id;
    correct(&lib, other, Some(Category::Bass)).unwrap();
    pipeline.retrain().unwrap();
    assert!(CategoryHead::load(&lib).unwrap().is_some());
    pipeline.stop();
}

#[test]
fn a_library_poisoned_by_a_nan_vector_recovers_on_start() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 40);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(wait_for(Duration::from_secs(60), || {
        pipeline.is_idle() && head_is_current(&fx.lib, 40)
    }));
    pipeline.stop();

    let lib = fx.reopen();
    let bad = sample_at(&lib, fx.root, &rels[0]);
    lib.store_vector(bad, &[f32::NAN; VECTOR_DIM]).unwrap();
    let mut head = lib.load_head().unwrap().unwrap();
    let len = head.weights.len();
    head.weights[len - 4..].copy_from_slice(&f32::NAN.to_le_bytes());
    lib.store_head(&head).unwrap();
    lib.mark_head_applied(40).unwrap();
    for s in all_samples(&lib) {
        lib.set_prediction(s.id, None, f64::NAN).unwrap();
    }

    let (pipeline, _rx) = Pipeline::start(Arc::clone(&lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    let recovered = wait_for(Duration::from_secs(30), || {
        right_categories(&lib, fx.root, &rels) >= 36
            && count(&lib, AnalysisState::Categorized) == 40
    });
    pipeline.stop();
    let right = right_categories(&lib, fx.root, &rels);
    assert!(recovered, "{right}/40 right, {:?}", state_counts(&lib));
    // The file itself is fine, so it was embedded again.
    let vector = lib.get_vector(bad).unwrap().unwrap();
    assert!(vector.iter().all(|x| x.is_finite()));
    let hits = lib
        .similar(bad, &Scope::root(fx.root), 50)
        .unwrap()
        .unwrap();
    assert_eq!(hits.neighbors.len(), 39);
}

// ---------------------------------------------------------------------------
// Resume after a stop: committed stages are not recomputed (AE1)
// ---------------------------------------------------------------------------

#[test]
fn restart_resumes_from_the_committed_stage_without_recomputing() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 24);
    reconcile_root(&fx.lib, fx.root).unwrap();

    // Commit the descriptors stage by hand for the first half and plant a
    // sentinel BPM that a recomputation (these are one-shots) would erase.
    let mut described = Vec::new();
    for rel in &rels[..12] {
        let id = sample_at(&fx.lib, fx.root, rel);
        let d = analyze_descriptors(&fx.root_dir.join(rel)).unwrap();
        assert!(fx
            .lib
            .commit_descriptors(id, Some(d.duration_secs), &d.to_db())
            .unwrap());
        let mut db = d.to_db();
        db.bpm = Some(999.0);
        fx.lib
            .set_descriptors(id, Some(d.duration_secs), &db)
            .unwrap();
        described.push(id);
    }
    // Commit the embedding stage by hand for three of those with a sentinel
    // vector that a recomputation would replace.
    let mut sentinel = vec![0.0f32; VECTOR_DIM];
    sentinel[0] = 1.0;
    let embedded: Vec<SampleId> = described[..3].to_vec();
    for id in &embedded {
        assert!(fx.lib.commit_vector(*id, &sentinel).unwrap());
    }
    assert_eq!(count(&fx.lib, AnalysisState::Listed), 12);
    assert_eq!(count(&fx.lib, AnalysisState::Described), 9);
    assert_eq!(count(&fx.lib, AnalysisState::Embedded), 3);

    let lib = fx.reopen();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&lib), config(2)).unwrap();
    assert_eq!(pipeline.enqueue_pending().unwrap(), 24);
    assert!(wait_for(Duration::from_secs(60), || {
        count(&lib, AnalysisState::Categorized) == 24
    }));
    pipeline.stop();

    for id in &described {
        let s = lib.get_sample(*id).unwrap().unwrap();
        assert_eq!(
            s.descriptors.bpm,
            Some(999.0),
            "{id:?}: descriptors were recomputed"
        );
    }
    for id in &embedded {
        assert_eq!(
            lib.get_vector(*id).unwrap().unwrap(),
            sentinel,
            "{id:?}: embedding was recomputed"
        );
    }
    for rel in &rels[12..] {
        let s = lib
            .get_sample(sample_at(&lib, fx.root, rel))
            .unwrap()
            .unwrap();
        assert_ne!(s.descriptors.bpm, Some(999.0));
        assert!(s.duration.is_some());
    }
}

#[test]
fn stop_is_prompt_and_leaves_the_database_consistent_for_a_restart() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 60);
    reconcile_root(&fx.lib, fx.root).unwrap();

    let (pipeline, rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    // Let it get partway: wait for the first progress event that shows work
    // beyond Listed, then cancel.
    let first = rx.recv_timeout(Duration::from_secs(30)).expect("progress");
    assert!(first.totals().waiting <= 60);
    let stop_started = Instant::now();
    pipeline.stop();
    let stop_took = stop_started.elapsed();
    assert!(
        stop_took < Duration::from_secs(5),
        "stop took {stop_took:?}, expected within one stage"
    );
    match rx.recv_timeout(Duration::from_millis(500)) {
        Ok(_) | Err(RecvTimeoutError::Disconnected) => {}
        Err(RecvTimeoutError::Timeout) => panic!("progress channel stays open after stop"),
    }

    let counts = state_counts(&fx.lib);
    assert!(
        counts
            .get(&AnalysisState::Categorized)
            .copied()
            .unwrap_or(0)
            < 60,
        "stop landed after everything finished; counts {counts:?}"
    );
    assert_consistent(&fx.lib);

    // Plant sentinels on every partially analysed sample; a restart must
    // pick each up at its next stage rather than redo committed ones.
    let mut sentinel = vec![0.0f32; VECTOR_DIM];
    sentinel[1] = 1.0;
    let mut described_ids = Vec::new();
    let mut embedded_ids = Vec::new();
    for s in all_samples(&fx.lib) {
        match s.analysis_state {
            AnalysisState::Described | AnalysisState::Embedded => {
                let mut d = s.descriptors.clone();
                d.bpm = Some(999.0);
                fx.lib.set_descriptors(s.id, s.duration, &d).unwrap();
                described_ids.push(s.id);
                if s.analysis_state == AnalysisState::Embedded {
                    fx.lib.store_vector(s.id, &sentinel).unwrap();
                    embedded_ids.push(s.id);
                }
            }
            _ => {}
        }
    }

    let lib = fx.reopen();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(
        wait_for(Duration::from_secs(90), || {
            count(&lib, AnalysisState::Categorized) == 60
        }),
        "after restart: {:?}",
        state_counts(&lib)
    );
    pipeline.stop();
    assert_consistent(&lib);
    for id in described_ids {
        let s = lib.get_sample(id).unwrap().unwrap();
        assert_eq!(s.descriptors.bpm, Some(999.0), "{id:?} recomputed");
    }
    for id in embedded_ids {
        assert_eq!(
            lib.get_vector(id).unwrap().unwrap(),
            sentinel,
            "{id:?} re-embedded"
        );
    }
}

// ---------------------------------------------------------------------------
// Failures
// ---------------------------------------------------------------------------

#[test]
fn corrupt_file_fails_with_a_reason_and_does_not_block_others() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 20);
    let garbage = fx.root_dir.join("Kicks/kick_garbage.wav");
    fs::write(&garbage, b"RIFF this is not a wav file at all").unwrap();
    let bytes = fs::read(fx.root_dir.join("Kicks/kick_000.wav")).unwrap();
    fs::write(
        fx.root_dir.join("FX/fx_truncated.wav"),
        &bytes[..bytes.len() / 3],
    )
    .unwrap();
    reconcile_root(&fx.lib, fx.root).unwrap();
    assert_eq!(count(&fx.lib, AnalysisState::Listed), 22);

    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert!(
        wait_for(Duration::from_secs(60), || {
            count(&fx.lib, AnalysisState::Categorized) == 21
                && count(&fx.lib, AnalysisState::Failed) == 1
        }),
        "{:?}",
        state_counts(&fx.lib)
    );
    assert!(wait_for(Duration::from_secs(5), || pipeline.is_idle()));
    pipeline.stop();

    let sample = |rel: &str| {
        let id = sample_at(&fx.lib, fx.root, rel);
        fx.lib.get_sample(id).unwrap().unwrap()
    };
    let garbage = sample("Kicks/kick_garbage.wav");
    assert_eq!(garbage.analysis_state, AnalysisState::Failed);
    assert!(!garbage.failure_reason.expect("reason").is_empty());
    // One that ends early is used as far as it goes.
    let cut = sample("FX/fx_truncated.wav");
    assert_eq!(cut.analysis_state, AnalysisState::Categorized);
    assert_consistent(&fx.lib);
}

#[test]
fn failed_file_is_not_retried_until_its_mtime_changes() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 12);
    let garbage = fx.root_dir.join("FX/fx_garbage.wav");
    fs::write(&garbage, b"not audio").unwrap();
    reconcile_root(&fx.lib, fx.root).unwrap();
    let id = sample_at(&fx.lib, fx.root, "FX/fx_garbage.wav");

    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(1)).unwrap();
    assert_eq!(pipeline.enqueue_pending().unwrap(), 13);
    assert!(
        wait_for(Duration::from_secs(30), || {
            count(&fx.lib, AnalysisState::Failed) == 1
                && count(&fx.lib, AnalysisState::Categorized) == 12
        }),
        "{:?}",
        state_counts(&fx.lib)
    );
    assert!(wait_for(Duration::from_secs(5), || pipeline.is_idle()));
    let failed = fx.lib.get_sample(id).unwrap().unwrap();
    assert_eq!(failed.analysis_state, AnalysisState::Failed);

    // Neither a startup requeue nor a scanner notification retries it.
    assert_eq!(pipeline.enqueue_pending().unwrap(), 0);
    pipeline.notify(id).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(pipeline.is_idle());
    assert_eq!(
        fx.lib.get_sample(id).unwrap().unwrap().analysis_state,
        AnalysisState::Failed
    );

    // Same content, new mtime: the scanner's observe moves it back to
    // Listed and the pipeline picks it up again.
    let f = fs::OpenOptions::new().write(true).open(&garbage).unwrap();
    let new_mtime = fs::metadata(&garbage).unwrap().modified().unwrap() + Duration::from_secs(120);
    f.set_modified(new_mtime).unwrap();
    drop(f);
    reconcile_root(&fx.lib, fx.root).unwrap();
    assert_eq!(
        fx.lib.get_sample(id).unwrap().unwrap().analysis_state,
        AnalysisState::Listed,
        "mtime change re-lists a failed sample"
    );
    pipeline.notify(id).unwrap();
    assert!(wait_for(Duration::from_secs(10), || {
        fx.lib.get_sample(id).unwrap().unwrap().analysis_state == AnalysisState::Failed
    }));
    assert!(wait_for(Duration::from_secs(5), || pipeline.is_idle()));
    pipeline.stop();
}

/// A 44.1 kHz float WAV of a decaying tone with one sample replaced.
fn write_float_wav_with(path: &Path, bad: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for (i, x) in pluck(sine(110.0, 0.5, 0.5, RATE)).into_iter().enumerate() {
        w.write_sample(if i == 5000 { bad } else { x }).unwrap();
    }
    w.finalize().unwrap();
}

#[test]
fn a_file_with_unusable_samples_fails_alone_and_spares_the_library() {
    const GOOD: usize = 40;
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, GOOD);
    let bad = [
        ("Kicks/kick_nan.wav", f32::NAN),
        ("Kicks/kick_inf.wav", f32::INFINITY),
        ("Kicks/kick_1e20.wav", 1e20),
        ("Kicks/kick_max.wav", -3e38),
    ];
    for (rel, value) in bad {
        write_float_wav_with(&fx.root_dir.join(rel), value);
    }
    // Loud but legitimate: integer sample values stored as floats.
    write_float_wav_with(
        &fx.root_dir.join("Bass/bass_int_scale.wav"),
        2_147_483_648.0,
    );
    reconcile_root(&fx.lib, fx.root).unwrap();

    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    let done = wait_for(Duration::from_secs(60), || {
        pipeline.is_idle() && head_is_current(&fx.lib, GOOD + 1)
    });
    assert!(done, "never finished: {:?}", state_counts(&fx.lib));
    pipeline.stop();

    for (rel, _) in bad {
        let s = fx.lib.get_sample(sample_at(&fx.lib, fx.root, rel));
        let s = s.unwrap().unwrap();
        assert_eq!(s.analysis_state, AnalysisState::Failed, "{rel}");
        let reason = s.failure_reason.unwrap();
        assert!(reason.contains("invalid audio samples"), "{rel}: {reason}");
    }
    assert_eq!(count(&fx.lib, AnalysisState::Categorized), GOOD + 1);
    let right = right_categories(&fx.lib, fx.root, &rels);
    assert!(right >= 36, "{right}/{GOOD} categories right");
}

/// `catch_unwind` around a file's analysis does nothing in a binary built
/// with `panic = "abort"`, and Cargo ignores that setting for tests, so no
/// other test can notice it.
#[test]
fn the_release_profile_unwinds() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let text = fs::read_to_string(manifest).unwrap();
    let release = text.split("[profile.release]").nth(1).expect("a profile");
    let release = release.split("\n[").next().unwrap();
    let setting = release
        .lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == "panic")
        .map(|(_, v)| v.trim().trim_matches('"'));
    assert_eq!(setting, Some("unwind"));
}

// ---------------------------------------------------------------------------
// Drives that come and go (AE9)
// ---------------------------------------------------------------------------

/// The scanner wired to a pipeline, as the app runs them. `unplug` and
/// `replug` move the root folder away and back.
struct Drive {
    fx: Fixture,
    watcher: Watcher,
    pipeline: Pipeline,
    events: Receiver<ScanEvent>,
}

impl Drive {
    fn new(fx: Fixture) -> Self {
        let (watcher, scan_rx) = Watcher::start(Arc::clone(&fx.lib)).unwrap();
        let (pipeline, _) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
        let events = pipeline.attach_scanner(scan_rx);
        pipeline.report_unreachable_roots(watcher.root_checker());
        Self {
            fx,
            watcher,
            pipeline,
            events,
        }
    }

    fn away(&self) -> PathBuf {
        self.fx.root_dir.with_extension("unplugged")
    }

    fn unplug(&self) {
        // Windows renames no folder while a file in it is open, as one often is
        // during the analysis.
        let deadline = Instant::now() + Duration::from_secs(20);
        while let Err(e) = fs::rename(&self.fx.root_dir, self.away()) {
            assert!(cfg!(windows) && Instant::now() < deadline, "{e}");
        }
    }

    fn replug(&self) {
        fs::rename(self.away(), &self.fx.root_dir).unwrap();
    }

    /// Rescans and returns once the pipeline has seen the result.
    fn rescan(&self) {
        self.watcher.reconcile_now(self.fx.root).unwrap();
        self.await_reconciled();
    }

    fn await_reconciled(&self) {
        while !matches!(
            self.events.recv_timeout(Duration::from_secs(10)).unwrap(),
            ScanEvent::RootReconciled { .. }
        ) {}
    }

    /// Waits for the event that announces a new state of the root.
    fn await_state(&self, wanted: RootState) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.events.recv_timeout(left) {
                Ok(ScanEvent::RootState { state, .. }) if state == wanted => break,
                Ok(_) => {}
                Err(_) => panic!("the root was never announced {wanted:?}"),
            }
        }
        let root = self.fx.lib.get_root(self.fx.root).unwrap().unwrap();
        assert_eq!(root.state, wanted);
    }

    fn await_idle(&self) {
        assert!(
            wait_for(Duration::from_secs(60), || self.pipeline.is_idle()),
            "still busy: {:?}",
            state_counts(&self.fx.lib)
        );
    }

    fn await_categorized(&self, n: usize) {
        assert!(
            wait_for(Duration::from_secs(60), || {
                count(&self.fx.lib, AnalysisState::Categorized) == n
            }),
            "{:?}",
            state_counts(&self.fx.lib)
        );
    }

    fn waiting(&self) -> u64 {
        let progress = self.fx.lib.analysis_progress().unwrap();
        progress.iter().map(|r| r.waiting).sum()
    }

    fn stop(self) {
        self.watcher.stop();
        self.pipeline.stop();
    }
}

#[test]
fn samples_of_an_offline_root_wait_until_it_returns() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 20);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let drive = Drive::new(fx);
    drive.unplug();

    // App start without the drive.
    drive.watcher.startup().unwrap();
    drive.await_reconciled();
    assert_eq!(drive.pipeline.enqueue_pending().unwrap(), 0);
    drive.await_idle();
    assert_eq!(count(&drive.fx.lib, AnalysisState::Listed), 20);
    assert_eq!(drive.waiting(), 0, "progress would never finish");

    drive.replug();
    drive.rescan();
    drive.await_categorized(20);
    drive.stop();
}

#[test]
fn unplugging_a_drive_while_it_is_analyzed_fails_nothing() {
    const N: usize = 120;
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, N);
    let drive = Drive::new(fx);
    drive.rescan();
    assert!(wait_for(Duration::from_secs(60), || {
        count(&drive.fx.lib, AnalysisState::Listed) < N - 5
    }));
    drive.unplug();

    // Nobody told the scanner; the pipeline runs into it by itself.
    drive.await_state(RootState::Offline);
    drive.await_idle();
    let counts = state_counts(&drive.fx.lib);
    assert_eq!(counts.get(&AnalysisState::Failed), None, "{counts:?}");
    assert!(counts.contains_key(&AnalysisState::Listed), "{counts:?}");
    assert_eq!(drive.waiting(), 0, "progress would never finish");
    let root = drive.fx.lib.get_root(drive.fx.root).unwrap().unwrap();
    assert_eq!(root.state, RootState::Offline);

    drive.replug();
    drive.rescan();
    drive.await_categorized(N);
    drive.stop();
}

/// Nothing is reported to the scanner, no rescan is asked for.
#[test]
fn a_brief_outage_ends_by_itself_and_is_announced() {
    const N: usize = 120;
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, N);
    let root = fx.root;
    let drive = Drive::new(fx);
    drive.rescan();
    assert!(wait_for(Duration::from_secs(60), || {
        count(&drive.fx.lib, AnalysisState::Listed) < N - 5
    }));
    drive.unplug();
    drive.await_state(RootState::Offline);
    drive.await_idle();
    let listed = |lib: &Library| lib.list_samples(root, None).unwrap().len();
    assert_eq!(listed(&drive.fx.lib), N, "rows are kept");

    drive.replug();
    drive.await_state(RootState::Available);
    drive.await_categorized(N);
    assert_eq!(drive.watcher.watched(), [root]);
    drive.stop();
}

/// The outage was over before the scanner got to look: the samples that were
/// set aside must be queued again all the same.
#[test]
fn a_check_that_finds_the_root_available_queues_its_samples() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 12);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let drive = Drive::new(fx);
    drive.watcher.root_checker()(drive.fx.root);
    drive.await_categorized(12);
    drive.stop();
}

fn sql(lib: &Library, statement: &str) {
    let conn = rusqlite::Connection::open(lib.path()).unwrap();
    conn.execute_batch(statement).unwrap();
}

/// The next error event about `root`, skipping others.
fn next_error(events: &Receiver<ScanEvent>, root: RootId) -> String {
    loop {
        match events.recv_timeout(Duration::from_secs(20)) {
            Ok(ScanEvent::Error { root: r, message }) if r == Some(root) => return message,
            Ok(_) => {}
            Err(_) => panic!("no error was reported"),
        }
    }
}

#[test]
fn a_failure_to_queue_samples_after_a_scan_is_reported() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 4);
    let report = reconcile_root(&fx.lib, fx.root).unwrap();
    let (tx, scan_rx) = std::sync::mpsc::channel();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(1)).unwrap();
    let events = pipeline.attach_scanner(scan_rx);

    sql(&fx.lib, "ALTER TABLE paths RENAME TO paths_hidden");
    let root = fx.root;
    tx.send(ScanEvent::RootReconciled { root, report }).unwrap();
    let message = next_error(&events, root);
    assert!(message.contains("not queued"), "{message}");
    assert!(message.contains("no such table"), "{message}");
    assert!(events.try_recv().is_err(), "once");
    pipeline.stop();
}

#[test]
fn samples_of_a_returned_root_are_queued_although_its_scan_ends_with_an_error() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 12);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let drive = Drive::new(fx);
    drive.unplug();
    drive.watcher.startup().unwrap();
    drive.await_state(RootState::Offline);

    // The scan of the returned drive stops at a new file.
    fs::write(drive.away().join("new.wav"), b"new").unwrap();
    sql(
        &drive.fx.lib,
        "CREATE TRIGGER full BEFORE INSERT ON paths \
         BEGIN SELECT RAISE(ABORT, 'disk is full'); END",
    );
    drive.replug();
    let message = next_error(&drive.events, drive.fx.root);
    assert!(message.contains("disk is full"), "{message}");
    drive.await_categorized(12);
    drive.stop();
}

/// An outage so brief that the root was never marked offline.
#[test]
fn samples_set_aside_are_queued_again_when_the_scan_they_asked_for_fails() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 12);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (tx, scan_rx) = std::sync::mpsc::channel();
    let (asked, checks) = std::sync::mpsc::channel();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    let _events = pipeline.attach_scanner(scan_rx);
    pipeline.report_unreachable_roots(move |root| asked.send(root).unwrap());

    let away = fx.root_dir.with_extension("unplugged");
    fs::rename(&fx.root_dir, &away).unwrap();
    pipeline.enqueue_pending().unwrap();
    assert_eq!(checks.recv_timeout(Duration::from_secs(20)), Ok(fx.root));
    assert!(wait_for(Duration::from_secs(20), || pipeline.is_idle()));
    let failed_scan = || ScanEvent::Error {
        root: Some(fx.root),
        message: "database error".into(),
    };
    // Still away: asking again after every failure could go on for ever.
    tx.send(failed_scan()).unwrap();
    fs::rename(&away, &fx.root_dir).unwrap();
    tx.send(failed_scan()).unwrap();
    assert!(
        wait_for(Duration::from_secs(60), || {
            count(&fx.lib, AnalysisState::Categorized) == 12
        }),
        "{:?}",
        state_counts(&fx.lib)
    );
    assert!(checks.try_recv().is_err());
    pipeline.stop();
}

/// An fstab or NFS mount leaves its empty mount point behind.
#[test]
fn unmounting_a_drive_with_a_persistent_mount_point_fails_nothing() {
    const N: usize = 120;
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, N);
    let drive = Drive::new(fx);
    drive.rescan();
    assert!(wait_for(Duration::from_secs(60), || {
        count(&drive.fx.lib, AnalysisState::Listed) < N - 5
    }));
    drive.unplug();
    fs::create_dir(&drive.fx.root_dir).unwrap();
    drive.await_state(RootState::Offline);
    drive.await_idle();
    let counts = state_counts(&drive.fx.lib);
    assert_eq!(counts.get(&AnalysisState::Failed), None, "{counts:?}");
    assert_eq!(counts.get(&AnalysisState::Missing), None, "{counts:?}");

    fs::remove_dir(&drive.fx.root_dir).unwrap();
    drive.replug();
    drive.await_state(RootState::Available);
    drive.await_categorized(N);
    drive.stop();
}

#[test]
fn samples_of_a_removed_root_are_dropped_from_the_queue() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 60);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    pipeline.enqueue_pending().unwrap();
    // The rows stay: deleting them can take minutes on a large library.
    fx.lib.mark_root_removed(fx.root).unwrap();
    assert!(
        wait_for(Duration::from_secs(20), || pipeline.is_idle()),
        "the workers spin: {:?}",
        state_counts(&fx.lib)
    );
    let counts = state_counts(&fx.lib);
    assert_eq!(counts.get(&AnalysisState::Failed), None, "{counts:?}");
    assert_eq!(pipeline.enqueue_pending().unwrap(), 0, "nor queued again");
    pipeline.stop();
}

/// v0.1.0 marked every waiting sample of an unplugged drive as failed.
#[test]
fn read_failures_of_an_earlier_version_are_retried_when_the_root_is_available() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 12);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let reason = |i: usize, rel: &str| match i % 3 {
        0 => "decode error: io: Device not configured (os error 6)".to_string(),
        _ => format!(
            "cannot read {}: No such file or directory (os error 2)",
            fx.root_dir.join(rel).display()
        ),
    };
    for (i, rel) in rels.iter().enumerate() {
        let id = sample_at(&fx.lib, fx.root, rel);
        let state = AnalysisState::Failed;
        fx.lib
            .set_analysis_state(id, state, Some(&reason(i, rel)))
            .unwrap();
    }
    // A file that cannot be decoded stays failed.
    let broken = sample_at(&fx.lib, fx.root, &rels[0]);
    let decode = "decode error: io: end of stream";
    fx.lib
        .set_analysis_state(broken, AnalysisState::Failed, Some(decode))
        .unwrap();

    let drive = Drive::new(fx);
    drive.unplug();
    drive.rescan();
    drive.await_idle();
    assert_eq!(count(&drive.fx.lib, AnalysisState::Failed), 12);

    drive.replug();
    drive.rescan();
    drive.await_categorized(11);
    let s = drive.fx.lib.get_sample(broken).unwrap().unwrap();
    assert_eq!(s.failure_reason.as_deref(), Some(decode));
    drive.stop();
}

#[test]
fn a_file_that_cannot_be_read_in_an_available_root_fails_until_it_is_back() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 12);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let id = sample_at(&fx.lib, fx.root, &rels[3]);
    let (file, aside) = (fx.root_dir.join(&rels[3]), fx.root_dir.join("aside.tmp"));
    fs::rename(&file, &aside).unwrap();

    let drive = Drive::new(fx);
    drive.pipeline.enqueue_pending().unwrap();
    drive.await_categorized(11);
    drive.await_idle();
    let s = drive.fx.lib.get_sample(id).unwrap().unwrap();
    assert_eq!(s.analysis_state, AnalysisState::Failed);
    assert!(s.failure_reason.unwrap().starts_with("cannot read"));

    // Gone as far as the scanner is concerned, then back.
    drive.rescan();
    assert_eq!(count(&drive.fx.lib, AnalysisState::Missing), 1);
    fs::rename(&aside, &file).unwrap();
    drive.rescan();
    drive.await_categorized(12);
    drive.stop();
}

#[test]
fn a_file_moved_before_its_analysis_is_analyzed_at_its_new_place() {
    let fx = fixture();
    let rels = write_seeded_clips(&fx.root_dir, 12);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let id = sample_at(&fx.lib, fx.root, &rels[3]);
    let moved = RelPath::new("Leads/lead_moved.wav");
    fs::rename(fx.root_dir.join(&rels[3]), fx.root_dir.join(moved.as_str())).unwrap();

    let (tx, scan_rx) = std::sync::mpsc::channel();
    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    let _events = pipeline.attach_scanner(scan_rx);
    pipeline.enqueue_pending().unwrap();
    assert!(wait_for(Duration::from_secs(60), || {
        count(&fx.lib, AnalysisState::Failed) == 1
    }));

    // The watcher reconciles just the two paths, the old one first.
    let mut emit = |event| tx.send(event).unwrap();
    for rel in [&RelPath::new(&rels[3]), &moved] {
        reconcile_path(&fx.lib, fx.root, rel, &mut emit).unwrap();
    }
    assert!(
        wait_for(Duration::from_secs(60), || {
            count(&fx.lib, AnalysisState::Categorized) == 12
        }),
        "{:?}",
        state_counts(&fx.lib)
    );
    assert_eq!(sample_at(&fx.lib, fx.root, moved.as_str()), id);
    pipeline.stop();
}

#[test]
fn a_copy_in_an_available_root_is_analyzed_while_the_other_root_is_offline() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 8);
    reconcile_root(&fx.lib, fx.root).unwrap();
    let second = fx.root_dir.with_file_name("Copies");
    write_seeded_clips(&second, 8);
    let second = fx.lib.add_root(&second).unwrap();
    assert_eq!(reconcile_root(&fx.lib, second).unwrap().duplicated, 8);

    let drive = Drive::new(fx);
    drive.unplug();
    drive.watcher.startup().unwrap();
    drive.await_categorized(8);
    drive.stop();
}

// ---------------------------------------------------------------------------
// Loudness of short clips in libraries from v0.1.0
// ---------------------------------------------------------------------------

#[test]
fn missing_loudness_of_short_clips_is_filled_in_without_analyzing_again() {
    let fx = fixture();
    let mut ids = Vec::new();
    for i in 0..5 {
        let rel = format!("Misc/{i}.wav");
        fs::create_dir_all(fx.root_dir.join("Misc")).unwrap();
        // The last one is silent and must stay without a loudness.
        let amp = if i == 4 { 0.0 } else { 0.5 };
        let samples = sine(300.0 + f64::from(i), amp, 0.1, RATE);
        write_wav(&fx.root_dir.join(&rel), RATE, &samples);
        reconcile_root(&fx.lib, fx.root).unwrap();
        ids.push(sample_at(&fx.lib, fx.root, &rel));
    }
    let mut sentinel = vec![0.0f32; VECTOR_DIM];
    sentinel[0] = 1.0;
    let mut expected = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let d = analyze_descriptors(&fx.root_dir.join(format!("Misc/{i}.wav"))).unwrap();
        expected.push(d.loudness_lufs);
        let mut old = d.to_db();
        old.loudness_lufs = None;
        old.bpm = Some(999.0);
        fx.lib
            .set_descriptors(*id, Some(d.duration_secs), &old)
            .unwrap();
        fx.lib.store_vector(*id, &sentinel).unwrap();
        fx.lib.set_prediction(*id, Some("kick"), 0.9).unwrap();
    }
    assert_eq!(expected.iter().flatten().count(), 4);
    let stored = |lib: &Library| -> Vec<Option<f64>> {
        ids.iter()
            .map(|id| lib.get_sample(*id).unwrap().unwrap())
            .map(|s| s.descriptors.loudness_lufs)
            .collect()
    };

    let drive = Drive::new(fx);
    drive.unplug();
    drive.rescan();
    drive.replug();
    drive.rescan();
    assert!(
        wait_for(Duration::from_secs(20), || stored(&drive.fx.lib)
            == expected),
        "{:?}, expected {expected:?}",
        stored(&drive.fx.lib)
    );
    // Nor did they have tones, which even a silent file gets.
    let without_tone = || drive.fx.lib.samples_without_tone(drive.fx.root).unwrap();
    assert!(
        wait_for(Duration::from_secs(20), || without_tone().is_empty()),
        "{:?}",
        without_tone()
    );
    for id in &ids {
        let s = drive.fx.lib.get_sample(*id).unwrap().unwrap();
        assert_eq!(s.analysis_state, AnalysisState::Categorized);
        assert_eq!(s.category.as_deref(), Some("kick"));
        assert_eq!(s.descriptors.bpm, Some(999.0), "descriptors recomputed");
        let vector = drive.fx.lib.get_vector(*id).unwrap().unwrap();
        assert_eq!(vector, sentinel, "embedding recomputed");
    }
    drive.stop();
}

// ---------------------------------------------------------------------------
// Priority (AE10)
// ---------------------------------------------------------------------------

#[test]
fn prioritized_sample_goes_ahead_of_the_queue() {
    let fx = fixture();
    // Four slow loops (tempo and key estimation) listed before one fast kick.
    // The loops are reconciled first and the kick in a second pass so the
    // kick gets the highest id whatever order the walker visits directories
    // in (it differs between platforms).
    for (i, bpm) in [100.0, 110.0, 120.0, 130.0].into_iter().enumerate() {
        let full = fx.root_dir.join(format!("Loops/loop_{i}.wav"));
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        write_wav(&full, RATE, &drum_loop(bpm, RATE));
    }
    reconcile_root(&fx.lib, fx.root).unwrap();
    let kick_path = fx.root_dir.join("Zz/kick_last.wav");
    fs::create_dir_all(kick_path.parent().unwrap()).unwrap();
    write_wav(&kick_path, RATE, &kick(RATE, 0.5));
    reconcile_root(&fx.lib, fx.root).unwrap();
    let kick_id = sample_at(&fx.lib, fx.root, "Zz/kick_last.wav");
    let ids: Vec<SampleId> = all_samples(&fx.lib).iter().map(|s| s.id).collect();
    assert_eq!(ids.iter().max(), Some(&kick_id), "kick is listed last");

    let (pipeline, _rx) = Pipeline::start(Arc::clone(&fx.lib), config(1)).unwrap();
    pipeline.prioritize(kick_id).unwrap();
    pipeline.enqueue_pending().unwrap();

    let reached = wait_for(Duration::from_secs(30), || {
        let s = fx.lib.get_sample(kick_id).unwrap().unwrap().analysis_state;
        matches!(s, AnalysisState::Embedded | AnalysisState::Categorized)
    });
    let listed_loops = count(&fx.lib, AnalysisState::Listed);
    pipeline.stop();
    assert!(reached, "kick never embedded: {:?}", state_counts(&fx.lib));
    assert!(
        listed_loops >= 2,
        "kick was embedded only after the loops ({listed_loops} loops still listed)"
    );
}

// ---------------------------------------------------------------------------
// Scanner wiring
// ---------------------------------------------------------------------------

#[test]
fn scan_events_feed_the_pipeline_and_are_forwarded() {
    let fx = fixture();
    write_seeded_clips(&fx.root_dir, 8);

    let (watcher, scan_rx) = Watcher::start(Arc::clone(&fx.lib)).unwrap();
    let (pipeline, _progress) = Pipeline::start(Arc::clone(&fx.lib), config(2)).unwrap();
    let forwarded = pipeline.attach_scanner(scan_rx);

    let report = watcher.reconcile_now(fx.root).unwrap();
    assert_eq!(report.added, 8);
    assert!(
        wait_for(Duration::from_secs(60), || {
            count(&fx.lib, AnalysisState::Categorized) == 8
        }),
        "{:?}",
        state_counts(&fx.lib)
    );
    let mut observed = 0;
    let mut reconciled = 0;
    while let Ok(ev) = forwarded.recv_timeout(Duration::from_millis(200)) {
        match ev {
            ScanEvent::Observed { .. } => observed += 1,
            ScanEvent::RootReconciled { .. } => reconciled += 1,
            _ => {}
        }
    }
    assert_eq!(observed, 8, "scan events are still delivered to the app");
    assert_eq!(reconciled, 1);
    watcher.stop();
    pipeline.stop();
}
