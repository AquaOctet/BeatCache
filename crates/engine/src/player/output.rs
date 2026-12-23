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

/// Mono `f32` samples pulled by the output; `None` ends the voice.
pub type SampleIter = Box<dyn Iterator<Item = f32> + Send>;

/// One decoded (or streaming) sound handed to the output.
pub struct Voice {
    /// Path the voice was decoded from.
    pub path: PathBuf,
    /// Whether the samples come from memory or a streaming decoder.
    pub mode: SourceMode,
    /// Native sample rate of `samples` in Hz.
    pub sample_rate: u32,
    /// Frame count when the container declared it.
    pub total_frames: Option<u64>,
    /// The mono samples.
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
        let rate = NonZero::new(voice.sample_rate)
            .ok_or_else(|| PlayerError::Output("zero sample rate".into()))?;
        let total = voice
            .total_frames
            .map(|frames| Duration::from_secs_f64(frames as f64 / voice.sample_rate as f64));
        let source = RodioVoice {
            samples: voice.samples,
            rate,
            total,
        };
        let player = rodio::Player::connect_new(self.sink.mixer());
        player.append(source);
        self.voice = Some(player);
        Ok(())
    }

    fn stop(&mut self) {
        self.voice.take();
    }

    fn is_playing(&self) -> bool {
        self.voice.as_ref().is_some_and(|p| !p.empty())
    }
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

/// Adapts a mono sample iterator to `rodio::Source`.
struct RodioVoice {
    samples: SampleIter,
    rate: NonZero<u32>,
    total: Option<Duration>,
}

impl Iterator for RodioVoice {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        self.samples.next()
    }
}

impl rodio::Source for RodioVoice {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> rodio::ChannelCount {
        NonZero::new(1).expect("one channel")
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
