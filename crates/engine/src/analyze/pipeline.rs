//! The background analysis pipeline (U8, KTD12, R9, R11, R22).
//!
//! Samples move `Listed -> Described -> Embedded -> Categorized` on a fixed
//! pool of worker threads plus one dedicated embedding thread:
//!
//! - Workers run the descriptors stage and, once a vector exists, the
//!   category stage. Each stage is one transactional commit
//!   ([`Library::commit_descriptors`], [`Library::set_predictions`]), so a
//!   crash resumes from the last committed stage and nothing already
//!   committed is recomputed (AE1).
//! - The embedding thread owns the ONNX Runtime session (one intra-op
//!   thread so it does not oversubscribe the workers), drains `Described`
//!   samples in batches of up to [`MAX_BATCH`], and commits each vector on
//!   its own ([`Library::commit_vector`]).
//! - Failures land in `Failed` with a reason; the store re-lists a failed
//!   sample only when its size or mtime changes, and the scanner then
//!   reports it again through [`Pipeline::notify`].
//! - An unreachable root is not a failure: its samples keep their state and
//!   leave the queue, the scanner is told to look at the root
//!   ([`Pipeline::report_unreachable_roots`]), and they are queued again when
//!   it finds the root back. Samples that failed because their file could not
//!   be read are retried at that point too.
//! - Libraries from v0.1.0 have no loudness for clips under 400 ms. A
//!   backfill thread measures those of each root the scanner reports
//!   available; nothing else about them is analyzed again.
//! - Libraries from before v0.5.0 have no tones. The same thread adds them,
//!   on a few threads of its own.
//! - [`Pipeline::prioritize`] pushes one sample to the front of every lane
//!   it still has to pass through ("analyze now", AE10).
//! - Progress is emitted per root at most once per
//!   [`PipelineConfig::progress_interval`].
//! - [`Pipeline::stop`] cancels between stages and joins every thread.
//!
//! The stage functions themselves (`analyze_descriptors`, `Embedder`,
//! `CategoryHead`) are unchanged; this module only orchestrates them.

use std::collections::HashSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::category::{assemble_features, recategorize, CategoryHead, TrainingSet};
use super::decode::{decode_mono, Mono};
use super::descriptors::{analyze_descriptors, measure_loudness};
use super::embedding::{default_model_path, Embedder, Embedding, MAX_BATCH, WINDOW_SECS};
use super::queue::{Queue, Stage, Work};
use super::taxonomy::Category;
use super::tone::Tone;
use super::train::TrainConfig;
use super::AnalyzeError;
use crate::db::{self, AnalysisState, Library, ObserveOutcome, Root, RootId, RootState, SampleId};
use crate::progress::{Progress, DEFAULT_PROGRESS_INTERVAL};
use crate::scan::{is_offline, ScanEvent};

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

/// Errors from starting the pipeline or retraining its category head.
#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error(transparent)]
    Db(#[from] db::Error),
    /// The embedding model could not be loaded.
    #[error(transparent)]
    Model(#[from] AnalyzeError),
    #[error("cannot spawn analysis thread: {0}")]
    Io(#[from] std::io::Error),
    /// Every labeled sample is in the same category, or there are none.
    #[error(
        "retraining needs examples from at least two categories: \
         set the category of a sample of another kind, then retrain"
    )]
    TooFewCategories,
    /// Training diverged; the previous head stays in use.
    #[error("retraining produced unusable numbers; the previous categories were kept")]
    UnusableHead,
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

type RootChecker = Box<dyn Fn(RootId) + Send>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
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
    /// Asks the backfill thread to go over a root; `None` wakes it to stop.
    backfill: Sender<Option<RootId>>,
    /// Samples being processed that turned out to be out of reach.
    set_aside: Mutex<HashSet<SampleId>>,
    /// See [`Pipeline::report_unreachable_roots`].
    root_checker: Mutex<Option<RootChecker>>,
    /// Roots passed to it that were not reconciled since.
    reported: Mutex<HashSet<RootId>>,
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
    /// stage after the one it last committed, except those whose file is
    /// needed but only in offline roots. Returns how many were newly
    /// queued (samples already queued or in flight are skipped).
    pub fn enqueue_pending(&self) -> db::Result<usize> {
        enqueue_pending(&self.0)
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
    /// sample. Blocks until done (seconds on a large library). Fails without
    /// changing anything when the labels cover fewer than two categories.
    pub fn retrain(&self) -> Result<()> {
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
    /// queue, and anything pending is requeued when a root returns and when a
    /// reconcile is finished. All of them retry read failures first: the file
    /// was just seen. Returns what to report if the requeueing fails.
    fn on_scan_event(&self, event: &ScanEvent) -> Option<ScanEvent> {
        let sh = &self.0;
        match event {
            ScanEvent::Observed { root, outcome, .. } => {
                let id = match *outcome {
                    ObserveOutcome::Added { sample }
                    | ObserveOutcome::Unchanged { sample }
                    | ObserveOutcome::Moved { sample }
                    | ObserveOutcome::Duplicate { sample } => sample,
                    ObserveOutcome::ContentChanged { new_sample, .. } => new_sample,
                };
                // A new sample cannot have failed, and a first scan is all new.
                if !matches!(outcome, ObserveOutcome::Added { .. }) {
                    let _ = sh.lib.retry_read_failures(*root, Some(id));
                }
                let _ = self.notify(id);
            }
            ScanEvent::RootReconciled { root, report } => {
                let available = report.state == RootState::Available;
                if available {
                    let _ = sh.backfill.send(Some(*root));
                }
                return self.requeue(*root, available);
            }
            // The scan has only begun, but may yet end with an error.
            ScanEvent::RootState {
                root,
                state: RootState::Available,
            } => return self.requeue(*root, true),
            // Offline roots are counted apart.
            ScanEvent::RootState { .. } => sh.dirty.store(true, Ordering::Release),
            // If this was the scan that samples set aside are waiting for,
            // no other event follows. The root stays reported: a scan that
            // fails every time must not be asked for again and again.
            ScanEvent::Error {
                root: Some(root), ..
            } if lock(&sh.reported).contains(root) => {
                return self.enqueue_pending().err().map(|e| not_queued(*root, &e));
            }
            ScanEvent::Missing { .. } | ScanEvent::Error { .. } => {}
        }
        None
    }

    /// Queues whatever is pending now that `root` has been looked at.
    fn requeue(&self, root: RootId, available: bool) -> Option<ScanEvent> {
        let sh = &self.0;
        let retried = match available {
            true => sh.lib.retry_read_failures(root, None),
            false => Ok(0),
        };
        // First, so that a sample found out of reach from here on reports its
        // root again.
        lock(&sh.reported).remove(&root);
        let queued = self.enqueue_pending();
        sh.dirty.store(true, Ordering::Release);
        retried.and(queued).err().map(|e| not_queued(root, &e))
    }
}

fn not_queued(root: RootId, error: &db::Error) -> ScanEvent {
    ScanEvent::Error {
        root: Some(root),
        message: format!(
            "waiting samples were not queued for analysis: {error}; \
             rescan the folder to try again"
        ),
    }
}

/// The running pipeline: owns its threads. Dropping it without
/// [`stop`](Self::stop) cancels the queue and detaches the threads.
pub struct Pipeline {
    handle: PipelineHandle,
    workers: Vec<JoinHandle<()>>,
    embedder: Option<JoinHandle<()>>,
    trainer: Option<JoinHandle<()>>,
    backfill: Option<JoinHandle<()>>,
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
        Self::start_with(lib, cfg, embedder)
    }

    fn start_with(
        lib: Arc<Library>,
        cfg: PipelineConfig,
        model: impl EmbedModel,
    ) -> Result<(Self, Receiver<Progress>)> {
        CategoryHead::withdraw_one_sided(&lib)?;
        let head = CategoryHead::load(&lib)?.map(Arc::new);
        let (trainer_wake, trainer_rx) = mpsc::channel();
        let (backfill, backfill_rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            lib,
            queue: Queue::new(),
            head: RwLock::new(head),
            training: Mutex::new(()),
            trainer_wake,
            backfill,
            set_aside: Mutex::default(),
            root_checker: Mutex::default(),
            reported: Mutex::default(),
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
                .spawn(move || embed_loop(&sh, model))?
        };
        let trainer = {
            let sh = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("analyze-trainer".into())
                .spawn(move || trainer_loop(&sh, trainer_rx))?
        };
        let backfill = {
            let sh = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("analyze-backfill".into())
                .spawn(move || backfill_loop(&sh, backfill_rx))?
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
                backfill: Some(backfill),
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
    pub fn retrain(&self) -> Result<()> {
        self.handle.retrain()
    }

    /// See [`PipelineHandle::is_idle`].
    pub fn is_idle(&self) -> bool {
        self.handle.is_idle()
    }

    /// Wires a scanner's event channel into the pipeline: every event is
    /// applied ([`PipelineHandle::notify`] for observed files,
    /// [`PipelineHandle::enqueue_pending`] after a reconcile) and then
    /// forwarded on the returned channel for the app, followed by an error
    /// event if samples could not be queued. The bridge thread ends
    /// when the scanner's sender is dropped.
    pub fn attach_scanner(&self, events: Receiver<ScanEvent>) -> Receiver<ScanEvent> {
        let (tx, rx) = mpsc::channel();
        let handle = self.handle();
        // Not joined by `stop`: the bridge ends when the scanner does.
        std::thread::Builder::new()
            .name("analyze-scan-bridge".into())
            .spawn(move || {
                for event in events {
                    let failure = handle.on_scan_event(&event);
                    let _ = tx.send(event);
                    if let Some(failure) = failure {
                        let _ = tx.send(failure);
                    }
                }
            })
            .expect("spawn analyze-scan-bridge");
        rx
    }

    /// Has `check` called with a root whose files are out of reach, so that
    /// the scanner decides whether it is offline; see
    /// [`Watcher::root_checker`](crate::scan::Watcher::root_checker). Without
    /// it, the samples wait for the next reconcile.
    pub fn report_unreachable_roots(&self, check: impl Fn(RootId) + Send + 'static) {
        *lock(&self.handle.0.root_checker) = Some(Box::new(check));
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
        let _ = self.handle.0.backfill.send(None);
        if let Some(b) = self.backfill.take() {
            let _ = b.join();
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
        let _ = self.handle.0.backfill.send(None);
        let _ = self.reporter_stop.send(());
    }
}

// ---------------------------------------------------------------------------
// Threads
// ---------------------------------------------------------------------------

/// Runs one stage of one sample. A panic (a decoder bug, say) marks that
/// sample failed instead of ending the thread; the release profile has to
/// unwind for this to work.
fn contained(
    sh: &Shared,
    id: SampleId,
    stage: Stage,
    run: impl FnOnce() -> Option<Stage>,
) -> Option<Stage> {
    catch_unwind(AssertUnwindSafe(run)).unwrap_or_else(|_| {
        let stage = stage_name(stage);
        fail(
            sh,
            id,
            &format!("internal error: the {stage} stage crashed on this file"),
        );
        None
    })
}

fn worker_loop(sh: &Shared) {
    while let Some(Work { stage, id }) = sh.queue.pop_worker() {
        let next = contained(sh, id, stage, || match stage {
            Stage::Descriptors => describe(sh, id),
            Stage::Category => categorize(sh, id),
            Stage::Embedding => route_by_state(sh, id),
        });
        finish(sh, id, next);
        sh.dirty.store(true, Ordering::Release);
    }
}

/// What the embedding thread runs clips through: the [`Embedder`], or a
/// stand-in in tests.
trait EmbedModel: Send + 'static {
    fn embed_batch(&mut self, clips: &[Mono]) -> super::Result<Vec<Embedding>>;
}

impl EmbedModel for Embedder {
    fn embed_batch(&mut self, clips: &[Mono]) -> super::Result<Vec<Embedding>> {
        Embedder::embed_batch(self, clips)
    }
}

fn embed_loop(sh: &Shared, mut model: impl EmbedModel) {
    while let Some(batch) = sh.queue.pop_embed_batch(MAX_BATCH) {
        let mut results: Vec<(SampleId, Option<Stage>)> = Vec::with_capacity(batch.len());
        let mut ids = Vec::new();
        let mut clips = Vec::new();
        for id in batch {
            let mut clip = None;
            let next = contained(sh, id, Stage::Embedding, || {
                let (root, path) = locate_or_set_aside(sh, id)?;
                match decode_mono(&path, Some(WINDOW_SECS)) {
                    Ok(c) => clip = Some(c),
                    Err(e) => fail_unless_offline(sh, id, &root, &e),
                }
                None
            });
            match clip {
                Some(clip) => {
                    ids.push(id);
                    clips.push(clip);
                }
                None => results.push((id, next)),
            }
        }
        // When the batch as a whole fails or panics, retry one at a time so
        // one bad clip does not take its neighbours down with it.
        let embeddings = catch_unwind(AssertUnwindSafe(|| model.embed_batch(&clips)))
            .ok()
            .and_then(|r| r.ok())
            .filter(|e| e.len() == clips.len());
        for (i, id) in ids.into_iter().enumerate() {
            let next = contained(sh, id, Stage::Embedding, || match &embeddings {
                Some(e) => commit_embedding(sh, id, &e[i].features, &clips[i]),
                None => match model.embed_batch(&clips[i..=i]) {
                    Ok(e) if !e.is_empty() => commit_embedding(sh, id, &e[0].features, &clips[i]),
                    Ok(_) => {
                        fail(sh, id, "embedding model returned no output");
                        None
                    }
                    Err(e) => {
                        fail(sh, id, &e.to_string());
                        None
                    }
                },
            });
            results.push((id, next));
        }
        for (id, next) in results {
            finish(sh, id, next);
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
        // A panic must not end the thread: later samples still need a head.
        if catch_unwind(AssertUnwindSafe(|| refresh_head(sh, idle))).is_err() {
            eprintln!("[engine] category head refresh panicked");
        }
        // While indexing runs keep checking, so the final idle check happens.
        pending = !idle;
    }
}

/// Measurements written per transaction by [`backfill_loudness`].
const LOUDNESS_BATCH: usize = 200;

fn backfill_loop(sh: &Shared, roots: Receiver<Option<RootId>>) {
    while let Ok(Some(root)) = roots.recv() {
        match backfill_loudness(sh, root) {
            Ok(0) => {}
            // Lists refresh when the prediction counter moves.
            Ok(_) => {
                sh.predictions.fetch_add(1, Ordering::AcqRel);
                sh.dirty.store(true, Ordering::Release);
            }
            Err(e) => eprintln!("[engine] loudness backfill failed: {e}"),
        }
        if let Err(e) = backfill_tones(sh, root) {
            eprintln!("[engine] tone backfill failed: {e}");
        }
        if sh.queue.is_cancelled() {
            break;
        }
    }
}

/// Files read at once by [`backfill_tones`], which leaves the rest of the
/// computer to the user.
const TONE_THREADS: usize = 4;
/// Tones written per transaction by [`backfill_tones`].
const TONE_BATCH: usize = 400;

/// Adds the tones that samples of `root` lack. Files that cannot be read stay
/// without one until the next start.
fn backfill_tones(sh: &Shared, root: RootId) -> db::Result<()> {
    let threads = default_workers().clamp(1, TONE_THREADS);
    let read = |(id, rel_path): &(SampleId, String)| {
        if sh.queue.is_cancelled() {
            return None;
        }
        let path = sh.lib.full_path(root, rel_path).ok()?;
        let tone = || Tone::of(&decode_mono(&path, Some(WINDOW_SECS))?);
        let tone = catch_unwind(AssertUnwindSafe(tone)).ok()?.ok()?;
        Some((*id, tone))
    };
    for batch in sh.lib.samples_without_tone(root)?.chunks(TONE_BATCH) {
        let tones = std::thread::scope(|scope| {
            let parts: Vec<_> = batch
                .chunks(batch.len().div_ceil(threads))
                .map(|part| scope.spawn(move || part.iter().filter_map(read).collect::<Vec<_>>()))
                .collect();
            let done = parts.into_iter().filter_map(|part| part.join().ok());
            done.flatten().collect::<Vec<_>>()
        });
        sh.lib.store_tones(&tones)?;
        if sh.queue.is_cancelled() {
            break;
        }
    }
    Ok(())
}

/// Measures the short clips of `root` that have no loudness and returns how
/// many now do. Files that cannot be read or are too quiet to measure stay
/// as they are.
fn backfill_loudness(sh: &Shared, root: RootId) -> db::Result<usize> {
    let mut filled = 0;
    for clips in sh
        .lib
        .short_clips_without_loudness(root)?
        .chunks(LOUDNESS_BATCH)
    {
        let mut measured = Vec::with_capacity(clips.len());
        for (id, rel_path) in clips {
            if sh.queue.is_cancelled() {
                break;
            }
            let path = sh.lib.full_path(root, rel_path)?;
            let loudness = catch_unwind(AssertUnwindSafe(|| measure_loudness(&path)));
            if let Ok(Ok(Some(lufs))) = loudness {
                measured.push((*id, lufs));
            }
        }
        sh.lib.fill_loudness(&measured)?;
        filled += measured.len();
    }
    Ok(filled)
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
    let _ = sh.lib.fail_pending(id, reason);
}

/// Fails a sample whose file in `root` could not be analyzed, unless the root
/// is offline: then the drive went away and the file is not to blame.
fn fail_unless_offline(sh: &Shared, id: SampleId, root: &Root, error: &AnalyzeError) {
    if is_offline(&sh.lib, root).unwrap_or(false) {
        set_aside(sh, id);
    } else {
        fail(sh, id, &error.to_string());
    }
}

/// Where a sample's audio can be read.
enum Location {
    /// A file, which may turn out to be missing or unreadable, and its root.
    File { root: Root, path: PathBuf },
    /// No copy is within reach; these offline roots have one.
    Unreachable(Vec<RootId>),
}

/// Finds a copy of the sample, preferring one that is on disk. Only looks;
/// whether a root is offline for everyone is up to the scanner.
fn locate(sh: &Shared, id: SampleId) -> Location {
    let paths = sh.lib.paths_for_sample(id).unwrap_or_default();
    let mut found = None;
    let mut offline = Vec::new();
    for p in paths.into_iter().filter(|p| p.present) {
        // A root that is being removed is unknown.
        let Ok(Some(root)) = sh.lib.get_root(p.root_id) else {
            continue;
        };
        let path = root.path.join(&p.rel_path);
        if path.is_file() {
            return Location::File { root, path };
        }
        if is_offline(&sh.lib, &root).unwrap_or(true) {
            offline.push(root.id);
        } else if found.is_none() {
            found = Some(Location::File { root, path });
        }
    }
    found.unwrap_or(Location::Unreachable(offline))
}

/// [`locate`], setting the sample aside when there is no file to read.
fn locate_or_set_aside(sh: &Shared, id: SampleId) -> Option<(Root, PathBuf)> {
    match locate(sh, id) {
        Location::File { root, path } => Some((root, path)),
        Location::Unreachable(_) => {
            set_aside(sh, id);
            None
        }
    }
}

/// Notes that the sample leaves the queue with its stage undone.
fn set_aside(sh: &Shared, id: SampleId) {
    lock(&sh.set_aside).insert(id);
}

/// Releases a sample to its next stage or out of the queue. One that was set
/// aside keeps its state and is queued again by the next event that brings it
/// within reach. It could have come before the sample was released and so
/// been missed, hence the second look.
fn finish(sh: &Shared, id: SampleId, next: Option<Stage>) {
    sh.queue.finish(id, next);
    if !lock(&sh.set_aside).remove(&id) {
        return;
    }
    match locate(sh, id) {
        Location::File { .. } => {
            if let Some(stage) = route_by_state(sh, id) {
                sh.queue.push(stage, id);
            }
        }
        Location::Unreachable(roots) => {
            for root in roots {
                // Once per root, until the scanner has looked at it.
                if lock(&sh.reported).insert(root) {
                    if let Some(check) = &*lock(&sh.root_checker) {
                        check(root);
                    }
                }
            }
        }
    }
}

fn describe(sh: &Shared, id: SampleId) -> Option<Stage> {
    let (root, path) = locate_or_set_aside(sh, id)?;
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
            fail_unless_offline(sh, id, &root, &e);
            None
        }
    }
}

fn commit_embedding(sh: &Shared, id: SampleId, features: &[f32], clip: &Mono) -> Option<Stage> {
    match sh.lib.commit_vector(id, features) {
        Ok(true) => {
            // Without one it is ranked less well, and the next start adds it.
            if let Ok(tone) = Tone::of(clip) {
                if let Err(e) = sh.lib.store_tones(&[(id, tone)]) {
                    eprintln!("[engine] cannot store a tone: {e}");
                }
            }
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
            if let Err(e) = sh.lib.redo_embedding(id) {
                fail(sh, id, &format!("cannot redo the embedding: {e}"));
                return None;
            }
            return route_by_state(sh, id);
        }
        Err(e) => {
            fail(sh, id, &format!("cannot read vector: {e}"));
            return None;
        }
    };
    let p = head.predict(&assemble_features(&vector, s.duration, &s.descriptors));
    let category = p.category.map(Category::as_str);
    let prediction = [(id, category, f64::from(p.confidence))];
    if let Err(e) = sh.lib.set_predictions(&prediction) {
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
/// outgrown, provided [`MIN_SEED_ROWS`] labeled samples in two or more
/// categories exist; without them an idle library is finished uncategorized.
/// Serialized with [`PipelineHandle::retrain`].
fn refresh_head(sh: &Shared, idle: bool) {
    let _guard = sh.training.lock().unwrap_or_else(|e| e.into_inner());
    let (Ok(now), Ok(then)) = (sh.lib.embedded_count(), sh.lib.vectors_at_training()) else {
        return;
    };
    if current_head(sh).is_some() && !head_outgrown(now, then, idle) {
        return;
    }
    let refresh = || -> Result<()> {
        let set = TrainingSet::from_library(&sh.lib)?;
        if set.len() >= MIN_SEED_ROWS && set.is_trainable() {
            train_and_apply(sh, &set)?;
        } else if idle && current_head(sh).is_none() {
            finish_uncertain(sh)?;
        }
        Ok(())
    };
    let result = refresh();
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
fn train_and_apply(sh: &Shared, set: &TrainingSet) -> Result<()> {
    if !set.is_trainable() {
        return Err(PipelineError::TooFewCategories);
    }
    let embedded = sh.lib.embedded_count()?;
    let head = Arc::new(CategoryHead::train_next(
        &sh.lib,
        set,
        &TrainConfig::default(),
    )?);
    if !head.weights().is_finite() {
        return Err(PipelineError::UnusableHead);
    }
    head.save(&sh.lib)?;
    *write(&sh.head) = Some(Arc::clone(&head));
    let applied = recategorize(&sh.lib, &head, || !sh.queue.is_cancelled())?;
    // Samples that found no head at the category stage are waiting in
    // `Embedded`, some possibly since the pass above took its snapshot, and
    // those it found without a usable vector are back in `Described`.
    enqueue_pending(sh)?;
    if applied.is_some() {
        sh.lib.mark_head_applied(embedded)?;
    }
    sh.predictions.fetch_add(1, Ordering::AcqRel);
    sh.dirty.store(true, Ordering::Release);
    Ok(())
}

fn enqueue_pending(sh: &Shared) -> db::Result<usize> {
    let mut n = 0;
    for (id, state) in sh.lib.pending_samples()? {
        if stage_for(state).is_some_and(|stage| sh.queue.push(stage, id)) {
            n += 1;
        }
    }
    Ok(n)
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
    use crate::analyze::embedding::EMBED_DIM;
    use crate::analyze::train::train;

    const POISON_RATE: u32 = 8_000;

    /// Panics on any batch holding a [`POISON_RATE`] clip.
    struct PanickyModel;

    impl EmbedModel for PanickyModel {
        fn embed_batch(&mut self, clips: &[Mono]) -> crate::analyze::Result<Vec<Embedding>> {
            assert!(clips.iter().all(|c| c.sample_rate != POISON_RATE));
            let mut features = [0.0; EMBED_DIM];
            features[0] = 1.0;
            Ok(clips
                .iter()
                .map(|_| Embedding {
                    features,
                    top_labels: Vec::new(),
                })
                .collect())
        }
    }

    /// Runs `write` for a sample in `state` while a scan that finds its file
    /// gone is under way: the scan has not committed when `write` looks at the
    /// sample, and has by the time it stores something. Returns the state left.
    fn state_after_late_write(
        state: AnalysisState,
        vector: Option<&[f32]>,
        write: impl FnOnce(&Shared, SampleId) + Send,
    ) -> AnalysisState {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Samples");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.wav"), b"a").unwrap();
        let lib = Arc::new(Library::open(&tmp.path().join("library.db")).unwrap());
        let root = lib.add_root(&dir).unwrap();
        crate::scan::reconcile_root(&lib, root).unwrap();
        let id = lib.sample_id_by_path(root, "a.wav").unwrap().unwrap();
        if let Some(vector) = vector {
            lib.store_vector(id, vector).unwrap();
        }
        lib.set_analysis_state(id, state, None).unwrap();
        let (pipeline, _rx) =
            Pipeline::start_with(Arc::clone(&lib), PipelineConfig::default(), PanickyModel)
                .unwrap();
        let sh = &pipeline.handle.0;
        *super::write(&sh.head) = Some(Arc::new(CategoryHead::from_weights(train(
            &[],
            Category::COUNT,
            &TrainConfig::default(),
        ))));

        let mut scan = rusqlite::Connection::open(lib.path()).unwrap();
        let tx = scan
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx.execute_batch(
            "UPDATE paths SET present = 0; \
             UPDATE samples SET state_before_missing = analysis_state, \
             analysis_state = 'missing';",
        )
        .unwrap();
        std::thread::scope(|s| {
            let writer = s.spawn(|| write(sh, id));
            let deadline = Instant::now() + Duration::from_secs(4);
            while !lib.is_writing() && !writer.is_finished() {
                assert!(Instant::now() < deadline, "nothing was written");
                std::thread::yield_now();
            }
            tx.commit().unwrap();
        });
        pipeline.stop();
        lib.get_sample(id).unwrap().unwrap().analysis_state
    }

    #[test]
    fn a_late_failure_does_not_overwrite_missing() {
        let left = state_after_late_write(AnalysisState::Listed, None, |sh, id| {
            fail(
                sh,
                id,
                "cannot read a.wav: No such file or directory (os error 2)",
            );
        });
        assert_eq!(left, AnalysisState::Missing);
    }

    #[test]
    fn a_late_category_does_not_overwrite_missing() {
        let vector = [0.0; EMBED_DIM];
        let left = state_after_late_write(AnalysisState::Embedded, Some(&vector), |sh, id| {
            categorize(sh, id);
        });
        assert_eq!(left, AnalysisState::Missing);
    }

    #[test]
    fn a_late_return_to_the_embedding_stage_does_not_overwrite_missing() {
        let left = state_after_late_write(AnalysisState::Embedded, None, |sh, id| {
            assert_eq!(categorize(sh, id), None, "nothing to embed");
        });
        assert_eq!(left, AnalysisState::Missing);
    }

    #[test]
    fn a_panic_while_embedding_a_batch_fails_only_the_sample_that_caused_it() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Samples");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..20 {
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: if i == 7 { POISON_RATE } else { 44_100 },
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut w = hound::WavWriter::create(dir.join(format!("{i:02}.wav")), spec).unwrap();
            for n in 0..2000 {
                w.write_sample((n * (i + 1)) as i16).unwrap();
            }
            w.finalize().unwrap();
        }
        let lib = Arc::new(Library::open(&tmp.path().join("library.db")).unwrap());
        let root = lib.add_root(&dir).unwrap();
        crate::scan::reconcile_root(&lib, root).unwrap();
        // Already described, so the first batch is a full one.
        for s in lib.samples_in_states(&[AnalysisState::Listed]).unwrap() {
            assert!(lib
                .commit_descriptors(s.id, Some(0.05), &Default::default())
                .unwrap());
        }
        let bad = lib.sample_id_by_path(root, "07.wav").unwrap().unwrap();

        let (pipeline, _rx) =
            Pipeline::start_with(Arc::clone(&lib), PipelineConfig::default(), PanickyModel)
                .unwrap();
        assert_eq!(pipeline.enqueue_pending().unwrap(), 20);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !pipeline.is_idle() {
            assert!(Instant::now() < deadline, "the embedding thread is gone");
            std::thread::sleep(Duration::from_millis(5));
        }
        pipeline.stop();

        let failed = lib.samples_in_states(&[AnalysisState::Failed]).unwrap();
        assert_eq!(failed.iter().map(|s| s.id).collect::<Vec<_>>(), [bad]);
        let reason = failed[0].failure_reason.as_deref().unwrap();
        assert!(reason.contains("embedding stage crashed"), "{reason}");
        assert_eq!(lib.embedded_count().unwrap(), 19);
    }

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
