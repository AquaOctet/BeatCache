//! Streaming decode to mono `f32` via `symphonia`.
//!
//! [`MonoDecoder`] yields one packet's worth of mono samples at a time so a
//! long file is never held in memory; [`decode_mono`] collects a bounded
//! prefix for callers (embedding, playback) that need the samples in a `Vec`.

use std::fs::File;
use std::io::ErrorKind;
use std::path::Path;

use rubato::{FftFixedIn, Resampler};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use super::{AnalyzeError, Result};

/// Decoded mono audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Mono {
    /// Native sample rate of the source in Hz.
    pub sample_rate: u32,
    /// Mono samples in `[-1, 1]` (channels averaged).
    pub samples: Vec<f32>,
    /// Duration of `samples` in seconds.
    pub duration_secs: f64,
}

/// Streaming mono decoder over any container/codec symphonia was built with.
pub struct MonoDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    sample_rate: u32,
    channels: usize,
    declared_frames: Option<u64>,
    frames_decoded: u64,
    sample_buf: Option<SampleBuffer<f32>>,
    chunk: Vec<f32>,
    finished: bool,
}

impl MonoDecoder {
    /// Opens `path` and prepares the first decodable audio track.
    pub fn open(path: &Path) -> Result<Self> {
        let file = File::open(path).map_err(|source| AnalyzeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let format_opts = FormatOptions {
            enable_gapless: true,
            ..Default::default()
        };
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &format_opts, &MetadataOptions::default())
            .map_err(map_symphonia)?;
        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or(AnalyzeError::NoAudioTrack)?;
        let params = track.codec_params.clone();
        let track_id = track.id;
        let sample_rate = params
            .sample_rate
            .ok_or_else(|| AnalyzeError::Decode("track has no sample rate".into()))?;
        let channels = params.channels.map(|c| c.count()).unwrap_or(1).max(1);
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(map_symphonia)?;
        Ok(Self {
            format,
            decoder,
            track_id,
            sample_rate,
            channels,
            declared_frames: params.n_frames,
            frames_decoded: 0,
            sample_buf: None,
            chunk: Vec::new(),
            finished: false,
        })
    }

    /// Native sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Channel count of the source before downmixing.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// Frame count declared by the container, when known.
    pub fn declared_frames(&self) -> Option<u64> {
        self.declared_frames
    }

    /// Frames decoded so far.
    pub fn frames_decoded(&self) -> u64 {
        self.frames_decoded
    }

    /// Decodes the next packet and returns its mono samples, or `None` at the
    /// end of the stream. A stream that ends short of the declared length
    /// yields [`AnalyzeError::Truncated`].
    pub fn next_chunk(&mut self) -> Result<Option<&[f32]>> {
        loop {
            if self.finished {
                return Ok(None);
            }
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => {
                    self.finished = true;
                    self.check_truncation()?;
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    return Err(AnalyzeError::Decode(
                        "stream changed parameters mid-file (reset required)".into(),
                    ))
                }
                Err(e) => return Err(map_symphonia(e)),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => {
                    self.finished = true;
                    self.check_truncation()?;
                    return Ok(None);
                }
                Err(e) => return Err(map_symphonia(e)),
            };
            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }
            let spec = *decoded.spec();
            let channels = spec.channels.count().max(1);
            let buf = match &mut self.sample_buf {
                Some(b) if b.capacity() >= frames * channels => b,
                _ => self
                    .sample_buf
                    .insert(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)),
            };
            buf.copy_interleaved_ref(decoded);
            let interleaved = buf.samples();
            self.chunk.clear();
            self.chunk.reserve(frames);
            if channels == 1 {
                self.chunk.extend_from_slice(&interleaved[..frames]);
            } else {
                let scale = 1.0 / channels as f32;
                self.chunk.extend(
                    interleaved[..frames * channels]
                        .chunks_exact(channels)
                        .map(|frame| frame.iter().sum::<f32>() * scale),
                );
            }
            self.frames_decoded += frames as u64;
            return Ok(Some(&self.chunk));
        }
    }

    fn check_truncation(&self) -> Result<()> {
        if let Some(declared) = self.declared_frames {
            // Lossy codecs pad and trim; only a clear shortfall counts as truncation.
            let tolerance = (declared / 50).max(4096);
            if self.frames_decoded + tolerance < declared {
                return Err(AnalyzeError::Truncated {
                    declared,
                    decoded: self.frames_decoded,
                });
            }
        }
        Ok(())
    }
}

fn map_symphonia(e: SymphoniaError) -> AnalyzeError {
    match e {
        SymphoniaError::Unsupported(what) => AnalyzeError::Unsupported(what.to_string()),
        SymphoniaError::IoError(io) => AnalyzeError::Decode(format!("io: {io}")),
        other => AnalyzeError::Decode(other.to_string()),
    }
}

/// Decodes `path` to mono at its native sample rate, keeping at most
/// `max_seconds` of audio (all of it when `None`).
pub fn decode_mono(path: &Path, max_seconds: Option<f64>) -> Result<Mono> {
    let mut dec = MonoDecoder::open(path)?;
    let sample_rate = dec.sample_rate();
    let cap = max_seconds.map(|s| (s.max(0.0) * sample_rate as f64).round() as usize);
    let mut samples: Vec<f32> = Vec::new();
    while let Some(chunk) = dec.next_chunk()? {
        match cap {
            Some(cap) if samples.len() + chunk.len() >= cap => {
                samples.extend_from_slice(&chunk[..cap - samples.len()]);
                break;
            }
            _ => samples.extend_from_slice(chunk),
        }
    }
    Ok(Mono {
        sample_rate,
        duration_secs: samples.len() as f64 / sample_rate as f64,
        samples,
    })
}

/// Resamples mono `samples` from `from` Hz to `to` Hz with `rubato`'s FFT resampler.
pub fn resample(samples: &[f32], from: u32, to: u32) -> Result<Vec<f32>> {
    if from == to || samples.is_empty() {
        return Ok(samples.to_vec());
    }
    let chunk = 1024;
    let mut rs = FftFixedIn::<f32>::new(from as usize, to as usize, chunk, 2, 1)
        .map_err(|e| AnalyzeError::Analysis(format!("resampler: {e}")))?;
    let delay = rs.output_delay();
    let expected = (samples.len() as f64 * to as f64 / from as f64).round() as usize;
    let mut out: Vec<f32> = Vec::with_capacity(expected + delay + 2 * chunk);
    let mut pos = 0;
    loop {
        let need = rs.input_frames_next();
        if pos + need > samples.len() {
            break;
        }
        let res = rs
            .process(&[&samples[pos..pos + need]], None)
            .map_err(|e| AnalyzeError::Analysis(format!("resample: {e}")))?;
        out.extend_from_slice(&res[0]);
        pos += need;
    }
    let rest = &samples[pos..];
    let res = rs
        .process_partial(Some(&[rest]), None)
        .map_err(|e| AnalyzeError::Analysis(format!("resample: {e}")))?;
    out.extend_from_slice(&res[0]);
    while out.len() < delay + expected {
        let res = rs
            .process_partial::<&[f32]>(None, None)
            .map_err(|e| AnalyzeError::Analysis(format!("resample: {e}")))?;
        if res[0].is_empty() {
            break;
        }
        out.extend_from_slice(&res[0]);
    }
    out.drain(..delay.min(out.len()));
    out.truncate(expected);
    Ok(out)
}
