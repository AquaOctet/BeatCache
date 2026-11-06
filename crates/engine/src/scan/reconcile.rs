//! Reconcile (KTD7): disk is truth. A pass compares (rel_path, size, mtime)
//! on disk with the store, hashes only new or changed files, and marks paths
//! that are gone missing. Roots whose folder is unreachable go offline and
//! keep their rows (AE9).

use std::collections::HashMap;
use std::fs::Metadata;
use std::path::Path;

use crate::db::{Library, Observation, ObserveOutcome, Root, RootId, RootState, StoredPath};
use crate::hash::content_hash;
use crate::path::RelPath;
use crate::scan::walker::{self, is_listable_rel_path, WalkedFile};
use crate::scan::{Error, Result, ScanEvent};

/// Counts from one reconcile pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileReport {
    /// The root's state after the pass.
    pub state: RootState,
    /// Files found on disk within the reconciled scope.
    pub seen: usize,
    /// Files whose (size, mtime) matched the store and were not hashed.
    pub unchanged: usize,
    /// Files hashed because they were new, changed, or previously missing.
    pub hashed: usize,
    pub added: usize,
    pub changed: usize,
    pub moved: usize,
    pub duplicated: usize,
    /// Stored paths no longer on disk that were marked missing.
    pub missing: usize,
}

impl Default for ReconcileReport {
    fn default() -> Self {
        Self {
            state: RootState::Available,
            seen: 0,
            unchanged: 0,
            hashed: 0,
            added: 0,
            changed: 0,
            moved: 0,
            duplicated: 0,
            missing: 0,
        }
    }
}

/// Reconciles a whole root. An unreachable root folder marks the root
/// offline (rows kept) and returns a report with `state == Offline`; a
/// reachable one is walked and returned to `available`.
pub fn reconcile_root(lib: &Library, root: RootId) -> Result<ReconcileReport> {
    reconcile_root_with(lib, root, &mut |_| {})
}

/// [`reconcile_root`] that also reports each change through `emit`.
pub fn reconcile_root_with(
    lib: &Library,
    root: RootId,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<ReconcileReport> {
    let info = lib
        .get_root(root)?
        .ok_or(crate::db::Error::UnknownRoot(root.0))?;
    if !info.path.is_dir() {
        if info.state != RootState::Offline {
            lib.set_root_state(root, RootState::Offline)?;
            emit(ScanEvent::RootState {
                root,
                state: RootState::Offline,
            });
        }
        return Ok(ReconcileReport {
            state: RootState::Offline,
            ..Default::default()
        });
    }
    let on_disk = walker::walk(&info.path)?;
    let mut report = reconcile_scope(lib, &info, "", on_disk, emit)?;
    if info.state != RootState::Available {
        lib.set_root_state(root, RootState::Available)?;
        emit(ScanEvent::RootState {
            root,
            state: RootState::Available,
        });
    }
    report.state = RootState::Available;
    Ok(report)
}

/// Reconciles one path inside a root: a folder is walked, a file is
/// compared and hashed if needed, and a path that no longer exists marks
/// every stored path at or under it missing. The root must be available.
pub fn reconcile_path(
    lib: &Library,
    root: RootId,
    rel: &RelPath,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<ReconcileReport> {
    let full = lib
        .get_root(root)?
        .ok_or(crate::db::Error::UnknownRoot(root.0))?
        .path
        .join(rel.as_str());
    let meta = std::fs::symlink_metadata(full).ok();
    reconcile_path_with_metadata(lib, root, rel, meta, emit)
}

/// [`reconcile_path`] for a caller that has already stat'd the path:
/// `meta` is `symlink_metadata` of the path inside the root as stored in the
/// library, `None` when it does not exist.
pub fn reconcile_path_with_metadata(
    lib: &Library,
    root: RootId,
    rel: &RelPath,
    meta: Option<Metadata>,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<ReconcileReport> {
    let info = lib
        .get_root(root)?
        .ok_or(crate::db::Error::UnknownRoot(root.0))?;
    if !info.path.is_dir() {
        return Err(Error::RootOffline(root.0));
    }
    if rel.as_str().is_empty() {
        return reconcile_root_with(lib, root, emit);
    }
    let full = info.path.join(rel.as_str());
    let on_disk = match meta {
        Some(md) if md.is_dir() => walker::walk_under(&info.path, &full)?,
        Some(md) if md.is_file() && is_listable_rel_path(rel) => vec![WalkedFile {
            path: full.clone(),
            rel_path: rel.clone(),
            size: md.len(),
            mtime: walker::mtime_secs(&md),
        }],
        // A symlink, an ignored file, or nothing at all: nothing to list.
        _ => Vec::new(),
    };
    reconcile_scope(lib, &info, rel.as_str(), on_disk, emit)
}

/// Applies `on_disk` (the complete listing of `scope` inside the root) to
/// the store. Absent paths are marked missing before new ones are observed so
/// a move resolves as `Moved` rather than `Duplicate`.
fn reconcile_scope(
    lib: &Library,
    root: &Root,
    scope: &str,
    on_disk: Vec<WalkedFile>,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<ReconcileReport> {
    let mut report = ReconcileReport {
        state: root.state,
        seen: on_disk.len(),
        ..Default::default()
    };
    let scope_key = RelPath::new(scope).key();
    let stored: HashMap<String, StoredPath> = lib
        .paths_in_root(root.id)?
        .into_iter()
        .filter(|p| in_scope(&RelPath::new(&p.rel_path).key(), &scope_key))
        .map(|p| (RelPath::new(&p.rel_path).key(), p))
        .collect();
    let disk_keys: std::collections::HashSet<String> =
        on_disk.iter().map(|f| f.rel_path.key()).collect();

    for (key, entry) in &stored {
        if entry.present && !disk_keys.contains(key) {
            lib.mark_path_missing(root.id, &entry.rel_path)?;
            report.missing += 1;
            emit(ScanEvent::Missing {
                root: root.id,
                rel_path: entry.rel_path.clone(),
            });
        }
    }

    for file in &on_disk {
        let key = file.rel_path.key();
        if let Some(entry) = stored.get(&key) {
            if entry.present && entry.size == file.size && entry.mtime == file.mtime {
                report.unchanged += 1;
                continue;
            }
        }
        match observe_file(lib, root.id, file) {
            Ok(outcome) => {
                report.hashed += 1;
                match outcome {
                    ObserveOutcome::Added { .. } => report.added += 1,
                    ObserveOutcome::Unchanged { .. } => report.unchanged += 1,
                    ObserveOutcome::Moved { .. } => report.moved += 1,
                    ObserveOutcome::Duplicate { .. } => report.duplicated += 1,
                    ObserveOutcome::ContentChanged { .. } => report.changed += 1,
                }
                emit(ScanEvent::Observed {
                    root: root.id,
                    rel_path: file.rel_path.as_str().to_string(),
                    outcome,
                });
            }
            // The file vanished or is unreadable mid-scan; the next event or
            // reconcile picks it up again.
            Err(Error::Io(e)) => emit(ScanEvent::Error {
                root: Some(root.id),
                message: format!("{}: {e}", file.path.display()),
            }),
            Err(e) => return Err(e),
        }
    }
    Ok(report)
}

/// True when `key` equals `scope_key` or lies under it (`""` is everything).
fn in_scope(key: &str, scope_key: &str) -> bool {
    scope_key.is_empty()
        || key == scope_key
        || (key.len() > scope_key.len()
            && key.starts_with(scope_key)
            && key.as_bytes()[scope_key.len()] == b'/')
}

fn observe_file(lib: &Library, root: RootId, file: &WalkedFile) -> Result<ObserveOutcome> {
    let hash = content_hash(&file.path)?;
    Ok(lib.observe(&Observation {
        root,
        rel_path: file.rel_path.as_str(),
        hash,
        mtime: file.mtime,
    })?)
}

/// Reconciles every root in the library, returning one report per root.
/// Errors on one root are reported through `emit` and do not stop the rest.
pub fn reconcile_all(
    lib: &Library,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<Vec<(RootId, ReconcileReport)>> {
    let mut out = Vec::new();
    for root in lib.list_roots()? {
        match reconcile_root_with(lib, root.id, emit) {
            Ok(report) => {
                emit(ScanEvent::RootReconciled {
                    root: root.id,
                    report,
                });
                out.push((root.id, report));
            }
            Err(e) => emit(ScanEvent::Error {
                root: Some(root.id),
                message: e.to_string(),
            }),
        }
    }
    Ok(out)
}

/// Whether `path` (absolute) is a reachable folder; shared by the watcher.
pub(crate) fn is_reachable_dir(path: &Path) -> bool {
    path.is_dir()
}
