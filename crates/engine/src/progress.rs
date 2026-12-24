//! Analysis progress (R22, KTD12): per-root counts of samples waiting,
//! done, and failed, emitted by the pipeline at most once per interval so
//! the UI can show partial results without being flooded.

use std::time::{Duration, Instant};

use crate::db::RootId;

/// Default minimum spacing between two progress events. Each event recounts
/// the library (about 0.2 s at 140,000 samples), so the default leaves most
/// of every interval free.
pub const DEFAULT_PROGRESS_INTERVAL: Duration = Duration::from_secs(1);

/// Counts for one root over its present paths. Waiting covers the internal
/// `Listed`, `Described`, and `Embedded` states; done is `Categorized`;
/// failed is `Failed`. Missing samples are not counted. An offline root has
/// zeros there and says in the last two fields what it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootProgress {
    pub root: RootId,
    pub waiting: u64,
    pub done: u64,
    pub failed: u64,
    /// Samples that wait for this offline root to return before they can be
    /// analyzed. Only those without a copy in an available root.
    pub offline_waiting: u64,
    /// All samples out of reach until then, analyzed ones included.
    pub offline_total: u64,
}

/// Library-wide totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Totals {
    pub waiting: u64,
    pub done: u64,
    pub failed: u64,
    /// See [`RootProgress::offline_waiting`].
    pub offline_waiting: u64,
    /// See [`RootProgress::offline_total`].
    pub offline_total: u64,
}

/// One progress event: a snapshot of every root's counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub roots: Vec<RootProgress>,
    /// Bumped each time a new category head has been applied to the library or
    /// missing loudness was filled in, which changes what samples show
    /// without changing any count above.
    pub predictions: u64,
    /// When the snapshot was taken.
    pub at: Instant,
}

impl Progress {
    /// Sums the counts over every root.
    pub fn totals(&self) -> Totals {
        self.roots.iter().fold(Totals::default(), |t, r| Totals {
            waiting: t.waiting + r.waiting,
            done: t.done + r.done,
            failed: t.failed + r.failed,
            offline_waiting: t.offline_waiting + r.offline_waiting,
            offline_total: t.offline_total + r.offline_total,
        })
    }

    /// Whether no sample is waiting, neither for its turn nor for an offline
    /// root.
    pub fn is_complete(&self) -> bool {
        let t = self.totals();
        t.waiting == 0 && t.offline_waiting == 0
    }
}
