//! Descriptor extraction: duration, loudness, true peak, brightness,
//! loop-versus-one-shot, and (for loops) BPM and key.
//!
//! The file is streamed once. Loudness, true peak, and duration come from
//! the full stream; every other descriptor is computed on the first
//! [`ANALYSIS_WINDOW_SECS`] seconds, resampled to [`ANALYSIS_RATE`].

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;

use ebur128::{EbuR128, Mode};
use rustfft::{num_complex::Complex, FftPlanner};

use super::decode::{check_samples, resample, MonoDecoder};
use super::loopness::{self, LoopFeatures};
use super::{AnalyzeError, Result};
use crate::db;

/// Length of the descriptor analysis window in seconds (matches Ableton's cap).
pub const ANALYSIS_WINDOW_SECS: f64 = 60.0;
/// Sample rate every descriptor is computed at.
pub const ANALYSIS_RATE: u32 = 44_100;
/// Loops shorter than this are tiled up to it before tempo/key estimation.
const MIN_TEMPO_INPUT_SECS: f64 = 12.0;
/// Tempo/key estimation sees at most this much audio: `stratum-dsp`'s tempogram
/// stages cost roughly 3.5 MB per analysed second, and a loop repeats its bar
/// many times over inside this span.
const MAX_TEMPO_INPUT_SECS: f64 = 24.0;

const FFT_SIZE: usize = 2048;
const HOP_SIZE: usize = 512;
/// Frames whose level is this far under the window peak are ignored for brightness.
const SILENCE_FLOOR_DB: f64 = 60.0;
/// Brightness maps the log spectral centroid from this frequency to Nyquist onto 0-100.
const BRIGHTNESS_LOW_HZ: f64 = 100.0;

/// Everything the analysis pipeline knows about one file.
#[derive(Debug, Clone, PartialEq)]
pub struct Descriptors {
    /// Duration of the full stream in seconds.
    pub duration_secs: f64,
    /// Native sample rate of the source in Hz.
    pub sample_rate: u32,
    pub bpm: Option<f64>,
    pub bpm_confidence: Option<f64>,
    /// Key in musical notation as produced by `stratum-dsp` (e.g. `"C"`, `"Am"`, `"F#"`).
    pub key: Option<String>,
    pub key_confidence: Option<f64>,
    /// Integrated loudness in LUFS (`None` for silence). A clip shorter than
    /// one 400 ms block is measured as if silence followed it.
    pub loudness_lufs: Option<f64>,
    /// True peak in dBTP.
    pub true_peak_dbtp: Option<f64>,
    /// Spectral brightness on a 0-100 scale.
    pub brightness: Option<f64>,
    pub is_loop: Option<bool>,
    pub loop_confidence: Option<f64>,
}

impl Descriptors {
    /// The store's descriptor columns.
    pub fn to_db(&self) -> db::Descriptors {
        db::Descriptors::from(self)
    }
}

impl From<&Descriptors> for db::Descriptors {
    fn from(d: &Descriptors) -> Self {
        db::Descriptors {
            bpm: d.bpm,
            bpm_confidence: d.bpm_confidence,
            key: d.key.clone(),
            key_confidence: d.key_confidence,
            loudness_lufs: d.loudness_lufs,
            true_peak: d.true_peak_dbtp,
            brightness: d.brightness,
            is_loop: d.is_loop,
            loop_confidence: d.loop_confidence,
        }
    }
}

/// Decodes `path` and computes every descriptor.
pub fn analyze_descriptors(path: &Path) -> Result<Descriptors> {
    let mut dec = MonoDecoder::open(path)?;
    let sample_rate = dec.sample_rate();
    let mut meter = loudness_meter(sample_rate, Mode::I | Mode::TRUE_PEAK)?;

    let window_cap = (ANALYSIS_WINDOW_SECS * sample_rate as f64) as usize;
    let mut window: Vec<f32> = Vec::new();
    let mut frames: u64 = 0;
    while let Some(chunk) = dec.next_chunk()? {
        check_samples(chunk)?;
        meter.add_frames_f32(chunk).map_err(meter_error)?;
        frames += chunk.len() as u64;
        if window.len() < window_cap {
            let take = chunk.len().min(window_cap - window.len());
            window.extend_from_slice(&chunk[..take]);
        }
    }

    let duration_secs = frames as f64 / sample_rate as f64;
    let true_peak_dbtp = meter
        .true_peak(0)
        .ok()
        .filter(|p| *p > 0.0)
        .map(|p| 20.0 * p.log10());
    let loudness_lufs = integrated_loudness(meter, frames)?;

    let mut out = Descriptors {
        duration_secs,
        sample_rate,
        bpm: None,
        bpm_confidence: None,
        key: None,
        key_confidence: None,
        loudness_lufs,
        true_peak_dbtp,
        brightness: None,
        is_loop: None,
        loop_confidence: None,
    };
    if window.is_empty() {
        return Ok(out);
    }

    let window = resample(&window, sample_rate, ANALYSIS_RATE)?;
    let spectral = spectral_features(&window, ANALYSIS_RATE);
    out.brightness = spectral.brightness;

    let features = LoopFeatures {
        hop_secs: HOP_SIZE as f64 / ANALYSIS_RATE as f64,
        rms_db: spectral.rms_db,
        flux: spectral.flux,
        duration_secs: window.len() as f64 / ANALYSIS_RATE as f64,
    };
    let verdict = loopness::classify(&features);
    out.is_loop = Some(verdict.is_loop);
    out.loop_confidence = Some(verdict.confidence);

    if verdict.is_loop {
        if let Some(tempo) = estimate_tempo_and_key(&window, ANALYSIS_RATE) {
            out.bpm = Some(tempo.bpm);
            out.bpm_confidence = Some(tempo.bpm_confidence);
            out.key = Some(tempo.key);
            out.key_confidence = Some(tempo.key_confidence);
            // A bar-length repetition consistent with the tempo estimate strengthens the loop verdict.
            let agreement =
                loopness::bar_lag_agreement(&features.flux, features.hop_secs, tempo.bpm);
            let boosted = (verdict.confidence + 0.25 * agreement).min(1.0);
            out.loop_confidence = Some(boosted);
        }
    }
    Ok(out)
}

fn meter_error(e: ebur128::Error) -> AnalyzeError {
    AnalyzeError::Analysis(format!("loudness meter: {e}"))
}

fn loudness_meter(sample_rate: u32, mode: Mode) -> Result<EbuR128> {
    EbuR128::new(1, sample_rate, mode).map_err(meter_error)
}

/// Integrated loudness after `frames` frames went into `meter`.
///
/// BS.1770 measures in blocks of 400 ms and has no value for less, which is
/// most drum hits. Such a clip is padded with silence to one block, so it
/// reads the same whether or not its file was trimmed, and a very short click
/// reads quieter than a sustained tone of the same level, as it sounds.
fn integrated_loudness(mut meter: EbuR128, frames: u64) -> Result<Option<f64>> {
    // The meter's own block length: four times its rounded 100 ms.
    let block = u64::from((meter.rate() + 5) / 10 * 4);
    if frames > 0 && frames < block {
        let silence = vec![0.0; (block - frames) as usize];
        meter.add_frames_f32(&silence).map_err(meter_error)?;
    }
    Ok(meter.loudness_global().ok().filter(|l| l.is_finite()))
}

/// Just the loudness of `path`, as [`analyze_descriptors`] reports it.
pub(super) fn measure_loudness(path: &Path) -> Result<Option<f64>> {
    let mut dec = MonoDecoder::open(path)?;
    let mut meter = loudness_meter(dec.sample_rate(), Mode::I)?;
    while let Some(chunk) = dec.next_chunk()? {
        check_samples(chunk)?;
        meter.add_frames_f32(chunk).map_err(meter_error)?;
    }
    integrated_loudness(meter, dec.frames_decoded())
}

struct SpectralFeatures {
    brightness: Option<f64>,
    rms_db: Vec<f64>,
    flux: Vec<f64>,
}

/// One STFT pass yielding per-frame level, spectral flux, and the brightness score.
fn spectral_features(samples: &[f32], rate: u32) -> SpectralFeatures {
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT_SIZE);
    let hann: Vec<f32> = (0..FFT_SIZE)
        .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / FFT_SIZE as f32).cos())
        .collect();
    let bins = FFT_SIZE / 2 + 1;
    let bin_hz = rate as f64 / FFT_SIZE as f64;

    let mut buf = vec![Complex::new(0.0f32, 0.0); FFT_SIZE];
    let mut prev_mag = vec![0.0f64; bins];
    let mut mag = vec![0.0f64; bins];
    let mut rms_db = Vec::new();
    let mut flux = Vec::new();
    let mut centroids: Vec<(f64, f64)> = Vec::new(); // (centroid_hz, energy)

    let mut start = 0;
    while start < samples.len() {
        let end = (start + FFT_SIZE).min(samples.len());
        let mut energy = 0.0f64;
        for (i, slot) in buf.iter_mut().enumerate() {
            let s = if start + i < end {
                samples[start + i]
            } else {
                0.0
            };
            energy += (s as f64) * (s as f64);
            *slot = Complex::new(s * hann[i], 0.0);
        }
        let n = (end - start) as f64;
        rms_db.push(10.0 * (energy / n + 1e-12).log10());
        fft.process(&mut buf);

        let mut num = 0.0;
        let mut den = 0.0;
        let mut f = 0.0;
        for k in 0..bins {
            let m = buf[k].norm() as f64;
            mag[k] = m;
            let d = m - prev_mag[k];
            if d > 0.0 {
                f += d;
            }
            num += k as f64 * bin_hz * m;
            den += m;
        }
        flux.push(f);
        centroids.push((if den > 0.0 { num / den } else { 0.0 }, den * den));
        std::mem::swap(&mut prev_mag, &mut mag);
        start += HOP_SIZE;
    }

    let peak_db = rms_db.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let mut num = 0.0;
    let mut den = 0.0;
    for (i, (c, w)) in centroids.iter().enumerate() {
        if rms_db[i] > peak_db - SILENCE_FLOOR_DB && *w > 0.0 {
            num += c * w;
            den += w;
        }
    }
    let brightness = (den > 0.0).then(|| brightness_scale(num / den, rate));
    SpectralFeatures {
        brightness,
        rms_db,
        flux,
    }
}

/// Maps a spectral centroid in Hz onto 0-100 along a log-frequency axis.
fn brightness_scale(centroid_hz: f64, rate: u32) -> f64 {
    let nyquist = rate as f64 / 2.0;
    if centroid_hz <= BRIGHTNESS_LOW_HZ {
        return 0.0;
    }
    let pos = (centroid_hz / BRIGHTNESS_LOW_HZ).ln() / (nyquist / BRIGHTNESS_LOW_HZ).ln();
    (pos.clamp(0.0, 1.0) * 100.0 * 100.0).round() / 100.0
}

struct TempoKey {
    bpm: f64,
    bpm_confidence: f64,
    key: String,
    key_confidence: f64,
}

/// BPM and key through `stratum-dsp`. Short loops are tiled so the estimator
/// sees enough bars; any library failure (or panic) yields `None`.
fn estimate_tempo_and_key(window: &[f32], rate: u32) -> Option<TempoKey> {
    let min_len = (MIN_TEMPO_INPUT_SECS * rate as f64) as usize;
    let max_len = (MAX_TEMPO_INPUT_SECS * rate as f64) as usize;
    let window = &window[..window.len().min(max_len)];
    let tiled: Vec<f32>;
    let input: &[f32] = if window.len() < min_len {
        let reps = min_len.div_ceil(window.len().max(1));
        tiled = window
            .iter()
            .cycle()
            .take(window.len() * reps)
            .cloned()
            .collect();
        &tiled
    } else {
        window
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        stratum_dsp::analyze_audio(input, rate, stratum_dsp::AnalysisConfig::default())
    }))
    .ok()?
    .ok()?;
    if !result.bpm.is_finite() || result.bpm <= 0.0 {
        return None;
    }
    // stratum's `key_confidence` is the margin between the best and runner-up key
    // templates, which collapses towards zero whenever a relative major/minor pair
    // fits equally well; `key_clarity` carries how tonal the material is at all.
    // Their mean keeps both signals without hiding a clearly tonal loop behind a 0.
    let key_confidence = f64::from(
        (result.key_confidence.clamp(0.0, 1.0) + result.key_clarity.clamp(0.0, 1.0)) / 2.0,
    );
    Some(TempoKey {
        bpm: (f64::from(result.bpm) * 100.0).round() / 100.0,
        bpm_confidence: f64::from(result.bpm_confidence.clamp(0.0, 1.0)),
        key: result.key.name(),
        key_confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brightness_scale_spans_zero_to_hundred() {
        assert_eq!(brightness_scale(50.0, 44_100), 0.0);
        assert_eq!(brightness_scale(22_050.0, 44_100), 100.0);
        let mid = brightness_scale(1_000.0, 44_100);
        assert!(mid > 30.0 && mid < 60.0, "{mid}");
    }

    #[test]
    fn spectral_features_rank_noise_above_low_sine() {
        let rate = 44_100;
        let sine: Vec<f32> = (0..rate)
            .map(|i| (2.0 * std::f32::consts::PI * 200.0 * i as f32 / rate as f32).sin() * 0.5)
            .collect();
        let mut seed = 1u64;
        let noise: Vec<f32> = (0..rate)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                ((seed >> 40) as f32 / (1u64 << 24) as f32) - 0.5
            })
            .collect();
        let bs = spectral_features(&sine, rate as u32).brightness.unwrap();
        let bn = spectral_features(&noise, rate as u32).brightness.unwrap();
        assert!(bn > bs, "{bn} <= {bs}");
    }
}
