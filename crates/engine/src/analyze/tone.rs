//! How a sound's tone moves in its first two seconds, for ranking similar
//! sounds. The embedding knows what kind of thing makes a sound, but hardly how
//! it sounds: a dull and a bright snare are nearly the same to it.
//!
//! A [`Tone`] is the level in 32 mel bands over 8 slices of time that start at
//! the onset and grow longer, relative to the loudest, so neither the volume
//! nor silence at the start of the file matters. What all sounds have in common
//! is taken off (`similar_means.f32`, measured over 23,000 samples of all
//! kinds), and the rest is scaled to unit length.

use std::f32::consts::TAU;
use std::sync::LazyLock;

use rustfft::{num_complex::Complex, FftPlanner};

use super::decode::{resample, Mono};
use super::embedding::{EMBED_DIM, MODEL_SAMPLE_RATE, WINDOW_SAMPLES};
use super::Result;

const BANDS: usize = 32;
/// Where the slices end, in seconds after the onset.
const SLICE_ENDS: [f64; 8] = [0.012, 0.03, 0.07, 0.15, 0.3, 0.6, 1.1, 2.0];
/// Numbers in a [`Tone`].
pub const TONE_DIM: usize = BANDS * SLICE_ENDS.len();
const LOWEST_HZ: f64 = 30.0;
const HIGHEST_HZ: f64 = 15_500.0;
const FFT_SIZE: usize = 1024;
const HOP: usize = 160;
/// Samples of the first frame that lie before the onset.
const LEAD: usize = 256;
/// The sound starts where it first reaches this share of its peak.
const ONSET: f32 = 0.05;
const FLOOR_DB: f64 = 60.0;
/// One step of the stored bytes.
const STEP: f32 = 1.0 / 508.0;

/// The means of the embedding and of the tone, which come first and second.
static MEANS: LazyLock<Vec<f32>> = LazyLock::new(|| {
    include_bytes!("similar_means.f32")
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect()
});

/// What the embeddings of all sounds have in common. They are 97% alike, which
/// hides the differences that count.
pub fn common_embedding() -> &'static [f32] {
    &MEANS[..EMBED_DIM]
}

fn common_tone() -> &'static [f32] {
    &MEANS[EMBED_DIM..]
}

/// See the module's description. Unit length, in steps of [`STEP`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tone([i8; TONE_DIM]);

impl Tone {
    /// The tone of a clip that holds the first two seconds of a file.
    pub fn of(clip: &Mono) -> Result<Self> {
        let samples = resample(&clip.samples, clip.sample_rate, MODEL_SAMPLE_RATE)?;
        let mut levels = levels(&samples);
        for (level, common) in levels.iter_mut().zip(common_tone()) {
            *level -= common;
        }
        let length = levels.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-6);
        // `as` keeps what does not fit at the ends of the range.
        Ok(Self(levels.map(|x| (x / length / STEP).round() as i8)))
    }

    /// 1 for the same tone, around 0 for unrelated ones.
    pub fn likeness(&self, other: &Self) -> f32 {
        let sum: i32 = self
            .0
            .iter()
            .zip(&other.0)
            .map(|(a, b)| i32::from(*a) * i32::from(*b))
            .sum();
        sum as f32 * STEP * STEP
    }

    pub fn to_bytes(self) -> [u8; TONE_DIM] {
        self.0.map(|x| x as u8)
    }

    /// `None` for anything but the bytes of a tone.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let bytes: [u8; TONE_DIM] = bytes.try_into().ok()?;
        Some(Self(bytes.map(|x| x as i8)))
    }
}

/// The level of every band in every slice: 1 is the loudest, 0 is 60 dB lower.
fn levels(samples: &[f32]) -> [f32; TONE_DIM] {
    let peak = samples.iter().fold(1e-6f32, |max, x| max.max(x.abs()));
    let onset = samples
        .iter()
        .position(|x| x.abs() > peak * ONSET)
        .unwrap_or(0)
        .saturating_sub(BANDS);
    let samples = &samples[onset..];
    let bins = band_bins();
    let window: Vec<f32> = (0..FFT_SIZE)
        .map(|i| 0.5 - 0.5 * (TAU * i as f32 / FFT_SIZE as f32).cos())
        .collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);

    let mut power = [0f64; TONE_DIM];
    let mut frames = [0u32; SLICE_ENDS.len()];
    let mut frame = vec![Complex::default(); FFT_SIZE];
    for start in (0..WINDOW_SAMPLES).step_by(HOP) {
        let seconds = start as f64 / f64::from(MODEL_SAMPLE_RATE);
        let slice = SLICE_ENDS.partition_point(|end| *end <= seconds);
        // The silence after a short sound counts too.
        frames[slice] += 1;
        if start >= samples.len() {
            continue;
        }
        for (i, value) in frame.iter_mut().enumerate() {
            let sample = (start + i)
                .checked_sub(LEAD)
                .and_then(|at| samples.get(at))
                .unwrap_or(&0.0);
            *value = Complex::new(sample * window[i], 0.0);
        }
        fft.process(&mut frame);
        for (band, &(low, high)) in bins.iter().enumerate() {
            let sum: f64 = frame[low..high]
                .iter()
                .map(|c| f64::from(c.norm_sqr()))
                .sum();
            power[slice * BANDS + band] += sum / (high - low) as f64;
        }
    }
    for (i, power) in power.iter_mut().enumerate() {
        *power /= f64::from(frames[i / BANDS].max(1));
    }
    let loudest = power.iter().copied().fold(1e-12, f64::max);
    power.map(|p| {
        let db = 10.0 * (p / loudest).max(1e-12).log10();
        ((db + FLOOR_DB) / FLOOR_DB).max(0.0) as f32
    })
}

/// The first FFT bin of each mel band and the one after its last.
fn band_bins() -> [(usize, usize); BANDS] {
    let mel = |hz: f64| 2595.0 * (1.0 + hz / 700.0).log10();
    let (low, high) = (mel(LOWEST_HZ), mel(HIGHEST_HZ));
    let bin = |edge: usize| {
        let mel = low + (high - low) * edge as f64 / BANDS as f64;
        let hz = 700.0 * (10f64.powf(mel / 2595.0) - 1.0);
        hz * FFT_SIZE as f64 / f64::from(MODEL_SAMPLE_RATE)
    };
    std::array::from_fn(|band| {
        let first = bin(band).floor() as usize;
        (first, (bin(band + 1).ceil() as usize).max(first + 1))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A decaying tone at 44.1 kHz.
    fn hit(hz: f32, decay: f32, volume: f32, silence: usize) -> Mono {
        let rate = 44_100;
        let sound = (0..rate / 2).map(|i| {
            let t = i as f32 / rate as f32;
            volume * (-t / decay).exp() * (TAU * hz * t).sin()
        });
        let samples: Vec<f32> = std::iter::repeat_n(0.0, silence).chain(sound).collect();
        Mono {
            sample_rate: rate as u32,
            duration_secs: samples.len() as f64 / rate as f64,
            samples,
        }
    }

    #[test]
    fn volume_and_silence_before_the_sound_do_not_matter() {
        let tone = Tone::of(&hit(200.0, 0.1, 0.8, 0)).unwrap();
        assert!((tone.likeness(&tone) - 1.0).abs() < 0.02);
        let quiet_and_late = Tone::of(&hit(200.0, 0.1, 0.05, 9000)).unwrap();
        assert!(tone.likeness(&quiet_and_late) > 0.95);
    }

    #[test]
    fn pitch_and_decay_do() {
        let tone = |hz, decay| Tone::of(&hit(hz, decay, 0.8, 0)).unwrap();
        let reference = tone(200.0, 0.1);
        let near = reference.likeness(&tone(210.0, 0.11));
        let longer = reference.likeness(&tone(200.0, 0.8));
        let higher = reference.likeness(&tone(3000.0, 0.1));
        assert!(near > longer && longer > higher, "{near} {longer} {higher}");
    }

    #[test]
    fn silence_and_nothing_have_a_tone_and_bytes_come_back() {
        for samples in [vec![], vec![0.0; 5000]] {
            let clip = Mono {
                sample_rate: 44_100,
                duration_secs: 0.0,
                samples,
            };
            let tone = Tone::of(&clip).unwrap();
            assert_eq!(Tone::from_bytes(&tone.to_bytes()), Some(tone));
        }
        assert_eq!(Tone::from_bytes(&[0; 3]), None);
        assert_eq!(MEANS.len(), EMBED_DIM + TONE_DIM);
    }
}
