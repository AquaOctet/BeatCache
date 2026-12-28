//! Audio analysis: decoding and descriptor extraction (U5, KTD10).
//!
//! Everything here is pure Rust: `symphonia` decodes, `rubato` resamples,
//! `ebur128` measures loudness and true peak, `rustfft` powers the spectral
//! centroid used for brightness, `stratum-dsp` estimates BPM and key for
//! loops, and [`loopness`] holds the onset-envelope loop-versus-one-shot
//! heuristic.
//!
//! [`decode`] is the single decoding entry point for the whole engine; the
//! embedding and playback units use its decoders rather than opening files
//! themselves.

pub mod category; // U7
pub mod decode;
pub mod descriptors;
pub mod embedding;
pub mod evaluate; // U7
pub mod loopness;
pub mod pipeline; // U8
pub mod queue; // U8
pub mod seed_labels; // U7
pub mod taxonomy; // U7
pub mod tone;
pub mod train; // U7

use std::path::PathBuf;

pub use decode::{decode_mono, resample, Mono, MonoDecoder, PlaybackDecoder};
pub use descriptors::{analyze_descriptors, Descriptors, ANALYSIS_RATE, ANALYSIS_WINDOW_SECS};
pub use loopness::{classify, LoopFeatures, LoopVerdict};

/// Errors raised while decoding or analysing a file.
#[derive(Debug, thiserror::Error)]
pub enum AnalyzeError {
    /// The file could not be opened or read.
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// The container or codec is not one the engine can decode.
    #[error("unsupported audio format: {0}")]
    Unsupported(String),
    /// The container has no decodable audio track.
    #[error("no audio track found")]
    NoAudioTrack,
    /// The stream is corrupt or could not be decoded.
    #[error("decode error: {0}")]
    Decode(String),
    /// The container declared more frames than the file actually holds.
    #[error("file is truncated: {decoded} of {declared} frames decodable")]
    Truncated { declared: u64, decoded: u64 },
    /// The file decodes to values no analysis stage can work with.
    #[error("the file contains invalid audio samples (not a number, infinite, or absurdly large)")]
    InvalidSamples,
    /// A downstream analysis stage failed.
    #[error("analysis error: {0}")]
    Analysis(String),
    /// The embedding model file is not where it was expected.
    #[error("embedding model not found at {}", .0.display())]
    ModelMissing(PathBuf),
    /// ONNX Runtime failed to load or run the embedding model.
    #[error("embedding model error: {0}")]
    Model(String),
}

/// Convenience alias used throughout the analysis module.
pub type Result<T> = std::result::Result<T, AnalyzeError>;
