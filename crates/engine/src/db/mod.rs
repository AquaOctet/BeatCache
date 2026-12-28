//! The library store (KTD5): one SQLite database in WAL mode holding roots,
//! samples, paths, analysis state, descriptors, categories, corrections, and
//! sqlite-vec vectors. [`Library`] is the only public entry point; every SQL
//! statement lives in [`queries`].

mod migrations;
pub(crate) mod queries;
#[cfg(test)]
mod query_plans;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, Once, OnceLock};
use std::time::Duration;

use rusqlite::Connection;

use crate::hash::ContentHash;
use crate::path::RelPath;

pub use migrations::CURRENT_VERSION as SCHEMA_VERSION;

/// Dimension of the embedding vectors stored in `vec_samples`.
pub const VECTOR_DIM: usize = 960;

/// Names the app-data directory. This was the app's name before BeatCache; with
/// another one, a library that took hours to analyze would seem to be gone.
pub const APP_NAME: &str = "SampleOrganizer";

/// File name of the database inside the app-data directory.
pub const DB_FILE_NAME: &str = "library.db";

/// Errors from the library store.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("no application data directory is available on this system")]
    NoAppDataDir,
    #[error("root {new} is inside existing root {existing}; nested roots are not allowed")]
    RootInsideExisting { new: String, existing: String },
    #[error("root {new} contains existing root {existing}; overlapping roots are not allowed")]
    RootContainsExisting { new: String, existing: String },
    #[error("root {0} is already in the library")]
    RootAlreadyExists(String),
    #[error("{0} is where the app keeps the loops you dragged; it cannot be added")]
    SkippedFolder(String),
    #[error("unknown root id {0}")]
    UnknownRoot(i64),
    #[error("unknown sample id {0}")]
    UnknownSample(i64),
    #[error("unknown path {rel_path:?} in root {root}")]
    UnknownPath { root: i64, rel_path: String },
    #[error("vector has {got} dimensions, expected {expected}")]
    VectorDimension { expected: usize, got: usize },
    #[error("the vector holds numbers that are not finite or far too large")]
    UnusableVector,
    #[error("a tempo must be between 20 and 500 BPM, not {0}")]
    InvalidBpm(f64),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Integer primary key of a `roots` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RootId(pub i64);

/// Integer primary key of a `samples` row; also the `vec_samples` rowid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SampleId(pub i64);

/// Per-root availability (KTD12). `Removed` marks a root whose rows are still
/// being deleted; the store never returns such a root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RootState {
    Available,
    Offline,
    Removed,
}

impl RootState {
    pub fn as_str(self) -> &'static str {
        match self {
            RootState::Available => "available",
            RootState::Offline => "offline",
            RootState::Removed => "removed",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "offline" => RootState::Offline,
            "removed" => RootState::Removed,
            _ => RootState::Available,
        }
    }
}

/// Per-sample analysis state (KTD12, R22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnalysisState {
    Listed,
    Described,
    Embedded,
    Categorized,
    Failed,
    Missing,
}

impl AnalysisState {
    pub fn as_str(self) -> &'static str {
        match self {
            AnalysisState::Listed => "listed",
            AnalysisState::Described => "described",
            AnalysisState::Embedded => "embedded",
            AnalysisState::Categorized => "categorized",
            AnalysisState::Failed => "failed",
            AnalysisState::Missing => "missing",
        }
    }

    fn parse(s: &str) -> Self {
        match s {
            "described" => AnalysisState::Described,
            "embedded" => AnalysisState::Embedded,
            "categorized" => AnalysisState::Categorized,
            "failed" => AnalysisState::Failed,
            "missing" => AnalysisState::Missing,
            _ => AnalysisState::Listed,
        }
    }
}

/// A registered root folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Root {
    pub id: RootId,
    /// Normalized absolute path (forward slashes, NFC).
    pub path: PathBuf,
    pub state: RootState,
}

/// Audio descriptors produced by the analysis pipeline.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Descriptors {
    pub bpm: Option<f64>,
    pub bpm_confidence: Option<f64>,
    pub key: Option<String>,
    pub key_confidence: Option<f64>,
    pub loudness_lufs: Option<f64>,
    pub true_peak: Option<f64>,
    pub brightness: Option<f64>,
    pub is_loop: Option<bool>,
    pub loop_confidence: Option<f64>,
}

/// A `samples` row.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub id: SampleId,
    pub content_hash: ContentHash,
    pub size: u64,
    pub duration: Option<f64>,
    pub analysis_state: AnalysisState,
    pub failure_reason: Option<String>,
    pub descriptors: Descriptors,
    pub category: Option<String>,
    pub category_confidence: Option<f64>,
    pub corrected_category: Option<String>,
    /// The tempo the owner chose; `descriptors.bpm` stays the detected one.
    pub corrected_bpm: Option<f64>,
}

/// A `paths` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathEntry {
    pub sample_id: SampleId,
    pub root_id: RootId,
    /// Relative to the root: forward slashes, NFC, original case.
    pub rel_path: String,
    pub mtime: i64,
    pub present: bool,
}

/// A `paths` row joined with its sample's size, as the scanner's reconcile
/// pass sees it (KTD7): enough to decide from (rel_path, size, mtime)
/// whether a file must be rehashed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPath {
    pub sample_id: SampleId,
    /// Relative to the root: forward slashes, NFC, original case.
    pub rel_path: String,
    pub mtime: i64,
    pub size: u64,
    pub present: bool,
}

/// One row of a listing: a present path and its sample's state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleEntry {
    pub sample_id: SampleId,
    pub rel_path: String,
    pub analysis_state: AnalysisState,
}

/// What the scanner saw for one file.
#[derive(Debug, Clone)]
pub struct Observation<'a> {
    pub root: RootId,
    /// Path relative to the root; normalized by the store.
    pub rel_path: &'a str,
    pub hash: ContentHash,
    /// Modification time as Unix seconds.
    pub mtime: i64,
}

/// How an observation changed the library (KTD6 identity rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObserveOutcome {
    /// New content: a new sample row entered `Listed`.
    Added { sample: SampleId },
    /// Same content, same path: metadata refreshed only.
    Unchanged { sample: SampleId },
    /// Same content at a new path while its old path is already gone.
    Moved { sample: SampleId },
    /// Same content at an additional present path.
    Duplicate { sample: SampleId },
    /// The path now holds different content; the old row lost this path.
    ContentChanged {
        old_sample: SampleId,
        new_sample: SampleId,
    },
}

/// One KNN hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Neighbor {
    pub sample_id: SampleId,
    pub distance: f32,
}

/// Registers sqlite-vec as an auto extension so every connection opened
/// afterwards has `vec0` and `vec_*` functions. Safe to call repeatedly.
fn register_sqlite_vec() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        type Init = unsafe extern "C" fn(
            *mut rusqlite::ffi::sqlite3,
            *mut *mut std::os::raw::c_char,
            *const rusqlite::ffi::sqlite3_api_routines,
        ) -> std::os::raw::c_int;
        // SAFETY: sqlite3_vec_init is sqlite-vec's extension entry point with
        // the sqlite3_loadext_entry signature; the crate declares it without
        // arguments only because it never calls it from Rust.
        unsafe {
            let init: Init =
                std::mem::transmute::<unsafe extern "C" fn(), Init>(sqlite_vec::sqlite3_vec_init);
            rusqlite::ffi::sqlite3_auto_extension(Some(init));
        }
    });
}

/// Read connections kept beside the writer. Enough for the UI's list, tree,
/// and summary queries plus the pipeline's own lookups to overlap.
const READERS: usize = 4;

/// How long one transaction of a bulk deletion may hold the write connection.
const PURGE_SLICE: Duration = Duration::from_millis(25);

/// The pause between two of them. A mutex is not fair: without it the next
/// slice would usually start before a waiting writer wakes up.
const PURGE_PAUSE: Duration = Duration::from_millis(5);

/// Handle to the library database. One write connection plus a small pool
/// of read connections on the same file (WAL), each guarded by a mutex so
/// the handle is `Send + Sync`. Reads never wait behind a write, and a
/// long listing query never stalls the analysis pipeline's commits.
pub struct Library {
    conn: Mutex<Connection>,
    readers: Vec<Mutex<Connection>>,
    path: PathBuf,
    skipped_folder: OnceLock<PathBuf>,
}

/// Where a path leads, also when its last part does not exist yet.
fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        let parent = path.parent().and_then(|p| p.canonicalize().ok());
        match (parent, path.file_name()) {
            (Some(parent), Some(name)) => parent.join(name),
            _ => path.to_path_buf(),
        }
    })
}

impl std::fmt::Debug for Library {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Library").field("path", &self.path).finish()
    }
}

impl Library {
    /// The default database location: `<platform app-data>/SampleOrganizer/library.db`
    /// (macOS: `~/Library/Application Support/SampleOrganizer/library.db`,
    /// Windows: `%LOCALAPPDATA%\SampleOrganizer\library.db`). Never inside a
    /// sample root.
    pub fn default_db_path() -> Result<PathBuf> {
        let dirs = directories::ProjectDirs::from("", "", APP_NAME).ok_or(Error::NoAppDataDir)?;
        Ok(dirs.data_local_dir().join(DB_FILE_NAME))
    }

    /// Opens (creating if needed) the database at the default location.
    pub fn open_default() -> Result<Self> {
        Self::open(&Self::default_db_path()?)
    }

    /// Opens (creating if needed) the database at `path`, creating parent
    /// directories, enabling WAL, and applying pending migrations.
    pub fn open(path: &Path) -> Result<Self> {
        register_sqlite_vec();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; \
             PRAGMA synchronous = NORMAL; \
             PRAGMA busy_timeout = 5000; \
             PRAGMA foreign_keys = ON;",
        )?;
        migrations::migrate(&mut conn)?;
        queries::track_sample_ids(&conn)?;
        queries::add_functions(&conn)?;
        let mut readers = Vec::with_capacity(READERS);
        for _ in 0..READERS {
            let reader = Connection::open(path)?;
            reader.execute_batch(
                "PRAGMA busy_timeout = 5000; \
                 PRAGMA query_only = ON;",
            )?;
            queries::add_functions(&reader)?;
            readers.push(Mutex::new(reader));
        }
        Ok(Self {
            conn: Mutex::new(conn),
            readers,
            path: path.to_path_buf(),
            skipped_folder: OnceLock::new(),
        })
    }

    /// Keeps a folder out of every scan, wherever it lies: the one the app
    /// writes its own files to. Only the first call counts.
    pub fn skip_folder(&self, folder: PathBuf) {
        let _ = self.skipped_folder.set(folder);
    }

    /// The [skipped folder](Self::skip_folder) as paths in `root`: by its name
    /// and where that leads, which differ when a link is on the way. Empty
    /// paths when it is the root or holds it, none when it lies elsewhere.
    pub(crate) fn skipped_in(&self, root: &Path) -> Vec<RelPath> {
        let Some(folder) = self.skipped_folder.get() else {
            return Vec::new();
        };
        let relative = |root: &Path, folder: &Path| {
            RelPath::relative_to(root, folder)
                .or_else(|| RelPath::relative_to(folder, root).map(|_| RelPath::new("")))
        };
        let named = relative(root, folder);
        let real = relative(&canonical(root), &canonical(folder));
        named.into_iter().chain(real).collect()
    }

    /// Where this library's database file lives.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Runs `f` on the write connection.
    fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    /// Whether some thread is using the write connection right now.
    #[cfg(test)]
    pub(crate) fn is_writing(&self) -> bool {
        self.conn.try_lock().is_err()
    }

    /// Makes every read wait until the returned guards are dropped.
    #[cfg(test)]
    pub(crate) fn hold_reads(&self) -> Vec<std::sync::MutexGuard<'_, Connection>> {
        self.readers.iter().map(|r| r.lock().unwrap()).collect()
    }

    /// Runs a read-only `f` on the first idle read connection, waiting on
    /// the first one when all are busy. Every statement sees the latest
    /// committed state, so a read issued after a write returns observes it.
    fn read<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        use std::sync::TryLockError;
        for reader in &self.readers {
            match reader.try_lock() {
                Ok(mut guard) => return f(&mut guard),
                Err(TryLockError::Poisoned(e)) => return f(&mut e.into_inner()),
                Err(TryLockError::WouldBlock) => {}
            }
        }
        let mut guard = self.readers[0].lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    // -- roots --------------------------------------------------------------

    /// Registers a root folder. Rejects a duplicate, a folder inside an
    /// existing root, and a folder containing an existing root (R4).
    pub fn add_root(&self, path: &Path) -> Result<RootId> {
        if self.skipped_in(path).iter().any(|s| s.as_str().is_empty()) {
            return Err(Error::SkippedFolder(path.display().to_string()));
        }
        self.with(|c| queries::add_root(c, path))
    }

    /// Removes a root, its path rows, and any samples left without a path.
    /// The root is gone at once; deleting its rows can take minutes on a
    /// large library, during which other writes get through.
    pub fn remove_root(&self, id: RootId) -> Result<()> {
        self.mark_root_removed(id)?;
        self.purge_removed_roots(|| true)
    }

    /// The first half of [`remove_root`](Self::remove_root): the root and its
    /// files disappear from every listing, and its folder can be added again.
    pub fn mark_root_removed(&self, id: RootId) -> Result<()> {
        self.with(|c| queries::mark_root_removed(c, id))
    }

    /// Deletes what removed roots left behind, including those of an earlier
    /// session that was closed before it finished. `keep_going` is asked
    /// between two short transactions; stopping loses nothing.
    pub fn purge_removed_roots(&self, keep_going: impl Fn() -> bool) -> Result<()> {
        let roots = self.read(|c| queries::removed_roots(c))?;
        if roots.is_empty() {
            return Ok(());
        }
        for root in &roots {
            while self.with(|c| queries::purge_removed_root(c, *root, PURGE_SLICE))? {
                if !keep_going() {
                    return Ok(());
                }
                std::thread::sleep(PURGE_PAUSE);
            }
        }
        self.purge_orphans()?;
        for root in &roots {
            self.with(|c| queries::delete_removed_root(c, *root))?;
        }
        Ok(())
    }

    pub fn list_roots(&self) -> Result<Vec<Root>> {
        self.read(|c| queries::list_roots(c))
    }

    pub fn get_root(&self, id: RootId) -> Result<Option<Root>> {
        self.read(|c| queries::get_root(c, id))
    }

    pub fn set_root_state(&self, id: RootId, state: RootState) -> Result<()> {
        self.with(|c| queries::set_root_state(c, id, state))
    }

    /// Joins a root's path with a stored relative path. Also works for a root
    /// being removed, so analysis of its files under way ends normally.
    pub fn full_path(&self, root: RootId, rel_path: &str) -> Result<PathBuf> {
        let path = self
            .read(|c| queries::root_path(c, root))?
            .ok_or(Error::UnknownRoot(root.0))?;
        Ok(PathBuf::from(path).join(rel_path))
    }

    // -- identity -----------------------------------------------------------

    /// Applies a scan observation under the KTD6 identity rules.
    pub fn observe(&self, obs: &Observation<'_>) -> Result<ObserveOutcome> {
        self.with(|c| queries::observe(c, obs))
    }

    /// Records that a path is no longer on disk. The sample becomes `Missing`
    /// when none of its paths is present.
    pub fn mark_path_missing(&self, root: RootId, rel_path: &str) -> Result<()> {
        self.with(|c| queries::mark_path_missing(c, root, rel_path))
    }

    /// Makes samples of a root `Missing` that have no present path but some
    /// other state.
    pub fn demote_unreachable(&self, root: RootId) -> Result<()> {
        self.with(|c| queries::demote_unreachable(c, root))
    }

    /// Deletes samples that have no path rows at all (with their vectors and
    /// corrections). Returns how many were removed.
    pub fn purge_orphans(&self) -> Result<usize> {
        let ids = self.read(|c| queries::orphans(c))?;
        let (mut next, mut total) = (0, 0);
        while next < ids.len() {
            let (seen, deleted) =
                self.with(|c| queries::purge_orphans(c, &ids[next..], PURGE_SLICE))?;
            next += seen;
            total += deleted;
            std::thread::sleep(PURGE_PAUSE);
        }
        Ok(total)
    }

    // -- samples ------------------------------------------------------------

    pub fn get_sample(&self, id: SampleId) -> Result<Option<Sample>> {
        self.read(|c| queries::get_sample(c, id))
    }

    pub fn get_sample_by_hash(&self, hash: &ContentHash) -> Result<Option<Sample>> {
        self.read(|c| queries::get_sample_by_hash(c, hash))
    }

    pub fn sample_count(&self) -> Result<u64> {
        self.read(|c| queries::sample_count(c))
    }

    pub fn set_analysis_state(
        &self,
        id: SampleId,
        state: AnalysisState,
        failure_reason: Option<&str>,
    ) -> Result<()> {
        self.with(|c| queries::set_analysis_state(c, id, state, failure_reason))
    }

    pub fn set_descriptors(
        &self,
        id: SampleId,
        duration: Option<f64>,
        descriptors: &Descriptors,
    ) -> Result<()> {
        self.with(|c| queries::set_descriptors(c, id, duration, descriptors))
    }

    pub fn set_category(&self, id: SampleId, category: &str, confidence: f64) -> Result<()> {
        self.with(|c| queries::set_category(c, id, category, confidence))
    }

    /// Records a producer correction (`None` clears it) in the history table
    /// and on the sample row.
    pub fn correct_category(&self, id: SampleId, category: Option<&str>) -> Result<()> {
        self.with(|c| queries::correct_category(c, id, category))
    }

    /// Stores the tempo the owner chose, 20 to 500 BPM; `None` clears it.
    pub fn correct_bpm(&self, id: SampleId, bpm: Option<f64>) -> Result<()> {
        self.with(|c| queries::correct_bpm(c, id, bpm))
    }

    /// Every path row of a sample, those in available roots first, so the
    /// first present one is a copy that opens if there is any.
    pub fn paths_for_sample(&self, id: SampleId) -> Result<Vec<PathEntry>> {
        self.read(|c| queries::paths_for_sample(c, id))
    }

    /// The path rows (present or not) at or below `scope`, a file or folder
    /// relative to the root (empty for the whole root), with their samples'
    /// sizes, ordered by path; the scanner's reconcile input.
    pub fn paths_in_scope(&self, root: RootId, scope: &str) -> Result<Vec<StoredPath>> {
        self.read(|c| queries::paths_in_scope(c, root, scope))
    }

    /// Whether any path in a root was on disk when last looked at.
    pub fn has_present_paths(&self, root: RootId) -> Result<bool> {
        self.read(|c| queries::has_present_paths(c, root))
    }

    /// Stores new spellings (case or Unicode form) of paths already known.
    pub fn respell_paths(&self, root: RootId, paths: &[&RelPath]) -> Result<()> {
        self.with(|c| queries::respell_paths(c, root, paths))
    }

    /// Present, non-missing samples under a root, optionally filtered by a
    /// case-insensitive relative-path prefix, ordered by path. Includes
    /// offline roots, whose rows are kept.
    pub fn list_samples(&self, root: RootId, prefix: Option<&str>) -> Result<Vec<SampleEntry>> {
        self.read(|c| queries::list_samples(c, root, prefix))
    }

    // -- vectors ------------------------------------------------------------

    /// Stores (or replaces) a sample's `VECTOR_DIM`-float embedding as it is;
    /// the pipeline uses [`commit_vector`](Self::commit_vector).
    pub fn store_vector(&self, id: SampleId, vector: &[f32]) -> Result<()> {
        self.with(|c| queries::store_vector(c, id, vector))
    }

    pub fn get_vector(&self, id: SampleId) -> Result<Option<Vec<f32>>> {
        self.read(|c| queries::get_vector(c, id))
    }

    /// The `k` nearest stored vectors to `query`, optionally restricted to
    /// `candidates`, nearest first.
    pub fn nearest(
        &self,
        query: &[f32],
        k: usize,
        candidates: Option<&[SampleId]>,
    ) -> Result<Vec<Neighbor>> {
        self.read(|c| queries::nearest(c, query, k, candidates))
    }

    // -- diagnostics --------------------------------------------------------

    /// The active journal mode (`"wal"` once opened through this type).
    pub fn journal_mode(&self) -> Result<String> {
        self.read(|c| queries::journal_mode(c))
    }

    /// The loaded sqlite-vec version string.
    pub fn vec_version(&self) -> Result<String> {
        self.read(|c| queries::vec_version(c))
    }

    /// The schema version recorded in the database.
    pub fn schema_version(&self) -> Result<i64> {
        self.read(|c| migrations::current_version(c))
    }
}

// ---- search (U9) ----------------------------------------------------------

use crate::analyze::tone::Tone;
use crate::search::{Filter, FolderNode, Page, Scope, SimilarResult, Sort};

impl Library {
    /// Lists the paths in `scope` that match `filter`, sorted and paged.
    /// Missing samples are hidden unless the filter asks for them (AE8), and
    /// so are paths in offline roots until the root returns (AE9).
    pub fn search(
        &self,
        scope: &Scope,
        filter: &Filter,
        sort: Sort,
        offset: usize,
        limit: usize,
    ) -> Result<Page> {
        self.read(|c| queries::search(c, scope, filter, sort, offset, limit))
    }

    /// The `k` samples in `scope` that sound most like `reference`, by vector,
    /// tone and length, nearest first, excluding the reference, missing
    /// samples, and samples with no copy in an available root; identical files
    /// share one sample row and so appear once. `None` when the reference
    /// has no vector (or does not exist).
    pub fn similar(
        &self,
        reference: SampleId,
        scope: &Scope,
        k: usize,
    ) -> Result<Option<SimilarResult>> {
        self.read(|c| queries::similar(c, reference, scope, k))
    }

    /// Child folders of `prefix` (or of the root) with descendant sample and
    /// analysis-state counts, sorted by name (R22).
    pub fn folder_tree(&self, root: RootId, prefix: Option<&str>) -> Result<Vec<FolderNode>> {
        self.read(|c| queries::folder_tree(c, root, prefix))
    }

    /// The samples with the given ids in one query (chunked for large
    /// lists), ascending by id; unknown ids are skipped.
    pub fn samples_by_ids(&self, ids: &[SampleId]) -> Result<Vec<Sample>> {
        self.read(|c| queries::samples_by_ids(c, ids))
    }

    /// Every path row of the given samples in one query (chunked for large
    /// lists), ordered by sample id and then as [`Library::paths_for_sample`]
    /// orders them.
    pub fn paths_for_samples(&self, ids: &[SampleId]) -> Result<Vec<PathEntry>> {
        self.read(|c| queries::paths_for_samples(c, ids))
    }
}

// ---- category head (U7) ----------------------------------------------------

/// The persisted category head (KTD4): serialized weights plus bookkeeping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredHead {
    /// Increments on every training run.
    pub version: i64,
    /// Serialized weights; see `analyze::train::Weights::to_bytes`.
    pub weights: Vec<u8>,
    /// Newest `corrections` row id that was part of the training set.
    pub last_correction_id: i64,
    /// Unix seconds.
    pub trained_at: i64,
}

impl Library {
    /// The persisted category head, if one has been trained.
    pub fn load_head(&self) -> Result<Option<StoredHead>> {
        self.read(|c| queries::load_head(c))
    }

    /// Replaces the persisted category head.
    pub fn store_head(&self, head: &StoredHead) -> Result<()> {
        self.with(|c| queries::store_head(c, head))
    }

    /// Id of the newest correction, or 0 when there are none.
    pub fn latest_correction_id(&self) -> Result<i64> {
        self.read(|c| queries::latest_correction_id(c))
    }

    /// Number of corrections recorded after the given correction id.
    pub fn corrections_after(&self, after: i64) -> Result<u64> {
        self.read(|c| queries::corrections_after(c, after))
    }

    /// Samples in any of `states`, ordered by id.
    pub fn samples_in_states(&self, states: &[AnalysisState]) -> Result<Vec<Sample>> {
        self.read(|c| queries::samples_in_states(c, states))
    }

    /// Samples with a `corrected_category`, ordered by id.
    pub fn corrected_samples(&self) -> Result<Vec<Sample>> {
        self.read(|c| queries::corrected_samples(c))
    }

    /// Streams every stored vector to `f` without holding them all in
    /// memory; `f` returns `Ok(false)` to stop. `f` may write through this
    /// library: the scan runs on a read connection.
    pub fn for_each_vector(&self, f: impl FnMut(SampleId, Vec<f32>) -> Result<bool>) -> Result<()> {
        self.read(|c| queries::for_each_vector(c, f))
    }

    /// Samples past the embedding stage (`Embedded` or `Categorized`).
    pub fn embedded_count(&self) -> Result<u64> {
        self.read(|c| queries::embedded_count(c))
    }

    /// How many embedded samples the stored head was trained over and applied
    /// to; 0 when there is no head or it was never applied to the library.
    pub fn vectors_at_training(&self) -> Result<u64> {
        self.read(|c| queries::vectors_at_training(c))
    }

    /// Records that the stored head was applied to the whole library.
    pub fn mark_head_applied(&self, vectors: u64) -> Result<()> {
        self.with(|c| queries::mark_head_applied(c, vectors))
    }

    /// Commits the category stage of any number of samples in one transaction.
    /// Those no longer `Embedded` or `Categorized` are skipped.
    pub fn set_predictions(&self, predictions: &[(SampleId, Option<&str>, f64)]) -> Result<()> {
        self.with(|c| queries::set_predictions(c, predictions))
    }

    /// Every present path outside removed roots as `(sample id, relative path)`.
    pub fn present_paths(&self) -> Result<Vec<(SampleId, String)>> {
        self.read(|c| queries::present_paths(c))
    }

    /// Stores a prediction (`None` = uncertain), its confidence, and the
    /// `Categorized` state unless the sample is missing. The analysis uses
    /// [`set_predictions`](Self::set_predictions), which is stricter.
    pub fn set_prediction(
        &self,
        id: SampleId,
        category: Option<&str>,
        confidence: f64,
    ) -> Result<()> {
        self.with(|c| queries::set_prediction(c, id, category, confidence))
    }

    /// The sample stored at a path in a root, if any.
    pub fn sample_id_by_path(&self, root: RootId, rel_path: &str) -> Result<Option<SampleId>> {
        self.read(|c| queries::sample_id_by_path(c, root, rel_path))
    }
}

// ---- analysis pipeline (U8) --------------------------------------------------

impl Library {
    /// Commits the descriptors stage (KTD12) in one transaction: descriptor
    /// columns plus the `Described` state, only while the sample is still
    /// `Listed`. Returns whether it applied.
    pub fn commit_descriptors(
        &self,
        id: SampleId,
        duration: Option<f64>,
        descriptors: &Descriptors,
    ) -> Result<bool> {
        self.with(|c| queries::commit_descriptors(c, id, duration, descriptors))
    }

    /// Commits the embedding stage (KTD12) in one transaction: the vector
    /// plus the `Embedded` state, only while the sample is still
    /// `Described`. Returns whether it applied.
    pub fn commit_vector(&self, id: SampleId, vector: &[f32]) -> Result<bool> {
        self.with(|c| queries::commit_vector(c, id, vector))
    }

    /// Per-root waiting / done / failed counts over present paths (R22);
    /// what an offline root holds is counted apart.
    pub fn analysis_progress(&self) -> Result<Vec<crate::progress::RootProgress>> {
        self.read(|c| queries::analysis_progress(c))
    }
}

// ---- what the pipeline retries and repairs ----------------------------------

impl Library {
    /// Every sample with analysis left to do that can be done now: files
    /// only in offline or removed roots are left out. By id, with the current
    /// state.
    pub fn pending_samples(&self) -> Result<Vec<(SampleId, AnalysisState)>> {
        self.read(|c| queries::pending_samples(c))
    }

    /// Lists samples of `root` again that failed because their file could
    /// not be read: all of them, or just `sample`. Returns how many.
    pub fn retry_read_failures(&self, root: RootId, sample: Option<SampleId>) -> Result<usize> {
        self.with(|c| queries::retry_read_failures(c, root, sample))
    }

    /// Drops unusable vectors and sends their samples back to the embedding
    /// stage.
    pub fn discard_vectors(&self, ids: &[SampleId]) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction()?;
            queries::discard_vectors(&tx, ids)?;
            Ok(tx.commit()?)
        })
    }

    /// Deletes the stored category head together with its predictions.
    pub fn withdraw_head(&self) -> Result<()> {
        self.with(queries::withdraw_head)
    }

    /// Analyzed clips of `root` under 400 ms without a loudness, each with
    /// its relative path; v0.1.0 did not measure them.
    pub fn short_clips_without_loudness(&self, root: RootId) -> Result<Vec<(SampleId, String)>> {
        self.read(|c| queries::short_clips_without_loudness(c, root))
    }

    /// Stores loudness for samples that have none, leaving the rest alone.
    pub fn fill_loudness(&self, measured: &[(SampleId, f64)]) -> Result<()> {
        self.with(|c| queries::fill_loudness(c, measured))
    }

    /// Embedded samples of `root` without a tone, each with its relative path:
    /// versions before 0.5.0 did not store any.
    pub fn samples_without_tone(&self, root: RootId) -> Result<Vec<(SampleId, String)>> {
        self.read(|c| queries::samples_without_tone(c, root))
    }

    /// Stores tones, each for a sample that has a vector; others are skipped.
    pub fn store_tones(&self, tones: &[(SampleId, Tone)]) -> Result<()> {
        self.with(|c| queries::store_tones(c, tones))
    }

    /// Marks a sample failed unless it left the states with analysis ahead,
    /// because a scan found its file gone, say.
    pub fn fail_pending(&self, id: SampleId, reason: &str) -> Result<()> {
        self.with(|c| queries::fail_pending(c, id, reason))
    }

    /// Sends an `Embedded` sample without a vector back to `Described`.
    pub fn redo_embedding(&self, id: SampleId) -> Result<()> {
        self.with(|c| queries::redo_embedding(c, id))
    }
}
