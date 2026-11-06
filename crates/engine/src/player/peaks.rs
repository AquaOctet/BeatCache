//! Waveform peaks: min/max per bucket for a requested pixel width, with a
//! small in-memory cache keyed by file identity (path + size + mtime).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::analyze::MonoDecoder;

use super::{PlayerError, Result};

/// `(min, max)` per bucket, both within `[-1, 1]`.
pub type Peaks = Vec<(f32, f32)>;

/// Computes `width` `(min, max)` buckets over the whole file in one streaming pass.
///
/// Buckets are laid out against the container's declared frame count so long
/// files never need to be held in memory; when the container does not declare
/// a length the samples are collected first.
pub fn compute_peaks(path: &Path, width: usize) -> Result<Peaks> {
    if width == 0 {
        return Err(PlayerError::InvalidWidth);
    }
    let mut dec = MonoDecoder::open(path)?;
    match dec.declared_frames() {
        Some(total) if total > 0 => {
            let mut acc = Accumulator::new(width, total);
            while let Some(chunk) = dec.next_chunk()? {
                acc.push(chunk);
            }
            Ok(acc.finish())
        }
        _ => {
            let mut samples = Vec::new();
            while let Some(chunk) = dec.next_chunk()? {
                samples.extend_from_slice(chunk);
            }
            Ok(bucket(&samples, width))
        }
    }
}

/// Buckets an in-memory buffer.
pub fn bucket(samples: &[f32], width: usize) -> Peaks {
    let mut acc = Accumulator::new(width, samples.len() as u64);
    acc.push(samples);
    acc.finish()
}

struct Accumulator {
    width: usize,
    total: u64,
    pos: u64,
    peaks: Vec<Option<(f32, f32)>>,
}

impl Accumulator {
    fn new(width: usize, total: u64) -> Self {
        Self {
            width,
            total: total.max(1),
            pos: 0,
            peaks: vec![None; width],
        }
    }

    fn push(&mut self, chunk: &[f32]) {
        for &s in chunk {
            let s = s.clamp(-1.0, 1.0);
            let idx = ((self.pos * self.width as u64) / self.total) as usize;
            let idx = idx.min(self.width - 1);
            self.peaks[idx] = Some(match self.peaks[idx] {
                Some((lo, hi)) => (lo.min(s), hi.max(s)),
                None => (s, s),
            });
            self.pos += 1;
        }
    }

    fn finish(self) -> Peaks {
        self.peaks
            .into_iter()
            .map(|p| p.unwrap_or((0.0, 0.0)))
            .collect()
    }
}

/// Identity of a file's content for cache purposes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PeaksKey {
    pub path: PathBuf,
    pub size: u64,
    pub mtime: Option<SystemTime>,
    pub width: usize,
}

impl PeaksKey {
    fn for_file(path: &Path, width: usize) -> Result<Self> {
        let meta = std::fs::metadata(path).map_err(|source| {
            PlayerError::Analyze(crate::analyze::AnalyzeError::Io {
                path: path.to_path_buf(),
                source,
            })
        })?;
        Ok(Self {
            path: path.to_path_buf(),
            size: meta.len(),
            mtime: meta.modified().ok(),
            width,
        })
    }
}

/// Bounded LRU of computed peaks, shared between `Player` clones.
#[derive(Clone)]
pub struct PeaksCache {
    inner: Arc<Mutex<CacheInner>>,
}

struct CacheInner {
    capacity: usize,
    map: HashMap<PeaksKey, Arc<Peaks>>,
    order: VecDeque<PeaksKey>,
}

impl PeaksCache {
    /// Cache holding at most `capacity` entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(CacheInner {
                capacity: capacity.max(1),
                map: HashMap::new(),
                order: VecDeque::new(),
            })),
        }
    }

    /// Returns cached peaks for `path` at `width`, computing and storing them on a miss.
    pub fn get_or_compute(&self, path: &Path, width: usize) -> Result<Arc<Peaks>> {
        if width == 0 {
            return Err(PlayerError::InvalidWidth);
        }
        let key = PeaksKey::for_file(path, width)?;
        if let Some(hit) = self.lookup(&key) {
            return Ok(hit);
        }
        let peaks = Arc::new(compute_peaks(path, width)?);
        self.insert(key, peaks.clone());
        Ok(peaks)
    }

    /// Number of cached entries.
    pub fn len(&self) -> usize {
        self.inner.lock().expect("peaks cache poisoned").map.len()
    }

    /// Whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lookup(&self, key: &PeaksKey) -> Option<Arc<Peaks>> {
        let mut inner = self.inner.lock().expect("peaks cache poisoned");
        let hit = inner.map.get(key).cloned()?;
        if let Some(i) = inner.order.iter().position(|k| k == key) {
            inner.order.remove(i);
        }
        inner.order.push_back(key.clone());
        Some(hit)
    }

    fn insert(&self, key: PeaksKey, peaks: Arc<Peaks>) {
        let mut inner = self.inner.lock().expect("peaks cache poisoned");
        while inner.map.len() >= inner.capacity {
            match inner.order.pop_front() {
                Some(old) => {
                    inner.map.remove(&old);
                }
                None => break,
            }
        }
        inner.order.push_back(key.clone());
        inner.map.insert(key, peaks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_covers_every_sample_once() {
        let samples: Vec<f32> = (0..10).map(|i| i as f32 / 10.0).collect();
        let peaks = bucket(&samples, 4);
        assert_eq!(peaks.len(), 4);
        // 10 samples over 4 buckets: positions 0..=2 land in bucket 0, 8..=9 in bucket 3.
        assert_eq!(peaks[0], (0.0, 0.2));
        assert_eq!(peaks[3], (0.8, 0.9));
    }

    #[test]
    fn more_buckets_than_samples_pads_with_silence() {
        let peaks = bucket(&[0.5, -0.5], 5);
        assert_eq!(peaks.len(), 5);
        assert_eq!(peaks[0], (0.5, 0.5));
        assert_eq!(peaks[4], (0.0, 0.0));
    }

    #[test]
    fn empty_input_yields_silent_buckets() {
        let peaks = bucket(&[], 3);
        assert_eq!(peaks, vec![(0.0, 0.0); 3]);
    }

    #[test]
    fn cache_evicts_least_recently_used() {
        let cache = PeaksCache::new(2);
        let key = |n: u64| PeaksKey {
            path: PathBuf::from(format!("{n}")),
            size: n,
            mtime: None,
            width: 1,
        };
        cache.insert(key(1), Arc::new(vec![]));
        cache.insert(key(2), Arc::new(vec![]));
        assert!(cache.lookup(&key(1)).is_some());
        cache.insert(key(3), Arc::new(vec![]));
        assert!(cache.lookup(&key(2)).is_none(), "2 was least recently used");
        assert!(cache.lookup(&key(1)).is_some());
        assert_eq!(cache.len(), 2);
    }
}
