//! Loops at the project's tempo: re-pitched like a record at another speed, or
//! stretched, which keeps their pitch. Short ones can be [quantized](quantize)
//! before that, also at their own tempo.
//!
//! What is rendered here is both what the player plays and what a dragged
//! file holds. Loops shorter than [`STREAM_THRESHOLD_SECS`] are rendered in
//! memory, and the latest ones are kept in [`Renders`]; longer ones are
//! rendered chunk by chunk while they are played or written.

use std::collections::VecDeque;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::SystemTime;

use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

use super::quantize::{self, Quantize};
use super::stretch::Stretching;
use super::{PlayerError, Result, STREAM_THRESHOLD_SECS};
use crate::analyze::{AnalyzeError, PlaybackDecoder};
use crate::tempo::CORRECTED_RANGE;

/// The tempos, in BPM, that a project may have.
pub const PROJECT_RANGE: RangeInclusive<f64> = 40.0..=250.0;

/// Seconds in a bar at 1 BPM.
const BAR: f64 = 4.0 * 60.0;
/// A loop this close to whole bars is stretched onto them; one that is
/// further off, but within 1%, is cut or filled up with silence instead, so
/// that its beats stay on the beat.
const SLACK_SECS: f64 = 0.0005;
/// Fade before a cut.
const FADE_SECS: f64 = 0.005;

/// Taps of the resampling filter, and the steps between two samples it is
/// worked out for.
const TAPS: usize = 128;
const STEPS: usize = 256;
/// Frames the resampler takes at a time.
pub(super) const CHUNK: usize = 4096;
/// Most frames that the resampler sees before the first one.
const MAX_LEAD: usize = 1024;
/// How much of one end of a loop is heard into the other.
const CONTEXT_SECS: f64 = 0.5;
/// Frames among which a start in the middle looks for one to feed from.
const START_CHOICE: u64 = 4096;
/// Frame n of the resampler's output lies at (n + 1) / ratio - EARLY in its
/// input.
const EARLY: f64 = 1.0 - 1.0 / STEPS as f64;

/// Bytes of rendered loops kept in memory.
const CACHE_BYTES: usize = 64 * 1024 * 1024;

/// Whether the work is no longer wanted.
pub type Cancel<'a> = &'a (dyn Fn() -> bool + Sync);

/// Frames of one end of a loop that are fed at the other.
pub(super) fn context(rate: u32) -> usize {
    MAX_LEAD.max((f64::from(rate) * CONTEXT_SECS) as usize)
}

/// The end of a one-shot, and how quiet it is when it has faded out (-50 dB).
const END_SECS: f64 = 0.02;
const QUIET: f32 = 0.003;

/// How a loop gets to another tempo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Pitch and length stay, for a loop that is only quantized.
    Original,
    /// Pitch and length change together.
    Repitch,
    /// Only the length changes.
    Stretch,
}

/// A loop's tempo and the project's.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TempoChange {
    loop_bpm: f64,
    project_bpm: f64,
    mode: Mode,
    one_shot: bool,
    quantize: Option<Quantize>,
}

impl TempoChange {
    /// Fails for tempos that make no sense.
    pub fn new(mode: Mode, loop_bpm: f64, project_bpm: f64) -> Result<Self> {
        if !PROJECT_RANGE.contains(&project_bpm) {
            return Err(PlayerError::Tempo("the project BPM must be 40 to 250"));
        }
        if !CORRECTED_RANGE.contains(&loop_bpm) {
            return Err(PlayerError::Tempo("the loop has no usable BPM"));
        }
        Ok(Self {
            loop_bpm,
            project_bpm,
            mode,
            one_shot: false,
            quantize: None,
        })
    }

    /// For a loop that keeps its own tempo.
    pub fn original(loop_bpm: f64) -> Result<Self> {
        // Any project will do; its tempo does not count.
        let change = Self::new(Mode::Original, loop_bpm, *PROJECT_RANGE.start())?;
        Ok(Self {
            project_bpm: loop_bpm,
            ..change
        })
    }

    /// Also moves the hits onto a grid. A sample that is too long for that
    /// keeps them where they are, see [`Quantize::fits`].
    pub fn quantized(self, quantize: Option<Quantize>) -> Self {
        Self { quantize, ..self }
    }

    pub fn quantize(&self) -> Option<Quantize> {
        self.quantize
    }

    /// For a sample that is not known to be a loop. Stretching spreads a hit
    /// over some time, and that of its start must not be heard at its end when
    /// it has faded out by then.
    pub fn of_one_shot(self, one_shot: bool) -> Self {
        Self { one_shot, ..self }
    }

    pub fn repitch(loop_bpm: f64, project_bpm: f64) -> Result<Self> {
        Self::new(Mode::Repitch, loop_bpm, project_bpm)
    }

    pub fn stretch(loop_bpm: f64, project_bpm: f64) -> Result<Self> {
        Self::new(Mode::Stretch, loop_bpm, project_bpm)
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The project's tempo, or the loop's own when it keeps that.
    pub fn project_bpm(&self) -> f64 {
        self.project_bpm
    }

    /// The tempo the loop gets: the project's, half of it or twice it,
    /// whichever changes the speed least.
    pub fn target_bpm(&self) -> f64 {
        if self.mode == Mode::Original {
            return self.loop_bpm;
        }
        let change = |bpm: &f64| (bpm / self.loop_bpm).ln().abs();
        [1.0, 0.5, 2.0]
            .map(|factor| self.project_bpm * factor)
            .into_iter()
            .min_by(|a, b| change(a).total_cmp(&change(b)))
            .unwrap_or(self.project_bpm)
    }

    /// `end` is at least the last [`END_SECS`] of the sample, if it has that
    /// much, as interleaved samples of `width` channels.
    fn plan(&self, frames: u64, rate: u32, end: &[f32], width: usize) -> Plan {
        if self.mode == Mode::Original {
            return Plan::new(frames as f64, 1.0, false, true);
        }
        let last = (f64::from(rate) * END_SECS) as usize * width;
        let end = &end[end.len().saturating_sub(last)..];
        // One that is still heard at its end may be a loop that was not
        // recognized, and would click where it repeats.
        let fades_out = self.one_shot && end.iter().all(|s| s.abs() < QUIET);
        let (frames_in, rate) = (frames as f64, f64::from(rate));
        let target = self.target_bpm();
        let bar = BAR / self.loop_bpm * rate;
        let bars = (frames_in / bar).round();
        let off = frames_in - bars * bar;
        let stretched = self.mode == Mode::Stretch;
        // The rule by which the player shows whole bars.
        if bars >= 1.0 && off.abs() <= bars * bar * 0.01 {
            let out = (bars * BAR / target * rate).round();
            let cut = off.abs() > SLACK_SECS * rate;
            let ratio = if cut {
                self.loop_bpm / target
            } else {
                out / frames_in
            };
            let ends = cut || (stretched && fades_out);
            return Plan::new(out, ratio, cut, !ends);
        }
        let out = (frames_in * self.loop_bpm / target).round();
        let ratio = if frames > 0 { out / frames_in } else { 1.0 };
        // Without whole bars it does not go round either.
        Plan::new(out, ratio, false, !stretched)
    }
}

/// How to get from the frames of a file to those that are heard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Plan {
    /// Length of the result.
    pub frames: u64,
    /// Frames out per frame in.
    pub ratio: f64,
    /// The end is cut off or silence is added.
    cut: bool,
    /// The end leads into the start.
    pub joined: bool,
}

impl Plan {
    fn new(frames: f64, ratio: f64, cut: bool, joined: bool) -> Self {
        Self {
            frames: frames as u64,
            ratio,
            cut,
            joined,
        }
    }

    /// Where the sound ends, and how many frames before it fade out.
    pub fn fade(&self, frames_in: u64, rate: u32) -> (u64, u64) {
        let sound = self.frames.min((frames_in as f64 * self.ratio) as u64);
        let fade = if self.cut {
            ((f64::from(rate) * FADE_SECS) as u64).min(sound)
        } else {
            0
        };
        (sound, fade)
    }

    fn pass(&self, frames_in: u64) -> Pass {
        Pass {
            frames: Some(self.frames),
            span: self.ratio * frames_in as f64,
        }
    }
}

/// One time through a sample, as it is heard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Pass {
    /// Its length, when known.
    pub frames: Option<u64>,
    /// What the whole file would take at this speed, in frames; 0 when that is
    /// not known. A cut loop ends before that.
    pub span: f64,
}

impl Pass {
    /// Where in the file a frame lies, as a fraction of the file.
    pub fn fraction(&self, frame: u64) -> f64 {
        if self.span > 0.0 {
            (frame as f64 / self.span).min(1.0)
        } else {
            0.0
        }
    }
}

/// A rendered loop.
pub(super) struct Rendered {
    pub sample_rate: u32,
    pub channels: u16,
    /// Interleaved.
    pub samples: Arc<Vec<f32>>,
    pub pass: Pass,
}

/// What has to be known about a long loop before it can be rendered.
pub(super) struct Long {
    path: PathBuf,
    pub sample_rate: u32,
    pub channels: u16,
    frames: u64,
    /// The first and the last [`context`] frames.
    head: Vec<f32>,
    tail: Vec<f32>,
}

#[derive(Clone)]
pub(super) enum Render {
    Whole(Arc<Rendered>),
    Long(Arc<Long>),
}

impl Render {
    fn bytes(&self) -> usize {
        size_of::<f32>()
            * match self {
                Render::Whole(r) => r.samples.len(),
                Render::Long(l) => l.head.len() + l.tail.len(),
            }
    }
}

/// Resamples a stream of frames as planned, and ends it where planned.
struct Resampling {
    /// `None` when the speed stays the same.
    inner: Option<SincFixedIn<f32>>,
    ratio: f64,
    /// How far behind its exact place each frame of the result is.
    shift: f64,
    channels: usize,
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    /// Frames of context to feed before the first one.
    lead: usize,
    /// Frames still to be dropped: those of the lead, and those before the
    /// one to start with.
    skip: u64,
    /// The next frame of the result.
    at: u64,
    frames: u64,
    /// Where the sound ends, and how many frames before it fade out.
    fade: (u64, u64),
}

impl Resampling {
    fn new(plan: &Plan, frames_in: u64, rate: u32, channels: usize) -> Result<Self> {
        let mut new = Self {
            inner: None,
            ratio: plan.ratio,
            shift: 0.0,
            channels,
            input: Vec::new(),
            output: Vec::new(),
            lead: 0,
            skip: 0,
            at: 0,
            frames: plan.frames,
            fade: plan.fade(frames_in, rate),
        };
        if plan.ratio == 1.0 {
            return Ok(new);
        }
        let inner = SincFixedIn::new(
            plan.ratio,
            1.0,
            SincInterpolationParameters {
                sinc_len: TAPS,
                f_cutoff: 0.925,
                oversampling_factor: STEPS,
                interpolation: SincInterpolationType::Quadratic,
                window: WindowFunction::BlackmanHarris2,
            },
            CHUNK,
            channels,
        )
        .map_err(|e| AnalyzeError::Decode(format!("resampler: {e}")))?;
        // Of the possible leads this takes the one after which a frame falls
        // almost exactly on the start of the loop.
        let frames_before = |lead: usize| (lead as f64 + EARLY) * plan.ratio;
        let miss = |lead: &usize| from_whole(frames_before(*lead));
        new.lead = (TAPS..=MAX_LEAD)
            .min_by(|a, b| miss(a).total_cmp(&miss(b)))
            .unwrap_or(TAPS);
        let before = frames_before(new.lead);
        new.shift = before.round() - before;
        new.skip = (before.round() as u64).saturating_sub(1);
        new.input = vec![Vec::with_capacity(CHUNK); channels];
        new.output = inner.output_buffer_allocate(true);
        new.inner = Some(inner);
        Ok(new)
    }

    /// Prepares a start at frame `first` of the file, or a little after it
    /// when the file has been read up to `read` already. Gives the frame to
    /// feed from: the one after which the result has the same frames as from
    /// the beginning, not some between them.
    fn start_at(&mut self, first: u64, read: u64) -> u64 {
        if self.inner.is_none() {
            let from = first.max(read);
            self.at = from.min(self.frames);
            return from;
        }
        let before = START_CHOICE + self.lead as u64;
        let low = first.saturating_sub(before).max(read);
        let first = first.max(low + before);
        // The frame of the result just before the first one put out.
        let previous = |from: u64| (from as f64 - EARLY) * self.ratio - self.shift;
        let from = (low..=low + START_CHOICE)
            .min_by(|a, b| from_whole(previous(*a)).total_cmp(&from_whole(previous(*b))))
            .unwrap_or(low);
        let at = (first as f64 * self.ratio).round();
        self.skip = (at - previous(from).round()) as u64 - 1;
        self.at = (at as u64).min(self.frames);
        from
    }

    fn is_done(&self) -> bool {
        self.at >= self.frames
    }

    /// Takes interleaved frames and appends what they result in to `out`.
    fn feed(&mut self, samples: &[f32], out: &mut Vec<f32>) -> Result<()> {
        if self.inner.is_none() {
            for frame in samples.chunks_exact(self.channels) {
                self.put(frame.iter().copied(), out);
            }
            return Ok(());
        }
        let mut rest = samples;
        while !rest.is_empty() && !self.is_done() {
            let room = CHUNK - self.input[0].len();
            let (now, later) = rest.split_at(rest.len().min(room * self.channels));
            for (channel, plane) in self.input.iter_mut().enumerate() {
                plane.extend(now.iter().skip(channel).step_by(self.channels));
            }
            rest = later;
            if self.input[0].len() == CHUNK {
                self.process(out)?;
            }
        }
        Ok(())
    }

    fn process(&mut self, out: &mut Vec<f32>) -> Result<()> {
        let Some(inner) = &mut self.inner else {
            return Ok(());
        };
        let (_, count) = inner
            .process_into_buffer(&self.input, &mut self.output, None)
            .map_err(|e| AnalyzeError::Decode(format!("resampler: {e}")))?;
        self.input.iter_mut().for_each(Vec::clear);
        let output = std::mem::take(&mut self.output);
        for i in 0..count {
            self.put(output.iter().map(|plane| plane[i]), out);
        }
        self.output = output;
        Ok(())
    }

    /// Adds the next frame of the result.
    fn put(&mut self, frame: impl Iterator<Item = f32>, out: &mut Vec<f32>) {
        if self.skip > 0 {
            self.skip -= 1;
            return;
        }
        if self.is_done() {
            return;
        }
        let (end, length) = self.fade;
        let left = end.saturating_sub(self.at);
        if length > 0 && left < length {
            let gain = left as f32 / length as f32;
            out.extend(frame.map(|s| s * gain));
        } else {
            out.extend(frame);
        }
        self.at += 1;
    }

    /// Fills up with silence.
    fn finish(&mut self, out: &mut Vec<f32>) -> Result<()> {
        let silence = vec![0.0; CHUNK * self.channels];
        while !self.is_done() {
            self.feed(&silence, out)?;
        }
        Ok(())
    }
}

fn from_whole(x: f64) -> f64 {
    (x - x.round()).abs()
}

/// What makes the result out of the frames of a file.
enum Stage {
    Resampling(Box<Resampling>),
    Stretching(Box<Stretching>),
}

impl Stage {
    fn new(mode: Mode, plan: &Plan, frames_in: u64, rate: u32, channels: usize) -> Result<Self> {
        // At its own speed nothing has to be stretched.
        Ok(if mode == Mode::Stretch && plan.ratio != 1.0 {
            Self::Stretching(Box::new(Stretching::new(plan, frames_in, rate, channels)?))
        } else {
            Self::Resampling(Box::new(Resampling::new(plan, frames_in, rate, channels)?))
        })
    }

    /// Frames of context to feed before the first one.
    fn lead(&self) -> usize {
        match self {
            Self::Resampling(r) => r.lead,
            Self::Stretching(s) => s.lead(),
        }
    }

    /// Leaves out the frames of the result before this one.
    fn skip_to(&mut self, at: u64) {
        match self {
            Self::Resampling(r) => {
                r.skip += at;
                r.at = at;
            }
            Self::Stretching(s) => s.skip_to(at),
        }
    }

    /// See [`Resampling::start_at`].
    fn start_at(&mut self, first: u64, read: u64) -> u64 {
        match self {
            Self::Resampling(r) => r.start_at(first, read),
            Self::Stretching(s) => s.start_at(first, read),
        }
    }

    /// The next frame of the result.
    fn at(&self) -> u64 {
        match self {
            Self::Resampling(r) => r.at,
            Self::Stretching(s) => s.at(),
        }
    }

    fn is_done(&self) -> bool {
        match self {
            Self::Resampling(r) => r.is_done(),
            Self::Stretching(s) => s.is_done(),
        }
    }

    /// Takes interleaved frames and appends what they result in to `out`.
    fn feed(&mut self, samples: &[f32], out: &mut Vec<f32>) -> Result<()> {
        match self {
            Self::Resampling(r) => r.feed(samples, out),
            Self::Stretching(s) => s.feed(samples, out),
        }
    }

    /// Fills up with silence.
    fn finish(&mut self, out: &mut Vec<f32>) -> Result<()> {
        match self {
            Self::Resampling(r) => r.finish(out),
            Self::Stretching(s) => s.finish(out),
        }
    }
}

/// Renders interleaved frames held in memory. The end of a loop leads into its
/// start, so that nothing is heard where it repeats.
fn render_frames(
    samples: &[f32],
    width: usize,
    mode: Mode,
    plan: &Plan,
    rate: u32,
    is_cancelled: Cancel<'_>,
) -> Result<Vec<f32>> {
    let frames = samples.len() / width;
    let mut stage = Stage::new(mode, plan, frames as u64, rate, width)?;
    let mut out = Vec::with_capacity(plan.frames as usize * width);
    let lead = stage.lead();
    let joined = plan.joined && frames > 0;
    if joined {
        let first = (frames - lead % frames) % frames;
        let end = samples.iter().copied().cycle();
        let end: Vec<f32> = end.skip(first * width).take(lead * width).collect();
        stage.feed(&end, &mut out)?;
    } else {
        stage.feed(&vec![0.0; lead * width], &mut out)?;
    }
    for chunk in samples.chunks(CHUNK * width) {
        if is_cancelled() {
            return Err(PlayerError::Cancelled);
        }
        stage.feed(chunk, &mut out)?;
    }
    if joined {
        let start = samples.iter().copied().cycle();
        let start: Vec<f32> = start.take(context(rate) * width).collect();
        stage.feed(&start, &mut out)?;
    }
    stage.finish(&mut out)?;
    Ok(out)
}

fn render_whole(
    samples: Vec<f32>,
    channels: u16,
    rate: u32,
    change: &TempoChange,
    is_cancelled: Cancel<'_>,
) -> Result<Rendered> {
    let width = usize::from(channels);
    let frames = (samples.len() / width) as u64;
    let samples = match &change.quantize {
        Some(q) => quantize::apply(samples, width, rate, change.loop_bpm, q, is_cancelled)?,
        None => samples,
    };
    let plan = change.plan(frames, rate, &samples, width);
    let render = |samples: &[f32], width| {
        render_frames(samples, width, change.mode, &plan, rate, is_cancelled)
    };
    let samples = if change.mode != Mode::Repitch || width == 1 {
        // The channels belong together, or what is in the middle would move.
        render(&samples, width)?
    } else {
        let planes: Vec<Vec<f32>> = (0..width)
            .map(|c| samples.iter().skip(c).step_by(width).copied().collect())
            .collect();
        let rendered: Vec<Vec<f32>> = thread::scope(|scope| {
            let work: Vec<_> = planes
                .iter()
                .map(|plane| scope.spawn(|| render(plane, 1)))
                .collect();
            work.into_iter()
                .map(|w| {
                    w.join().unwrap_or_else(|_| {
                        Err(AnalyzeError::Decode("the render failed".into()).into())
                    })
                })
                .collect::<Result<_>>()
        })?;
        (0..plan.frames as usize)
            .flat_map(|i| rendered.iter().map(move |plane| plane[i]))
            .collect()
    };
    Ok(Rendered {
        sample_rate: rate,
        channels,
        samples: Arc::new(samples),
        pass: plan.pass(frames),
    })
}

/// What a file turned out to hold.
enum Read {
    Short {
        samples: Vec<f32>,
        channels: u16,
        rate: u32,
    },
    Long(Long),
}

/// The interleaved samples of a file with their channels and rate; `None` for
/// a long one.
pub(super) fn read_short(
    path: &Path,
    is_cancelled: Cancel<'_>,
) -> Result<Option<(Vec<f32>, u16, u32)>> {
    Ok(match read(path, is_cancelled)? {
        Read::Short {
            samples,
            channels,
            rate,
        } => Some((samples, channels, rate)),
        Read::Long(_) => None,
    })
}

/// Decodes a file. Of a long one only both ends are kept.
fn read(path: &Path, is_cancelled: Cancel<'_>) -> Result<Read> {
    let mut dec = PlaybackDecoder::open(path)?;
    let (channels, rate) = (dec.channels(), dec.sample_rate());
    let width = usize::from(channels);
    let most = (STREAM_THRESHOLD_SECS * f64::from(rate)) as usize * width;
    let lead = context(rate) * width;
    let mut head = None;
    let mut frames = 0;
    let mut samples = Vec::new();
    while let Some(chunk) = dec.next_chunk()? {
        if is_cancelled() {
            return Err(PlayerError::Cancelled);
        }
        samples.extend_from_slice(chunk);
        frames += (chunk.len() / width) as u64;
        if head.is_none() && samples.len() >= most.max(lead) {
            head = Some(samples[..lead].to_vec());
        }
        if head.is_some() {
            samples.drain(..samples.len() - lead);
        }
    }
    Ok(match head {
        None => Read::Short {
            samples,
            channels,
            rate,
        },
        Some(head) => Read::Long(Long {
            path: path.to_path_buf(),
            sample_rate: rate,
            channels,
            frames,
            head,
            tail: samples,
        }),
    })
}

/// A long loop, rendered as it is read.
pub(super) struct LongRender {
    long: Arc<Long>,
    plan: Plan,
    dec: PlaybackDecoder,
    /// The file has been read, and its start fed again.
    ended: bool,
    stage: Stage,
    chunk: Vec<f32>,
}

impl LongRender {
    /// `start` tells where to begin, as a fraction of the file. It is asked
    /// again while the file is read up to there, for a position that moves.
    pub fn open(
        long: &Arc<Long>,
        change: &TempoChange,
        start: &dyn Fn() -> f64,
        is_cancelled: Cancel<'_>,
    ) -> Result<Self> {
        let width = usize::from(long.channels);
        let plan = change.plan(long.frames, long.sample_rate, &long.tail, width);
        let mut stage = Stage::new(change.mode, &plan, long.frames, long.sample_rate, width)?;
        let lead = stage.lead();
        let mut dec = PlaybackDecoder::open(&long.path)?;
        let mut chunk = Vec::new();
        let before = lead as u64 + START_CHOICE;
        let first = || (start() * long.frames as f64) as u64;
        if first() <= before {
            if plan.joined {
                let from = long.tail.len() - lead * width;
                stage.feed(&long.tail[from..], &mut chunk)?;
            } else {
                stage.feed(&vec![0.0; lead * width], &mut chunk)?;
            }
            let at = (first() as f64 * plan.ratio) as u64;
            stage.skip_to(at);
        } else {
            let mut read = 0;
            let mut from = None;
            while let Some(frames) = dec.next_chunk()? {
                if is_cancelled() {
                    return Err(PlayerError::Cancelled);
                }
                let end = read + (frames.len() / width) as u64;
                if from.is_none() && end > first().saturating_sub(before) {
                    from = Some(stage.start_at(first(), read));
                }
                if let Some(from) = from.filter(|from| *from < end) {
                    let rest = &frames[(from - read) as usize * width..];
                    stage.feed(rest, &mut chunk)?;
                    break;
                }
                read = end;
            }
            if from.is_none() {
                stage.skip_to(plan.frames);
            }
        }
        if let Stage::Stretching(stretching) = &mut stage {
            // From the start it finds out by itself.
            if plan.joined && stretching.at() > 0 {
                stretching.join(&long.tail, &long.head)?;
            }
        }
        Ok(Self {
            long: Arc::clone(long),
            plan,
            dec,
            ended: false,
            stage,
            chunk,
        })
    }

    pub fn long(&self) -> &Long {
        &self.long
    }

    pub fn pass(&self) -> Pass {
        self.plan.pass(self.long.frames)
    }

    /// The next frame it will give.
    pub fn at(&self) -> u64 {
        self.stage.at() - (self.chunk.len() / usize::from(self.long.channels)) as u64
    }

    /// The next interleaved frames; `None` at the end of the loop.
    pub fn next_chunk(&mut self) -> Result<Option<Vec<f32>>> {
        while self.chunk.is_empty() && !self.stage.is_done() {
            if self.ended {
                self.stage.finish(&mut self.chunk)?;
            } else if let Some(frames) = self.dec.next_chunk()? {
                self.stage.feed(frames, &mut self.chunk)?;
            } else {
                self.ended = true;
                if self.plan.joined {
                    self.stage.feed(&self.long.head, &mut self.chunk)?;
                }
            }
        }
        let chunk = std::mem::take(&mut self.chunk);
        Ok((!chunk.is_empty()).then_some(chunk))
    }
}

/// A file as it was when it was rendered, and the tempos it was rendered for.
#[derive(Clone, PartialEq)]
struct Key {
    path: PathBuf,
    size: u64,
    mtime: Option<SystemTime>,
    /// `None` for a [`Long`], which serves every tempo.
    change: Option<TempoChange>,
}

/// Renders loops and keeps the latest ones, shared between clones.
#[derive(Clone, Default)]
pub struct Renders(Arc<Mutex<VecDeque<(Key, Render)>>>);

impl Renders {
    /// Renders a loop and keeps it, so that playing or dragging it next takes
    /// no time.
    pub fn prepare(
        &self,
        path: &Path,
        change: &TempoChange,
        is_cancelled: Cancel<'_>,
    ) -> Result<()> {
        self.get(path, change, true, is_cancelled).map(|_| ())
    }

    /// Bytes held at the moment.
    pub fn bytes(&self) -> usize {
        self.lock().iter().map(|(_, r)| r.bytes()).sum()
    }

    pub(super) fn get(
        &self,
        path: &Path,
        change: &TempoChange,
        keep: bool,
        is_cancelled: Cancel<'_>,
    ) -> Result<Render> {
        let meta = std::fs::metadata(path).map_err(|source| AnalyzeError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let mut key = Key {
            path: path.to_path_buf(),
            size: meta.len(),
            mtime: meta.modified().ok(),
            change: None,
        };
        if let Some(found) = self.find(&key) {
            return Ok(found);
        }
        let any = key.clone();
        key.change = Some(*change);
        if let Some(found) = self.find(&key) {
            return Ok(found);
        }
        let (key, render) = match read(path, is_cancelled)? {
            Read::Long(long) => (any, Render::Long(Arc::new(long))),
            Read::Short {
                samples,
                channels,
                rate,
            } => {
                let whole = render_whole(samples, channels, rate, change, is_cancelled)?;
                (key, Render::Whole(Arc::new(whole)))
            }
        };
        if keep {
            self.keep(key, render.clone());
        }
        Ok(render)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<(Key, Render)>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn find(&self, key: &Key) -> Option<Render> {
        let mut kept = self.lock();
        let at = kept.iter().position(|(k, _)| k == key)?;
        let entry = kept.remove(at)?;
        let render = entry.1.clone();
        kept.push_front(entry);
        Some(render)
    }

    /// The latest is kept whatever its size, the others while there is room.
    fn keep(&self, key: Key, render: Render) {
        let mut kept = self.lock();
        kept.retain(|(k, _)| *k != key);
        kept.push_front((key, render));
        let mut bytes = 0;
        let fitting = kept
            .iter()
            .take_while(|(_, r)| {
                bytes += r.bytes();
                bytes <= CACHE_BYTES
            })
            .count();
        kept.truncate(fitting.max(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rest of a loop from `start`.
    fn pass(long: &Arc<Long>, change: &TempoChange, start: f64) -> Vec<f32> {
        let mut render = LongRender::open(long, change, &|| start, &|| false).unwrap();
        let mut samples = Vec::new();
        while let Some(chunk) = render.next_chunk().unwrap() {
            samples.extend(chunk);
        }
        samples
    }

    #[test]
    fn a_long_loop_repeats_without_a_click_wherever_it_was_started() {
        // Low, because the loops have to be long.
        const RATE: u32 = 8_000;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.wav");
        // The loop's tempo, its bars and the project's tempo. Above twice the
        // length the library uses random phases.
        for (bpm, bars, project) in [(120.0, 16.0, 133.0), (200.0, 28.0, 40.0)] {
            let frames = (bars * BAR / bpm * f64::from(RATE)).round() as usize;
            let waves = (frames / 100) as f64;
            let spec = hound::WavSpec {
                channels: 1,
                sample_rate: RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            };
            let mut wav = hound::WavWriter::create(&path, spec).unwrap();
            for i in 0..frames {
                let at = i as f64 / frames as f64 * waves;
                let value = 0.5 * (std::f64::consts::TAU * at).sin();
                wav.write_sample(value as f32).unwrap();
            }
            wav.finalize().unwrap();
            let Read::Long(long) = read(&path, &|| false).unwrap() else {
                panic!("it is long");
            };
            let long = Arc::new(long);
            for change in [
                TempoChange::stretch(bpm, project).unwrap(),
                // Not recognized as a loop, but it does not fade out.
                TempoChange::stretch(bpm, project)
                    .unwrap()
                    .of_one_shot(true),
                TempoChange::repitch(bpm, project).unwrap(),
            ] {
                let whole = pass(&long, &change, 0.0);
                assert!(whole == pass(&long, &change, 0.0), "the same every time");
                let step = |a: f32, b: f32| (a - b).abs();
                let usual = whole.windows(2).map(|w| step(w[0], w[1]));
                let usual = usual.fold(0.0, f32::max);
                for start in [0.0, 0.0001, 0.004, 0.018, 0.03, 0.5, 0.99] {
                    let first = pass(&long, &change, start);
                    // The end, where it is faded into the start, and beyond.
                    let end = &first[first.len() - 1000..];
                    let around: Vec<f32> = end.iter().chain(&whole[..1000]).copied().collect();
                    let most = around.windows(2).map(|w| step(w[0], w[1]));
                    let most = most.fold(0.0, f32::max);
                    let case = format!("{start} of {bpm} at {project}");
                    assert!(most < usual * 1.4, "{case}: {most}, usually {usual}");
                }
            }
        }
    }
}
