//! Output backends behind the [`AudioOutput`] trait (KTD11).
//!
//! [`RodioOutput`] owns the one persistent `rodio` device sink; it is created
//! on the audio thread because the underlying `cpal` stream is not `Send` on
//! every platform. [`NullOutput`] consumes voices without a device so the
//! player can be tested on CI runners that have no audio hardware.

use std::num::NonZero;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{PlayerError, Result, SourceMode};

/// Interleaved `f32` samples pulled by the output; `None` ends the voice.
pub type SampleIter = Box<dyn Iterator<Item = f32> + Send>;

/// One decoded (or streaming) sound handed to the output.
pub struct Voice {
    /// Path the voice was decoded from.
    pub path: PathBuf,
    /// Whether the samples come from memory or a streaming decoder.
    pub mode: SourceMode,
    /// Native sample rate of `samples` in Hz.
    pub sample_rate: u32,
    /// Channels interleaved in `samples`: 1 or 2.
    pub channels: u16,
    /// Frame count when the container declared it.
    pub total_frames: Option<u64>,
    /// The samples, in whole frames.
    pub samples: SampleIter,
}

/// Minimal device abstraction: a single preview voice that can be replaced or stopped.
///
/// Implementations live on the audio thread, so they need not be `Send`; the
/// closure that constructs them is what crosses threads.
pub trait AudioOutput {
    /// Starts `voice`, replacing whatever was playing.
    fn play(&mut self, voice: Voice) -> Result<()>;
    /// Silences the current voice, if any.
    fn stop(&mut self);
    /// Whether a voice is still producing samples.
    fn is_playing(&self) -> bool;
}

// ---------------------------------------------------------------------------
// rodio
// ---------------------------------------------------------------------------

/// Real output: one `rodio` device sink opened at start, one `rodio::Player` per voice.
pub struct RodioOutput {
    sink: rodio::MixerDeviceSink,
    voice: Option<rodio::Player>,
}

impl RodioOutput {
    /// Opens the default output device (falling back through rodio's alternatives).
    pub fn open() -> Result<Self> {
        let mut sink = rodio::DeviceSinkBuilder::open_default_sink()
            .map_err(|e| PlayerError::Output(e.to_string()))?;
        sink.log_on_drop(false);
        Ok(Self { sink, voice: None })
    }
}

impl AudioOutput for RodioOutput {
    fn play(&mut self, voice: Voice) -> Result<()> {
        // Dropping the previous rodio::Player stops it; a fresh one per voice
        // avoids `append` blocking on a stopped-but-not-yet-drained queue.
        self.voice.take();
        let speakers = self.sink.config().channel_count();
        self.voice = Some(start_voice(self.sink.mixer(), speakers, voice)?);
        Ok(())
    }

    fn stop(&mut self) {
        self.voice.take();
    }

    fn is_playing(&self) -> bool {
        self.voice.as_ref().is_some_and(|p| !p.empty())
    }
}

/// Plays `voice` on a mixer with `speakers` channels.
fn start_voice(
    mixer: &rodio::mixer::Mixer,
    speakers: rodio::ChannelCount,
    voice: Voice,
) -> Result<rodio::Player> {
    let rate = NonZero::new(voice.sample_rate)
        .ok_or_else(|| PlayerError::Output("zero sample rate".into()))?;
    let channels = NonZero::new(voice.channels)
        .ok_or_else(|| PlayerError::Output("no audio channels".into()))?;
    let total = voice
        .total_frames
        .map(|frames| Duration::from_secs_f64(frames as f64 / voice.sample_rate as f64));
    let source = RodioVoice {
        samples: voice.samples,
        rate,
        channels,
        // rodio would play only the left channel on a single speaker. It
        // does copy a mono voice to both speakers.
        fold: speakers.get() == 1 && voice.channels == 2,
        total,
    };
    // The voice goes in before the mixer sees the player: the mixer settles
    // the format of the first 512 samples when a player is added, and an
    // empty one claims to be mono at 48 kHz.
    let (player, queue) = rodio::Player::new();
    player.append(source);
    mixer.add(queue);
    Ok(player)
}

/// An output that is opened when first needed and retried while it fails, so
/// a machine without a sound device can still browse, and starts playing
/// once a device appears.
pub struct RetryOutput<F> {
    open: F,
    output: Option<Box<dyn AudioOutput>>,
}

impl<F: FnMut() -> Result<Box<dyn AudioOutput>>> RetryOutput<F> {
    /// Tries to open the output right away so the first preview is instant.
    pub fn new(mut open: F) -> Self {
        let output = match open() {
            Ok(o) => Some(o),
            Err(e) => {
                eprintln!("[engine] no preview until a sound device is available: {e}");
                None
            }
        };
        Self { open, output }
    }
}

impl<F: FnMut() -> Result<Box<dyn AudioOutput>>> AudioOutput for RetryOutput<F> {
    fn play(&mut self, voice: Voice) -> Result<()> {
        let output = match self.output.take() {
            Some(o) => o,
            None => (self.open)()?,
        };
        self.output.insert(output).play(voice)
    }

    fn stop(&mut self) {
        if let Some(o) = &mut self.output {
            o.stop();
        }
    }

    fn is_playing(&self) -> bool {
        self.output.as_ref().is_some_and(|o| o.is_playing())
    }
}

/// Adapts a voice's samples to `rodio::Source`.
struct RodioVoice {
    samples: SampleIter,
    rate: NonZero<u32>,
    channels: rodio::ChannelCount,
    /// Average each stereo frame into one sample.
    fold: bool,
    total: Option<Duration>,
}

impl Iterator for RodioVoice {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let first = self.samples.next()?;
        if self.fold {
            return Some((first + self.samples.next()?) * 0.5);
        }
        Some(first)
    }
}

impl rodio::Source for RodioVoice {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        if self.fold {
            NonZero::<u16>::MIN
        } else {
            self.channels
        }
    }

    fn sample_rate(&self) -> rodio::SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total
    }
}

// ---------------------------------------------------------------------------
// null
// ---------------------------------------------------------------------------

/// What the null output was asked to play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayedVoice {
    pub path: PathBuf,
    pub mode: SourceMode,
    pub sample_rate: u32,
    pub channels: u16,
    pub total_frames: Option<u64>,
}

/// Snapshot of the null output's state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NullSnapshot {
    /// Every voice handed to `play`, in order.
    pub plays: Vec<PlayedVoice>,
    /// Voices currently held (0 or 1: the output is single-voice).
    pub active_voices: usize,
    /// Number of `stop` calls.
    pub stops: usize,
}

#[derive(Default)]
struct NullState {
    snapshot: NullSnapshot,
    current: Option<SampleIter>,
}

/// Shared probe handed to tests so they can inspect the [`NullOutput`].
#[derive(Clone, Default)]
pub struct NullProbe(Arc<Mutex<NullState>>);

impl NullProbe {
    /// Copies the current state.
    pub fn snapshot(&self) -> NullSnapshot {
        self.0
            .lock()
            .expect("null output poisoned")
            .snapshot
            .clone()
    }

    /// Pulls up to `n` samples from the active voice, as a device would.
    pub fn pull(&self, n: usize) -> Vec<f32> {
        let mut state = self.0.lock().expect("null output poisoned");
        match state.current.as_mut() {
            Some(src) => src.take(n).collect(),
            None => Vec::new(),
        }
    }
}

/// Device-less output that records requests; voices never end on their own.
#[derive(Default)]
pub struct NullOutput(Arc<Mutex<NullState>>);

impl NullOutput {
    /// Creates the output and the probe that observes it.
    pub fn new() -> (Self, NullProbe) {
        let shared = Arc::new(Mutex::new(NullState::default()));
        (Self(shared.clone()), NullProbe(shared))
    }
}

impl AudioOutput for NullOutput {
    fn play(&mut self, voice: Voice) -> Result<()> {
        let mut state = self.0.lock().expect("null output poisoned");
        state.snapshot.plays.push(PlayedVoice {
            path: voice.path,
            mode: voice.mode,
            sample_rate: voice.sample_rate,
            channels: voice.channels,
            total_frames: voice.total_frames,
        });
        state.current = Some(voice.samples);
        state.snapshot.active_voices = 1;
        Ok(())
    }

    fn stop(&mut self) {
        let mut state = self.0.lock().expect("null output poisoned");
        state.current = None;
        state.snapshot.active_voices = 0;
        state.snapshot.stops += 1;
    }

    fn is_playing(&self) -> bool {
        self.0
            .lock()
            .expect("null output poisoned")
            .current
            .is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `speakers` speakers at `rate` get from a 44.1 kHz voice.
    fn heard(speakers: u16, rate: u32, channels: u16, samples: Vec<f32>, take: usize) -> Vec<f32> {
        let speakers = NonZero::new(speakers).unwrap();
        let (mixer, out) = rodio::mixer::mixer(speakers, NonZero::new(rate).unwrap());
        let voice = Voice {
            path: PathBuf::new(),
            mode: SourceMode::Memory,
            sample_rate: 44_100,
            channels,
            total_frames: None,
            samples: Box::new(samples.into_iter()),
        };
        let _player = start_voice(&mixer, speakers, voice).unwrap();
        out.take(take).collect()
    }

    /// Frames with the left channel rising and the right at a constant.
    fn stereo(frames: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| [i as f32 / frames as f32, -0.5])
            .collect()
    }

    #[test]
    fn stereo_speakers_get_both_channels_from_the_first_sample_on() {
        let voice = stereo(3000);
        assert_eq!(heard(2, 44_100, 2, voice.clone(), 6000), voice);

        // Resampled, the channels must still be apart everywhere.
        let out = heard(2, 48_000, 2, voice, 6400);
        for (i, frame) in out.chunks_exact(2).enumerate() {
            let left = i as f32 * 44_100.0 / 48_000.0 / 3000.0;
            assert!((frame[0] - left).abs() < 2e-3, "frame {i}: {frame:?}");
            assert_eq!(frame[1], -0.5, "frame {i}");
        }
    }

    #[test]
    fn a_mono_voice_plays_on_both_speakers() {
        let voice: Vec<f32> = (0..2000).map(|i| i as f32 / 2000.0).collect();
        let expected: Vec<f32> = voice.iter().flat_map(|s| [*s; 2]).collect();
        assert_eq!(heard(2, 44_100, 1, voice, 4000), expected);
    }

    #[test]
    fn a_single_speaker_gets_both_channels_of_a_stereo_voice() {
        let voice = stereo(2000);
        let expected: Vec<f32> = voice.chunks(2).map(|f| (f[0] + f[1]) * 0.5).collect();
        assert_eq!(heard(1, 44_100, 2, voice, 2000), expected);
    }
}
