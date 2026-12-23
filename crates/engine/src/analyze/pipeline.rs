//! The background analysis pipeline (U8, KTD12, R9, R11, R22).
//!
//! Samples move `Listed -> Described -> Embedded -> Categorized` on a fixed
//! pool of worker threads plus one dedicated embedding thread:
//!
//! - Workers run the descriptors stage and, once a vector exists, the
//!   category stage. Each stage is one transactional commit
//!   ([`Library::commit_descriptors`], [`Library::set_prediction`]), so a
//!   crash resumes from the last committed stage and nothing already
//!   committed is recomputed (AE1).
//! - The embedding thread owns the ONNX Runtime session (one intra-op
//!   thread so it does not oversubscribe the workers), drains `Described`
//!   samples in batches of up to [`MAX_BATCH`], and commits each vector on
//!   its own ([`Library::commit_vector`]).
//! - Failures land in `Failed` with a reason; the store re-lists a failed
//!   sample only when its size or mtime changes, and the scanner then
//!   reports it again through [`Pipeline::notify`].
//! - [`Pipeline::prioritize`] pushes one sample to the front of every lane
//!   it still has to pass through ("analyze now", AE10).
//! - Progress is emitted per root at most once per
//!   [`PipelineConfig::progress_interval`].
//! - [`Pipeline::stop`] cancels between stages and joins every thread.
//!
//! The stage functions themselves (`analyze_descriptors`, `Embedder`,
//! `CategoryHead`) are unchanged; this module only orchestrates them.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::category::{assemble_features, recategorize, CategoryHead, TrainingSet};
use super::decode::decode_mono;
use super::descriptors::analyze_descriptors;
use super::embedding::{default_model_path, Embedder, MAX_BATCH, WINDOW_SECS};
use super::queue::{Queue, Stage, Work};
use super::taxonomy::Category;
use super::train::TrainConfig;
use super::AnalyzeError;
use crate::db::{self, AnalysisState, Library, ObserveOutcome, SampleId};
use crate::progress::{Progress, DEFAULT_PROGRESS_INTERVAL};
use crate::scan::ScanEvent;

/// A category head is seeded from the library once at least this many
/// labeled (corrected or keyword-seeded) embedded samples exist. Until then
/// samples wait in `Embedded`, or end up uncategorized when indexing is over.
pub const MIN_SEED_ROWS: usize = 8;

/// Minimum spacing between two attempts to seed a head from the library
/// (each attempt scans every stored vector).
pub const SEED_TRAIN_RETRY: Duration = Duration::from_secs(1);

/// Whether a head trained when the library held `then` embedded samples is
/// out of date now that it holds `now`. While indexing runs the head is
/// refreshed each time the library doubles, which keeps the total training
/// work proportional to the final size; once the queue is idle, growth of a
/// fifth is enough. `then` is 0 for a head that was never fully applied.
fn head_outgrown(now: u64, then: u64, idle: bool) -> bool {
    now > 0 && (now >= then.saturating_mul(2) || (idle && now >= then + then.div_ceil(5)))
}

/// Errors from starting the pipeline.
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error(transparent)]
    Db(#[from] db::Error),
    /// The embedding model could not be loaded.
    #[error(transparent)]
    Model(#[from] AnalyzeError),
    #[error("cannot spawn analysis thread: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, PipelineError>;

/// Number of worker threads by default: cores minus one, at least one
/// (KTD12; the embedding thread and the app's own threads take the rest).
pub fn default_workers() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1))
}

/// Pipeline settings.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    /// Worker threads for the descriptors and category stages.
    pub workers: usize,
    /// The `mn10_as.onnx` file; see [`default_model_path`].
    pub model_path: PathBuf,
    /// Minimum spacing between progress events.
    pub progress_interval: Duration,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            workers: default_workers(),
            model_path: default_model_path(),
            progress_interval: DEFAULT_PROGRESS_INTERVAL,
        }
    }
}

/// State shared by every pipeline thread and handle.
struct Shared {
    lib: Arc<Library>,
    queue: Queue,
    head: RwLock<Option<Arc<CategoryHead>>>,
    /// Serializes training runs (the trainer thread and `retrain`).
    training: Mutex<()>,
    /// Wakes the trainer thread; sent when a sample reaches `Embedded`
    /// while no head exists, and on shutdown.
    trainer_wake: Sender<()>,
    /// Samples that reached `Embedded` since the last seeding attempt.
    embedded_since_attempt: AtomicUsize,
    /// Set whenever a sample changed state; the reporter clears it.
    dirty: AtomicBool,
    /// Times a head was applied to the library; see [`Progress::predictions`].
    predictions: AtomicU64,
}

/// A cheap, cloneable handle for feeding the pipeline from other threads
/// (the scanner bridge, the app's "analyze now" action).
#[derive(Clone)]
pub struct PipelineHandle(Arc<Shared>);

impl std::fmt::Debug for PipelineHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipelineHandle")
            .field("idle", &self.0.queue.is_idle())
            .finish()
    }
}

impl PipelineHandle {
    /// Queues every sample that is not in a terminal state, each at the
    /// stage after the one it last committed. Returns how many were newly
    /// queued (samples already queued or in flight are skipped).
    pub fn enqueue_pending(&self) -> db::Result<usize> {
        let sh = &self.0;
        let mut n = 0;
        for s in sh.lib.samples_in_states(&[
            AnalysisState::Listed,
            AnalysisState::Described,
            AnalysisState::Embedded,
        ])? {
            if let Some(stage) = stage_for(s.analysis_state) {
                if sh.queue.push(stage, s.id) {
                    n += 1;
                }
            }
        }
        Ok(n)
    }

    /// Queues one sample at its next stage (the scanner calls this for every
    /// file it observes). Terminal, unknown, already queued, and in-flight
    /// samples are ignored; returns whether the sample was queued.
    pub fn notify(&self, id: SampleId) -> db::Result<bool> {
        let sh = &self.0;
        let Some(s) = sh.lib.get_sample(id)? else {
            return Ok(false);
        };
        Ok(stage_for(s.analysis_state).is_some_and(|stage| sh.queue.push(stage, id)))
    }

    /// "Analyze now" (AE10): moves the sample to the front of its current
    /// lane and of every later one until it is categorized or failed.
    pub fn prioritize(&self, id: SampleId) -> db::Result<()> {
        self.0.queue.prioritize(id);
        self.notify(id)?;
        Ok(())
    }

    /// Reloads the persisted category head (after the app retrained it) and
    /// requeues every `Embedded` sample so it gets categorized.
    pub fn reload_head(&self) -> db::Result<()> {
        let head = CategoryHead::load(&self.0.lib)?;
        *write(&self.0.head) = head.map(Arc::new);
        self.requeue_embedded()
    }

    /// Trains a new head from the library's corrections and seeds, persists
    /// and installs it, and applies it to every embedded or categorized
    /// sample. Blocks until done (seconds on a large library).
    pub fn retrain(&self) -> db::Result<()> {
        let _guard = self.0.training.lock().unwrap_or_else(|e| e.into_inner());
        train_and_apply(&self.0, &TrainingSet::from_library(&self.0.lib)?)
    }

    /// See [`Progress::predictions`].
    pub fn predictions(&self) -> u64 {
        self.0.predictions.load(Ordering::Acquire)
    }

    /// True when nothing is queued or being processed.
    pub fn is_idle(&self) -> bool {
        self.0.queue.is_idle()
    }

    fn requeue_embedded(&self) -> db::Result<()> {
        requeue_embedded(&self.0)
    }

    /// Handles one scanner event: every observed sample is offered to the
    /// queue, and a finished reconcile requeues anything pending.
    fn on_scan_event(&self, event: &ScanEvent) {
        match event {
            ScanEvent::Observed { outcome, .. } => {
                let id = match *outcome {
                    ObserveOutcome::Added { sample }
                    | ObserveOutcome::Unchanged { sample }
                    | ObserveOutcome::Moved { sample }
                    | ObserveOutcome::Duplicate { sample } => sample,
                    ObserveOutcome::ContentChanged { new_sample, .. } => new_sample,
                };
                let _ = self.notify(id);
            }
            ScanEvent::RootReconciled { .. } => {
                let _ = self.enqueue_pending();
            }
            ScanEvent::RootState { .. } | ScanEvent::Missing { .. } | ScanEvent::Error { .. } => {}
        }
    }
}

/// The running pipeline: owns its threads. Dropping it without
/// [`stop`](Self::stop) cancels the queue and detaches the threads.
pub struct Pipeline {
    handle: PipelineHandle,
    workers: Vec<JoinHandle<()>>,
    embedder: Option<JoinHandle<()>>,
    trainer: Option<JoinHandle<()>>,
    reporter: Option<JoinHandle<()>>,
    reporter_stop: Sender<()>,
}

impl std::fmt::Debug for Pipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline")
            .field("workers", &self.workers.len())
            .field("idle", &self.handle.is_idle())
            .finish_non_exhaustive()
    }
}

impl Pipeline {
    /// Loads the embedding model and the persisted head, then starts the
    /// worker pool, the embedding thread, and the progress reporter. Nothing
    /// is queued until [`enqueue_pending`](Self::enqueue_pending) or
    /// [`notify`](Self::notify) is called.
    pub fn start(lib: Arc<Library>, cfg: PipelineConfig) -> Result<(Self, Receiver<Progress>)> {
        let embedder = Embedder::load(&cfg.model_path)?;
        let head = CategoryHead::load(&lib)?.map(Arc::new);
        let (trainer_wake, trainer_rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            lib,
            queue: Queue::new(),
            head: RwLock::new(head),
            training: Mutex::new(()),
            trainer_wake,
            embedded_since_attempt: AtomicUsize::new(0),
            dirty: AtomicBool::new(false),
            predictions: AtomicU64::new(0),
        });
        let mut workers = Vec::with_capacity(cfg.workers.max(1));
        for i in 0..cfg.workers.max(1) {
            let sh = Arc::clone(&shared);
            workers.push(
                std::thread::Builder::new()
                    .name(format!("analyze-worker-{i}"))
                    .spawn(move || worker_loop(&sh))?,
            );
        }
        let embed_thread = {
            let sh = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("analyze-embed".into())
                .spawn(move || embed_loop(&sh, embedder))?
        };
        let trainer = {
            let sh = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("analyze-trainer".into())
                .spawn(move || trainer_loop(&sh, trainer_rx))?
        };
        let (progress_tx, progress_rx) = mpsc::channel();
        let (reporter_stop, stop_rx) = mpsc::channel();
        let reporter = {
            let sh = Arc::clone(&shared);
            let interval = cfg.progress_interval;
            std::thread::Builder::new()
                .name("analyze-progress".into())
                .spawn(move || reporter_loop(&sh, interval, progress_tx, stop_rx))?
        };
        Ok((
            Self {
                handle: PipelineHandle(shared),
                workers,
                embedder: Some(embed_thread),
                trainer: Some(trainer),
                reporter: Some(reporter),
                reporter_stop,
            },
            progress_rx,
        ))
    }

    /// A cloneable handle that outlives borrows of the pipeline.
    pub fn handle(&self) -> PipelineHandle {
        self.handle.clone()
    }

    /// See [`PipelineHandle::enqueue_pending`].
    pub fn enqueue_pending(&self) -> db::Result<usize> {
        self.handle.enqueue_pending()
    }

    /// See [`PipelineHandle::notify`].
    pub fn notify(&self, id: SampleId) -> db::Result<bool> {
        self.handle.notify(id)
    }

    /// See [`PipelineHandle::prioritize`].
    pub fn prioritize(&self, id: SampleId) -> db::Result<()> {
        self.handle.prioritize(id)
    }

    /// See [`PipelineHandle::reload_head`].
    pub fn reload_head(&self) -> db::Result<()> {
        self.handle.reload_head()
    }

    /// See [`PipelineHandle::retrain`].
    pub fn retrain(&self) -> db::Result<()> {
        self.handle.retrain()
    }

    /// See [`PipelineHandle::is_idle`].
    pub fn is_idle(&self) -> bool {
        self.handle.is_idle()
    }

    /// Wires a scanner's event channel into the pipeline: every event is
    /// applied ([`PipelineHandle::notify`] for observed files,
    /// [`PipelineHandle::enqueue_pending`] after a reconcile) and then
    /// forwarded on the returned channel for the app. The bridge thread ends
    /// when the scanner's sender is dropped.
    pub fn attach_scanner(&self, events: Receiver<ScanEvent>) -> Receiver<ScanEvent> {
        let (tx, rx) = mpsc::channel();
        let handle = self.handle();
        // Not joined by `stop`: the bridge ends when the scanner does.
        std::thread::Builder::new()
            .name("analyze-scan-bridge".into())
            .spawn(move || {
                for event in events {
                    handle.on_scan_event(&event);
                    let _ = tx.send(event);
                }
            })
            .expect("spawn analyze-scan-bridge");
        rx
    }

    /// Cancels between stages and joins every thread. The current stage of
    /// each busy thread finishes and commits first, so the database is left
    /// consistent; a final progress event follows.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.handle.0.queue.cancel();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
        if let Some(e) = self.embedder.take() {
            let _ = e.join();
        }
        let _ = self.handle.0.trainer_wake.send(());
        if let Some(t) = self.trainer.take() {
            let _ = t.join();
        }
        let _ = self.reporter_stop.send(());
        if let Some(r) = self.reporter.take() {
            let _ = r.join();
        }
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        self.handle.0.queue.cancel();
        let _ = self.handle.0.trainer_wake.send(());
        let _ = self.reporter_stop.send(());
    }
}

// ---------------------------------------------------------------------------
// Threads
// ---------------------------------------------------------------------------

fn worker_loop(sh: &Shared) {
    while let Some(Work { stage, id }) = sh.queue.pop_worker() {
        let next = catch_unwind(AssertUnwindSafe(|| match stage {
            Stage::Descriptors => describe(sh, id),
            Stage::Category => categorize(sh, id),
            Stage::Embedding => route_by_state(sh, id),
        }))
        .unwrap_or_else(|_| {
            fail(sh, id, &format!("{} stage panicked", stage_name(stage)));
            None
        });
        sh.queue.finish(id, next);
        sh.dirty.store(true, Ordering::Release);
    }
}

fn embed_loop(sh: &Shared, mut embedder: Embedder) {
    while let Some(batch) = sh.queue.pop_embed_batch(MAX_BATCH) {
        let mut results: Vec<(SampleId, Option<Stage>)> = Vec::with_capacity(batch.len());
        let mut ids = Vec::new();
        let mut clips = Vec::new();
        for id in batch {
            match present_path(sh, id) {
                None => results.push((id, route_by_state(sh, id))),
                Some(path) => match decode_mono(&path, Some(WINDOW_SECS)) {
                    Ok(clip) => {
                        ids.push(id);
                        clips.push(clip);
                    }
                    Err(e) => {
                        fail(sh, id, &e.to_string());
                        results.push((id, None));
                    }
                },
            }
        }
        if !clips.is_empty() {
            match embedder.embed_batch(&clips) {
                Ok(embeddings) => {
                    for (id, e) in ids.iter().zip(&embeddings) {
                        results.push((*id, commit_embedding(sh, *id, &e.features)));
                    }
                }
                // The batch as a whole failed: retry one at a time so one bad
                // clip does not take its neighbours down with it.
                Err(_) => {
                    for (id, clip) in ids.iter().zip(&clips) {
                        let next = match embedder.embed_batch(std::slice::from_ref(clip)) {
                            Ok(mut e) if !e.is_empty() => {
                                commit_embedding(sh, *id, &e.remove(0).features)
                            }
                            Ok(_) => {
                                fail(sh, *id, "embedding model returned no output");
                                None
                            }
                            Err(e) => {
                                fail(sh, *id, &e.to_string());
                                None
                            }
                        };
                        results.push((*id, next));
                    }
                }
            }
        }
        for (id, next) in results {
            sh.queue.finish(id, next);
        }
        sh.dirty.store(true, Ordering::Release);
    }
}

/// Keeps the category head in step with the library. The first head is
/// seeded once [`MIN_SEED_ROWS`] labeled samples are embedded, so early
/// samples get a category at once; it has only seen the first folder or two,
/// so it is retrained and reapplied as the library outgrows it (see
/// [`head_outgrown`]). Woken by the embedding stage while no head exists and
/// otherwise by the timeout; attempts are spaced by [`SEED_TRAIN_RETRY`] and
/// skipped when nothing was embedded since the last check.
fn trainer_loop(sh: &Shared, wake: Receiver<()>) {
    let mut last_attempt: Option<Instant> = None;
    // Start pending: a stored head may predate most of the library.
    let mut pending = true;
    while !matches!(
        wake.recv_timeout(SEED_TRAIN_RETRY),
        Err(RecvTimeoutError::Disconnected)
    ) {
        if sh.queue.is_cancelled() {
            break;
        }
        if last_attempt.is_some_and(|t| t.elapsed() < SEED_TRAIN_RETRY) {
            continue;
        }
        // Read before the counter: anything embedded after this check is
        // seen by the next one.
        let idle = sh.queue.is_idle();
        pending |= sh.embedded_since_attempt.swap(0, Ordering::AcqRel) > 0;
        if !pending {
            continue;
        }
        last_attempt = Some(Instant::now());
        refresh_head(sh, idle);
        // While indexing runs keep checking, so the final idle check happens.
        pending = !idle;
    }
}

fn reporter_loop(sh: &Shared, interval: Duration, tx: Sender<Progress>, stop: Receiver<()>) {
    let mut last_emit: Option<Instant> = None;
    let emit = |last_emit: &mut Option<Instant>| {
        if let Ok(roots) = sh.lib.analysis_progress() {
            let now = Instant::now();
            *last_emit = Some(now);
            let _ = tx.send(Progress {
                roots,
                predictions: sh.predictions.load(Ordering::Acquire),
                at: now,
            });
        }
    };
    // A stop signal (or a dropped sender) ends the loop; a timeout is a tick.
    while let Err(RecvTimeoutError::Timeout) = stop.recv_timeout(interval) {
        if sh.dirty.swap(false, Ordering::AcqRel) {
            emit(&mut last_emit);
        }
    }
    // Final snapshot after the workers have stopped, still no closer than
    // one interval to the previous event.
    if sh.dirty.swap(false, Ordering::AcqRel) {
        if let Some(last) = last_emit {
            let since = last.elapsed();
            if since < interval {
                std::thread::sleep(interval - since);
            }
        }
        emit(&mut last_emit);
    }
}

// ---------------------------------------------------------------------------
// Stages
// ---------------------------------------------------------------------------

/// The stage a sample in `state` has to run next; `None` for terminal states.
fn stage_for(state: AnalysisState) -> Option<Stage> {
    match state {
        AnalysisState::Listed => Some(Stage::Descriptors),
        AnalysisState::Described => Some(Stage::Embedding),
        AnalysisState::Embedded => Some(Stage::Category),
        AnalysisState::Categorized | AnalysisState::Failed | AnalysisState::Missing => None,
    }
}

fn stage_name(stage: Stage) -> &'static str {
    match stage {
        Stage::Descriptors => "descriptors",
        Stage::Embedding => "embedding",
        Stage::Category => "category",
    }
}

/// Re-reads the sample's state (after a commit that did not apply because
/// the state changed underneath) and routes it accordingly.
fn route_by_state(sh: &Shared, id: SampleId) -> Option<Stage> {
    sh.lib
        .get_sample(id)
        .ok()
        .flatten()
        .and_then(|s| stage_for(s.analysis_state))
}

/// Marks a sample failed with a reason unless it already left the
/// non-terminal states (a concurrent scan may have made it missing).
fn fail(sh: &Shared, id: SampleId, reason: &str) {
    let Ok(Some(s)) = sh.lib.get_sample(id) else {
        return;
    };
    if stage_for(s.analysis_state).is_some() {
        let _ = sh
            .lib
            .set_analysis_state(id, AnalysisState::Failed, Some(reason));
    }
}

/// The sample's first present path on disk, if any.
fn present_path(sh: &Shared, id: SampleId) -> Option<PathBuf> {
    let paths = sh.lib.paths_for_sample(id).ok()?;
    let entry = paths.into_iter().find(|p| p.present)?;
    sh.lib.full_path(entry.root_id, &entry.rel_path).ok()
}

fn describe(sh: &Shared, id: SampleId) -> Option<Stage> {
    let Some(path) = present_path(sh, id) else {
        return route_by_state(sh, id);
    };
    match analyze_descriptors(&path) {
        Ok(d) => match sh
            .lib
            .commit_descriptors(id, Some(d.duration_secs), &d.to_db())
        {
            Ok(true) => Some(Stage::Embedding),
            Ok(false) => route_by_state(sh, id),
            Err(e) => {
                fail(sh, id, &format!("cannot store descriptors: {e}"));
                None
            }
        },
        Err(e) => {
            fail(sh, id, &e.to_string());
            None
        }
    }
}

fn commit_embedding(sh: &Shared, id: SampleId, features: &[f32]) -> Option<Stage> {
    match sh.lib.commit_vector(id, features) {
        Ok(true) => {
            sh.embedded_since_attempt.fetch_add(1, Ordering::AcqRel);
            if current_head(sh).is_none() {
                let _ = sh.trainer_wake.send(());
            }
            Some(Stage::Category)
        }
        Ok(false) => route_by_state(sh, id),
        Err(e) => {
            fail(sh, id, &format!("cannot store vector: {e}"));
            None
        }
    }
}

fn categorize(sh: &Shared, id: SampleId) -> Option<Stage> {
    // No head yet: the sample waits in `Embedded`; the trainer thread
    // requeues it once a head is seeded, or the app after a reload.
    let head = current_head(sh)?;
    let s = match sh.lib.get_sample(id) {
        Ok(Some(s)) => s,
        _ => return None,
    };
    if s.analysis_state != AnalysisState::Embedded {
        return stage_for(s.analysis_state);
    }
    let vector = match sh.lib.get_vector(id) {
        Ok(Some(v)) => v,
        Ok(None) => {
            // Embedded without a vector: redo the embedding stage.
            let _ = sh
                .lib
                .set_analysis_state(id, AnalysisState::Described, None);
            return Some(Stage::Embedding);
        }
        Err(e) => {
            fail(sh, id, &format!("cannot read vector: {e}"));
            return None;
        }
    };
    let p = head.predict(&assemble_features(&vector, s.duration, &s.descriptors));
    if let Err(e) = sh.lib.set_prediction(
        id,
        p.category.map(Category::as_str),
        f64::from(p.confidence),
    ) {
        fail(sh, id, &format!("cannot store category: {e}"));
    }
    None
}

fn current_head(sh: &Shared) -> Option<Arc<CategoryHead>> {
    sh.head
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Arc::clone)
}

/// Trains and applies a head when there is none or the stored one is
/// outgrown, provided [`MIN_SEED_ROWS`] labeled samples exist; without them
/// an idle library is finished uncategorized. Serialized
/// with [`PipelineHandle::retrain`].
fn refresh_head(sh: &Shared, idle: bool) {
    let _guard = sh.training.lock().unwrap_or_else(|e| e.into_inner());
    let (Ok(now), Ok(then)) = (sh.lib.embedded_count(), sh.lib.vectors_at_training()) else {
        return;
    };
    if current_head(sh).is_some() && !head_outgrown(now, then, idle) {
        return;
    }
    let result = TrainingSet::from_library(&sh.lib).and_then(|set| {
        if set.len() >= MIN_SEED_ROWS {
            train_and_apply(sh, &set)
        } else if idle && current_head(sh).is_none() {
            finish_uncertain(sh)
        } else {
            Ok(())
        }
    });
    if let Err(e) = result {
        eprintln!("[engine] category head refresh failed: {e}");
    }
}

/// Finishes the samples waiting in `Embedded` without a category. With
/// nothing left to index and too few recognizable names to seed a head, they
/// would otherwise count as waiting for good. The first head, once there is
/// one, is applied to them like to every other sample.
fn finish_uncertain(sh: &Shared) -> db::Result<()> {
    let waiting = sh.lib.samples_in_states(&[AnalysisState::Embedded])?;
    if waiting.is_empty() {
        return Ok(());
    }
    let none: Vec<_> = waiting.iter().map(|s| (s.id, None, 0.0)).collect();
    sh.lib.set_predictions(&none)?;
    sh.predictions.fetch_add(1, Ordering::AcqRel);
    sh.dirty.store(true, Ordering::Release);
    Ok(())
}

/// Trains, persists, and installs a head, then applies it to the whole
/// library. The caller holds the training lock. When a shutdown interrupts
/// the last step the head stays unmarked, so the next start redoes it.
fn train_and_apply(sh: &Shared, set: &TrainingSet) -> db::Result<()> {
    let embedded = sh.lib.embedded_count()?;
    let head = Arc::new(CategoryHead::train_next(
        &sh.lib,
        set,
        &TrainConfig::default(),
    )?);
    head.save(&sh.lib)?;
    *write(&sh.head) = Some(Arc::clone(&head));
    let applied = recategorize(&sh.lib, &head, || !sh.queue.is_cancelled())?;
    // Samples that found no head at the category stage are waiting in
    // `Embedded`, some possibly since the pass above took its snapshot.
    requeue_embedded(sh)?;
    if applied.is_some() {
        sh.lib.mark_head_applied(embedded)?;
    }
    sh.predictions.fetch_add(1, Ordering::AcqRel);
    sh.dirty.store(true, Ordering::Release);
    Ok(())
}

fn requeue_embedded(sh: &Shared) -> db::Result<()> {
    for s in sh.lib.samples_in_states(&[AnalysisState::Embedded])? {
        sh.queue.push(Stage::Category, s.id);
    }
    Ok(())
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_is_outgrown_by_doubling_or_by_a_fifth_when_idle() {
        assert!(!head_outgrown(0, 0, true), "nothing embedded");
        assert!(head_outgrown(9, 0, false), "never applied");
        assert!(!head_outgrown(199, 100, false));
        assert!(head_outgrown(200, 100, false));
        assert!(!head_outgrown(119, 100, true));
        assert!(head_outgrown(120, 100, true));
        assert!(!head_outgrown(1, 1, true), "nothing new, nothing to do");
        assert!(!head_outgrown(50, 100, true), "library shrank");
    }
}
