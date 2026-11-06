//! The pipeline's work queue (U8, KTD12): one lane per stage, a priority
//! set that lets the app push a sample to the front of every lane it still
//! has to pass through (AE10), an in-flight set so a sample is never
//! processed twice at once, and a cancellation flag that wakes every waiter.
//!
//! The database is the durable queue (any sample not in a terminal state is
//! work); this type is the in-memory schedule the threads pull from. It is
//! rebuilt from the database on startup and fed by the scanner afterwards.

use std::collections::{HashSet, VecDeque};
use std::sync::{Condvar, Mutex, MutexGuard};

use crate::db::SampleId;

/// The three analysis stages, in pipeline order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Descriptors from the decoded stream (a worker).
    Descriptors,
    /// The mn10_as embedding (the dedicated embedding thread).
    Embedding,
    /// Category prediction from vector plus descriptors (a worker).
    Category,
}

impl Stage {
    fn index(self) -> usize {
        match self {
            Stage::Descriptors => 0,
            Stage::Embedding => 1,
            Stage::Category => 2,
        }
    }
}

/// One unit of worker work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    pub stage: Stage,
    pub id: SampleId,
}

#[derive(Debug, Default)]
struct Inner {
    lanes: [VecDeque<SampleId>; 3],
    /// Every id sitting in a lane.
    queued: HashSet<SampleId>,
    /// Every id a thread is currently working on.
    in_flight: HashSet<SampleId>,
    /// Ids to keep at the front of every lane until they finish.
    priority: HashSet<SampleId>,
    cancelled: bool,
}

/// Thread-safe stage queue; see the module docs.
#[derive(Debug, Default)]
pub struct Queue {
    inner: Mutex<Inner>,
    changed: Condvar,
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds `id` to a stage's lane unless it is already queued or in
    /// flight. Returns whether it was added.
    pub fn push(&self, stage: Stage, id: SampleId) -> bool {
        let mut g = self.lock();
        if g.queued.contains(&id) || g.in_flight.contains(&id) {
            return false;
        }
        let front = g.priority.contains(&id);
        let lane = &mut g.lanes[stage.index()];
        if front {
            lane.push_front(id);
        } else {
            lane.push_back(id);
        }
        g.queued.insert(id);
        drop(g);
        self.changed.notify_all();
        true
    }

    /// Marks `id` as urgent: it moves to the front of its current lane and
    /// enters the front of every later lane until it finishes.
    pub fn prioritize(&self, id: SampleId) {
        let mut g = self.lock();
        g.priority.insert(id);
        for lane in &mut g.lanes {
            if let Some(pos) = lane.iter().position(|x| *x == id) {
                lane.remove(pos);
                lane.push_front(id);
            }
        }
        drop(g);
        self.changed.notify_all();
    }

    /// Whether `id` is currently prioritized.
    pub fn is_prioritized(&self, id: SampleId) -> bool {
        self.lock().priority.contains(&id)
    }

    /// Blocks until worker work is available: the category lane first (it
    /// finishes samples), then the descriptors lane. A prioritized sample in
    /// either lane wins over unprioritized ones. `None` once cancelled.
    pub fn pop_worker(&self) -> Option<Work> {
        let mut g = self.lock();
        loop {
            if g.cancelled {
                return None;
            }
            let pick = worker_pick(&g);
            if let Some(stage) = pick {
                let id = g.lanes[stage.index()].pop_front().expect("non-empty lane");
                g.queued.remove(&id);
                g.in_flight.insert(id);
                return Some(Work { stage, id });
            }
            g = self.changed.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Blocks until embedding work is available and takes up to `max`
    /// samples from the embedding lane. `None` once cancelled.
    pub fn pop_embed_batch(&self, max: usize) -> Option<Vec<SampleId>> {
        let mut g = self.lock();
        loop {
            if g.cancelled {
                return None;
            }
            let lane = &mut g.lanes[Stage::Embedding.index()];
            if !lane.is_empty() {
                let n = lane.len().min(max.max(1));
                let batch: Vec<SampleId> = lane.drain(..n).collect();
                for id in &batch {
                    g.queued.remove(id);
                    g.in_flight.insert(*id);
                }
                return Some(batch);
            }
            g = self.changed.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Releases an in-flight sample. With `next` it re-enters the queue at
    /// that stage (front when prioritized); without, it is done and any
    /// priority mark is cleared.
    pub fn finish(&self, id: SampleId, next: Option<Stage>) {
        let mut g = self.lock();
        g.in_flight.remove(&id);
        match next {
            Some(stage) => {
                if !g.queued.contains(&id) {
                    let front = g.priority.contains(&id);
                    let lane = &mut g.lanes[stage.index()];
                    if front {
                        lane.push_front(id);
                    } else {
                        lane.push_back(id);
                    }
                    g.queued.insert(id);
                }
            }
            None => {
                g.priority.remove(&id);
            }
        }
        drop(g);
        self.changed.notify_all();
    }

    /// Stops every blocked and future pop.
    pub fn cancel(&self) {
        self.lock().cancelled = true;
        self.changed.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    /// True when no sample is queued or in flight.
    pub fn is_idle(&self) -> bool {
        let g = self.lock();
        g.queued.is_empty() && g.in_flight.is_empty()
    }

    /// Number of samples queued in `stage`'s lane.
    pub fn queued_in(&self, stage: Stage) -> usize {
        self.lock().lanes[stage.index()].len()
    }

    /// Number of samples currently being processed.
    pub fn in_flight(&self) -> usize {
        self.lock().in_flight.len()
    }
}

fn worker_pick(g: &Inner) -> Option<Stage> {
    let category = &g.lanes[Stage::Category.index()];
    let descriptors = &g.lanes[Stage::Descriptors.index()];
    let urgent = |lane: &VecDeque<SampleId>| lane.front().is_some_and(|id| g.priority.contains(id));
    if urgent(category) {
        Some(Stage::Category)
    } else if urgent(descriptors) {
        Some(Stage::Descriptors)
    } else if !category.is_empty() {
        Some(Stage::Category)
    } else if !descriptors.is_empty() {
        Some(Stage::Descriptors)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: i64) -> SampleId {
        SampleId(n)
    }

    #[test]
    fn push_dedups_queued_and_in_flight() {
        let q = Queue::new();
        assert!(q.push(Stage::Descriptors, id(1)));
        assert!(!q.push(Stage::Descriptors, id(1)));
        let w = q.pop_worker().unwrap();
        assert_eq!(
            w,
            Work {
                stage: Stage::Descriptors,
                id: id(1)
            }
        );
        assert!(!q.push(Stage::Embedding, id(1)), "in flight");
        q.finish(id(1), Some(Stage::Embedding));
        assert_eq!(q.queued_in(Stage::Embedding), 1);
        assert!(!q.is_idle());
        assert_eq!(q.pop_embed_batch(16).unwrap(), vec![id(1)]);
        q.finish(id(1), None);
        assert!(q.is_idle());
    }

    #[test]
    fn category_lane_is_served_before_descriptors() {
        let q = Queue::new();
        q.push(Stage::Descriptors, id(1));
        q.push(Stage::Category, id(2));
        assert_eq!(q.pop_worker().unwrap().id, id(2));
        assert_eq!(q.pop_worker().unwrap().id, id(1));
    }

    #[test]
    fn prioritized_sample_moves_to_the_front_and_stays_ahead_across_stages() {
        let q = Queue::new();
        for n in 1..=5 {
            q.push(Stage::Descriptors, id(n));
        }
        q.push(Stage::Category, id(9));
        q.prioritize(id(4));
        assert_eq!(
            q.pop_worker().unwrap().id,
            id(4),
            "urgent beats category lane"
        );
        q.finish(id(4), Some(Stage::Embedding));
        q.push(Stage::Embedding, id(7));
        assert_eq!(q.pop_embed_batch(1).unwrap(), vec![id(4)]);
        q.finish(id(4), Some(Stage::Category));
        assert_eq!(q.pop_worker().unwrap().id, id(4));
        q.finish(id(4), None);
        assert!(!q.is_prioritized(id(4)));
        assert_eq!(q.pop_worker().unwrap().id, id(9));
    }

    #[test]
    fn prioritize_before_push_still_goes_first() {
        let q = Queue::new();
        q.prioritize(id(3));
        q.push(Stage::Descriptors, id(1));
        q.push(Stage::Descriptors, id(3));
        assert_eq!(q.pop_worker().unwrap().id, id(3));
    }

    #[test]
    fn embed_batches_are_capped() {
        let q = Queue::new();
        for n in 1..=20 {
            q.push(Stage::Embedding, id(n));
        }
        assert_eq!(q.pop_embed_batch(16).unwrap().len(), 16);
        assert_eq!(q.pop_embed_batch(16).unwrap().len(), 4);
        assert_eq!(q.in_flight(), 20);
    }

    #[test]
    fn cancel_wakes_blocked_pops() {
        let q = std::sync::Arc::new(Queue::new());
        let worker = {
            let q = q.clone();
            std::thread::spawn(move || q.pop_worker())
        };
        let embedder = {
            let q = q.clone();
            std::thread::spawn(move || q.pop_embed_batch(16))
        };
        std::thread::sleep(std::time::Duration::from_millis(30));
        q.cancel();
        assert_eq!(worker.join().unwrap(), None);
        assert_eq!(embedder.join().unwrap(), None);
        assert!(q.is_cancelled());
    }
}
