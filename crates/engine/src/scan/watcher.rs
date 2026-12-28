//! Filesystem watching (KTD7, R10): `notify`'s recommended backend behind
//! `notify-debouncer-full` with `NoCache` and a 500 ms debounce. Every event
//! is a hint that a path may have changed; the worker reconciles that path
//! against disk. A rescan flag (buffer overflow on Windows, `MustScanSubDirs`
//! on macOS) or a backend error schedules a full reconcile of every root.
//!
//! A root is watched before it is walked, so a file that appears meanwhile is
//! either in the walk or reported by an event. Only one thread works on a root
//! at a time: events for a root that is being scanned wait until the scan is
//! done, while other roots stay live.
//!
//! The scans here are the only place that decides whether a root is offline.
//! Whoever cannot reach its files asks for one ([`Watcher::root_checker`]).
//! While a root is offline its folder is looked at every [`OFFLINE_POLL`],
//! because a drive that is mounted again sends no event. Access to a network
//! share whose server is gone can hang, so before the worker scans a root it
//! has a thread of its own try whether the folder answers ([`Probes`]).

use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use notify_debouncer_full::notify;
pub use notify_debouncer_full::{DebounceEventResult, DebouncedEvent};

use notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{new_debouncer_opt, Debouncer, NoCache};

use crate::db::{Library, Root, RootId, RootState};
use crate::path::RelPath;
use crate::scan::reconcile::{
    go_offline, is_offline, reconcile_path_with_metadata, reconcile_root_with, stat,
    ReconcileReport,
};
use crate::scan::walker::{is_absent, is_skipped_segment, looks_empty};
use crate::scan::{Error, Result, ScanEvent};

/// Debounce window: bursts of events within it collapse into one batch.
pub const DEBOUNCE: Duration = Duration::from_millis(500);

/// How often an offline root is checked for its return. Nothing is polled
/// while every root is available.
pub const OFFLINE_POLL: Duration = Duration::from_secs(2);

/// Where a watched root is.
#[derive(Debug, Clone)]
struct WatchedRoot {
    id: RootId,
    /// The path as stored in the library.
    stored: PathBuf,
    /// The canonical path, which is what backends report (e.g. `/private/var`
    /// for `/var` on macOS).
    canonical: PathBuf,
    /// The folder itself when its watch was started.
    folder: Option<FolderId>,
}

/// Device and inode of a folder, or what Windows has instead: another drive mounted at the same path, or
/// the bare mount point after unmounting, differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FolderId {
    device: u64,
    inode: u128,
}

impl FolderId {
    #[cfg(unix)]
    fn of(path: &Path) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        let md = std::fs::metadata(path).ok()?;
        Some(Self {
            device: md.dev(),
            inode: md.ino().into(),
        })
    }

    #[cfg(windows)]
    fn of(path: &Path) -> Option<Self> {
        use file_id::FileId;
        let (device, inode) = match file_id::get_file_id(path).ok()? {
            FileId::Inode {
                device_id,
                inode_number,
            } => (device_id, inode_number.into()),
            FileId::LowRes {
                volume_serial_number,
                file_index,
            } => (volume_serial_number.into(), file_index.into()),
            FileId::HighRes {
                volume_serial_number,
                file_id,
            } => (volume_serial_number, file_id),
        };
        Some(Self { device, inode })
    }
}

impl WatchedRoot {
    /// Whether the root is still the folder that is being watched. Some
    /// network disks renumber their inodes, so another inode alone only counts
    /// when there is nothing in the folder either.
    fn is_same_folder(&self) -> bool {
        match (self.folder, FolderId::of(&self.stored)) {
            (Some(then), Some(now)) => {
                then.device == now.device && (then.inode == now.inode || !looks_empty(&self.stored))
            }
            _ => true,
        }
    }

    fn relative(&self, path: &Path) -> Option<RelPath> {
        RelPath::relative_to(&self.canonical, path)
            .or_else(|| RelPath::relative_to(&self.stored, path))
    }
}

enum Command {
    Fs(DebounceEventResult),
    Rescan(RootId),
    RescanAll,
    /// Files of a root could not be reached.
    Check(RootId),
    /// The folder of a root answered; see [`Probes`].
    Probed(PathBuf, Reach),
    /// Another thread finished working on a root.
    Released(RootId),
    Stop,
}

/// A running watch; dropping it ends it.
type LiveWatch = Box<dyn Any + Send>;

/// Watches one folder tree for as long as the returned value lives, sending
/// what happens in it as [`Command::Fs`].
type Backend = Box<dyn Fn(&Path, Sender<Command>) -> notify::Result<LiveWatch> + Send + Sync>;

/// What a first look at the folder of a root shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// It is not there or cannot be read.
    Gone,
    /// It holds nothing visible, like the mount point of an unmounted drive.
    Empty,
    Readable,
}

impl Reach {
    fn of(folder: &Path) -> Self {
        if std::fs::read_dir(folder).is_err() {
            Reach::Gone
        } else if looks_empty(folder) {
            Reach::Empty
        } else {
            Reach::Readable
        }
    }
}

/// [`Reach::of`]; may take any time, or never return.
type Probe = Arc<dyn Fn(&Path) -> Reach + Send + Sync>;

/// The operating system's watch on one root. Each root has its own, so that
/// setting one up neither interrupts nor depends on the others.
struct OsWatch {
    debouncer: Debouncer<RecommendedWatcher, NoCache>,
    path: PathBuf,
}

impl OsWatch {
    fn start(path: &Path, commands: Sender<Command>) -> notify::Result<LiveWatch> {
        let debouncer = new_debouncer_opt::<_, RecommendedWatcher, NoCache>(
            DEBOUNCE,
            None,
            move |result: DebounceEventResult| {
                let _ = commands.send(Command::Fs(result));
            },
            NoCache::new(),
            notify::Config::default(),
        )?;
        let mut watch = Self {
            debouncer,
            path: path.to_path_buf(),
        };
        watch_readable(path, &mut |folder| {
            watch.debouncer.watch(folder, RecursiveMode::Recursive)
        })?;
        Ok(Box::new(watch))
    }
}

/// Watches a folder tree with `watch`, which is recursive, leaving out folders
/// that cannot be read. On Linux `notify` gives up at the first of those, by
/// then watching the folder it was asked for and some of the ones below, so
/// the subfolders are watched one by one. Any other error, such as the limit
/// on watches, is returned.
fn watch_readable(
    folder: &Path,
    watch: &mut dyn FnMut(&Path) -> notify::Result<()>,
) -> notify::Result<()> {
    let Err(error) = watch(folder) else {
        return Ok(());
    };
    let skippable = match &error.kind {
        notify::ErrorKind::PathNotFound => true,
        notify::ErrorKind::Io(e) => {
            e.kind() == std::io::ErrorKind::PermissionDenied || is_absent(e)
        }
        _ => false,
    };
    if !skippable {
        return Err(error);
    }
    let entries = std::fs::read_dir(folder).map_err(|_| error)?;
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let subfolder = entry.path();
        match watch_readable(&subfolder, watch) {
            // It cannot be read itself, or is gone by now.
            Err(_) if std::fs::read_dir(&subfolder).is_err() => {}
            result => result?,
        }
    }
    Ok(())
}

impl Drop for OsWatch {
    fn drop(&mut self) {
        // Waits until the watches are gone (inotify counts them per user, and
        // the next ones may need the room), which dropping alone does not.
        let _ = self.debouncer.unwatch(&self.path);
    }
}

/// What has to be looked at in one root.
#[derive(Debug, Default)]
struct Work {
    /// Everything: `targets` do not matter.
    rescan: bool,
    /// With `rescan`: also replace the watch, see [`Shared::scan`].
    renew: bool,
    /// Paths in their exact spelling, in the order they were reported.
    targets: Vec<RelPath>,
    seen: HashSet<String>,
}

impl Work {
    /// A full rescan that also renews the watch.
    fn rescan() -> Self {
        Self {
            rescan: true,
            renew: true,
            ..Default::default()
        }
    }

    fn add(&mut self, rel: RelPath) {
        if self.seen.insert(rel.as_str().to_string()) {
            self.targets.push(rel);
        }
    }

    fn merge(&mut self, other: Work) {
        self.rescan |= other.rescan;
        self.renew |= other.renew;
        for rel in other.targets {
            self.add(rel);
        }
    }
}

type Watches = HashMap<RootId, (WatchedRoot, LiveWatch)>;

/// State shared by the watcher, its worker, and scanning threads.
struct Shared {
    lib: Arc<Library>,
    backend: Backend,
    probe: Probe,
    watches: Mutex<Watches>,
    /// Roots a thread is working on.
    busy: Mutex<HashSet<RootId>>,
    released: Condvar,
    /// What the last scan of a root could not read, and events since: told
    /// once, not at every scan.
    told: Mutex<HashMap<RootId, HashSet<String>>>,
    commands: Sender<Command>,
    events: Sender<ScanEvent>,
}

/// The right to work on a root.
struct Claim<'a> {
    shared: &'a Shared,
    root: RootId,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        lock(&self.shared.busy).remove(&self.root);
        self.shared.released.notify_all();
        let _ = self.shared.commands.send(Command::Released(self.root));
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Watches roots and keeps the library in step with disk. `Send + Sync`;
/// the app holds one behind an `Arc` and drains the [`ScanEvent`] receiver
/// returned by [`Watcher::start`].
pub struct Watcher {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
    /// Wakes the thread that deletes the rows of removed roots.
    cleanup: Sender<()>,
    stopping: Arc<AtomicBool>,
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watcher").finish_non_exhaustive()
    }
}

impl Watcher {
    /// Creates the worker thread, and one that finishes removing roots, also
    /// those of an earlier session. Nothing is watched or scanned until
    /// [`startup`](Self::startup) or [`watch`](Self::watch).
    pub fn start(lib: Arc<Library>) -> Result<(Self, Receiver<ScanEvent>)> {
        Self::start_with(lib, Box::new(OsWatch::start), Arc::new(Reach::of))
    }

    fn start_with(
        lib: Arc<Library>,
        backend: Backend,
        probe: Probe,
    ) -> Result<(Self, Receiver<ScanEvent>)> {
        let (commands, command_rx) = mpsc::channel::<Command>();
        let (events, event_rx) = mpsc::channel::<ScanEvent>();
        let (cleanup, cleanup_rx) = mpsc::channel::<()>();
        let shared = Arc::new(Shared {
            lib: Arc::clone(&lib),
            backend,
            probe,
            watches: Mutex::new(HashMap::new()),
            busy: Mutex::new(HashSet::new()),
            released: Condvar::new(),
            told: Mutex::new(HashMap::new()),
            commands,
            events: events.clone(),
        });
        let worker = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("scan-watcher".into())
                .spawn(move || worker_loop(&shared, command_rx))?
        };
        let stopping = Arc::new(AtomicBool::new(false));
        {
            let stopping = Arc::clone(&stopping);
            std::thread::Builder::new()
                .name("library-cleanup".into())
                .spawn(move || cleanup_loop(&lib, &stopping, cleanup_rx, events))?;
        }
        Ok((
            Self {
                shared,
                worker: Mutex::new(Some(worker)),
                cleanup,
                stopping,
            },
            event_rx,
        ))
    }

    /// Startup sequence: watches and reconciles every root synchronously;
    /// unreachable roots go offline, rows kept. Errors on one root are
    /// reported as events and do not stop the rest.
    pub fn startup(&self) -> Result<Vec<(RootId, ReconcileReport)>> {
        let mut reports = Vec::new();
        let mut roots = self.shared.lib.list_roots()?;
        // Access to an offline one may hang, which must not hold up the rest.
        roots.sort_by_key(|r| r.state == RootState::Offline);
        for root in roots {
            if let Ok(report) = self.reconcile_now(root.id) {
                reports.push((root.id, report));
            }
        }
        Ok(reports)
    }

    /// Starts watching a root without scanning it. A root whose folder is
    /// unreachable is marked offline instead.
    pub fn watch(&self, root: RootId) -> Result<()> {
        let _claim = self.shared.claim(root);
        let info = self
            .shared
            .lib
            .get_root(root)?
            .ok_or(crate::db::Error::UnknownRoot(root.0))?;
        if is_offline(&self.shared.lib, &info)? {
            go_offline(&self.shared.lib, root, &mut |e| self.shared.emit(e))?;
            return Err(Error::RootOffline(root.0));
        }
        if self.shared.is_watched(root) {
            return Ok(());
        }
        self.shared.install(root, &info.path)
    }

    /// Stops watching a root. Its rows are untouched.
    pub fn unwatch(&self, root: RootId) -> Result<()> {
        self.shared.release(root);
        Ok(())
    }

    /// Stops watching a root and removes it from the library. The root is
    /// gone when this returns; its rows are deleted in the background, or
    /// after the next start if the app is closed first.
    pub fn remove_root(&self, root: RootId) -> Result<()> {
        self.shared.lib.mark_root_removed(root)?;
        self.shared.release(root);
        lock(&self.shared.told).remove(&root);
        let _ = self.cleanup.send(());
        Ok(())
    }

    /// Ids of the roots currently watched.
    pub fn watched(&self) -> Vec<RootId> {
        let mut ids: Vec<RootId> = lock(&self.shared.watches).keys().copied().collect();
        ids.sort();
        ids
    }

    /// Queues a full reconcile of one root on the worker (manual rescan,
    /// R21). Results arrive as [`ScanEvent::RootReconciled`].
    pub fn rescan(&self, root: RootId) -> Result<()> {
        self.shared
            .commands
            .send(Command::Rescan(root))
            .map_err(|_| Error::Stopped)
    }

    /// Queues a full reconcile of every root on the worker.
    pub fn rescan_all(&self) -> Result<()> {
        self.shared
            .commands
            .send(Command::RescanAll)
            .map_err(|_| Error::Stopped)
    }

    /// A function that tells the worker that files of a root could not be
    /// reached. The worker then finds out whether the root is offline, and
    /// rescans it when it is not (any more).
    pub fn root_checker(&self) -> impl Fn(RootId) + Send + Sync + 'static {
        let commands = self.shared.commands.clone();
        move |root| {
            let _ = commands.send(Command::Check(root));
        }
    }

    /// Reconciles one root synchronously on the caller's thread and, when it
    /// is available, (re)starts watching it. Failures are also reported as
    /// [`ScanEvent::Error`].
    pub fn reconcile_now(&self, root: RootId) -> Result<ReconcileReport> {
        let _claim = self.shared.claim(root);
        self.shared.scan(root, true)
    }

    /// Feeds a debounced result into the worker exactly as the backend
    /// would. Meant for diagnostics and tests (e.g. a simulated overflow).
    pub fn inject(&self, result: DebounceEventResult) {
        let _ = self.shared.commands.send(Command::Fs(result));
    }

    /// Stops the watches and the worker, waiting for in-flight work.
    pub fn stop(self) {
        let _ = self.shared.commands.send(Command::Stop);
        if let Some(handle) = lock(&self.worker).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        let _ = self.shared.commands.send(Command::Stop);
        let watches = std::mem::take(&mut *lock(&self.shared.watches));
        drop(watches);
    }
}

impl Shared {
    fn emit(&self, event: ScanEvent) {
        let _ = self.events.send(event);
    }

    /// Waits until no other thread works on `root`.
    fn claim(&self, root: RootId) -> Claim<'_> {
        let mut busy = lock(&self.busy);
        while !busy.insert(root) {
            busy = self.released.wait(busy).unwrap_or_else(|e| e.into_inner());
        }
        Claim { shared: self, root }
    }

    /// [`claim`](Self::claim) without waiting.
    fn try_claim(&self, root: RootId) -> Option<Claim<'_>> {
        lock(&self.busy)
            .insert(root)
            .then(|| Claim { shared: self, root })
    }

    fn is_watched(&self, root: RootId) -> bool {
        lock(&self.watches).contains_key(&root)
    }

    /// See [`WatchedRoot::is_same_folder`]; true for a root without a watch.
    fn is_same_folder(&self, root: RootId) -> bool {
        let watched = lock(&self.watches).get(&root).map(|(w, _)| w.clone());
        watched.is_none_or(|w| w.is_same_folder())
    }

    /// Starts the operating system's watch on a root that has none.
    fn install(&self, root: RootId, path: &Path) -> Result<()> {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let folder = FolderId::of(path);
        let watch = (self.backend)(path, self.commands.clone())?;
        let location = WatchedRoot {
            id: root,
            stored: path.to_path_buf(),
            canonical,
            folder,
        };
        // The root may have been removed meanwhile, by a thread that found no
        // watch. Asked under the lock, so that `remove_root` either comes
        // first and is seen here, or finds the watch and ends it.
        let mut watches = lock(&self.watches);
        let unwanted = match self.lib.get_root(root) {
            Ok(Some(_)) => {
                watches.insert(root, (location, watch));
                return Ok(());
            }
            Ok(None) => Ok(()),
            Err(e) => Err(e.into()),
        };
        // As in `release`.
        drop(watches);
        drop(watch);
        unwanted
    }

    fn release(&self, root: RootId) {
        // Dropped after the lock: ending a watch can take a moment.
        let watch = lock(&self.watches).remove(&root);
        drop(watch);
    }

    /// Watches and reconciles a root the caller has claimed, reporting the
    /// outcome. With `renew` an existing watch is replaced: one from before a
    /// drive was unplugged looks intact, but on Linux it is dead.
    fn scan(&self, root: RootId, renew: bool) -> Result<ReconcileReport> {
        let result = self.watch_and_reconcile(root, renew);
        match &result {
            Ok(report) => self.emit(ScanEvent::RootReconciled {
                root,
                report: *report,
            }),
            // Nobody waits for the scan of a root that was removed meanwhile.
            Err(_) if matches!(self.lib.get_root(root), Ok(None)) => {}
            Err(e) => self.emit(ScanEvent::Error {
                root: Some(root),
                message: e.to_string(),
            }),
        }
        result
    }

    /// Reports trouble with a file or folder in a root, unless it has been
    /// already.
    fn tell(&self, root: RootId, message: String) {
        let mut told = lock(&self.told);
        if told.entry(root).or_default().insert(message.clone()) {
            self.emit(ScanEvent::Error {
                root: Some(root),
                message,
            });
        }
    }

    fn watch_and_reconcile(&self, root: RootId, renew: bool) -> Result<ReconcileReport> {
        let path = self
            .lib
            .get_root(root)?
            .ok_or(crate::db::Error::UnknownRoot(root.0))?
            .path;
        if renew {
            self.release(root);
        }
        let watching = if self.is_watched(root) {
            Ok(())
        } else {
            self.install(root, &path)
        };
        let before = lock(&self.told).get(&root).cloned().unwrap_or_default();
        let mut told = HashSet::new();
        let report = reconcile_root_with(&self.lib, root, &mut |event| {
            if let ScanEvent::Error { message, .. } = &event {
                told.insert(message.clone());
                if before.contains(message) {
                    return;
                }
            }
            self.emit(event);
        })?;
        if report.state == RootState::Offline {
            self.release(root);
            return Ok(report);
        }
        lock(&self.told).insert(root, told);
        if let Err(e) = watching {
            self.emit(ScanEvent::Error {
                root: Some(root),
                message: not_watched_message(&path, &e),
            });
        }
        Ok(report)
    }
}

fn not_watched_message(path: &Path, e: &Error) -> String {
    let path = path.display();
    if let Error::Notify(notify::Error {
        kind: notify::ErrorKind::MaxFilesWatch,
        ..
    }) = e
    {
        return format!(
            "changes in {path} are not noticed: it has more subfolders than this system lets \
             you watch. Raise fs.inotify.max_user_watches and rescan the folder; until then, \
             rescan it after every change"
        );
    }
    format!("changes in {path} are not noticed ({e}); rescan the folder after every change")
}

/// Deletes the rows of removed roots, now and whenever woken.
fn cleanup_loop(
    lib: &Library,
    stopping: &AtomicBool,
    wake: Receiver<()>,
    events: Sender<ScanEvent>,
) {
    loop {
        if let Err(e) = lib.purge_removed_roots(|| !stopping.load(Ordering::Acquire)) {
            let _ = events.send(ScanEvent::Error {
                root: None,
                message: format!("removing a root is not finished: {e}"),
            });
        }
        if wake.recv().is_err() {
            return;
        }
    }
}

fn worker_loop(shared: &Shared, commands: Receiver<Command>) {
    // Work on roots that another thread has claimed.
    let mut deferred: BTreeMap<RootId, Work> = BTreeMap::new();
    let mut probes = Probes::default();
    // When to look for offline roots again, while there are any.
    let mut poll_at: Option<Instant> = None;
    loop {
        let command = match poll_at {
            None => commands.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) if at <= Instant::now() => Err(RecvTimeoutError::Timeout),
            Some(at) => commands.recv_timeout(at.saturating_duration_since(Instant::now())),
        };
        let command = match command {
            Ok(command) => command,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                for root in offline_roots(shared) {
                    probes.start(shared, &root, false);
                }
                poll_at = next_poll(shared, None);
                continue;
            }
        };
        match command {
            Command::Stop => break,
            Command::Rescan(id) => {
                for root in all_roots(shared).iter().filter(|r| r.id == id) {
                    probes.start(shared, root, true);
                }
            }
            Command::RescanAll => {
                for root in all_roots(shared) {
                    probes.start(shared, &root, true);
                }
            }
            Command::Check(id) => {
                // One that is offline already is polled.
                for root in all_roots(shared) {
                    if root.id == id && root.state != RootState::Offline {
                        probes.start(shared, &root, true);
                    }
                }
            }
            Command::Probed(folder, reach) => {
                if let Some(root) = probes.finish(shared, &folder, reach) {
                    apply(shared, [(root, Work::rescan())].into(), &mut deferred);
                }
            }
            Command::Released(root) => {
                if let Some(work) = deferred.remove(&root) {
                    apply(shared, [(root, work)].into(), &mut deferred);
                }
            }
            Command::Fs(result) => {
                let roots: Vec<WatchedRoot> = lock(&shared.watches)
                    .values()
                    .map(|(location, _)| location.clone())
                    .collect();
                // A lost event may be a new folder, which inotify then does
                // not watch, so everything is watched afresh.
                match collect_work(&roots, result) {
                    Ok(work) => apply(shared, work, &mut deferred),
                    Err(errors) => {
                        for message in errors {
                            shared.emit(ScanEvent::Error {
                                root: None,
                                message,
                            });
                        }
                        for root in all_roots(shared) {
                            probes.start(shared, &root, true);
                        }
                    }
                }
            }
        }
        poll_at = next_poll(shared, poll_at);
    }
}

fn offline_roots(shared: &Shared) -> Vec<Root> {
    let mut roots = shared.lib.list_roots().unwrap_or_default();
    roots.retain(|r| r.state == RootState::Offline);
    roots
}

/// When to probe the offline roots, keeping a time already `planned`.
fn next_poll(shared: &Shared, planned: Option<Instant>) -> Option<Instant> {
    if offline_roots(shared).is_empty() {
        return None;
    }
    planned.or_else(|| Some(Instant::now() + OFFLINE_POLL))
}

/// Every root; a failure to list them is reported.
fn all_roots(shared: &Shared) -> Vec<Root> {
    shared.lib.list_roots().unwrap_or_else(|e| {
        shared.emit(ScanEvent::Error {
            root: None,
            message: e.to_string(),
        });
        Vec::new()
    })
}

/// The folders being tried, each by a thread of its own that hangs in the
/// worker's place if the access does. There is at most one per folder, and
/// nothing waits for them: they hold no more than a path and a channel, so
/// they neither delay the end of the watcher nor keep the library open. The
/// value tells whether to rescan the root whatever the outcome.
#[derive(Default)]
struct Probes(HashMap<PathBuf, bool>);

impl Probes {
    /// Tries the folder of `root`, to be followed by a rescan if the root is
    /// offline and back, or in any case with `rescan`.
    fn start(&mut self, shared: &Shared, root: &Root, rescan: bool) {
        if let Some(wanted) = self.0.get_mut(&root.path) {
            *wanted |= rescan;
            return;
        }
        let (folder, probe) = (root.path.clone(), Arc::clone(&shared.probe));
        let commands = shared.commands.clone();
        let thread = std::thread::Builder::new()
            .name("scan-probe".into())
            .spawn(move || {
                let reach = probe(&folder);
                let _ = commands.send(Command::Probed(folder, reach));
            });
        match thread {
            Ok(_) => {
                self.0.insert(root.path.clone(), rescan);
            }
            // An offline root is tried again soon.
            Err(_) if !rescan => {}
            Err(e) => shared.emit(ScanEvent::Error {
                root: Some(root.id),
                message: format!("cannot rescan: {e}"),
            }),
        }
    }

    /// Takes the answer of a folder and returns its root if it is to be
    /// scanned now.
    fn finish(&mut self, shared: &Shared, folder: &Path, reach: Reach) -> Option<RootId> {
        let rescan = self.0.remove(folder).unwrap_or(false);
        // Removed from the library meanwhile, perhaps.
        let root = all_roots(shared).into_iter().find(|r| r.path == folder)?;
        // As in `is_offline`; a scan under way finds out by itself.
        let is_back = || {
            root.state == RootState::Offline
                && !lock(&shared.busy).contains(&root.id)
                && match reach {
                    Reach::Gone => false,
                    Reach::Empty => matches!(shared.lib.has_present_paths(root.id), Ok(false)),
                    Reach::Readable => true,
                }
        };
        (rescan || is_back()).then_some(root.id)
    }
}

/// Sorts one debounced batch by root. `Err` (with the backend's messages, if
/// any) when it does not say what changed, so every root has to be rescanned.
fn collect_work(
    roots: &[WatchedRoot],
    result: DebounceEventResult,
) -> std::result::Result<BTreeMap<RootId, Work>, Vec<String>> {
    let events = result.map_err(|e| e.iter().map(ToString::to_string).collect::<Vec<_>>())?;
    let mut work: BTreeMap<RootId, Work> = BTreeMap::new();
    for event in events {
        let located = event.paths.iter().filter_map(|p| locate(roots, p));
        if event.need_rescan() {
            let mut any = false;
            for (root, _) in located {
                work.entry(root.id).or_default().rescan = true;
                any = true;
            }
            if !any {
                return Err(Vec::new());
            }
            continue;
        }
        if matches!(event.kind, EventKind::Access(_)) {
            continue;
        }
        for (root, rel) in located {
            if rel.as_str().split('/').any(is_skipped_segment) {
                continue;
            }
            let work = work.entry(root.id).or_default();
            if rel.as_str().is_empty() {
                work.rescan = true;
            } else {
                work.add(rel);
            }
        }
    }
    Ok(work)
}

/// Does the work of a batch, except on roots another thread has claimed:
/// that is put aside in `deferred`. Full rescans come first, then paths that are gone in any root before
/// paths that exist, so a rename lands as `Moved`.
fn apply(shared: &Shared, work: BTreeMap<RootId, Work>, deferred: &mut BTreeMap<RootId, Work>) {
    let mut claims = Vec::new();
    let (mut gone, mut present) = (Vec::new(), Vec::new());
    for (root, work) in work {
        let Some(claim) = shared.try_claim(root) else {
            deferred.entry(root).or_default().merge(work);
            continue;
        };
        if work.rescan {
            // Reports its own outcome.
            let _ = shared.scan(root, work.renew);
            continue;
        }
        claims.push(claim);
        let Ok(Some(info)) = shared.lib.get_root(root) else {
            continue; // removed
        };
        let found = work.targets.into_iter().map(|rel| {
            let meta = stat(&info.path.join(rel.as_str()));
            (rel, meta)
        });
        let split = split_targets(found);
        gone.extend(split.gone.into_iter().map(|rel| (root, rel, None)));
        present.extend(
            split
                .present
                .into_iter()
                .map(|(rel, meta)| (root, rel, Some(meta))),
        );
        for e in split.errors {
            shared.tell(root, e.to_string());
        }
    }

    let mut offline: HashSet<RootId> = HashSet::new();
    for (root, rel, meta) in gone.into_iter().chain(present) {
        if offline.contains(&root) {
            continue;
        }
        let mut emit = |event| match event {
            ScanEvent::Error { message, .. } => shared.tell(root, message),
            event => shared.emit(event),
        };
        let same_folder = || shared.is_same_folder(root);
        match reconcile_path_with_metadata(&shared.lib, root, &rel, meta, &same_folder, &mut emit) {
            Ok(_) => {}
            Err(Error::RootOffline(_)) => {
                offline.insert(root);
                let _ = shared.scan(root, true);
            }
            Err(_) if matches!(shared.lib.get_root(root), Ok(None)) => {
                offline.insert(root); // removed
            }
            Err(e) => emit(ScanEvent::Error {
                root: Some(root),
                message: format!("{rel}: {e}"),
            }),
        }
    }
}

#[derive(Default)]
struct Targets {
    gone: Vec<RelPath>,
    present: Vec<(RelPath, Metadata)>,
    errors: Vec<Error>,
}

/// Splits the targets of one root by what is on disk. A rename that only
/// changes case or Unicode form names the file twice; on a case-sensitive
/// disk the old name is gone, but the file is not.
fn split_targets(found: impl Iterator<Item = (RelPath, Result<Option<Metadata>>)>) -> Targets {
    let mut out = Targets::default();
    for (rel, meta) in found {
        match meta {
            Ok(Some(meta)) => out.present.push((rel, meta)),
            Ok(None) => out.gone.push(rel),
            Err(e) => out.errors.push(e),
        }
    }
    let present: HashSet<String> = out.present.iter().map(|(rel, _)| rel.key()).collect();
    out.gone.retain(|rel| !present.contains(&rel.key()));
    out
}

/// Finds the watched root containing `path` and the path relative to it.
fn locate<'a>(roots: &'a [WatchedRoot], path: &Path) -> Option<(&'a WatchedRoot, RelPath)> {
    roots
        .iter()
        .find_map(|r| r.relative(path).map(|rel| (r, rel)))
}

/// What the operating system does is played by a backend here, so that the
/// behavior on Linux (watch limits, watches that die with a mount, names that
/// differ in case) is checked on every platform.
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const LONG: Duration = Duration::from_secs(10);

    struct Fixture {
        tmp: tempfile::TempDir,
        lib: Arc<Library>,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let lib = Library::open(&tmp.path().join("db").join("library.db")).unwrap();
            Self {
                tmp,
                lib: Arc::new(lib),
            }
        }

        fn root(&self, name: &str) -> (RootId, PathBuf) {
            let dir = self.tmp.path().join(name);
            fs::create_dir(&dir).unwrap();
            (self.lib.add_root(&dir).unwrap(), dir)
        }

        fn start(
            &self,
            backend: impl Fn(&Path) -> notify::Result<LiveWatch> + Send + Sync + 'static,
        ) -> (Watcher, Receiver<ScanEvent>) {
            let backend: Backend = Box::new(move |path, _| backend(path));
            Watcher::start_with(Arc::clone(&self.lib), backend, Arc::new(Reach::of)).unwrap()
        }

        /// With a log of when watches start and end.
        fn start_logged(&self) -> (Watcher, Receiver<ScanEvent>, Log) {
            let log = Log::default();
            let backend_log = Arc::clone(&log);
            let (watcher, events) = self.start(move |_| {
                lock(&backend_log).push("start");
                Ok(Box::new(Logged(Arc::clone(&backend_log))))
            });
            (watcher, events, log)
        }

        fn listed(&self, root: RootId) -> Vec<String> {
            let samples = self.lib.list_samples(root, None).unwrap();
            samples.into_iter().map(|s| s.rel_path).collect()
        }
    }

    type Log = Arc<Mutex<Vec<&'static str>>>;

    struct Logged(Log);

    impl Drop for Logged {
        fn drop(&mut self) {
            lock(&self.0).push("end");
        }
    }

    fn next_reconciled(events: &Receiver<ScanEvent>) -> ReconcileReport {
        loop {
            if let ScanEvent::RootReconciled { report, .. } = events.recv_timeout(LONG).unwrap() {
                return report;
            }
        }
    }

    fn created(path: PathBuf) -> DebounceEventResult {
        let event = notify::Event::new(EventKind::Any).add_path(path);
        Ok(vec![DebouncedEvent::new(event, std::time::Instant::now())])
    }

    /// The next file reported as observed.
    fn next_observed(events: &Receiver<ScanEvent>) -> String {
        loop {
            if let ScanEvent::Observed { rel_path, .. } = events.recv_timeout(LONG).unwrap() {
                return rel_path;
            }
        }
    }

    #[test]
    fn a_root_is_watched_before_it_is_walked() {
        let f = Fixture::new();
        let (root, _dir) = f.root("A");
        let (watcher, _events) = f.start(|path| {
            fs::write(path.join("just before the watch.wav"), b"x")?;
            Ok(Box::new(()))
        });
        watcher.reconcile_now(root).unwrap();
        assert_eq!(f.listed(root), ["just before the watch.wav"]);
        watcher.stop();
    }

    #[test]
    fn events_for_a_root_being_scanned_wait_while_other_roots_stay_live() {
        let f = Fixture::new();
        let (a, a_dir) = f.root("A");
        let (b, b_dir) = f.root("B");
        let (watcher, events) = f.start(|_| Ok(Box::new(())));
        watcher.startup().unwrap();

        let scan_of_a = watcher.shared.claim(a);
        fs::write(a_dir.join("a.wav"), b"a").unwrap();
        watcher.inject(created(a_dir.join("a.wav")));
        fs::write(b_dir.join("b.wav"), b"b").unwrap();
        watcher.inject(created(b_dir.join("b.wav")));

        assert_eq!(next_observed(&events), "b.wav", "the later event");
        assert!(f.listed(a).is_empty());
        drop(scan_of_a);
        assert_eq!(next_observed(&events), "a.wav");
        assert_eq!((f.listed(a).len(), f.listed(b).len()), (1, 1));
        watcher.stop();
    }

    #[test]
    fn a_root_over_the_watch_limit_is_scanned_and_reported() {
        let f = Fixture::new();
        let (root, dir) = f.root("A");
        fs::write(dir.join("a.wav"), b"a").unwrap();
        let limit_reached = Arc::new(AtomicBool::new(true));
        let full = Arc::clone(&limit_reached);
        let (watcher, events) = f.start(move |_| match full.load(Ordering::Acquire) {
            true => Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch)),
            false => Ok(Box::new(())),
        });

        let report = watcher.reconcile_now(root).unwrap();
        assert_eq!((report.state, report.added), (RootState::Available, 1));
        assert!(watcher.watched().is_empty());
        let errors: Vec<_> = events
            .try_iter()
            .filter_map(|e| match e {
                ScanEvent::Error { root, message } => Some((root, message)),
                _ => None,
            })
            .collect();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].0, Some(root));
        assert!(errors[0].1.contains("max_user_watches"), "{errors:?}");

        limit_reached.store(false, Ordering::Release);
        watcher.reconcile_now(root).unwrap();
        assert_eq!(watcher.watched(), [root]);
        watcher.stop();
    }

    #[test]
    fn a_rescan_replaces_a_watch_that_may_have_died_with_its_mount() {
        let f = Fixture::new();
        let (root, _dir) = f.root("A");
        let (watcher, events, log) = f.start_logged();
        watcher.reconcile_now(root).unwrap();
        watcher.reconcile_now(root).unwrap();
        // One at a time: the watches of both could exceed the limit.
        assert_eq!(*lock(&log), ["start", "end", "start"]);

        let _ = events.try_iter().count();
        watcher.rescan_all().unwrap();
        next_reconciled(&events);
        assert_eq!(lock(&log).len(), 5, "also when the worker rescans");
        watcher.stop();
    }

    #[test]
    fn startup_leaves_offline_roots_for_last() {
        let f = Fixture::new();
        let (share, share_dir) = f.root("Share");
        let (_, disk_dir) = f.root("Disk");
        f.lib.set_root_state(share, RootState::Offline).unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&order);
        let (watcher, _events) = f.start(move |path| {
            lock(&seen).push(path.to_path_buf());
            Ok(Box::new(()))
        });
        assert_eq!(watcher.startup().unwrap().len(), 2);
        let order = lock(&order).clone();
        let names: Vec<_> = order.iter().map(|p| p.file_name()).collect();
        assert_eq!(names, [disk_dir.file_name(), share_dir.file_name()]);
        watcher.stop();
    }

    #[test]
    fn a_root_removed_while_its_watch_starts_is_never_listed_as_watched() {
        let f = Fixture::new();
        let (root, _dir) = f.root("A");
        let (starting, started) = mpsc::channel();
        let (let_go, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let log = Log::default();
        let backend_log = Arc::clone(&log);
        let (watcher, _events) = f.start(move |_| {
            starting.send(()).unwrap();
            lock(&gate).recv().unwrap();
            Ok(Box::new(Logged(Arc::clone(&backend_log))))
        });
        std::thread::scope(|s| {
            let scan = s.spawn(|| watcher.reconcile_now(root));
            started.recv_timeout(LONG).unwrap();
            watcher.remove_root(root).unwrap();
            // The scan now stops where it asks whether the root still exists.
            let reads = f.lib.hold_reads();
            let_go.send(()).unwrap();
            let deadline = Instant::now() + LONG;
            let mut held_since = None;
            let listed = loop {
                match watcher.shared.watches.try_lock() {
                    Ok(watches) if watches.contains_key(&root) => break true,
                    Ok(_) => held_since = None,
                    // Nobody can see the watches before the answer is there;
                    // a lock held for a moment only is not that.
                    Err(_) => {
                        let since = *held_since.get_or_insert_with(Instant::now);
                        if since.elapsed() > Duration::from_millis(100) {
                            break false;
                        }
                    }
                }
                assert!(Instant::now() < deadline, "the scan did not go on");
                std::thread::yield_now();
            };
            drop(reads);
            assert!(scan.join().unwrap().is_err());
            assert!(!listed, "watched after its removal");
        });
        assert!(watcher.watched().is_empty());
        assert_eq!(*lock(&log), ["end"], "the watch itself has ended");
        watcher.stop();
    }

    /// A network share whose server is gone: every access hangs.
    #[test]
    fn an_offline_root_that_hangs_delays_nothing_else() {
        let f = Fixture::new();
        let (share, share_dir) = f.root("Share");
        let (disk, disk_dir) = f.root("Disk");
        let (extra, _) = f.root("Extra");
        let away = f.tmp.path().join("away");
        fs::rename(&share_dir, &away).unwrap();

        // Each look at the share is announced and hangs until it is let go.
        let (looks, looked) = mpsc::channel();
        let (let_go, gate) = mpsc::channel::<()>();
        let (hanging, gate) = (share_dir.clone(), Mutex::new(gate));
        let probe: Probe = Arc::new(move |folder| {
            if folder == hanging {
                looks.send(()).unwrap();
                let _ = lock(&gate).recv();
            }
            Reach::of(folder)
        });
        let backend: Backend = Box::new(|_, _| Ok(Box::new(())));
        let (watcher, events) = Watcher::start_with(Arc::clone(&f.lib), backend, probe).unwrap();
        watcher.startup().unwrap();
        let state = || f.lib.get_root(share).unwrap().unwrap().state;
        assert_eq!(state(), RootState::Offline);
        looked.recv_timeout(LONG).expect("the poll looks at it");
        let _ = events.try_iter().count();

        // Live updates, a rescan of everything, and removing a root.
        fs::write(disk_dir.join("a.wav"), b"a").unwrap();
        watcher.inject(created(disk_dir.join("a.wav")));
        assert_eq!(next_observed(&events), "a.wav");
        fs::write(disk_dir.join("b.wav"), b"b").unwrap();
        for _ in 0..5 {
            watcher.rescan(share).unwrap();
            watcher.rescan_all().unwrap();
        }
        assert_eq!(next_observed(&events), "b.wav");
        watcher.remove_root(extra).unwrap();
        assert!(!watcher.watched().contains(&extra));
        // Past the time of the next poll there is still only one look.
        assert_eq!(
            looked.recv_timeout(OFFLINE_POLL * 2),
            Err(RecvTimeoutError::Timeout)
        );
        // The rescans, which replace the watch, may take longer still.
        let deadline = Instant::now() + LONG;
        while watcher.watched() != [disk] {
            assert!(Instant::now() < deadline, "{:?}", watcher.watched());
            std::thread::yield_now();
        }

        // The server answers again; the rescans asked for become one.
        let _ = events.try_iter().count();
        fs::rename(&away, &share_dir).unwrap();
        let_go.send(()).unwrap();
        assert_eq!(next_reconciled(&events).state, RootState::Available);
        assert_eq!(state(), RootState::Available);

        // It hangs once more while the app is closed.
        watcher.rescan(share).unwrap();
        looked.recv_timeout(LONG).unwrap();
        let (stopped, done) = mpsc::channel();
        std::thread::spawn(move || {
            watcher.stop();
            stopped.send(()).unwrap();
        });
        done.recv_timeout(LONG).expect("stops while a look hangs");
    }

    #[test]
    fn the_old_name_of_a_case_only_rename_is_not_taken_for_a_deletion() {
        let f = Fixture::new();
        let (_, dir) = f.root("A");
        fs::write(dir.join("kick.wav"), b"k").unwrap();
        let here = || Ok(Some(fs::symlink_metadata(dir.join("kick.wav")).unwrap()));
        // As found on a case-sensitive disk.
        let targets = split_targets(
            [
                (RelPath::new("Kick.wav"), Ok(None)),
                (RelPath::new("kick.wav"), here()),
                (RelPath::new("Cafe\u{0301}.wav"), Ok(None)),
                (RelPath::new("Caf\u{00e9}.wav"), here()),
                (RelPath::new("deleted.wav"), Ok(None)),
            ]
            .into_iter(),
        );
        assert_eq!(targets.gone, [RelPath::new("deleted.wav")]);
        assert_eq!(targets.present.len(), 2);
    }

    #[test]
    fn a_root_that_goes_offline_is_no_longer_watched() {
        let f = Fixture::new();
        let (root, dir) = f.root("A");
        let (watcher, _events, log) = f.start_logged();
        watcher.reconcile_now(root).unwrap();
        fs::remove_dir(&dir).unwrap();
        // This backend, unlike a real one, also accepts a folder that is gone.
        let report = watcher.reconcile_now(root).unwrap();
        assert_eq!(report.state, RootState::Offline);
        assert!(watcher.watched().is_empty());
        assert_eq!(*lock(&log), ["start", "end", "start", "end"]);
        watcher.stop();
    }

    #[test]
    fn an_overflow_during_a_scan_still_renews_the_watch_afterwards() {
        let f = Fixture::new();
        let (root, _dir) = f.root("A");
        let (other, other_dir) = f.root("B");
        let (watcher, events, log) = f.start_logged();
        watcher.reconcile_now(root).unwrap();
        watcher.reconcile_now(other).unwrap();
        let scan = watcher.shared.claim(root);
        let _ = events.try_iter().count();

        let overflow = notify::Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        watcher.inject(Ok(vec![DebouncedEvent::new(
            overflow,
            std::time::Instant::now(),
        )]));
        next_reconciled(&events); // of the other root
        fs::write(other_dir.join("b.wav"), b"b").unwrap();
        watcher.inject(created(other_dir.join("b.wav")));
        next_observed(&events); // so the overflow has been dealt with
        lock(&log).clear();
        drop(scan);
        next_reconciled(&events);
        assert_eq!(*lock(&log), ["end", "start"]);
        watcher.stop();
    }

    #[test]
    fn an_event_that_is_handled_after_its_drive_went_away_marks_nothing_missing() {
        let f = Fixture::new();
        let (root, dir) = f.root("A");
        fs::create_dir(dir.join("Pack")).unwrap();
        for i in 0..5 {
            fs::write(dir.join(format!("Pack/{i}.wav")), [i]).unwrap();
        }
        let (watcher, events, _log) = f.start_logged();
        watcher.reconcile_now(root).unwrap();
        let _ = events.try_iter().count();

        // The mount point stays behind.
        fs::rename(&dir, f.tmp.path().join("unplugged")).unwrap();
        fs::create_dir(&dir).unwrap();
        watcher.inject(created(dir.join("Pack")));
        assert_eq!(next_reconciled(&events).state, RootState::Offline);
        assert_eq!(f.listed(root).len(), 5);
        assert!(watcher.watched().is_empty());
        watcher.stop();
    }

    /// Behaves like `notify` on Linux: watches the folder and those below it
    /// until one cannot be read.
    #[cfg(unix)]
    #[test]
    fn folders_that_cannot_be_read_are_left_out_of_the_watch() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in ["a/deep", "b/locked", "b/open/deep", "locked", "z"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let lock_all = |mode| {
            for dir in ["b/locked", "locked"] {
                fs::set_permissions(root.join(dir), fs::Permissions::from_mode(mode)).unwrap();
            }
        };
        fn like_notify(dir: &Path, watched: &mut HashSet<PathBuf>) -> notify::Result<()> {
            let entries = fs::read_dir(dir).map_err(notify::Error::io)?;
            watched.insert(dir.to_path_buf());
            for entry in entries.flatten() {
                like_notify(&entry.path(), watched)?;
            }
            Ok(())
        }
        lock_all(0o000);
        if fs::read_dir(root.join("locked")).is_ok() {
            return; // running as root
        }
        let mut watched = HashSet::new();
        let result = watch_readable(root, &mut |dir| like_notify(dir, &mut watched));
        let limit = watch_readable(root, &mut |dir| match dir == root {
            true => Err(notify::Error::io(
                std::io::ErrorKind::PermissionDenied.into(),
            )),
            false => Err(notify::Error::new(notify::ErrorKind::MaxFilesWatch)),
        });
        lock_all(0o755);

        result.unwrap();
        let expected = ["", "a", "a/deep", "b", "b/open", "b/open/deep", "z"];
        assert_eq!(watched, expected.map(|d| root.join(d)).into());
        let limit = limit.unwrap_err();
        assert!(matches!(limit.kind, notify::ErrorKind::MaxFilesWatch));
    }
}
