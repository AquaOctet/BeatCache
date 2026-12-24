//! Reconcile (KTD7): disk is truth. A pass compares (rel_path, size, mtime)
//! on disk with the store, hashes only new or changed files, and marks paths
//! that are gone missing. Roots whose folder is unreachable go offline and
//! keep their rows (AE9).

use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::path::Path;

use crate::db::{
    Library, Observation, ObserveOutcome, Root, RootId, RootState, SampleId, StoredPath,
};
use crate::hash::{content_hash, ContentHash};
use crate::path::RelPath;
use crate::scan::walker::{self, is_listable_rel_path, Unreadable, Walk, WalkedFile};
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
    if is_offline(lib, &info)? {
        return go_offline(lib, root, emit);
    }
    let skipped = lib.skipped_in(&info.path);
    let walked = if skipped.iter().any(|s| s.as_str().is_empty()) {
        Ok(Walk::default())
    } else {
        walker::walk_under(&info.path, &info.path, &skipped)
    };
    // A drive that went away during the walk left it incomplete.
    if is_offline(lib, &info)? {
        return go_offline(lib, root, emit);
    }
    let walked = walked.map_err(|source| Error::Unreadable {
        path: info.path.clone(),
        source,
    })?;
    set_state(lib, root, RootState::Available, emit)?;
    match reconcile_scope(lib, &info, "", walked, emit) {
        Ok(mut report) => {
            lib.demote_unreachable(root)?;
            // Again, in case the state was changed meanwhile.
            set_state(lib, root, RootState::Available, emit)?;
            report.state = RootState::Available;
            Ok(report)
        }
        Err(Error::RootOffline(_)) => go_offline(lib, root, emit),
        Err(e) => Err(e),
    }
}

/// Whether a root's files are out of reach: its folder is gone, or it is
/// empty although files in it were there before. The latter is what an
/// unmounted drive looks like when its mount point stays behind (fstab, NFS).
/// A folder that was emptied while the app was closed looks the same; it
/// stays offline, with its rows, until it holds something again or is removed
/// from the library.
pub(crate) fn is_offline(lib: &Library, root: &Root) -> Result<bool> {
    Ok(!root.path.is_dir()
        || (walker::looks_empty(&root.path) && lib.has_present_paths(root.id)?))
}

/// Marks a root offline, keeping its rows (AE9).
pub(crate) fn go_offline(
    lib: &Library,
    root: RootId,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<ReconcileReport> {
    let state = RootState::Offline;
    set_state(lib, root, state, emit)?;
    Ok(ReconcileReport {
        state,
        ..Default::default()
    })
}

/// Stores and announces a root's state if it is another one.
fn set_state(
    lib: &Library,
    root: RootId,
    state: RootState,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<()> {
    if lib.get_root(root)?.is_some_and(|r| r.state != state) {
        lib.set_root_state(root, state)?;
        emit(ScanEvent::RootState { root, state });
    }
    Ok(())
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
    let meta = stat(&full)?;
    reconcile_path_with_metadata(lib, root, rel, meta, &|| true, emit)
}

/// The metadata of `path` itself (links are not followed), `None` when it
/// does not exist, and an error when that cannot be told.
pub(crate) fn stat(path: &Path) -> Result<Option<Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(md) => Ok(Some(md)),
        Err(e) if walker::is_absent(&e) => Ok(None),
        Err(source) => Err(Error::Unreadable {
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// [`reconcile_path`] for a caller that has already stat'd the path:
/// `meta` is `symlink_metadata` of the path inside the root as stored in the
/// library, `None` when it does not exist. `same_folder` is asked once the
/// disk has been read whether the root is still the folder it was; if not,
/// nothing that was read counts and the root is taken to be offline.
pub(crate) fn reconcile_path_with_metadata(
    lib: &Library,
    root: RootId,
    rel: &RelPath,
    meta: Option<Metadata>,
    same_folder: &dyn Fn() -> bool,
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
    let skipped = lib.skipped_in(&info.path);
    let is_skipped = skipped.iter().any(|s| is_inside(&rel.key(), &s.key()));
    let on_disk = match meta {
        _ if is_skipped => Walk::default(),
        Some(md) if md.is_dir() => walker::walk_under(&info.path, &full, &skipped)
            .unwrap_or_else(|e| Walk::failed(full, rel, e)),
        Some(md) if md.is_file() && is_listable_rel_path(rel) => Walk {
            files: vec![WalkedFile {
                path: full,
                rel_path: rel.clone(),
                size: md.len(),
                mtime: walker::mtime_secs(&md),
            }],
            ..Default::default()
        },
        // A symlink, an ignored file, or nothing at all: nothing to list.
        _ => Walk::default(),
    };
    if !same_folder() {
        return Err(Error::RootOffline(root.0));
    }
    reconcile_scope(lib, &info, rel.as_str(), on_disk, emit)
}

/// Applies `on_disk` (the listing of `scope` inside the root) to the store.
/// Absent paths are marked missing before new ones are observed so a move
/// resolves as `Moved` rather than `Duplicate`. Stored paths at or under
/// something unreadable are left as they are.
fn reconcile_scope(
    lib: &Library,
    root: &Root,
    scope: &str,
    on_disk: Walk,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<ReconcileReport> {
    let stored: HashMap<String, StoredPath> = lib
        .paths_in_scope(root.id, scope)?
        .into_iter()
        .map(|p| (RelPath::new(&p.rel_path).key(), p))
        .collect();
    let files = one_file_per_key(on_disk.files, &stored);
    let disk_keys: HashSet<&String> = files.iter().map(|(key, _)| key).collect();
    let mut report = ReconcileReport {
        state: root.state,
        seen: files.len(),
        ..Default::default()
    };
    if let Some(message) = unreadable_message(&on_disk.unreadable) {
        emit(ScanEvent::Error {
            root: Some(root.id),
            message,
        });
    }
    let unreadable: HashSet<String> = on_disk
        .unreadable
        .iter()
        .map(|u| u.rel_path.key())
        .collect();

    for (key, entry) in &stored {
        if !entry.present || disk_keys.contains(key) || is_at_or_under(key, &unreadable) {
            continue;
        }
        // Not gone when only the spelling that was asked about is: on a
        // case-sensitive disk the stored one may be another file, or this
        // one's new name.
        if !is_inside(&entry.rel_path, scope)
            && !matches!(stat(&root.path.join(&entry.rel_path)), Ok(None))
        {
            continue;
        }
        lib.mark_path_missing(root.id, &entry.rel_path)?;
        report.missing += 1;
        emit(ScanEvent::Missing {
            root: root.id,
            rel_path: entry.rel_path.clone(),
        });
    }

    let mut respelled: Vec<(&RelPath, SampleId)> = Vec::new();
    for (key, file) in &files {
        if let Some(entry) = stored.get(key) {
            if entry.present && entry.size == file.size && entry.mtime == file.mtime {
                if entry.rel_path == file.rel_path.as_str() {
                    report.unchanged += 1;
                } else {
                    respelled.push((&file.rel_path, entry.sample_id));
                }
                continue;
            }
        }
        match observe_file(lib, root, scope, file, &mut report, emit) {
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
            Err(Error::Io(_)) if is_offline(lib, root)? => {
                return Err(Error::RootOffline(root.id.0));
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

    // Renamed in case or Unicode form only. An event may still carry the old
    // spelling, which a case-insensitive disk finds just as well.
    if !respelled.is_empty()
        && !scope.is_empty()
        && !walker::is_exact_spelling(&root.path, &RelPath::new(scope))
    {
        report.unchanged += respelled.len();
        return Ok(report);
    }
    for batch in respelled.chunks(500) {
        let paths: Vec<&RelPath> = batch.iter().map(|(rel, _)| *rel).collect();
        lib.respell_paths(root.id, &paths)?;
        for (rel, sample) in batch {
            report.moved += 1;
            emit(ScanEvent::Observed {
                root: root.id,
                rel_path: rel.as_str().to_string(),
                outcome: ObserveOutcome::Moved { sample: *sample },
            });
        }
    }
    Ok(report)
}

/// The walked files with their keys, in walk order. Of two names that differ
/// only in case or Unicode form (KTD13's known limit) the stored one is kept,
/// so that a rescan does not switch between them.
fn one_file_per_key(
    files: Vec<WalkedFile>,
    stored: &HashMap<String, StoredPath>,
) -> Vec<(String, WalkedFile)> {
    let mut out: Vec<(String, WalkedFile)> = Vec::with_capacity(files.len());
    let mut index: HashMap<String, usize> = HashMap::with_capacity(files.len());
    for file in files {
        let key = file.rel_path.key();
        match index.get(&key) {
            None => {
                index.insert(key.clone(), out.len());
                out.push((key, file));
            }
            Some(&i) => {
                if stored
                    .get(&key)
                    .is_some_and(|s| s.rel_path == file.rel_path.as_str())
                {
                    out[i].1 = file;
                }
            }
        }
    }
    out
}

/// Whether `rel_path` is `scope` or inside it, in this exact spelling.
fn is_inside(rel_path: &str, scope: &str) -> bool {
    scope.is_empty()
        || rel_path
            .strip_prefix(scope)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether `key` or one of the folders above it is in `keys`; an empty key
/// stands for the root itself.
fn is_at_or_under(key: &str, keys: &HashSet<String>) -> bool {
    !keys.is_empty()
        && (keys.contains(key)
            || keys.contains("")
            || key
                .match_indices('/')
                .any(|(slash, _)| keys.contains(&key[..slash])))
}

/// One message for everything a walk could not read: a failing disk can have
/// thousands of such folders. The `lost+found` at the top of a Linux drive is
/// always private and never holds samples, so it is not worth a mention.
fn unreadable_message(unreadable: &[Unreadable]) -> Option<String> {
    let denied = |u: &Unreadable| u.error.kind() == std::io::ErrorKind::PermissionDenied;
    let mut unreadable: Vec<&Unreadable> = unreadable
        .iter()
        .filter(|u| !(denied(u) && u.rel_path.as_str() == "lost+found"))
        .collect();
    // The same folders give the same message, whatever order they came in.
    unreadable.sort_by(|a, b| a.path.cmp(&b.path));
    let first = unreadable.first()?;
    let reason = match denied(first) {
        true => "no permission to read it".to_string(),
        false => first.error.to_string(),
    };
    let more = match unreadable.len() - 1 {
        0 => String::new(),
        n => format!(" (and {n} more)"),
    };
    Some(format!(
        "skipped {}: {reason}{more}. Files already listed there are kept",
        first.path.display(),
    ))
}

fn observe_file(
    lib: &Library,
    root: &Root,
    scope: &str,
    file: &WalkedFile,
    report: &mut ReconcileReport,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<ObserveOutcome> {
    let hash = content_hash(&file.path)?;
    // The new place of a moved file may be reported before its old one, which
    // still counts as present then. A scan of the whole root has seen both.
    if !scope.is_empty() {
        mark_old_places_missing(lib, root, file, &hash, report, emit)?;
    }
    Ok(lib.observe(&Observation {
        root: root.id,
        rel_path: file.rel_path.as_str(),
        hash,
        mtime: file.mtime,
    })?)
}

/// Marks the paths in `root` missing at which the content of `file` was known
/// and is gone.
fn mark_old_places_missing(
    lib: &Library,
    root: &Root,
    file: &WalkedFile,
    hash: &ContentHash,
    report: &mut ReconcileReport,
    emit: &mut dyn FnMut(ScanEvent),
) -> Result<()> {
    let Some(sample) = lib.get_sample_by_hash(hash)? else {
        return Ok(());
    };
    for path in lib.paths_for_sample(sample.id)? {
        let is_other = RelPath::new(&path.rel_path).key() != file.rel_path.key();
        if path.root_id == root.id
            && path.present
            && is_other
            && matches!(stat(&root.path.join(&path.rel_path)), Ok(None))
        {
            lib.mark_path_missing(root.id, &path.rel_path)?;
            report.missing += 1;
            emit(ScanEvent::Missing {
                root: root.id,
                rel_path: path.rel_path,
            });
        }
    }
    Ok(())
}
