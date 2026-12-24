//! Scanning (KTD7): roots are walked, watched, and reconciled so the
//! index reflects disk within seconds and never silently drifts.
//!
//! - [`walker`] lists the audio files under a folder (allowlist and skip
//!   rules).
//! - [`reconcile`] compares what is on disk with what the store holds using
//!   (rel_path, size, mtime), hashing only new or changed files and marking
//!   absent paths missing. It is the source of truth; it runs at startup for
//!   every root and on a manual rescan (R21). What cannot be read, a folder
//!   or a whole drive, is reported and never taken for deleted.
//! - [`watcher`] turns filesystem notifications into targeted reconciles
//!   (R10). Events are hints; an overflow or backend error schedules a full
//!   reconcile of every root.

pub mod reconcile;
pub mod walker;
pub mod watcher;

use crate::db::{ObserveOutcome, RootId, RootState};

pub(crate) use reconcile::is_offline;
pub use reconcile::{reconcile_path, reconcile_root, ReconcileReport};
pub use walker::{is_audio_extension, walk, WalkedFile, AUDIO_EXTENSIONS};
pub use watcher::{Watcher, DEBOUNCE};

/// Errors from scanning.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Db(#[from] crate::db::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("watch error: {0}")]
    Notify(#[from] notify::Error),
    #[error("cannot read {}: {source}", path.display())]
    Unreadable {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("root {0} is offline")]
    RootOffline(i64),
    #[error("the watcher has stopped")]
    Stopped,
}

pub type Result<T> = std::result::Result<T, Error>;

/// What the scanner did, for the app to consume from the watcher's channel.
#[derive(Debug, Clone, PartialEq)]
pub enum ScanEvent {
    /// A full reconcile of a root finished.
    RootReconciled {
        root: RootId,
        report: ReconcileReport,
    },
    /// A root's availability changed (R22, AE9).
    RootState { root: RootId, state: RootState },
    /// One file was hashed and applied to the store.
    Observed {
        root: RootId,
        rel_path: String,
        outcome: ObserveOutcome,
    },
    /// One path was found gone and marked missing.
    Missing { root: RootId, rel_path: String },
    /// Something went wrong; the index may lag until the next reconcile.
    Error {
        root: Option<RootId>,
        message: String,
    },
}
