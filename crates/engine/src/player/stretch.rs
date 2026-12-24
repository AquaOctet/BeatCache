//! Changes the length of a sample and keeps its pitch, with Signalsmith
//! Stretch.

use signalsmith::Stretch;

use super::render::{context, Plan, CHUNK};
use super::{PlayerError, Result};

/// The end of a loop is faded into what comes before its start.
const JOIN_SECS: f64 = 0.01;

/// Far above anything meant to be heard. Damaged files can hold more, and the
/// squares of that would turn everything after it into NaN.
const LOUDEST: f32 = 1e6;
/// Put on a silent chunk: in complete silence the library stops, and at high
/// speeds what it still holds would come out after the silence.
const FAINT: f32 = 1.1e-7;

const CANNOT: PlayerError = PlayerError::Tempo("this sample cannot be stretched");

/// Stretches a stream of frames as planned, and ends it where planned. All
/// channels go together.
pub(super) struct Stretching {
    inner: Stretch,
    plan: Plan,
    rate: u32,
    channels: usize,
    /// Interleaved, less than [`CHUNK`] frames.
    input: Vec<f32>,
    output: Vec<f32>,
    /// Frames put into `inner` and got from it.
    fed: u64,
    made: u64,
    /// Frames still to be dropped.
    skip: u64,
    /// The next frame of the result.
    at: u64,
    fade: (u64, u64),
    /// The frames just before the start of a loop, when they are known.
    before: Vec<f32>,
}

impl Stretching {
    pub fn new(plan: &Plan, frames_in: u64, rate: u32, channels: usize) -> Result<Self> {
        let mut new = Self {
            inner: Stretch::new(channels, rate).ok_or(CANNOT)?,
            plan: *plan,
            rate,
            channels,
            input: Vec::with_capacity(CHUNK * channels),
            output: Vec::new(),
            fed: 0,
            made: 0,
            skip: 0,
            at: 0,
            fade: plan.fade(frames_in, rate),
            before: Vec::new(),
        };
        new.skip = new.place_of(new.lead() as u64);
        Ok(new)
    }

    /// Frames of context to feed before the first one.
    pub fn lead(&self) -> usize {
        context(self.rate)
    }

    /// Where a frame that was fed comes out.
    fn place_of(&self, frame: u64) -> u64 {
        let seen = frame + self.inner.input_latency() as u64;
        (seen as f64 * self.plan.ratio).round() as u64 + self.inner.output_latency() as u64
    }

    pub fn at(&self) -> u64 {
        self.at
    }

    pub fn is_done(&self) -> bool {
        self.at >= self.plan.frames
    }

    /// Leaves out the frames of the result before this one.
    pub fn skip_to(&mut self, at: u64) {
        self.skip += at;
        self.at = at.min(self.plan.frames);
    }

    /// Prepares a start at frame `first` of the file, or a little after it
    /// when the file has been read up to `read` already. Gives the frame to
    /// feed from.
    pub fn start_at(&mut self, first: u64, read: u64) -> u64 {
        let lead = self.lead() as u64;
        let from = first.saturating_sub(lead).max(read);
        let first = first.max(from + lead);
        self.skip = self.place_of(first - from);
        self.at = ((first as f64 * self.plan.ratio).round() as u64).min(self.plan.frames);
        from
    }

    /// Finds out what comes before the start of a loop that is begun in the
    /// middle, from its last and first [`context`] frames.
    pub fn join(&mut self, tail: &[f32], head: &[f32]) -> Result<()> {
        let mut start = Self::new(&self.plan, 0, self.rate, self.channels)?;
        let mut unused = Vec::new();
        start.feed(tail, &mut unused)?;
        start.feed(head, &mut unused)?;
        while start.skip > 0 {
            start.feed(&vec![0.0; CHUNK * self.channels], &mut unused)?;
        }
        self.before = start.before;
        Ok(())
    }

    /// Takes interleaved frames and appends what they result in to `out`.
    pub fn feed(&mut self, samples: &[f32], out: &mut Vec<f32>) -> Result<()> {
        let full = CHUNK * self.channels;
        let mut rest = samples;
        while !rest.is_empty() && !self.is_done() {
            let (now, later) = rest.split_at(rest.len().min(full - self.input.len()));
            self.input
                .extend(now.iter().map(|s| s.clamp(-LOUDEST, LOUDEST)));
            rest = later;
            if self.input.len() == full {
                self.process(out)?;
            }
        }
        Ok(())
    }

    /// Fills up with silence.
    pub fn finish(&mut self, out: &mut Vec<f32>) -> Result<()> {
        let silence = vec![0.0; CHUNK * self.channels];
        while !self.is_done() {
            self.feed(&silence, out)?;
        }
        Ok(())
    }

    fn process(&mut self, out: &mut Vec<f32>) -> Result<()> {
        if self.input.iter().map(|s| s * s).sum::<f32>() < 1e-14 {
            self.input[..self.channels].fill(FAINT);
        }
        self.fed += CHUNK as u64;
        // From the sum, so that rounding does not add up.
        let made = (self.fed as f64 * self.plan.ratio).round() as u64;
        let count = (made - self.made) as usize;
        self.made = made;
        let mut output = std::mem::take(&mut self.output);
        output.resize(count * self.channels, 0.0);
        if !self.inner.process(&self.input, &mut output) {
            return Err(CANNOT);
        }
        self.input.clear();
        for frame in output.chunks_exact(self.channels) {
            self.put(frame, out);
        }
        self.output = output;
        Ok(())
    }

    /// Adds the next frame of the result.
    fn put(&mut self, frame: &[f32], out: &mut Vec<f32>) {
        let join = (f64::from(self.rate) * JOIN_SECS) as u64;
        if self.skip > 0 {
            if self.plan.joined && self.at == 0 && self.skip <= join {
                self.before.extend_from_slice(frame);
            }
            self.skip -= 1;
            return;
        }
        if self.is_done() {
            return;
        }
        let (end, length) = self.fade;
        let left = end.saturating_sub(self.at);
        let to_go = (self.plan.frames - self.at) as usize;
        let known = self.before.len() / self.channels;
        if length > 0 && left < length {
            let gain = left as f32 / length as f32;
            out.extend(frame.iter().map(|s| s * gain));
        } else if to_go <= known {
            let before = &self.before[(known - to_go) * self.channels..];
            let gain = to_go as f32 / (known + 1) as f32;
            let mixed = frame.iter().zip(before);
            out.extend(mixed.map(|(s, b)| s * gain + b * (1.0 - gain)));
        } else {
            out.extend_from_slice(frame);
        }
        self.at += 1;
    }
}
