//! Filesystem watching (KTD7, R10): `notify`'s recommended backend behind
//! `notify-debouncer-full` with `NoCache` and a 500 ms debounce. Every event
//! is a hint that a path may have changed; the worker reconciles that path
//! against disk. A rescan flag (buffer overflow on Windows, `MustScanSubDirs`
//! on macOS) or a backend error schedules a full reconcile of every root.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

pub use notify_debouncer_full::notify;
pub use notify_debouncer_full::{DebounceEventResult, DebouncedEvent};

use notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{new_debouncer_opt, Debouncer, NoCache};

use crate::db::{Library, RootId, RootState};
use crate::path::RelPath;
use crate::scan::reconcile::{
    is_reachable_dir, reconcile_all, reconcile_path_with_metadata, reconcile_root_with,
    ReconcileReport,
};
use crate::scan::walker::is_skipped_segment;
use crate::scan::{Error, Result, ScanEvent};

/// Debounce window: bursts of events within it collapse into one batch.
pub const DEBOUNCE: Duration = Duration::from_millis(500);

/// A root the watcher is following.
#[derive(Debug, Clone)]
struct WatchedRoot {
    id: RootId,
    /// The path as stored in the library.
    stored: PathBuf,
    /// The canonical path, which is what backends report (e.g. `/private/var`
    /// for `/var` on macOS).
    canonical: PathBuf,
}

impl WatchedRoot {
    fn relative(&self, path: &Path) -> Option<RelPath> {
        RelPath::relative_to(&self.canonical, path)
            .or_else(|| RelPath::relative_to(&self.stored, path))
    }
}

enum Command {
    Fs(DebounceEventResult),
    Rescan(RootId),
    RescanAll,
    Stop,
}

type Roots = Arc<Mutex<HashMap<RootId, WatchedRoot>>>;

/// Watches roots and keeps the library in step with disk. `Send + Sync`;
/// the app holds one behind an `Arc` and drains the [`ScanEvent`] receiver
/// returned by [`Watcher::start`].
pub struct Watcher {
    lib: Arc<Library>,
    roots: Roots,
    debouncer: Mutex<Option<Debouncer<RecommendedWatcher, NoCache>>>,
    commands: Sender<Command>,
    events: Sender<ScanEvent>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watcher").finish_non_exhaustive()
    }
}

impl Watcher {
    /// Creates the debouncer and the worker thread. Nothing is watched or
    /// scanned until [`startup`](Self::startup) or [`watch`](Self::watch).
    pub fn start(lib: Arc<Library>) -> Result<(Self, Receiver<ScanEvent>)> {
        let (commands, command_rx) = mpsc::channel::<Command>();
        let (events, event_rx) = mpsc::channel::<ScanEvent>();
        let fs_tx = commands.clone();
        let debouncer = new_debouncer_opt::<_, RecommendedWatcher, NoCache>(
            DEBOUNCE,
            None,
            move |result: DebounceEventResult| {
                let _ = fs_tx.send(Command::Fs(result));
            },
            NoCache::new(),
            notify::Config::default(),
        )?;
        let roots: Roots = Arc::new(Mutex::new(HashMap::new()));
        let worker = {
            let lib = Arc::clone(&lib);
            let roots = Arc::clone(&roots);
            let events = events.clone();
            std::thread::Builder::new()
                .name("scan-watcher".into())
                .spawn(move || worker_loop(lib, roots, command_rx, events))?
        };
        Ok((
            Self {
                lib,
                roots,
                debouncer: Mutex::new(Some(debouncer)),
                commands,
                events,
                worker: Mutex::new(Some(worker)),
            },
            event_rx,
        ))
    }

    /// Startup sequence: reconciles every root synchronously (unreachable
    /// roots go offline, rows kept) and then watches each available one.
    pub fn startup(&self) -> Result<Vec<(RootId, ReconcileReport)>> {
        let mut emit = self.emitter();
        let reports = reconcile_all(&self.lib, &mut emit)?;
        for (root, report) in &reports {
            if report.state == RootState::Available {
                if let Err(e) = self.watch(*root) {
                    emit(ScanEvent::Error {
                        root: Some(*root),
                        message: e.to_string(),
                    });
                }
            }
        }
        Ok(reports)
    }

    /// Starts watching a root without scanning it. A root whose folder is
    /// unreachable is marked offline instead.
    pub fn watch(&self, root: RootId) -> Result<()> {
        let info = self
            .lib
            .get_root(root)?
            .ok_or(crate::db::Error::UnknownRoot(root.0))?;
        if !is_reachable_dir(&info.path) {
            if info.state != RootState::Offline {
                self.lib.set_root_state(root, RootState::Offline)?;
                let _ = self.events.send(ScanEvent::RootState {
                    root,
                    state: RootState::Offline,
                });
            }
            return Err(Error::RootOffline(root.0));
        }
        let canonical = std::fs::canonicalize(&info.path).unwrap_or_else(|_| info.path.clone());
        {
            let roots = self.roots.lock().unwrap_or_else(|e| e.into_inner());
            if roots.contains_key(&root) {
                return Ok(());
            }
        }
        self.debouncer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
            .ok_or(Error::Stopped)?
            .watch(&info.path, RecursiveMode::Recursive)?;
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).insert(
            root,
            WatchedRoot {
                id: root,
                stored: info.path,
                canonical,
            },
        );
        Ok(())
    }

    /// Stops watching a root. Its rows are untouched.
    pub fn unwatch(&self, root: RootId) -> Result<()> {
        let removed = self
            .roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&root);
        if let Some(watched) = removed {
            self.debouncer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
                .ok_or(Error::Stopped)?
                .unwatch(&watched.stored)?;
        }
        Ok(())
    }

    /// Ids of the roots currently watched.
    pub fn watched(&self) -> Vec<RootId> {
        let mut ids: Vec<RootId> = self
            .roots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect();
        ids.sort();
        ids
    }

    /// Queues a full reconcile of one root on the worker (manual rescan,
    /// R21). Results arrive as [`ScanEvent::RootReconciled`].
    pub fn rescan(&self, root: RootId) -> Result<()> {
        self.commands
            .send(Command::Rescan(root))
            .map_err(|_| Error::Stopped)
    }

    /// Queues a full reconcile of every root on the worker.
    pub fn rescan_all(&self) -> Result<()> {
        self.commands
            .send(Command::RescanAll)
            .map_err(|_| Error::Stopped)
    }

    /// Reconciles one root synchronously on the caller's thread and, when it
    /// (re)became available, starts watching it.
    pub fn reconcile_now(&self, root: RootId) -> Result<ReconcileReport> {
        let mut emit = self.emitter();
        let report = reconcile_root_with(&self.lib, root, &mut emit)?;
        emit(ScanEvent::RootReconciled { root, report });
        if report.state == RootState::Available {
            let _ = self.watch(root);
        }
        Ok(report)
    }

    /// Feeds a debounced result into the worker exactly as the backend
    /// would. Meant for diagnostics and tests (e.g. a simulated overflow).
    pub fn inject(&self, result: DebounceEventResult) {
        let _ = self.commands.send(Command::Fs(result));
    }

    /// Stops the debouncer and the worker, waiting for in-flight work.
    pub fn stop(self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
        if let Some(debouncer) = self
            .debouncer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            debouncer.stop();
        }
    }

    fn emitter(&self) -> impl FnMut(ScanEvent) + '_ {
        move |event| {
            let _ = self.events.send(event);
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
    }
}

fn worker_loop(
    lib: Arc<Library>,
    roots: Roots,
    commands: Receiver<Command>,
    events: Sender<ScanEvent>,
) {
    let mut emit = |event: ScanEvent| {
        let _ = events.send(event);
    };
    while let Ok(command) = commands.recv() {
        match command {
            Command::Stop => break,
            Command::Rescan(root) => full_reconcile(&lib, root, &mut emit),
            Command::RescanAll => {
                let _ = reconcile_all(&lib, &mut emit);
            }
            Command::Fs(result) => {
                let snapshot: Vec<WatchedRoot> = roots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .cloned()
                    .collect();
                apply_fs_result(&lib, &snapshot, result, &mut emit);
            }
        }
    }
}

fn full_reconcile(lib: &Library, root: RootId, emit: &mut dyn FnMut(ScanEvent)) {
    match reconcile_root_with(lib, root, emit) {
        Ok(report) => emit(ScanEvent::RootReconciled { root, report }),
        Err(e) => emit(ScanEvent::Error {
            root: Some(root),
            message: e.to_string(),
        }),
    }
}

/// Applies one debounced batch. Paths that are gone are reconciled before
/// paths that exist so a rename lands as `Moved`; a rescan flag or any error
/// falls back to a full reconcile.
fn apply_fs_result(
    lib: &Library,
    roots: &[WatchedRoot],
    result: DebounceEventResult,
    emit: &mut dyn FnMut(ScanEvent),
) {
    let events = match result {
        Ok(events) => events,
        Err(errors) => {
            for e in errors {
                emit(ScanEvent::Error {
                    root: None,
                    message: e.to_string(),
                });
            }
            let _ = reconcile_all(lib, emit);
            return;
        }
    };

    let mut rescan_roots: Vec<RootId> = Vec::new();
    let mut rescan_everything = false;
    let mut targets: Vec<(RootId, RelPath)> = Vec::new();

    for event in events {
        if event.need_rescan() {
            let matched: Vec<RootId> = event
                .paths
                .iter()
                .filter_map(|p| locate(roots, p).map(|(r, _)| r.id))
                .collect();
            if matched.is_empty() {
                rescan_everything = true;
            } else {
                rescan_roots.extend(matched);
            }
            continue;
        }
        if matches!(event.kind, EventKind::Access(_)) {
            continue;
        }
        for path in &event.paths {
            let Some((root, rel)) = locate(roots, path) else {
                continue;
            };
            if rel.as_str().split('/').any(is_skipped_segment) {
                continue;
            }
            if rel.as_str().is_empty() {
                rescan_roots.push(root.id);
                continue;
            }
            if !targets
                .iter()
                .any(|(r, t)| *r == root.id && t.eq_ignore_case(&rel))
            {
                targets.push((root.id, rel));
            }
        }
    }

    if rescan_everything {
        let _ = reconcile_all(lib, emit);
        return;
    }
    rescan_roots.sort();
    rescan_roots.dedup();
    for root in &rescan_roots {
        full_reconcile(lib, *root, emit);
    }
    targets.retain(|(root, _)| !rescan_roots.contains(root));

    // Absent paths first, then the ones that exist on disk. Each target is
    // stat'd once here and the metadata handed on to the reconcile.
    let full_path = |root: RootId, rel: &RelPath| -> Option<PathBuf> {
        roots
            .iter()
            .find(|r| r.id == root)
            .map(|r| r.stored.join(rel.as_str()))
    };
    let (gone, present): (Vec<_>, Vec<_>) = targets
        .into_iter()
        .map(|(root, rel)| {
            let meta = full_path(root, &rel).and_then(|p| std::fs::symlink_metadata(p).ok());
            (root, rel, meta)
        })
        .partition(|(_, _, meta)| meta.is_none());
    for (root, rel, meta) in gone.into_iter().chain(present) {
        if let Err(e) = reconcile_path_with_metadata(lib, root, &rel, meta, emit) {
            emit(ScanEvent::Error {
                root: Some(root),
                message: format!("{rel}: {e}"),
            });
        }
    }
}

/// Finds the watched root containing `path` and the path relative to it.
fn locate<'a>(roots: &'a [WatchedRoot], path: &Path) -> Option<(&'a WatchedRoot, RelPath)> {
    roots
        .iter()
        .find_map(|r| r.relative(path).map(|rel| (r, rel)))
}
