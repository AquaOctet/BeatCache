//! The volume and the level meter, shared between the voices, which run in
//! the device's callback, and whoever sets and shows them. Neither side ever
//! waits for the other.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use super::SampleIter;

/// Frames between two looks at the volume and two reports to the meter.
const BLOCK: u32 = 64;
/// How much of the way to a new volume each frame goes: about 10 ms in all,
/// so that moving the slider does not click.
const GLIDE: f32 = 0.005;

/// Floats are kept as their bits, whose order is the same from 0 up.
#[derive(Clone)]
pub(super) struct Levels {
    volume: Arc<AtomicU32>,
    peaks: Arc<[AtomicU32; 2]>,
}

impl Default for Levels {
    fn default() -> Self {
        Self {
            volume: Arc::new(AtomicU32::new(1f32.to_bits())),
            peaks: Arc::default(),
        }
    }
}

impl Levels {
    /// A factor in `0..=1`; anything that is not a number is ignored.
    pub(super) fn set_volume(&self, volume: f32) {
        if !volume.is_nan() {
            let volume = volume.clamp(0.0, 1.0);
            self.volume.store(volume.to_bits(), Ordering::Relaxed);
        }
    }

    fn volume(&self) -> f32 {
        f32::from_bits(self.volume.load(Ordering::Relaxed))
    }

    /// The highest peaks, left and right, since the last call.
    pub(super) fn take_peaks(&self) -> [f32; 2] {
        [0, 1].map(|side: usize| f32::from_bits(self.peaks[side].swap(0, Ordering::Relaxed)))
    }

    /// `samples` at the volume, measured before it is applied.
    pub(super) fn apply(&self, samples: SampleIter, channels: u16) -> SampleIter {
        Box::new(Leveled {
            samples,
            stereo: channels == 2,
            right: false,
            gain: self.volume(),
            target: self.volume(),
            peaks: [0.0; 2],
            frames: 0,
            levels: self.clone(),
        })
    }
}

struct Leveled {
    samples: SampleIter,
    stereo: bool,
    /// Whether the next sample is one of the right channel.
    right: bool,
    gain: f32,
    target: f32,
    peaks: [f32; 2],
    frames: u32,
    levels: Levels,
}

impl Leveled {
    fn report(&mut self) {
        // One channel is heard on both sides.
        let [left, right] = self.peaks;
        let right = if self.stereo { right } else { left };
        for (shared, peak) in self.levels.peaks.iter().zip([left, right]) {
            shared.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }
        self.peaks = [0.0; 2];
        self.frames = 0;
    }
}

impl Iterator for Leveled {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let Some(sample) = self.samples.next() else {
            self.report();
            return None;
        };
        if !self.right {
            if self.frames == BLOCK {
                self.report();
                self.target = self.levels.volume();
            }
            self.frames += 1;
            if self.gain != self.target {
                self.gain += (self.target - self.gain) * GLIDE;
                if (self.target - self.gain).abs() < 1e-4 {
                    self.gain = self.target;
                }
            }
        }
        let side = usize::from(self.right);
        // `max` passes over what is not a number.
        self.peaks[side] = self.peaks[side].max(sample.abs());
        self.right = self.stereo && !self.right;
        Some(sample * self.gain)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(levels: &Levels, samples: Vec<f32>, channels: u16) -> SampleIter {
        levels.apply(Box::new(samples.into_iter()), channels)
    }

    #[test]
    fn full_volume_changes_nothing() {
        let samples: Vec<f32> = (0..999).map(|i| (i as f32 * 0.1).sin()).collect();
        let out: Vec<f32> = voice(&Levels::default(), samples.clone(), 1).collect();
        assert_eq!(out, samples);
    }

    #[test]
    fn a_new_volume_is_reached_without_a_jump() {
        let levels = Levels::default();
        let mut out = voice(&levels, vec![1.0; 20_000], 2);
        assert_eq!(out.next(), Some(1.0));
        levels.set_volume(0.25);
        let out: Vec<f32> = out.collect();
        for pair in out.windows(2) {
            assert!((pair[0] - pair[1]).abs() < 0.005, "{pair:?}");
        }
        assert_eq!(out.last(), Some(&0.25));
        // The next voice starts at it.
        assert_eq!(voice(&levels, vec![1.0], 1).next(), Some(0.25));
        levels.set_volume(f32::NAN);
        assert_eq!(levels.volume(), 0.25);
        levels.set_volume(7.0);
        assert_eq!(levels.volume(), 1.0);
    }

    #[test]
    fn peaks_are_those_of_the_sample_since_the_last_look() {
        let levels = Levels::default();
        levels.set_volume(0.0);
        assert_eq!(voice(&levels, vec![0.5, -0.8, 0.1, 0.2], 2).count(), 4);
        assert_eq!(levels.take_peaks(), [0.5, 0.8]);
        assert_eq!(levels.take_peaks(), [0.0, 0.0]);
        assert_eq!(voice(&levels, vec![-0.3, f32::NAN], 1).count(), 2);
        assert_eq!(levels.take_peaks(), [0.3, 0.3]);
        // Long before the end.
        let mut long = voice(&levels, vec![0.6; 10_000], 1);
        assert_eq!(long.by_ref().take(200).count(), 200);
        assert_eq!(levels.take_peaks(), [0.6, 0.6]);
    }
}
