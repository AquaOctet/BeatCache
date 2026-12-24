//! Similarity embeddings from EfficientAT mn10_as through ONNX Runtime (U6, KTD3).
//!
//! The ONNX graph in `models/mn10_as.onnx` carries the mel frontend, so the
//! engine only has to hand it raw audio: mono, resampled to 32 kHz with the
//! `rubato` helper from [`decode`](super::decode), the first two seconds, and
//! zero padding for shorter clips. The graph returns the 960-dimensional
//! penultimate features (L2-normalized here before storage) and the 527
//! AudioSet logits, of which the top three are kept as a debugging aid.
//!
//! One [`Embedder`] owns one ONNX Runtime session; the analysis pipeline
//! (KTD12) runs it on a dedicated thread and feeds it batches of up to
//! [`MAX_BATCH`] clips. `models/EXPORT.md` documents how the model was made.

use std::path::{Path, PathBuf};

use ort::session::Session;
use ort::value::Tensor;

use super::decode::{resample, Mono};
use super::{AnalyzeError, Result};

/// Length of the feature vector; equals `db::VECTOR_DIM`.
pub const EMBED_DIM: usize = 960;
/// Number of AudioSet classes the logits head predicts.
pub const NUM_LABELS: usize = 527;
/// Sample rate the model expects.
pub const MODEL_SAMPLE_RATE: u32 = 32_000;
/// Length of the analysed window in seconds.
pub const WINDOW_SECS: f64 = 2.0;
/// Length of the analysed window in samples at [`MODEL_SAMPLE_RATE`].
pub const WINDOW_SAMPLES: usize = 64_000;
/// Largest batch handed to the session in one run.
pub const MAX_BATCH: usize = 16;
/// Number of top logits kept in [`Embedding::top_labels`].
pub const TOP_LABELS: usize = 3;
/// File name of the model inside the models directory.
pub const MODEL_FILE: &str = "mn10_as.onnx";
/// Environment variable that overrides [`default_model_path`].
pub const MODEL_PATH_ENV: &str = "ENGINE_MODEL_PATH";

const INPUT_NAME: &str = "waveform";
const FEATURES_OUTPUT: &str = "features";
const LOGITS_OUTPUT: &str = "logits";

/// One clip's embedding.
#[derive(Debug, Clone, PartialEq)]
pub struct Embedding {
    /// L2-normalized penultimate features.
    pub features: [f32; EMBED_DIM],
    /// The three highest AudioSet logits as `(class index, logit)`, best first.
    pub top_labels: Vec<(u16, f32)>,
}

/// Path of the committed model: `$ENGINE_MODEL_PATH` when set, otherwise
/// `models/mn10_as.onnx` next to this crate's `Cargo.toml`. The desktop app
/// bundles the model as a resource and passes its own path to
/// [`Embedder::load`] instead. A release build must not contain the folders of
/// whoever built it, so it looks from the working directory.
pub fn default_model_path() -> PathBuf {
    match std::env::var_os(MODEL_PATH_ENV) {
        Some(p) if !p.is_empty() => PathBuf::from(p),
        _ => crate_dir().join("models").join(MODEL_FILE),
    }
}

#[cfg(debug_assertions)]
fn crate_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Cargo runs tests in the crate's folder, everything else starts elsewhere.
#[cfg(not(debug_assertions))]
fn crate_dir() -> &'static Path {
    let from_repository = Path::new("crates/engine");
    if from_repository.is_dir() {
        from_repository
    } else {
        Path::new("")
    }
}

/// Mono, 32 kHz, first two seconds, zero-padded: the exact input window the
/// model sees. Exposed so callers can reproduce the preprocessing.
pub fn prepare_window(clip: &Mono) -> Result<Vec<f32>> {
    // Resample only what the window needs (plus a little slack for the
    // resampler's transition) rather than the whole clip.
    let native_needed = (WINDOW_SECS * clip.sample_rate as f64).ceil() as usize + 4096;
    let head = &clip.samples[..clip.samples.len().min(native_needed)];
    let mut resampled = resample(head, clip.sample_rate, MODEL_SAMPLE_RATE)?;
    resampled.resize(WINDOW_SAMPLES, 0.0);
    Ok(resampled)
}

/// An ONNX Runtime session over `mn10_as.onnx`, loaded once and reused.
pub struct Embedder {
    session: Session,
    intra_threads: usize,
}

impl std::fmt::Debug for Embedder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Embedder")
            .field("intra_threads", &self.intra_threads)
            .finish_non_exhaustive()
    }
}

impl Embedder {
    /// Loads the model at `model_path` with one intra-op thread.
    pub fn load(model_path: &Path) -> Result<Self> {
        Self::load_with_threads(model_path, 1)
    }

    /// Loads the model at `model_path` with `intra_threads` ONNX Runtime
    /// intra-op threads (KTD12 sizes this so analysis workers are not
    /// oversubscribed). A missing file fails with the expected path.
    pub fn load_with_threads(model_path: &Path, intra_threads: usize) -> Result<Self> {
        if !model_path.is_file() {
            return Err(AnalyzeError::ModelMissing(model_path.to_path_buf()));
        }
        let load_err =
            |e: &dyn std::fmt::Display| model_error(format!("load {}: {e}", model_path.display()));
        let session = Session::builder()
            .map_err(|e| load_err(&e))?
            .with_intra_threads(intra_threads.max(1))
            .map_err(|e| load_err(&e))?
            .with_inter_threads(1)
            .map_err(|e| load_err(&e))?
            .commit_from_file(model_path)
            .map_err(|e| load_err(&e))?;
        let has_input = session.inputs().iter().any(|o| o.name() == INPUT_NAME);
        let has_output = |name: &str| session.outputs().iter().any(|o| o.name() == name);
        if !has_input || !has_output(FEATURES_OUTPUT) || !has_output(LOGITS_OUTPUT) {
            return Err(model_error(format!(
                "{} is not an mn10_as waveform graph (expected input `{INPUT_NAME}` and outputs `{FEATURES_OUTPUT}`, `{LOGITS_OUTPUT}`)",
                model_path.display()
            )));
        }
        Ok(Self {
            session,
            intra_threads,
        })
    }

    /// Intra-op thread count the session was created with.
    pub fn intra_threads(&self) -> usize {
        self.intra_threads
    }

    /// Embeds `clips` in input order, running the session on batches of at
    /// most [`MAX_BATCH`].
    pub fn embed_batch(&mut self, clips: &[Mono]) -> Result<Vec<Embedding>> {
        let mut out = Vec::with_capacity(clips.len());
        for chunk in clips.chunks(MAX_BATCH) {
            let mut data = Vec::with_capacity(chunk.len() * WINDOW_SAMPLES);
            for clip in chunk {
                data.extend_from_slice(&prepare_window(clip)?);
            }
            out.extend(self.run(chunk.len(), data)?);
        }
        Ok(out)
    }

    fn run(&mut self, batch: usize, data: Vec<f32>) -> Result<Vec<Embedding>> {
        let input = Tensor::from_array(([batch as i64, WINDOW_SAMPLES as i64], data))
            .map_err(|e| model_error(format!("input tensor: {e}")))?;
        let outputs = self
            .session
            .run(ort::inputs![INPUT_NAME => input])
            .map_err(|e| model_error(format!("inference: {e}")))?;
        let (f_shape, features) = outputs[FEATURES_OUTPUT]
            .try_extract_tensor::<f32>()
            .map_err(|e| model_error(format!("features output: {e}")))?;
        let (l_shape, logits) = outputs[LOGITS_OUTPUT]
            .try_extract_tensor::<f32>()
            .map_err(|e| model_error(format!("logits output: {e}")))?;
        let want_f = [batch as i64, EMBED_DIM as i64];
        let want_l = [batch as i64, NUM_LABELS as i64];
        if f_shape[..] != want_f || l_shape[..] != want_l {
            return Err(model_error(format!(
                "unexpected output shapes features {:?}, logits {:?}",
                &f_shape[..],
                &l_shape[..]
            )));
        }
        // An extreme input overflows inside the graph and comes out as NaN,
        // which would poison every head trained with it.
        if !features.iter().all(|x| x.is_finite()) {
            return Err(model_error("the model returned invalid numbers".into()));
        }
        Ok(features
            .chunks_exact(EMBED_DIM)
            .zip(logits.chunks_exact(NUM_LABELS))
            .map(|(f, l)| Embedding {
                features: l2_normalize(f),
                top_labels: top_labels(l),
            })
            .collect())
    }
}

fn model_error(msg: String) -> AnalyzeError {
    AnalyzeError::Model(msg)
}

fn l2_normalize(v: &[f32]) -> [f32; EMBED_DIM] {
    let mut out = [0f32; EMBED_DIM];
    let norm = v
        .iter()
        .map(|x| f64::from(*x) * f64::from(*x))
        .sum::<f64>()
        .sqrt();
    let scale = if norm > 0.0 { (1.0 / norm) as f32 } else { 0.0 };
    for (o, x) in out.iter_mut().zip(v) {
        *o = x * scale;
    }
    out
}

fn top_labels(logits: &[f32]) -> Vec<(u16, f32)> {
    let mut idx: Vec<usize> = (0..logits.len()).collect();
    idx.sort_by(|&a, &b| logits[b].total_cmp(&logits[a]).then(a.cmp(&b)));
    idx.iter()
        .take(TOP_LABELS)
        .map(|&i| (i as u16, logits[i]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_pads_short_clips_and_truncates_long_ones() {
        let short = Mono {
            sample_rate: 32_000,
            samples: vec![0.5; 1000],
            duration_secs: 1000.0 / 32_000.0,
        };
        let w = prepare_window(&short).unwrap();
        assert_eq!(w.len(), WINDOW_SAMPLES);
        assert_eq!(w[999], 0.5);
        assert_eq!(w[1000], 0.0);
        let long = Mono {
            sample_rate: 32_000,
            samples: vec![0.25; 100_000],
            duration_secs: 100_000.0 / 32_000.0,
        };
        let w = prepare_window(&long).unwrap();
        assert_eq!(w.len(), WINDOW_SAMPLES);
        assert!(w.iter().all(|x| *x == 0.25));
    }

    #[test]
    fn window_resamples_to_32k() {
        let clip = Mono {
            sample_rate: 48_000,
            samples: vec![0.0; 48_000],
            duration_secs: 1.0,
        };
        let w = prepare_window(&clip).unwrap();
        assert_eq!(w.len(), WINDOW_SAMPLES);
        let empty = Mono {
            sample_rate: 44_100,
            samples: Vec::new(),
            duration_secs: 0.0,
        };
        assert_eq!(prepare_window(&empty).unwrap().len(), WINDOW_SAMPLES);
    }

    #[test]
    fn top_labels_are_sorted_descending() {
        let mut logits = vec![0.0; NUM_LABELS];
        logits[5] = 3.0;
        logits[100] = 9.0;
        logits[526] = 1.0;
        assert_eq!(top_labels(&logits), vec![(100, 9.0), (5, 3.0), (526, 1.0)]);
    }

    #[test]
    fn l2_normalize_handles_zero_vector() {
        let z = l2_normalize(&[0.0; EMBED_DIM]);
        assert!(z.iter().all(|x| *x == 0.0));
        let mut v = [0.0; EMBED_DIM];
        v[0] = 3.0;
        v[1] = 4.0;
        let n = l2_normalize(&v);
        assert!((n[0] - 0.6).abs() < 1e-6 && (n[1] - 0.8).abs() < 1e-6);
    }
}
