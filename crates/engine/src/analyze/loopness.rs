//! Loop-versus-one-shot heuristic over an onset envelope.
//!
//! Evidence for a one-shot: the energy decays to silence and stays there, and
//! there is a single onset. Evidence for a loop: many onsets, a periodic
//! onset envelope (autocorrelation peak at a beat-to-bar lag), sustained
//! energy through the end of the window, and a duration of at least a bar.
//! The two evidence sums are turned into a probability; the confidence is how
//! far that probability sits from the decision boundary.

/// Per-frame features fed to the heuristic (one entry per STFT hop).
#[derive(Debug, Clone, PartialEq)]
pub struct LoopFeatures {
    /// Seconds between consecutive frames.
    pub hop_secs: f64,
    /// Frame RMS level in dBFS.
    pub rms_db: Vec<f64>,
    /// Half-wave rectified spectral flux per frame (onset strength).
    pub flux: Vec<f64>,
    /// Duration of the analysed audio in seconds.
    pub duration_secs: f64,
}

/// Outcome of [`classify`].
#[derive(Debug, Clone, PartialEq)]
pub struct LoopVerdict {
    pub is_loop: bool,
    /// `0..=1`; how far the loop probability sits from the 0.5 boundary.
    pub confidence: f64,
    /// Probability that the audio is a loop.
    pub loop_probability: f64,
    /// Detected onsets in the window.
    pub onset_count: usize,
    /// Strongest envelope period in seconds within the beat-to-bar range, if any.
    pub period_secs: Option<f64>,
}

const MIN_LAG_SECS: f64 = 0.2;
const MAX_LAG_SECS: f64 = 4.0;
const MIN_ONSET_GAP_SECS: f64 = 0.05;

fn clamp01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

/// Picks onsets: local maxima of the flux above an adaptive threshold, at least
/// `MIN_ONSET_GAP_SECS` apart.
pub fn onsets(flux: &[f64], hop_secs: f64) -> Vec<usize> {
    if flux.is_empty() {
        return Vec::new();
    }
    let mean = flux.iter().sum::<f64>() / flux.len() as f64;
    let peak = flux.iter().cloned().fold(0.0, f64::max);
    if peak <= 0.0 {
        return Vec::new();
    }
    let local = ((0.25 / hop_secs).round() as usize).max(2);
    let min_gap = ((MIN_ONSET_GAP_SECS / hop_secs).round() as usize).max(1);
    let mut out: Vec<usize> = Vec::new();
    for i in 0..flux.len() {
        let lo = i.saturating_sub(local);
        let hi = (i + local + 1).min(flux.len());
        let window = &flux[lo..hi];
        let local_mean = window.iter().sum::<f64>() / window.len() as f64;
        let threshold = (local_mean * 1.5 + mean * 0.5).max(peak * 0.05);
        let is_max = window.iter().all(|&v| v <= flux[i]);
        if flux[i] > threshold && is_max && out.last().is_none_or(|&last| i - last >= min_gap) {
            out.push(i);
        }
    }
    out
}

/// Normalised autocorrelation of the mean-removed envelope at `lag` frames.
fn autocorr_at(env: &[f64], mean: f64, lag: usize) -> f64 {
    if lag == 0 || lag >= env.len() {
        return 0.0;
    }
    let mut num = 0.0;
    let mut den = 0.0;
    for (i, &v) in env.iter().enumerate() {
        let a = v - mean;
        den += a * a;
        if i + lag < env.len() {
            num += a * (env[i + lag] - mean);
        }
    }
    if den <= 0.0 {
        0.0
    } else {
        num / den
    }
}

/// Strongest normalised autocorrelation of `flux` for lags within the beat-to-bar range.
pub fn envelope_periodicity(flux: &[f64], hop_secs: f64) -> Option<(f64, f64)> {
    let min_lag = (MIN_LAG_SECS / hop_secs).round() as usize;
    let max_lag = ((MAX_LAG_SECS / hop_secs).round() as usize).min(flux.len() / 2);
    if flux.len() < 4 || min_lag >= max_lag {
        return None;
    }
    let mean = flux.iter().sum::<f64>() / flux.len() as f64;
    (min_lag..=max_lag)
        .map(|lag| (lag as f64 * hop_secs, autocorr_at(flux, mean, lag)))
        .fold(None, |best: Option<(f64, f64)>, cand| match best {
            Some(b) if b.1 >= cand.1 => Some(b),
            _ => Some(cand),
        })
}

/// How well the envelope repeats at the bar length implied by `bpm` (4/4), in `0..=1`.
pub fn bar_lag_agreement(flux: &[f64], hop_secs: f64, bpm: f64) -> f64 {
    if bpm <= 0.0 || flux.len() < 4 {
        return 0.0;
    }
    let mean = flux.iter().sum::<f64>() / flux.len() as f64;
    let bar_secs = 4.0 * 60.0 / bpm;
    let centre = (bar_secs / hop_secs).round() as usize;
    let slack = ((0.02 / hop_secs).round() as usize).max(1);
    let best = (centre.saturating_sub(slack)..=centre + slack)
        .map(|lag| autocorr_at(flux, mean, lag))
        .fold(0.0, f64::max);
    clamp01(best / 0.5)
}

/// Classifies the analysed window as loop or one-shot.
pub fn classify(f: &LoopFeatures) -> LoopVerdict {
    let n = f.rms_db.len();
    if n == 0 {
        return LoopVerdict {
            is_loop: false,
            confidence: 0.0,
            loop_probability: 0.5,
            onset_count: 0,
            period_secs: None,
        };
    }
    let peak_db = f.rms_db.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let tail_len = (n / 10).max(5).min(n);
    let tail_db = f.rms_db[n - tail_len..].iter().sum::<f64>() / tail_len as f64;
    let late_max_db = f.rms_db[n / 2..]
        .iter()
        .cloned()
        .fold(f64::NEG_INFINITY, f64::max);

    let onset_idx = onsets(&f.flux, f.hop_secs);
    let onset_count = onset_idx.len();
    let period = envelope_periodicity(&f.flux, f.hop_secs);

    // Loop evidence.
    let onset_ev = clamp01((onset_count as f64 - 1.0) / 6.0);
    let period_ev = period.map(|(_, r)| clamp01(r / 0.6)).unwrap_or(0.0);
    let sustain_ev = clamp01((tail_db - (peak_db - 30.0)) / 20.0);
    let duration_ev = clamp01((f.duration_secs - 0.75) / 1.5);
    let loop_score = 0.3 * onset_ev + 0.3 * period_ev + 0.25 * sustain_ev + 0.15 * duration_ev;

    // One-shot evidence.
    let tail_silent = clamp01(((peak_db - 30.0) - tail_db) / 20.0);
    let decay_ev = clamp01((peak_db - late_max_db - 6.0) / 24.0);
    let single_onset = 1.0 - onset_ev;
    let one_shot_score = 0.4 * tail_silent + 0.35 * decay_ev + 0.25 * single_onset;

    let p = loop_score / (loop_score + one_shot_score + 1e-9);
    LoopVerdict {
        is_loop: p > 0.5,
        confidence: clamp01((p - 0.5).abs() * 2.0),
        loop_probability: p,
        onset_count,
        period_secs: period.filter(|(_, r)| *r > 0.2).map(|(lag, _)| lag),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn features(rms_db: Vec<f64>, flux: Vec<f64>, hop: f64) -> LoopFeatures {
        let duration_secs = rms_db.len() as f64 * hop;
        LoopFeatures {
            hop_secs: hop,
            rms_db,
            flux,
            duration_secs,
        }
    }

    #[test]
    fn decaying_single_onset_is_one_shot() {
        let n = 86; // ~1 s at 11.6 ms hops
        let rms: Vec<f64> = (0..n).map(|i| -3.0 - i as f64 * 1.2).collect();
        let mut flux = vec![0.0; n];
        flux[0] = 1.0;
        let v = classify(&features(rms, flux, 0.0116));
        assert!(!v.is_loop);
        assert!(v.confidence > 0.8, "{v:?}");
        assert_eq!(v.onset_count, 1);
    }

    #[test]
    fn periodic_sustained_envelope_is_loop() {
        let hop = 0.0116_f64;
        let n = (4.0 / hop) as usize;
        let rms = vec![-12.0; n];
        let period = (0.5 / hop).round() as usize;
        let flux: Vec<f64> = (0..n)
            .map(|i| if i % period == 0 { 1.0 } else { 0.05 })
            .collect();
        assert!(bar_lag_agreement(&flux, hop, 120.0) > 0.5);
        let v = classify(&features(rms, flux, hop));
        assert!(v.is_loop, "{v:?}");
        assert!(v.confidence > 0.8, "{v:?}");
        let p = v.period_secs.expect("period");
        assert!((p - 0.5).abs() < 0.02, "period {p}");
    }

    #[test]
    fn empty_features_are_undecided() {
        let v = classify(&features(vec![], vec![], 0.01));
        assert!(!v.is_loop);
        assert_eq!(v.confidence, 0.0);
    }
}
