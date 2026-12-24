//! The part of [Signalsmith Stretch](https://github.com/Signalsmith-Audio/signalsmith-stretch)
//! that BeatCache uses: another length at the same pitch.

use std::ffi::{c_int, c_void};
use std::ops::RangeInclusive;
use std::ptr::NonNull;

unsafe extern "C" {
    fn beatcache_stretch_new(channels: c_int, rate: f32) -> *mut c_void;
    fn beatcache_stretch_free(stretch: *mut c_void);
    fn beatcache_stretch_input_latency(stretch: *const c_void) -> c_int;
    fn beatcache_stretch_output_latency(stretch: *const c_void) -> c_int;
    fn beatcache_stretch_process(
        stretch: *mut c_void,
        input: *const f32,
        frames_in: c_int,
        output: *mut f32,
        frames_out: c_int,
    ) -> bool;
}

/// Sample rates it can work at. At a few hertz it would never end.
pub const RATES: RangeInclusive<u32> = 1_000..=1_000_000;

/// A stream that is stretched. The same frames in the same portions always
/// give the same result.
pub struct Stretch {
    inner: NonNull<c_void>,
    channels: usize,
}

// SAFETY: it owns all of its state, and has none that belongs to a thread.
unsafe impl Send for Stretch {}

impl Stretch {
    /// `None` for a rate outside [`RATES`], for no channels or more than 64,
    /// and without memory.
    pub fn new(channels: usize, rate: u32) -> Option<Self> {
        if !RATES.contains(&rate) || !(1..=64).contains(&channels) {
            return None;
        }
        // SAFETY: the arguments are in range; a failure gives null.
        let inner = unsafe { beatcache_stretch_new(channels as c_int, rate as f32) };
        Some(Self {
            inner: NonNull::new(inner)?,
            channels,
        })
    }

    /// Frames between the newest one fed and the one being worked on.
    pub fn input_latency(&self) -> usize {
        // SAFETY: `inner` is valid as long as `self`.
        unsafe { beatcache_stretch_input_latency(self.inner.as_ptr()) as usize }
    }

    /// Frames between the one being worked on and the newest result.
    pub fn output_latency(&self) -> usize {
        // SAFETY: as above.
        unsafe { beatcache_stretch_output_latency(self.inner.as_ptr()) as usize }
    }

    /// Turns interleaved frames into as many as fit in `output`; false without
    /// memory.
    ///
    /// # Panics
    /// For half frames, or more than fit in an `i32`.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> bool {
        let frames = |samples: usize| {
            assert_eq!(samples % self.channels, 0, "whole frames");
            c_int::try_from(samples / self.channels).expect("not that many frames")
        };
        let (frames_in, frames_out) = (frames(input.len()), frames(output.len()));
        // SAFETY: the counts are those of the slices, and `inner` is valid.
        unsafe {
            beatcache_stretch_process(
                self.inner.as_ptr(),
                input.as_ptr(),
                frames_in,
                output.as_mut_ptr(),
                frames_out,
            )
        }
    }
}

impl Drop for Stretch {
    fn drop(&mut self) {
        // SAFETY: nothing uses it after this.
        unsafe { beatcache_stretch_free(self.inner.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_formats_are_refused() {
        for (channels, rate) in [(0, 44_100), (65, 44_100), (1, 0), (1, 30), (1, 100_000_000)] {
            assert!(
                Stretch::new(channels, rate).is_none(),
                "{channels} at {rate}"
            );
        }
    }

    #[test]
    fn the_same_sound_gives_the_same_result_at_any_length() {
        let sound: Vec<f32> = (0..44_100).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        for times in [0.5, 1.3, 2.5, 5.0] {
            let render = || {
                let mut out = vec![0.0; (sound.len() as f64 * times) as usize];
                assert!(Stretch::new(1, 44_100).unwrap().process(&sound, &mut out));
                out
            };
            let first = render();
            assert!(first.iter().any(|s| s.abs() > 0.3), "{times}");
            assert!(first == render(), "{times}");
        }
    }
}
