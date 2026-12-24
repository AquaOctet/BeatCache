//! Streaming decode to `f32` via `symphonia`.
//!
//! [`MonoDecoder`] yields one packet's worth of mono samples at a time so a
//! long file is never held in memory; [`decode_mono`] collects a bounded
//! prefix for callers (embedding) that need the samples in a `Vec`.
//! [`PlaybackDecoder`] does the same for the preview player, in stereo.

use std::fs::File;
use std::io::{BufReader, ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;

use rubato::{FftFixedIn, Resampler};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::{MediaSource, MediaSourceStream};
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

/// Streaming mono decoder (channels averaged) for the analysis.
pub struct MonoDecoder(FrameDecoder);

impl MonoDecoder {
    /// Opens `path` and prepares the first decodable audio track.
    pub fn open(path: &Path) -> Result<Self> {
        FrameDecoder::open(path, |_| Mix::Average).map(Self)
    }

    /// Native sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.0.sample_rate
    }

    /// Channel count of the source before downmixing.
    pub fn channels(&self) -> usize {
        self.0.channels
    }

    /// Frame count declared by the container, when known.
    pub fn declared_frames(&self) -> Option<u64> {
        self.0.declared_frames
    }

    /// Frames decoded so far.
    pub fn frames_decoded(&self) -> u64 {
        self.0.frames_decoded
    }

    /// Decodes the next packet and returns its mono samples, or `None` at the
    /// end of the stream. A stream that ends short of the declared length
    /// yields [`AnalyzeError::Truncated`].
    pub fn next_chunk(&mut self) -> Result<Option<&[f32]>> {
        self.0.next_chunk()
    }
}

/// Streaming decoder for the preview player: mono files stay mono, stereo
/// files stay stereo, and files with more channels are mixed down to stereo.
/// Samples that are not finite come out as silence.
pub struct PlaybackDecoder {
    frames: FrameDecoder,
    channels: u16,
}

impl PlaybackDecoder {
    /// Opens `path` and prepares the first decodable audio track.
    pub fn open(path: &Path) -> Result<Self> {
        let mut channels = 2;
        let frames = FrameDecoder::open(path, |declared| {
            // Some containers leave the count to the decoder; stereo then
            // holds whatever comes.
            if declared == Some(1) {
                channels = 1;
                Mix::PlayMono
            } else {
                Mix::PlayStereo
            }
        })?;
        Ok(Self { frames, channels })
    }

    /// Native sample rate in Hz.
    pub fn sample_rate(&self) -> u32 {
        self.frames.sample_rate
    }

    /// Channels interleaved in the chunks: 1 or 2.
    pub fn channels(&self) -> u16 {
        self.channels
    }

    /// Frame count declared by the container, when known.
    pub fn declared_frames(&self) -> Option<u64> {
        self.frames.declared_frames
    }

    /// Like [`MonoDecoder::next_chunk`], with whole interleaved frames.
    pub fn next_chunk(&mut self) -> Result<Option<&[f32]>> {
        self.frames.next_chunk()
    }
}

/// How the channels of the source map to the samples handed out.
#[derive(Debug, Clone, Copy)]
enum Mix {
    /// One channel, the average of all.
    Average,
    /// [`Mix::Average`] for playback.
    PlayMono,
    /// Two channels for playback.
    PlayStereo,
}

impl Mix {
    /// Replaces `out` with the mix of `interleaved` frames.
    fn apply(self, interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
        // The output device must never see a NaN or an infinity.
        let finite = |s: f32| if s.is_finite() { s } else { 0.0 };
        let frames = interleaved.chunks_exact(channels);
        let average = |frame: &[f32]| frame.iter().sum::<f32>() * (1.0 / channels as f32);
        out.clear();
        match (self, channels) {
            (Mix::Average, 1) => out.extend_from_slice(interleaved),
            (Mix::Average, _) => out.extend(frames.map(average)),
            (Mix::PlayMono, _) => out.extend(frames.map(average).map(finite)),
            (Mix::PlayStereo, 1) => {
                out.extend(interleaved.iter().flat_map(|s| [finite(*s); 2]));
            }
            (Mix::PlayStereo, 2) => out.extend(interleaved.iter().copied().map(finite)),
            (Mix::PlayStereo, _) => {
                let gains = stereo_gains(channels);
                out.extend(frames.flat_map(|frame| {
                    let mut mixed = [0.0; 2];
                    for (s, gain) in frame.iter().zip(&gains) {
                        mixed[0] += finite(*s) * gain[0];
                        mixed[1] += finite(*s) * gain[1];
                    }
                    mixed.map(finite)
                }));
            }
        }
    }
}

/// Left and right gain of each channel when mixing more than two down to
/// stereo. The channels are taken to be in the standard WAV order for their
/// count. Centre and surround channels go in 3 dB down and the LFE is left
/// out, as in ITU-R BS.775; each side is scaled so it cannot clip. Beyond 7.1
/// the channels alternate between left and right.
fn stereo_gains(channels: usize) -> Vec<[f32; 2]> {
    const L: [f32; 2] = [1.0, 0.0];
    const R: [f32; 2] = [0.0, 1.0];
    const G: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const C: [f32; 2] = [G, G];
    const SL: [f32; 2] = [G, 0.0];
    const SR: [f32; 2] = [0.0, G];
    const LFE: [f32; 2] = [0.0, 0.0];
    let mut gains = match channels {
        3 => vec![L, R, C],
        4 => vec![L, R, SL, SR],
        5 => vec![L, R, C, SL, SR],
        6 => vec![L, R, C, LFE, SL, SR],
        7 => vec![L, R, C, LFE, C, SL, SR],
        8 => vec![L, R, C, LFE, SL, SR, SL, SR],
        _ => (0..channels).map(|i| [L, R][i % 2]).collect(),
    };
    for side in 0..2 {
        let sum: f32 = gains.iter().map(|g| g[side]).sum();
        for g in &mut gains {
            g[side] /= sum;
        }
    }
    gains
}

/// Streaming decoder over any container/codec symphonia was built with,
/// plus a tolerant reader for uncompressed WAV files whose headers symphonia
/// rejects (see [`RawWav`]).
struct FrameDecoder {
    backend: Backend,
    sample_rate: u32,
    channels: usize,
    declared_frames: Option<u64>,
    frames_decoded: u64,
    mix: Mix,
    chunk: Vec<f32>,
    finished: bool,
    /// Packets that could be decoded, and those that could not.
    good: u64,
    bad: u64,
}

enum Backend {
    Symphonia {
        format: Box<dyn FormatReader>,
        decoder: Box<dyn Decoder>,
        track_id: u32,
        sample_buf: Option<SampleBuffer<f32>>,
    },
    Raw(RawWav),
}

impl FrameDecoder {
    /// Opens `path` and prepares the first decodable audio track; `mix`
    /// picks the output from the declared channel count. A WAV file that
    /// symphonia refuses (bad chunk sizes, oversized `fmt ` chunks) or that
    /// ends early goes to the tolerant raw reader, and MP3 inside a WAV to the
    /// MP3 reader; when they cannot read it either, the original error is
    /// returned.
    fn open(path: &Path, mut mix: impl FnMut(Option<usize>) -> Mix) -> Result<Self> {
        let file = File::open(path).map_err(|source| AnalyzeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let wav = WavData::find(path);
        let cut = wav.as_ref().is_some_and(|wav| wav.declared > wav.len);
        if let Some(raw) = wav.filter(|_| cut).and_then(RawWav::new) {
            return Ok(Self::raw(raw, mix));
        }
        let extension = path.extension().and_then(|e| e.to_str());
        let error = match Self::open_symphonia(Box::new(file), extension, &mut mix) {
            Err(e) => e,
            opened => return opened,
        };
        match WavData::find(path) {
            Some(wav) if wav.tag == WAVE_FORMAT_MP3 => {
                let mp3 = Section::new(wav.reader.into_inner(), wav.start, wav.len);
                Self::open_symphonia(Box::new(mp3), Some("mp3"), mix).map_err(|_| error)
            }
            Some(wav) => RawWav::new(wav).map(|raw| Self::raw(raw, mix)).ok_or(error),
            None if is_protected_by_ableton(path) => Err(AnalyzeError::Unsupported(
                "protected sample from an Ableton Live Pack, which only Live can open".into(),
            )),
            None => Err(error),
        }
    }

    fn raw(raw: RawWav, mut mix: impl FnMut(Option<usize>) -> Mix) -> Self {
        Self {
            sample_rate: raw.sample_rate,
            channels: raw.channels,
            declared_frames: Some(raw.frames_left),
            mix: mix(Some(raw.channels)),
            backend: Backend::Raw(raw),
            frames_decoded: 0,
            chunk: Vec::new(),
            finished: false,
            good: 0,
            bad: 0,
        }
    }

    fn open_symphonia(
        source: Box<dyn MediaSource>,
        extension: Option<&str>,
        mix: impl FnOnce(Option<usize>) -> Mix,
    ) -> Result<Self> {
        let mss = MediaSourceStream::new(source, Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = extension {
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
        let channels = params.channels.map(|c| c.count());
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(map_symphonia)?;
        Ok(Self {
            backend: Backend::Symphonia {
                format,
                decoder,
                track_id,
                sample_buf: None,
            },
            sample_rate,
            channels: channels.unwrap_or(1).max(1),
            declared_frames: params.n_frames,
            frames_decoded: 0,
            mix: mix(channels),
            chunk: Vec::new(),
            finished: false,
            good: 0,
            bad: 0,
        })
    }

    /// Decodes the next packet and returns its mixed samples; see
    /// [`MonoDecoder::next_chunk`].
    fn next_chunk(&mut self) -> Result<Option<&[f32]>> {
        loop {
            if self.finished {
                return Ok(None);
            }
            let (format, decoder, track_id, sample_buf) = match &mut self.backend {
                Backend::Raw(raw) => {
                    let frames = raw.read_chunk()?;
                    if frames == 0 {
                        self.finished = true;
                        return Ok(None);
                    }
                    self.mix
                        .apply(&raw.interleaved, raw.channels, &mut self.chunk);
                    self.frames_decoded += frames as u64;
                    return Ok(Some(&self.chunk));
                }
                Backend::Symphonia {
                    format,
                    decoder,
                    track_id,
                    sample_buf,
                } => (format, decoder, *track_id, sample_buf),
            };
            let packet = match format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => {
                    self.finished = true;
                    self.check_end()?;
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    return Err(AnalyzeError::Decode(
                        "stream changed parameters mid-file (reset required)".into(),
                    ))
                }
                Err(e) => return Err(map_symphonia(e)),
            };
            if packet.track_id() != track_id {
                continue;
            }
            let decoded = match decoder.decode(&packet) {
                Ok(d) => d,
                Err(SymphoniaError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => {
                    self.finished = true;
                    self.check_end()?;
                    return Ok(None);
                }
                // One damaged packet, often the first of an MP3 that was cut
                // out of a longer one, is no reason to give up on the rest.
                Err(e @ SymphoniaError::DecodeError(_)) => {
                    self.bad += 1;
                    // Not audio at all. The start may only look like it: the
                    // decoder takes some kinds of silence for damage.
                    if self.bad > MAX_BAD_START + self.good {
                        return Err(map_symphonia(e));
                    }
                    // Silence in its place keeps everything after it on time.
                    let base = decoder.codec_params().time_base;
                    let secs = base.map_or(0.0, |base| {
                        let time = base.calc_time(packet.dur());
                        time.seconds as f64 + time.frac
                    });
                    let frames = (secs.min(1.0) * f64::from(self.sample_rate)).round() as usize;
                    if frames == 0 {
                        continue;
                    }
                    let width = if matches!(self.mix, Mix::PlayStereo) {
                        2
                    } else {
                        1
                    };
                    self.chunk.clear();
                    self.chunk.resize(frames * width, 0.0);
                    self.frames_decoded += frames as u64;
                    return Ok(Some(&self.chunk));
                }
                Err(e) => return Err(map_symphonia(e)),
            };
            self.good += 1;
            let frames = decoded.frames();
            if frames == 0 {
                continue;
            }
            let spec = *decoded.spec();
            let channels = spec.channels.count().max(1);
            let buf = match sample_buf {
                Some(b) if b.capacity() >= frames * channels => b,
                _ => sample_buf.insert(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)),
            };
            buf.copy_interleaved_ref(decoded);
            let interleaved = &buf.samples()[..frames * channels];
            self.mix.apply(interleaved, channels, &mut self.chunk);
            self.frames_decoded += frames as u64;
            return Ok(Some(&self.chunk));
        }
    }

    fn check_end(&self) -> Result<()> {
        if self.bad > 10 + self.good / 10 {
            let (bad, all) = (self.bad, self.bad + self.good);
            let what = format!("{bad} of {all} parts of the file are damaged");
            return Err(AnalyzeError::Decode(what));
        }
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

/// Damaged packets put up with before the first good one; about 13 s of MP3.
const MAX_BAD_START: u64 = 500;

/// Sample encodings the raw WAV reader understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawEncoding {
    U8,
    I16,
    I24,
    I32,
    F32,
    F64,
}

/// A tolerant reader for uncompressed RIFF/WAVE files. It walks the
/// top-level chunks itself, reads only the 16 standard bytes of `fmt ` (so a
/// padded or oversized `fmt ` chunk is fine), trusts the file length over
/// the declared RIFF and `data` sizes, and ignores everything after `data`.
/// Sample packs are full of files written this way that every DAW plays.
struct RawWav {
    reader: BufReader<File>,
    encoding: RawEncoding,
    sample_rate: u32,
    channels: usize,
    /// Bytes per frame as stored (block align).
    frame_bytes: usize,
    frames_left: u64,
    buf: Vec<u8>,
    /// The frames of the last [`RawWav::read_chunk`].
    interleaved: Vec<f32>,
}

/// Frames converted per [`RawWav::read_chunk`] call.
const RAW_CHUNK_FRAMES: usize = 4096;

/// The format tag of MP3 stored in a WAV file.
const WAVE_FORMAT_MP3: u16 = 0x55;

/// Where the audio of a RIFF/WAVE file is, and what its `fmt ` chunk says.
struct WavData {
    /// At the first byte of the audio.
    reader: BufReader<File>,
    tag: u16,
    channels: usize,
    sample_rate: u32,
    block_align: usize,
    bits: u16,
    start: u64,
    /// Bytes of audio that are there.
    len: u64,
    /// Bytes of audio the file claims to have.
    declared: u64,
}

impl WavData {
    fn find(path: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let file_len = file.metadata().ok()?.len();
        let mut reader = BufReader::new(file);
        let mut head = [0u8; 12];
        reader.read_exact(&mut head).ok()?;
        if &head[..4] != b"RIFF" || &head[8..] != b"WAVE" {
            return None;
        }
        let mut pos: u64 = 12;
        let mut fmt: Option<(u16, usize, u32, usize, u16)> = None;
        loop {
            let mut ch = [0u8; 8];
            reader.read_exact(&mut ch).ok()?;
            pos += 8;
            let len = u64::from(u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]));
            match &ch[..4] {
                b"fmt " => {
                    if len < 16 {
                        return None;
                    }
                    let mut f = vec![0u8; len.min(40) as usize];
                    reader.read_exact(&mut f).ok()?;
                    let u16_at = |i: usize| u16::from_le_bytes([f[i], f[i + 1]]);
                    let mut tag = u16_at(0);
                    // WAVE_FORMAT_EXTENSIBLE keeps the real tag in the
                    // first two bytes of the sub-format GUID.
                    if tag == 0xFFFE && f.len() >= 26 {
                        tag = u16_at(24);
                    }
                    let channels = usize::from(u16_at(2));
                    let sample_rate = u32::from_le_bytes([f[4], f[5], f[6], f[7]]);
                    let block_align = usize::from(u16_at(12));
                    let bits = u16_at(14);
                    fmt = Some((tag, channels, sample_rate, block_align, bits));
                    let skip = len + (len & 1) - f.len() as u64;
                    reader.seek_relative(skip as i64).ok()?;
                    pos += len + (len & 1);
                }
                b"data" => {
                    let (tag, channels, sample_rate, block_align, bits) = fmt?;
                    // A zero or overlong size means "to the end of the file".
                    let available = file_len.saturating_sub(pos);
                    return Some(Self {
                        reader,
                        tag,
                        channels,
                        sample_rate,
                        block_align,
                        bits,
                        start: pos,
                        len: if len == 0 {
                            available
                        } else {
                            len.min(available)
                        },
                        declared: len,
                    });
                }
                _ => {
                    let skip = len + (len & 1);
                    if pos + skip > file_len {
                        return None;
                    }
                    reader.seek_relative(skip as i64).ok()?;
                    pos += skip;
                }
            }
        }
    }
}

impl RawWav {
    /// `None` when this is not uncompressed audio this reader can decode.
    fn new(wav: WavData) -> Option<Self> {
        let encoding = match (wav.tag, wav.bits) {
            (1, 8) => RawEncoding::U8,
            (1, 16) => RawEncoding::I16,
            (1, 24) => RawEncoding::I24,
            (1, 32) => RawEncoding::I32,
            (3, 32) => RawEncoding::F32,
            (3, 64) => RawEncoding::F64,
            _ => return None,
        };
        if wav.channels == 0 || wav.channels > 64 || wav.sample_rate == 0 {
            return None;
        }
        let sample_bytes = usize::from(wav.bits / 8);
        let frame_bytes = wav.block_align.max(wav.channels * sample_bytes);
        let frames_left = wav.len / frame_bytes as u64;
        if frames_left == 0 {
            return None;
        }
        Some(Self {
            reader: wav.reader,
            encoding,
            sample_rate: wav.sample_rate,
            channels: wav.channels,
            frame_bytes,
            frames_left,
            buf: Vec::new(),
            interleaved: Vec::new(),
        })
    }

    /// Fills `interleaved` with the next frames and returns how many; 0 at
    /// the end.
    fn read_chunk(&mut self) -> Result<usize> {
        self.interleaved.clear();
        let frames = (self.frames_left.min(RAW_CHUNK_FRAMES as u64)) as usize;
        if frames == 0 {
            return Ok(0);
        }
        self.buf.resize(frames * self.frame_bytes, 0);
        self.reader
            .read_exact(&mut self.buf)
            .map_err(|e| AnalyzeError::Decode(format!("io: {e}")))?;
        self.frames_left -= frames as u64;
        let sample_bytes = match self.encoding {
            RawEncoding::U8 => 1,
            RawEncoding::I16 => 2,
            RawEncoding::I24 => 3,
            RawEncoding::I32 | RawEncoding::F32 => 4,
            RawEncoding::F64 => 8,
        };
        self.interleaved.reserve(frames * self.channels);
        for frame in self.buf.chunks_exact(self.frame_bytes) {
            for s in frame.chunks_exact(sample_bytes).take(self.channels) {
                self.interleaved.push(match self.encoding {
                    RawEncoding::U8 => (f32::from(s[0]) - 128.0) / 128.0,
                    RawEncoding::I16 => f32::from(i16::from_le_bytes([s[0], s[1]])) / 32768.0,
                    RawEncoding::I24 => {
                        (i32::from_le_bytes([0, s[0], s[1], s[2]]) >> 8) as f32 / 8_388_608.0
                    }
                    RawEncoding::I32 => {
                        i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0
                    }
                    RawEncoding::F32 => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                    RawEncoding::F64 => {
                        f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) as f32
                    }
                });
            }
        }
        Ok(frames)
    }
}

/// Part of a file, as if it were a file of its own.
struct Section {
    file: File,
    start: u64,
    len: u64,
    pos: u64,
}

impl Section {
    fn new(file: File, start: u64, len: u64) -> Self {
        Self {
            file,
            start,
            len,
            pos: 0,
        }
    }
}

impl Read for Section {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.seek(SeekFrom::Start(self.start + self.pos))?;
        let left = self.len.saturating_sub(self.pos);
        let read = (&mut self.file).take(left).read(buf)?;
        self.pos += read as u64;
        Ok(read)
    }
}

impl Seek for Section {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.pos.checked_add_signed(by),
            SeekFrom::End(by) => self.len.checked_add_signed(by),
        };
        self.pos = pos.ok_or(ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

impl MediaSource for Section {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

/// Whether this is an AIFF-C file in the encrypted format of Live Packs.
fn is_protected_by_ableton(path: &Path) -> bool {
    let mut head = Vec::new();
    let read = File::open(path).and_then(|file| file.take(4096).read_to_end(&mut head));
    let kind = |head: &[u8]| {
        let at = head.windows(4).position(|name| name == b"COMM")?;
        head.get(at + 26..at + 30).map(|kind| kind == b"able")
    };
    read.is_ok() && head.get(8..12) == Some(b"AIFC") && kind(&head) == Some(true)
}

fn map_symphonia(e: SymphoniaError) -> AnalyzeError {
    match e {
        SymphoniaError::Unsupported(what) => AnalyzeError::Unsupported(what.to_string()),
        SymphoniaError::IoError(io) => AnalyzeError::Decode(format!("io: {io}")),
        other => AnalyzeError::Decode(other.to_string()),
    }
}

/// Largest sample magnitude the analysis accepts. Full scale is 1.0, but some
/// float files hold unscaled integers (up to 2^31), which analyze fine; from
/// somewhere above 1e18 the model's own arithmetic overflows to NaN.
pub const MAX_SAMPLE_MAGNITUDE: f32 = 1e10;

/// Rejects samples that are NaN, infinite, or beyond [`MAX_SAMPLE_MAGNITUDE`]:
/// the resampler panics on the first two and the model turns the last into a
/// NaN vector.
pub(super) fn check_samples(samples: &[f32]) -> Result<()> {
    // Written so that a NaN, which compares false, is rejected too.
    if samples.iter().all(|s| s.abs() <= MAX_SAMPLE_MAGNITUDE) {
        Ok(())
    } else {
        Err(AnalyzeError::InvalidSamples)
    }
}

/// Decodes `path` to mono at its native sample rate, keeping at most
/// `max_seconds` of audio (all of it when `None`). Unusable sample values are
/// [`AnalyzeError::InvalidSamples`].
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
    check_samples(&samples)?;
    Ok(Mono {
        sample_rate,
        duration_secs: samples.len() as f64 / sample_rate as f64,
        samples,
    })
}

/// Resamples mono `samples` from `from` Hz to `to` Hz with `rubato`'s FFT
/// resampler, which panics on a non-finite sample, so those are rejected.
pub fn resample(samples: &[f32], from: u32, to: u32) -> Result<Vec<f32>> {
    if from == to || samples.is_empty() {
        return Ok(samples.to_vec());
    }
    check_samples(samples)?;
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
    // An input that is an exact multiple of the chunk size leaves nothing
    // here, and rubato rejects an empty partial buffer; the flush loop below
    // drains the tail in that case.
    let rest = &samples[pos..];
    if !rest.is_empty() {
        let res = rs
            .process_partial(Some(&[rest]), None)
            .map_err(|e| AnalyzeError::Analysis(format!("resample: {e}")))?;
        out.extend_from_slice(&res[0]);
    }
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
