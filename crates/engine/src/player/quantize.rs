//! Moves the hits of a loop onto a grid.
//!
//! The sound around a hit is copied as it is. What is too long or too short
//! between two hits is made up by leaving out or repeating short pieces, with
//! crossfades where the sound is most like itself.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;

use rustfft::{num_complex::Complex, FftPlanner};

use super::render::{self, Cancel};
use super::{PlayerError, Result, STREAM_THRESHOLD_SECS};

/// Seconds in a bar at 1 BPM.
const BAR: f64 = 4.0 * 60.0;

/// Seconds between two looks at the spectrum, and what each one covers.
const HOP_SECS: f64 = 0.0029;
const WINDOW_SECS: f64 = 0.0232;
/// Looks from one to the one it is compared with.
const BACK: usize = 3;
/// Looks to each side among which a hit is the loudest change.
const NEAR: usize = 5;
/// Looks to each side that tell what is usual there.
const AROUND: usize = 60;
/// Two hits are at least this far apart; 1/32 at 250 BPM are 30 ms.
const MIN_GAP_SECS: f64 = 0.028;
/// No hit starts this close to the end.
const EDGE_SECS: f64 = 0.01;
/// The exact start of a hit is this close to where it was seen.
const SEEN_SECS: f64 = 0.015;
/// What a hit has to be louder than: the time just before it. Half a turn of
/// the lowest bass, so that a loud part of its wave is always in there.
const PAST_SECS: f64 = 0.015;
/// A soft hit takes about this long until it is well above that.
const RISE_SECS: f64 = 0.005;
/// How soon after its start a hit is loud.
const SOON_SECS: f64 = 0.007;
/// Where the sound is split to look for the start, in hertz.
const SPLITS: [f64; 3] = [250.0, 1_500.0, 6_000.0];
/// The steps in which places between hits are compared.
const FINE_SECS: f64 = 0.0005;

/// A hit this close to its line stays where it is: it cannot be found more
/// exactly.
const CLOSE_SECS: f64 = 0.003;
/// A hit further from its line than this part of the way to the next one is
/// taken for one of a finer pattern, and keeps its place between the others.
const REACH: f64 = 0.4;
/// How much before a hit moves along with it.
const BEFORE_SECS: f64 = 0.002;
/// How much of a hit is copied as it is, unless the next one comes too soon.
const ATTACK_SECS: f64 = 0.03;
/// Most that the length between two hits changes.
const MOST_CHANGE: f64 = 2.0;
/// A first hit this late can be moved to the start.
const LATE_START_SECS: f64 = 0.05;

/// The longest crossfade, and the longest piece left out or repeated.
const FADE_SECS: f64 = 0.01;
const PIECE_SECS: f64 = 0.025;
/// How much a piece can differ from that for a better match.
const PIECE_CHOICE_SECS: f64 = 0.006;

/// Lines that hits are moved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    Quarter,
    Eighth,
    Sixteenth,
    ThirtySecond,
    EighthTriplet,
    SixteenthTriplet,
}

impl Line {
    fn per_bar(self) -> f64 {
        match self {
            Self::Quarter => 4.0,
            Self::Eighth => 8.0,
            Self::Sixteenth => 16.0,
            Self::ThirtySecond => 32.0,
            Self::EighthTriplet => 12.0,
            Self::SixteenthTriplet => 24.0,
        }
    }

    /// As in a file name.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Quarter => "1-4",
            Self::Eighth => "1-8",
            Self::Sixteenth => "1-16",
            Self::ThirtySecond => "1-32",
            Self::EighthTriplet => "1-8T",
            Self::SixteenthTriplet => "1-16T",
        }
    }
}

/// How hits are moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quantize {
    line: Line,
    percent: u8,
}

impl Quantize {
    /// `percent` is how much of the way to its line a hit goes, 1 to 100.
    pub fn new(line: Line, percent: u8) -> Result<Self> {
        if !(1..=100).contains(&percent) {
            return Err(PlayerError::Tempo("the strength must be 1 to 100%"));
        }
        Ok(Self { line, percent })
    }

    /// Whether a sample of this length can be quantized; longer ones are not
    /// held in memory.
    pub fn fits(seconds: Option<f64>) -> bool {
        seconds.is_some_and(|s| s > 0.0 && s < STREAM_THRESHOLD_SECS)
    }

    pub(super) fn line(&self) -> Line {
        self.line
    }

    pub(super) fn percent(&self) -> u8 {
        self.percent
    }
}

/// Where the hits of a file start, as fractions of its length, for showing
/// them. None for one that is too long to be quantized.
pub fn hits_of(path: &Path) -> Result<Vec<f64>> {
    let never = &|| false;
    let Some((samples, channels, rate)) = render::read_short(path, never)? else {
        return Ok(Vec::new());
    };
    let width = usize::from(channels);
    let frames = (samples.len() / width) as f64;
    let hits = hits(&samples, width, rate, never)?;
    Ok(hits.iter().map(|h| h.frame as f64 / frames).collect())
}

/// The start of a sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Hit {
    pub frame: usize,
    /// Where it is nearly as loud as it gets. A soft one takes some
    /// milliseconds until then, and is on time with either end.
    full: usize,
    /// Compared with the strongest one, 0..=1.
    pub strength: f32,
}

/// Finds the hits in interleaved samples, in their order.
pub(super) fn hits(
    samples: &[f32],
    width: usize,
    rate: u32,
    is_cancelled: Cancel<'_>,
) -> Result<Vec<Hit>> {
    let frames = samples.len() / width;
    // Damaged files can hold anything.
    let sound = |i: usize| Some(samples[i]).filter(|s| s.is_finite()).unwrap_or(0.0);
    let peak = (0..frames * width).fold(0f32, |most, i| most.max(sound(i).abs()));
    if peak <= 1e-6 || !peak.is_normal() {
        return Ok(Vec::new());
    }
    let rate = f64::from(rate);
    let hop = ((rate * HOP_SECS) as usize).max(1);
    let size = ((rate * WINDOW_SECS) as usize).max(16).next_power_of_two();
    let flux = flux(&|i| sound(i) / peak, frames, width, hop, size, is_cancelled)?;
    // Not at the start: where a file begins loud, everything is new there, and
    // no other hit would count for much.
    let later = flux.iter().skip(BACK).copied().fold(0f32, f32::max);
    let most = if later > 0.0 { later } else { flux[0] };
    let gap = (rate * MIN_GAP_SECS) as usize;
    let edge = (rate * EDGE_SECS) as usize;
    let mut hits: Vec<Hit> = Vec::new();
    for (at, &change) in flux.iter().enumerate() {
        let near = &flux[at.saturating_sub(NEAR)..(at + NEAR + 1).min(flux.len())];
        if near.iter().any(|c| *c > change) {
            continue;
        }
        let around = &flux[at.saturating_sub(AROUND)..(at + AROUND + 1).min(flux.len())];
        let mut around = around.to_vec();
        around.sort_by(f32::total_cmp);
        let usual = around[around.len() / 2];
        if change < 0.04 || change < usual * 2.0 + 0.13 * most {
            continue;
        }
        let (frame, full) = start_of(&|i| sound(i) / peak, frames, width, at * hop, rate);
        let hit = Hit {
            frame,
            full,
            strength: (change / most).min(1.0),
        };
        // The end of the file, where the sound breaks off, is no hit.
        if frames > 2 * edge && hit.frame + edge > frames {
            continue;
        }
        match hits.last_mut() {
            Some(last) if hit.frame < last.frame + gap => {
                if hit.strength > last.strength {
                    *last = hit;
                }
            }
            _ => hits.push(hit),
        }
    }
    Ok(hits)
}

/// How much louder the bands of the spectrum get at each look.
fn flux(
    sound: &dyn Fn(usize) -> f32,
    frames: usize,
    width: usize,
    hop: usize,
    size: usize,
    is_cancelled: Cancel<'_>,
) -> Result<Vec<f32>> {
    let fft = FftPlanner::new().plan_fft_forward(size);
    let window: Vec<f32> = (0..size)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos())
        .collect();
    // A third of an octave each, or one line of the spectrum.
    let mut edges = vec![1];
    while let Some(last) = edges.last().copied().filter(|last| *last < size / 2) {
        let next = (last as f32 * 1.26) as usize;
        edges.push(next.max(last + 1).min(size / 2));
    }
    let bands = edges.len() - 1;
    let mut looks: Vec<Vec<f32>> = Vec::new();
    let mut flux = Vec::new();
    let mut buffer = vec![Complex::default(); size];
    for look in 0..=frames / hop {
        if look % 256 == 0 && is_cancelled() {
            return Err(PlayerError::Cancelled);
        }
        let mut power = vec![0f32; size / 2];
        for channel in 0..width {
            for (i, value) in buffer.iter_mut().enumerate() {
                let at = (look * hop + i).checked_sub(size / 2);
                let at = at.filter(|at| *at < frames);
                let s = at.map_or(0.0, |at| sound(at * width + channel));
                *value = Complex::new(s * window[i], 0.0);
            }
            fft.process(&mut buffer);
            for (sum, value) in power.iter_mut().zip(&buffer) {
                *sum += value.norm_sqr() / width as f32;
            }
        }
        let levels: Vec<f32> = edges
            .windows(2)
            .map(|edge| {
                let sum: f32 = power[edge[0]..edge[1]].iter().sum();
                (1.0 + 50.0 * sum.sqrt() / (size as f32 / 4.0)).ln()
            })
            .collect();
        let louder: f32 = match look.checked_sub(BACK) {
            Some(before) => levels
                .iter()
                .zip(&looks[before])
                .map(|(now, before)| (now - before).max(0.0))
                .sum(),
            // Everything is new at the start.
            None if look == 0 => levels.iter().sum(),
            None => 0.0,
        };
        flux.push(louder / bands as f32);
        looks.push(levels);
    }
    Ok(flux)
}

/// The exact start of the hit that was seen around `seen`, where it gets
/// louder than everything just before it, and where it has built up. In the part of the spectrum with the
/// greatest change, because an older sound may still be louder in another.
fn start_of(
    sound: &dyn Fn(usize) -> f32,
    frames: usize,
    width: usize,
    seen: usize,
    rate: f64,
) -> (usize, usize) {
    let near = (rate * SEEN_SECS) as usize;
    let past = ((rate * PAST_SECS) as usize).max(1);
    let rise = (rate * RISE_SECS) as usize;
    let soon = ((rate * SOON_SECS) as usize).max(1);
    let first = seen.saturating_sub(near + 2 * past);
    let last = (seen + near + past / 2).min(frames);
    let search = seen.saturating_sub(near) - first..(seen + near).min(frames).max(first) - first;
    let mut best = (0.0, seen.min(frames), seen.min(frames));
    for band in 0..=SPLITS.len() {
        let mut levels = vec![0f32; last.saturating_sub(first)];
        for channel in 0..width {
            let mut low = [0f32; SPLITS.len()];
            for (i, level) in levels.iter_mut().enumerate() {
                let mut rest = sound((first + i) * width + channel);
                let mut part = rest;
                // Each filter takes the lows out of what the next one gets.
                for (k, split) in SPLITS.iter().enumerate() {
                    let speed = 1.0 - (-std::f64::consts::TAU * split / rate).exp();
                    low[k] += speed as f32 * (rest - low[k]);
                    part = if k == band { low[k] } else { part };
                    rest -= low[k];
                }
                let part = if band == SPLITS.len() { rest } else { part };
                *level = level.max(part.abs());
            }
        }
        let before = loudest_before(&levels, past);
        // Only shortly after it, or a swell of an older sound before the hit
        // would look like its start.
        let mut after: Vec<f32> = levels.iter().rev().copied().collect();
        after = loudest_before(&after, soon);
        after.reverse();
        for (after, level) in after.iter_mut().zip(&levels) {
            *after = after.max(*level);
        }
        // What is very quiet counts for less, and so does what is quiet beside
        // the hit, such as a faint swell before it.
        let floor = 0.003 + 0.15 * levels.iter().copied().fold(0.0, f32::max);
        // How much louder it will be from each place where it gets louder.
        let starts: Vec<(f32, usize)> = search
            .clone()
            .take_while(|i| *i < levels.len())
            .filter_map(|i| {
                let quiet = i.checked_sub(rise).map_or(0.0, |i| before[i]);
                let enough = (quiet + 0.1 * (after[i] - quiet)).max(1.05 * quiet);
                let change = ((after[i] + floor) / (quiet + floor)).ln();
                (levels[i] > enough).then_some((change, i))
            })
            .collect();
        let most = starts.iter().map(|s| s.0).fold(0.0, f32::max);
        // An older sound that fades makes later places look a little better.
        let start = starts.iter().find(|s| s.0 >= 0.7 * most);
        if let Some((_, i)) = start.filter(|_| most > best.0) {
            let attack = &levels[*i..(i + soon + soon / 4 + 1).min(levels.len())];
            let peak = attack.iter().copied().fold(0.0, f32::max);
            let full = attack.iter().position(|level| *level >= 0.7 * peak);
            best = (most, first + i, first + i + full.unwrap_or(0));
        }
    }
    (best.1, best.2)
}

/// The loudest of the `past` levels before each one.
fn loudest_before(levels: &[f32], past: usize) -> Vec<f32> {
    let mut falling: VecDeque<usize> = VecDeque::new();
    let mut loudest = Vec::with_capacity(levels.len());
    for (i, level) in levels.iter().enumerate() {
        if falling.front().is_some_and(|at| at + past < i) {
            falling.pop_front();
        }
        loudest.push(falling.front().map_or(0.0, |at| levels[*at]));
        while falling.back().is_some_and(|at| levels[*at] <= *level) {
            falling.pop_back();
        }
        falling.push_back(i);
    }
    loudest
}

/// Where a place in the sound goes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Move {
    from: usize,
    to: usize,
}

/// Decides where each hit goes. The first place is the start of the result,
/// the last one its end; both rise from place to place.
fn moves(hits: &[Hit], frames: usize, rate: u32, bpm: f64, quantize: &Quantize) -> Vec<Move> {
    let rate = f64::from(rate);
    let line = BAR / bpm * rate / quantize.line.per_bar();
    let before = rate * BEFORE_SECS;
    // By where they come from.
    let mut placed = BTreeMap::from([(0, 0), (frames, frames)]);
    let mut left = Vec::new();
    let wanted = |hit: &Hit| (hit.frame as f64 / line).round() * line;
    // 0 on the line, 0.5 in the middle between two.
    let away = |hit: &Hit| (wanted(hit) - hit.frame as f64).abs() / line;
    let claim = |index: &usize| {
        let hit = &hits[*index];
        f64::from(hit.strength) * (1.0 - 2.0 * away(hit))
    };
    let mut order: Vec<usize> = (0..hits.len()).collect();
    // The strongest choose first, and of the same strength the closest.
    order.sort_by(|a, b| claim(b).total_cmp(&claim(a)));
    for index in order {
        let at = hits[index].frame as f64;
        let wanted = wanted(&hits[index]);
        let from = (at - before).max(0.0);
        // Only as far as it takes until some of its attack is on the line.
        let off = wanted - wanted.clamp(at, hits[index].full.max(hits[index].frame) as f64);
        let shift = if off.abs() <= rate * CLOSE_SECS {
            0.0
        } else {
            off * f64::from(quantize.percent) / 100.0
        };
        if from < 1.0 {
            continue;
        }
        let fits = |a: (usize, usize), b: (usize, usize)| {
            let long = b.0.saturating_sub(a.0) as f64;
            let new = b.1.saturating_sub(a.1) as f64;
            long > 0.0 && new >= long / MOST_CHANGE && new <= long * MOST_CHANGE
        };
        let pair = |place: (&usize, &usize)| (*place.0, *place.1);
        let next = placed.range(from as usize..).next().map(pair);
        if index == 0 && wanted == 0.0 && shift < 0.0 && at < rate * LATE_START_SECS {
            // What comes before the first line is left out.
            let start = (-shift as usize, 0);
            let hit = (from as usize).max(start.0);
            let hit = (hit, hit - start.0);
            if next.is_some_and(|next| fits(start, next) && fits(hit, next)) {
                placed.remove(&0);
                placed.extend([start, hit]);
            }
            continue;
        }
        let (from, to) = (from as usize, (from + shift).max(0.0) as usize);
        let previous = placed.range(..from).next_back().map(pair);
        // That of the end is the start of the next round.
        let fine = away(&hits[index]) > REACH;
        let past = wanted > frames as f64 - line / 2.0 && shift > 0.0;
        match (previous, next) {
            (Some(a), Some(b)) if !past && !fine && fits(a, (from, to)) && fits((from, to), b) => {
                placed.insert(from, to);
            }
            _ => left.push(from),
        }
    }
    // The others keep their place between those.
    let others: Vec<_> = left
        .iter()
        .filter_map(|from| {
            let a = placed.range(..from).next_back()?;
            let b = placed.range(from..).next().filter(|b| b.0 != from)?;
            let part = (from - a.0) as f64 / (b.0 - a.0) as f64;
            Some((*from, a.1 + (part * (b.1 - a.1) as f64).round() as usize))
        })
        .collect();
    placed.extend(others);
    placed
        .into_iter()
        .map(|(from, to)| Move { from, to })
        .collect()
}

/// Moves the hits in interleaved samples; the length stays the same.
pub(super) fn apply(
    samples: Vec<f32>,
    width: usize,
    rate: u32,
    bpm: f64,
    quantize: &Quantize,
    is_cancelled: Cancel<'_>,
) -> Result<Vec<f32>> {
    let frames = samples.len() / width;
    let hits = hits(&samples, width, rate, is_cancelled)?;
    let moves = moves(&hits, frames, rate, bpm, quantize);
    if moves.iter().all(|m| m.from == m.to) {
        return Ok(samples);
    }
    let sound = Sound::new(&samples, width, rate);
    let mut out = Vec::with_capacity(samples.len());
    for pair in moves.windows(2) {
        if is_cancelled() {
            return Err(PlayerError::Cancelled);
        }
        sound.fit(
            pair[0].from,
            pair[1].from,
            pair[1].to - pair[0].to,
            &mut out,
        );
    }
    // Where the start was left out, the end now leads into what was before the
    // new one, so that nothing is heard when it repeats.
    let cut = moves[0].from;
    let fade = cut.min((f64::from(rate) * FADE_SECS) as usize).min(frames);
    let before = &samples[(cut - fade) * width..cut * width];
    let end = out.len() - before.len();
    let mixed = out[end..].chunks_exact_mut(width);
    for (i, (frame, before)) in mixed.zip(before.chunks_exact(width)).enumerate() {
        let gain = (i + 1) as f32 / (fade + 1) as f32;
        for (s, b) in frame.iter_mut().zip(before) {
            *s = *s * (1.0 - gain) + b * gain;
        }
    }
    Ok(out)
}

struct Sound<'a> {
    samples: &'a [f32],
    width: usize,
    /// All channels together, for comparing.
    mono: Vec<f32>,
    rate: f64,
}

impl<'a> Sound<'a> {
    fn new(samples: &'a [f32], width: usize, rate: u32) -> Self {
        let mono = samples.chunks_exact(width);
        Self {
            samples,
            width,
            mono: mono.map(|frame| frame.iter().sum()).collect(),
            rate: f64::from(rate),
        }
    }

    fn copy(&self, from: usize, to: usize, out: &mut Vec<f32>) {
        out.extend_from_slice(&self.samples[from * self.width..to * self.width]);
    }

    /// Appends the frames from `start` to `end`, made `length` frames long.
    /// They begin and end as they are, so that they go on from what was before
    /// them and into what comes next.
    fn fit(&self, start: usize, end: usize, length: usize, out: &mut Vec<f32>) {
        let frames = end - start;
        let attack = ((self.rate * ATTACK_SECS) as usize).min(frames / 4);
        let free = start + attack;
        let room = end - free;
        // Frames to leave out, or to repeat when it is negative.
        let mut rest = frames as isize - length as isize;
        let piece = ((self.rate * PIECE_SECS) as usize).min(room / 2).max(1);
        let mut pieces = rest.unsigned_abs().div_ceil(piece);
        let fade = ((self.rate * FADE_SECS) as usize).min(frames / 5 / pieces.max(1));
        let mut at = start;
        // The earliest place to leave from.
        let mut next = free;
        while rest != 0 {
            let (leave, jump) = self.find(next, free, end, rest, pieces, fade);
            self.copy(at, leave, out);
            let arrive = leave.saturating_add_signed(jump);
            for i in 0..fade {
                let gain = (i + 1) as f32 / (fade + 1) as f32;
                for channel in 0..self.width {
                    let old = self.samples[(leave + i) * self.width + channel];
                    let new = self.samples[(arrive + i) * self.width + channel];
                    out.push(old * (1.0 - gain) + new * gain);
                }
            }
            at = arrive + fade;
            next = at;
            rest -= jump;
            pieces = pieces.saturating_sub(1).max(1);
        }
        self.copy(at, end, out);
    }

    /// Where to leave the sound, and how far to go from there: where both
    /// places are most alike.
    fn find(
        &self,
        next: usize,
        free: usize,
        end: usize,
        rest: isize,
        pieces: usize,
        fade: usize,
    ) -> (usize, isize) {
        let usual = rest / pieces as isize;
        // The first and last place for a jump.
        let places = |jump: isize| {
            if jump > 0 {
                // The others must still fit after it.
                let needed = rest.unsigned_abs() + pieces * fade;
                (next, end.saturating_sub(needed).max(next))
            } else {
                let first = next.max(free + jump.unsigned_abs());
                let last = end.saturating_sub(fade).max(first);
                (first, first + (last - first) / pieces)
            }
        };
        let unlike = |leave: usize, jump: isize| -> f32 {
            let arrive = leave.saturating_add_signed(jump);
            let parts = (0..fade).step_by(4);
            parts
                .map(|i| (self.mono[leave + i] - self.mono[arrive + i]).powi(2))
                .sum()
        };
        let mut best = (f32::INFINITY, places(usual).0, usual);
        let mut found = best;
        let mut consider = |leave: usize, jump: isize| {
            let score = unlike(leave, jump);
            if score < best.0 {
                best = (score, leave, jump);
            }
            best
        };
        let choice = if pieces > 1 {
            let most = (self.rate * PIECE_CHOICE_SECS) as isize;
            most.min(usual.abs() * 2 / 5)
        } else {
            0
        };
        let coarse = ((self.rate * FINE_SECS) as usize).max(1);
        for jump in (usual - choice..=usual + choice).step_by(coarse) {
            let (first, last) = places(jump);
            // Spread over what there is.
            let last = if jump > 0 {
                first + (last - first) / pieces
            } else {
                last
            };
            let step = ((last - first) / 40).max(2 * coarse);
            for leave in (first..=last).step_by(step) {
                found = consider(leave, jump);
            }
        }
        if choice > 0 {
            let (_, leave, jump) = found;
            let near = coarse as isize;
            for jump in jump - near..=jump + near {
                let (first, last) = places(jump);
                if (usual - choice..=usual + choice).contains(&jump)
                    && (first..=last).contains(&leave)
                {
                    found = consider(leave, jump);
                }
            }
        }
        (found.1, found.2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;
    const NEVER: Cancel<'static> = &|| false;

    /// The same numbers every time, -1..1.
    struct Noise(u32);

    impl Noise {
        fn next(&mut self) -> f32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
        }
    }

    /// Kicks and noisy hits that start at these seconds, over a quiet tone.
    fn beat(seconds: f64, at: &[f64]) -> Vec<f32> {
        let mut noise = Noise(1);
        let frames = (seconds * f64::from(RATE)).round() as usize;
        let mut sound: Vec<f32> = (0..frames)
            .map(|i| 0.02 * (i as f32 * 0.02).sin())
            .collect();
        for (k, at) in at.iter().enumerate() {
            let start = (at * f64::from(RATE)).round() as usize;
            for (i, s) in sound.iter_mut().skip(start).take(5000).enumerate() {
                let fading = (-(i as f32) / 900.0).exp();
                *s += fading
                    * match k % 4 {
                        0 => 0.9 * (i as f32 * 0.012).sin(),
                        n => noise.next() * [0.0, 0.5, 0.2, 0.35][n],
                    };
            }
        }
        sound
    }

    fn found(sound: &[f32]) -> Vec<f64> {
        let hits = hits(sound, 1, RATE, NEVER).unwrap();
        hits.iter()
            .map(|h| h.frame as f64 / f64::from(RATE))
            .collect()
    }

    fn quantized(sound: &[f32], line: Line, percent: u8) -> Vec<f32> {
        let quantize = Quantize::new(line, percent).unwrap();
        let out = apply(sound.to_vec(), 1, RATE, 120.0, &quantize, NEVER).unwrap();
        assert_eq!(out.len(), sound.len());
        out
    }

    /// Sixteenths at 120 BPM, each off by some milliseconds.
    fn loose(off: impl Fn(usize) -> f64) -> Vec<f64> {
        (0..32)
            .map(|i| i as f64 * 0.125 + off(i) / 1000.0)
            .collect()
    }

    fn assert_near(found: &[f64], wanted: &[f64], ms: f64) {
        assert_eq!(found.len(), wanted.len(), "{found:?}");
        for (f, w) in found.iter().zip(wanted) {
            assert!((f - w).abs() * 1000.0 < ms, "{f} instead of {w}");
        }
    }

    #[test]
    fn hits_are_found_where_they_start() {
        let at = loose(|i| ((i * 7) % 5) as f64 * 8.0);
        assert_near(&found(&beat(4.0, &at)), &at, 3.0);
        assert_eq!(found(&[]), []);
        assert_eq!(found(&[0.0; 5000]), []);
    }

    #[test]
    fn a_loud_start_does_not_hide_the_other_hits() {
        let at = loose(|_| 0.0);
        let mut sound = beat(4.0, &at);
        let mut noise = Noise(9);
        let loud = |i: usize| (-(i as f32) / 900.0).exp();
        for (i, s) in sound.iter_mut().enumerate() {
            *s = *s * 0.1
                + if i < 5000 {
                    noise.next() * loud(i)
                } else {
                    0.0
                };
        }
        let found = found(&sound);
        assert!(found.len() >= 24, "{found:?}");
    }

    /// Adds a sound that starts at each of these seconds.
    fn add(sound: &mut [f32], rate: u32, at: &[f64], mut wave: impl FnMut(f64) -> f64) {
        for at in at {
            let start = (at * f64::from(rate)).round() as usize;
            for (i, s) in sound.iter_mut().skip(start).enumerate() {
                *s += wave(i as f64 / f64::from(rate)) as f32;
            }
        }
    }

    /// A kick that falls to 50 Hz and rings into the next one.
    fn kick(t: f64) -> f64 {
        let turns = 50.0 * t + 150.0 * 0.03 * (1.0 - (-t / 0.03).exp());
        0.8 * (-t / 0.3).exp() * (std::f64::consts::TAU * turns).sin()
    }

    #[test]
    fn a_tight_beat_with_long_tails_stays_the_same() {
        for rate in [44_100, 48_000, 96_000] {
            for loud in [0.3, 0.1] {
                let mut sound = vec![0.0; rate as usize * 4];
                let beats: Vec<f64> = (0..8).map(|i| f64::from(i) * 0.5).collect();
                let eighths: Vec<f64> = (0..16).map(|i| f64::from(i) * 0.25).collect();
                add(&mut sound, rate, &beats, kick);
                let mut noise = Noise(5);
                add(&mut sound, rate, &eighths, |t| {
                    loud * (-t / 0.011).exp() * f64::from(noise.next())
                });
                let hits = hits(&sound, 1, rate, NEVER).unwrap();
                assert_eq!(hits.len(), 16, "{rate}, {loud}: {hits:?}");
                let quantize = Quantize::new(Line::Sixteenth, 100).unwrap();
                let out = apply(sound.clone(), 1, rate, 120.0, &quantize, NEVER).unwrap();
                assert!(out == sound, "{rate}, {loud}: {hits:?}");
            }
        }
    }

    #[test]
    fn kicks_with_a_soft_attack_are_found_where_they_start() {
        for (hertz, attack) in [(80.0, 0.005), (45.0, 0.01), (60.0, 0.003)] {
            let mut sound = vec![0.0; RATE as usize * 4];
            let beats: Vec<f64> = (0..8).map(|i| f64::from(i) * 0.5).collect();
            add(&mut sound, RATE, &beats, |t| {
                let wave = (std::f64::consts::TAU * hertz * t).sin();
                0.8 * (t / attack).min(1.0) * (-t / 0.15).exp() * wave
            });
            assert_near(&found(&sound), &beats, 4.0);
        }
    }

    #[test]
    fn a_hit_with_a_faint_swell_before_it_is_on_time() {
        let at: Vec<f64> = (0..16).map(|i| f64::from(i) * 0.25).collect();
        let mut sound = vec![0.0; RATE as usize * 4];
        let mut noise = Noise(5);
        add(&mut sound, RATE, &at, |t| {
            0.6 * (-t / 0.02).exp() * f64::from(noise.next())
        });
        let before: Vec<f64> = at[1..].iter().map(|at| at - 0.01).collect();
        add(&mut sound, RATE, &before, |t| {
            if t < 0.01 {
                0.1 * f64::from(noise.next())
            } else {
                0.0
            }
        });
        let out = quantized(&sound, Line::Sixteenth, 100);
        for at in &at[1..] {
            let around = ((at - 0.03) * f64::from(RATE)) as usize;
            let loud = out[around..].iter().position(|s| s.abs() > 0.2).unwrap();
            let start = (around + loud) as f64 / f64::from(RATE);
            assert!((start - at).abs() < 0.003, "{start} instead of {at}");
        }
    }

    #[test]
    fn a_tight_kick_over_a_chord_stays_in_place() {
        for (rate, loud) in [(48_000, 0.2), (44_100, 0.2), (44_100, 0.3), (96_000, 0.2)] {
            let tau = std::f64::consts::TAU;
            let mut sound = vec![0.0; rate as usize * 4];
            add(&mut sound, rate, &[0.0], |t| {
                let part = |hertz: f64, phase: f64| (tau * hertz * t + phase).sin();
                loud / 3.0 * (part(110.0, 1.0) + part(138.6, 0.0) + part(164.8, 2.0))
            });
            let beats: Vec<f64> = (0..8).map(|i| f64::from(i) * 0.5).collect();
            add(&mut sound, rate, &beats, |t| {
                let turns = 65.0 * t + 4.0 * (1.0 - (-t / 0.025).exp());
                0.8 * (-t / 0.2).exp() * (tau * turns).sin()
            });
            let off: Vec<f64> = beats.iter().map(|at| at + 0.25).collect();
            let mut noise = Noise(5);
            add(&mut sound, rate, &off, |t| {
                0.2 * (-t / 0.02).exp() * f64::from(noise.next())
            });
            let hits = hits(&sound, 1, rate, NEVER).unwrap();
            for beat in &beats {
                let near = hits
                    .iter()
                    .map(|hit| hit.frame as f64 / f64::from(rate) - beat);
                let off = near.fold(1.0, |a: f64, b| if b.abs() < a.abs() { b } else { a });
                assert!(off.abs() < 0.004, "{rate}, {loud}: {beat} is off by {off}");
            }
        }
    }

    #[test]
    fn a_sustained_loop_with_a_late_start_repeats_without_a_click() {
        for (hertz, phase) in [(55.0, 1.57), (110.0, 1.57), (220.0, 1.0)] {
            let turn = std::f64::consts::TAU * hertz / f64::from(RATE);
            let mut sound: Vec<f32> = (0..RATE as usize * 4)
                .map(|i| 0.4 * (i as f64 * turn + phase).sin() as f32)
                .collect();
            let late: Vec<f64> = (0..16).map(|i| f64::from(i) * 0.25 + 0.02).collect();
            let mut noise = Noise(5);
            add(&mut sound, RATE, &late, |t| {
                0.3 * (-t / 0.011).exp() * f64::from(noise.next())
            });
            let out = quantized(&sound, Line::Sixteenth, 100);
            assert!(out != sound);
            let step = (out[0] - out[out.len() - 1]).abs();
            assert!(step < 0.4 * turn as f32 + 0.01, "{hertz}: {step}");
        }
    }

    #[test]
    fn fast_rolls_are_quantized() {
        let line = 240.0 / 174.0 / 32.0;
        let place = |late: f64| -> Vec<f64> {
            let off = |i: usize| if i % 4 < 2 { late } else { 0.0 };
            (0..64).map(|i| i as f64 * line + off(i)).collect()
        };
        let mut sound = vec![0.0; (64.0 * line * f64::from(RATE)).round() as usize];
        let mut noise = Noise(5);
        add(&mut sound, RATE, &place(0.01), |t| {
            0.5 * (-t / 0.008).exp() * f64::from(noise.next())
        });
        assert_near(&found(&sound), &place(0.01), 3.0);
        let quantize = Quantize::new(Line::ThirtySecond, 100).unwrap();
        let out = apply(sound, 1, RATE, 174.0, &quantize, NEVER).unwrap();
        assert_near(&found(&out), &place(0.0), 4.0);
    }

    #[test]
    fn no_length_changes_more_than_to_half_or_double() {
        let mut noise = Noise(11);
        let mut pick = |most: f32| noise.next().abs() * most;
        for _ in 0..60_000 {
            let rate = [8_000, 44_100][pick(2.0) as usize % 2];
            let frames = 1 + pick(4.0 * rate as f32) as usize;
            let mut at = 0;
            let mut hits = Vec::new();
            loop {
                at += (rate as f32 * (0.028 + pick(0.2))) as usize - hits.is_empty() as usize;
                at -= if hits.is_empty() { at / 2 } else { 0 };
                if at >= frames {
                    break;
                }
                let strength = pick(1.0);
                let full = at + pick(200.0) as usize;
                hits.push(Hit {
                    frame: at,
                    full,
                    strength,
                });
            }
            let line =
                [Line::Quarter, Line::Sixteenth, Line::EighthTriplet][pick(3.0) as usize % 3];
            let quantize = Quantize::new(line, 1 + pick(99.0) as u8).unwrap();
            let bpm = f64::from(20.0 + pick(480.0));
            let moves = moves(&hits, frames, rate, bpm, &quantize);
            assert_eq!(moves[0].to, 0);
            assert_eq!(moves.last().map(|m| (m.from, m.to)), Some((frames, frames)));
            for pair in moves.windows(2) {
                let long = (pair[1].from - pair[0].from) as f64;
                let new = (pair[1].to - pair[0].to) as f64;
                // Places are whole frames.
                let fits = new >= long / 2.0 - 2.0 && new <= long * 2.0 + 2.0;
                assert!(fits, "{long} to {new}: {hits:?}, {quantize:?}, {bpm}");
            }
        }
    }

    #[test]
    fn hits_move_onto_their_lines() {
        // Early and late, the first one late.
        let at = loose(|i| [14.0, -22.0, 9.0, 25.0, -11.0][i % 5]);
        let sound = beat(4.0, &at);
        let all = quantized(&sound, Line::Sixteenth, 100);
        assert_near(&found(&all), &loose(|_| 0.0), 4.0);
        let half = quantized(&sound, Line::Sixteenth, 50);
        let half_way = loose(|i| [7.0, -11.0, 4.5, 12.5, -5.5][i % 5]);
        assert_near(&found(&half), &half_way, 4.0);
        assert!(all == quantized(&sound, Line::Sixteenth, 100));
    }

    #[test]
    fn a_loop_on_the_grid_stays_the_same() {
        let sound = beat(4.0, &loose(|i| (i % 2) as f64));
        assert!(quantized(&sound, Line::Sixteenth, 100) == sound);
        assert!(quantized(&sound, Line::ThirtySecond, 100) == sound);
    }

    #[test]
    fn hits_that_share_a_line_keep_their_order() {
        // Sixteenths, of which only every fourth has a line.
        let at = loose(|i| if i % 4 == 0 { 20.0 } else { 0.0 });
        let sound = beat(4.0, &at);
        let after = found(&quantized(&sound, Line::Quarter, 100));
        assert_eq!(after.len(), at.len(), "{after:?}");
        for (i, at) in after.iter().enumerate().step_by(4) {
            assert!((at - i as f64 * 0.125).abs() < 0.004, "{i}: {at}");
        }
    }

    #[test]
    fn a_hit_just_before_the_end_stays() {
        let mut at = loose(|_| 0.0);
        at.push(3.98);
        let sound = beat(4.0, &at);
        assert!(quantized(&sound, Line::Eighth, 100) == sound);
    }

    #[test]
    fn a_steady_tone_between_hits_has_no_clicks() {
        for hertz in [55.0, 220.0, 1234.5] {
            let turn = std::f64::consts::TAU * hertz / f64::from(RATE);
            let tone: Vec<f32> = (0..RATE as usize)
                .map(|i| 0.5 * (i as f64 * turn).sin() as f32)
                .collect();
            let sound = Sound::new(&tone, 1, RATE);
            for (from, to, length) in [
                (100, 11_000, 9_000),
                (100, 11_000, 13_000),
                (500, 4_500, 2_100),
                (500, 4_500, 7_900),
            ] {
                let mut out = tone[..from].to_vec();
                sound.fit(from, to, length, &mut out);
                assert_eq!(out.len(), from + length);
                out.extend(&tone[to..]);
                let steps = out.windows(2).map(|w| (w[0] - w[1]).abs());
                let most = steps.fold(0.0, f32::max);
                // That of the tone, and what a crossfade can add to it.
                // With two splices each has a tenth of the 4000 frames.
                let usual = 0.5 * turn as f32 + 1.0 / 400.0;
                assert!(most < usual, "{hertz}: {most}, usually {usual}");
            }
        }
    }

    #[test]
    fn any_file_keeps_its_length() {
        let mut noise = Noise(7);
        let lines = [Line::Quarter, Line::ThirtySecond, Line::SixteenthTriplet];
        for frames in [0, 1, 2, 63, 500, 2_205, 44_100, 60_001] {
            for rate in [1_000, 44_100, 192_000] {
                for width in [1, 2] {
                    // Bursts, silence, and what a damaged file can hold.
                    let sound: Vec<f32> = (0..frames * width)
                        .map(|i| match (i / 1_700) % 4 {
                            0 => noise.next(),
                            1 => 0.0,
                            2 if i % 997 == 0 => f32::NAN,
                            2 if i % 991 == 0 => f32::INFINITY,
                            _ => 0.01 * noise.next(),
                        })
                        .collect();
                    for (line, bpm) in lines.into_iter().zip([20.0, 133.3, 500.0]) {
                        let quantize = Quantize::new(line, 100).unwrap();
                        let out = apply(sound.clone(), width, rate, bpm, &quantize, NEVER).unwrap();
                        assert_eq!(out.len(), sound.len(), "{frames} at {rate}, {line:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn any_change_of_length_fits() {
        let mut noise = Noise(3);
        let samples: Vec<f32> = (0..60_000).map(|_| noise.next()).collect();
        let sound = Sound::new(&samples, 2, RATE);
        let mut pick = |most: usize| (noise.next().abs() * most as f32) as usize;
        for _ in 0..1_500 {
            let frames = 1 + pick(6_000);
            let length = frames.div_ceil(2) + pick(frames * 2 - frames.div_ceil(2));
            // Up to the last frame there is.
            let start = 30_000 - frames;
            let mut out = Vec::new();
            sound.fit(start, 30_000, length, &mut out);
            assert_eq!(out.len(), length * 2, "{frames} to {length}");
            assert_eq!(out[..2], samples[start * 2..start * 2 + 2]);
        }
    }

    #[test]
    fn it_can_be_called_off_and_checks_its_strength() {
        let quantize = Quantize::new(Line::Eighth, 100).unwrap();
        let sound = beat(1.0, &[0.1]);
        let result = apply(sound, 1, RATE, 120.0, &quantize, &|| true);
        assert!(matches!(result, Err(PlayerError::Cancelled)));
        assert!(Quantize::new(Line::Eighth, 0).is_err());
        assert!(Quantize::new(Line::Eighth, 101).is_err());
        assert!(Quantize::fits(Some(4.0)) && !Quantize::fits(Some(30.0)));
        assert!(!Quantize::fits(None) && !Quantize::fits(Some(f64::NAN)));
    }
}
