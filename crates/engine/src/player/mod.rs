//! Preview player (U10, KTD11).
//!
//! A dedicated audio thread owns the output backend (for the real backend,
//! the persistent `rodio` device sink, whose `cpal` stream is not `Send`).
//! [`Player`] is the thread-safe handle: it sends `play`, `stop` and `state`
//! commands over a channel and waits for the reply, so it can live in Tauri
//! managed state and be called from any thread.
//!
//! Every `play` decodes on its own short-lived loader thread, independent of
//! the analysis pool (KTD12): files shorter than [`STREAM_THRESHOLD_SECS`] are
//! decoded fully into memory before they reach the output; longer files are
//! pumped chunk by chunk from the loader thread through a bounded channel so
//! the device callback never touches the disk. Preview is a single voice: a
//! new `play` replaces the previous one, and a `play` that is superseded
//! before it finishes loading is discarded. Stereo files play in stereo, mono
//! files on both speakers; see [`PlaybackDecoder`] for the rest.
//!
//! A sample can also be [heard](Heard) at the project's tempo and repeated.
//! Loops at another tempo are [rendered](render) by the loader thread; the
//! same renders become the [files] a drag carries.

pub mod files;
mod levels;
pub mod output;
pub mod peaks;
mod quantize;
pub mod render;
mod stretch;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread;

use crate::analyze::{AnalyzeError, PlaybackDecoder};
use levels::Levels;

pub use output::{
    AudioOutput, NullOutput, NullProbe, NullSnapshot, PlayedVoice, RetryOutput, RodioOutput,
    SampleIter, Voice,
};
pub use peaks::{bucket, compute_peaks, Peaks, PeaksCache};
pub use quantize::{hits_of, Line, Quantize};
use render::{Cancel, LongRender, Pass, Render};
pub use render::{Mode, Renders, TempoChange};

/// Files at least this long are streamed instead of decoded into memory.
pub const STREAM_THRESHOLD_SECS: f64 = 30.0;

/// Chunks the streaming pump keeps decoded ahead of the output.
const STREAM_AHEAD_CHUNKS: usize = 16;

/// Entries kept by the peaks cache.
const PEAKS_CACHE_CAPACITY: usize = 64;

/// Errors raised by the player.
#[derive(Debug, thiserror::Error)]
pub enum PlayerError {
    /// The file could not be opened or decoded.
    #[error(transparent)]
    Analyze(#[from] AnalyzeError),
    /// The output device refused the request.
    #[error("audio output: {0}")]
    Output(String),
    /// The audio thread has exited.
    #[error("audio thread is not running")]
    Disconnected,
    /// A waveform was requested with zero width.
    #[error("waveform width must be at least 1")]
    InvalidWidth,
    /// A tempo that loops cannot be played at.
    #[error("{0}")]
    Tempo(&'static str),
    /// The rendered loops cannot be stored.
    #[error("{0}")]
    Files(String),
    /// More than a WAV file can hold.
    #[error("too long for a WAV file")]
    TooLong,
    /// Nobody waits for the result any more.
    #[error("cancelled")]
    Cancelled,
}

/// Convenience alias used throughout the player module.
pub type Result<T> = std::result::Result<T, PlayerError>;

/// How a voice's samples reach the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceMode {
    /// Decoded fully before playback started.
    Memory,
    /// Decoded chunk by chunk while playing.
    Streaming,
}

/// What the audio thread is currently doing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlayerState {
    /// Path of the voice currently playing, if any.
    pub playing: Option<PathBuf>,
    /// Source mode of the current voice.
    pub mode: Option<SourceMode>,
    /// Active voices on the output (0 or 1: preview is single-voice).
    pub voices: usize,
    /// How far the current voice has come, in samples of its own. The silence
    /// that fills in when a file is read too slowly does not count.
    pub taken: u64,
}

/// How a sample is to be heard.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Heard {
    /// Plays a loop at the project's tempo; `None` leaves it as it is.
    pub change: Option<TempoChange>,
    /// Starts over at the end, until it is stopped.
    pub repeat: bool,
}

/// A voice that has started, for following it on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Started {
    /// Where, as a fraction of the file's length.
    pub at: f64,
    /// What one time through takes; `None` when the file does not tell.
    pub seconds: Option<f64>,
    /// The part of the file that passes in a second; 0 when it does not tell.
    pub speed: f64,
}

/// `None` when something else was asked for before it could start.
type PlayReply = Sender<Result<Option<Started>>>;

enum Command {
    Play {
        path: PathBuf,
        heard: Heard,
        /// Where to start, as a fraction of the file's length in `0..1`;
        /// `None` goes on where the same file is playing now.
        start: Option<f64>,
        reply: PlayReply,
    },
    Loaded {
        generation: u64,
        voice: Result<Loaded>,
        reply: PlayReply,
    },
    Stop {
        reply: Sender<()>,
    },
    State {
        reply: Sender<PlayerState>,
    },
}

/// Thread-safe handle to the audio thread.
#[derive(Clone)]
pub struct Player {
    tx: Sender<Command>,
    peaks: PeaksCache,
    renders: Renders,
    levels: Levels,
    /// Counts the calls of [`Player::prepare`].
    prepared: Arc<AtomicU64>,
}

impl Player {
    /// Starts the audio thread around an already-built output.
    ///
    /// Use this for outputs that can cross threads (the [`NullOutput`] in
    /// tests); the real device goes through [`Player::start_default`].
    pub fn start(output: Box<dyn AudioOutput + Send>) -> Result<Player> {
        Self::start_with(move || {
            let output: Box<dyn AudioOutput> = output;
            Ok(output)
        })
    }

    /// Starts the audio thread with the default `rodio` output device. A
    /// missing device is not an error here: [`play`](Self::play) reports it,
    /// and tries again each time.
    pub fn start_default() -> Result<Player> {
        Self::start_with(|| {
            let open = || RodioOutput::open().map(|o| Box::new(o) as Box<dyn AudioOutput>);
            Ok(Box::new(RetryOutput::new(open)))
        })
    }

    /// Starts the audio thread, building the output on that thread so backends
    /// that are not `Send` never leave it. Fails if `open` fails.
    pub fn start_with<F>(open: F) -> Result<Player>
    where
        F: FnOnce() -> Result<Box<dyn AudioOutput>> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();
        let thread_tx = tx.clone();
        let renders = Renders::default();
        let thread_renders = renders.clone();
        let levels = Levels::default();
        let thread_levels = levels.clone();
        thread::Builder::new()
            .name("engine-audio".into())
            .spawn(move || {
                let output = match open() {
                    Ok(o) => o,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                let _ = ready_tx.send(Ok(()));
                audio_loop(output, rx, thread_tx, thread_renders, thread_levels);
            })
            .map_err(|e| PlayerError::Output(format!("spawn audio thread: {e}")))?;
        ready_rx.recv().map_err(|_| PlayerError::Disconnected)??;
        Ok(Player {
            tx,
            peaks: PeaksCache::new(PEAKS_CACHE_CAPACITY),
            renders,
            levels,
            prepared: Arc::default(),
        })
    }

    /// Decodes `path` and plays it, replacing the current voice. Returns once
    /// the voice has started (or the file failed to open/decode).
    pub fn play(&self, path: &Path) -> Result<()> {
        self.play_from(path, 0.0)
    }

    /// Like [`play`](Self::play), starting `start` of the way through the
    /// file (a fraction, clamped to `0..1`). A file whose container does
    /// not declare its length plays from the beginning.
    pub fn play_from(&self, path: &Path, start: f64) -> Result<()> {
        self.play_as(path, start, Heard::default()).map(|_| ())
    }

    /// [`play_from`](Self::play_from) at another tempo or repeated. `None`
    /// when a later call took over before it could start.
    pub fn play_as(&self, path: &Path, start: f64, heard: Heard) -> Result<Option<Started>> {
        let start = if start.is_finite() {
            start.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.request(path, Some(start), heard)
    }

    /// Changes how `path` is heard while it plays, from where it is by then.
    /// `None`, and nothing starts, when it is not playing any more.
    pub fn change(&self, path: &Path, heard: Heard) -> Result<Option<Started>> {
        self.request(path, None, heard)
    }

    fn request(&self, path: &Path, start: Option<f64>, heard: Heard) -> Result<Option<Started>> {
        let (reply, rx) = mpsc::channel();
        self.send(Command::Play {
            path: path.to_path_buf(),
            heard,
            start,
            reply,
        })?;
        rx.recv().map_err(|_| PlayerError::Disconnected)?
    }

    /// Renders a loop ahead of time. A later call ends this one.
    pub fn prepare(&self, path: &Path, change: &TempoChange) -> Result<()> {
        let call = self.prepared.fetch_add(1, Ordering::SeqCst) + 1;
        let is_cancelled = || self.prepared.load(Ordering::SeqCst) != call;
        match self.renders.prepare(path, change, &is_cancelled) {
            Err(PlayerError::Cancelled) => Ok(()),
            result => result,
        }
    }

    /// Ends [`prepare`](Self::prepare), as [`stop`](Self::stop) does.
    pub fn cancel_prepare(&self) {
        self.prepared.fetch_add(1, Ordering::SeqCst);
    }

    /// The rendered loops, which files are made from.
    pub fn renders(&self) -> &Renders {
        &self.renders
    }

    /// Silences the current voice and cancels any load in flight.
    pub fn stop(&self) -> Result<()> {
        self.cancel_prepare();
        let (reply, rx) = mpsc::channel();
        self.send(Command::Stop { reply })?;
        rx.recv().map_err(|_| PlayerError::Disconnected)
    }

    /// How loud everything is played, from now on and at once: a factor in
    /// `0..=1`, 1 at first. Files made from samples are not affected.
    pub fn set_volume(&self, volume: f32) {
        self.levels.set_volume(volume);
    }

    /// The highest peaks, left and right, that were played since the last
    /// call. The volume does not count; 1 is full scale.
    pub fn take_peaks(&self) -> [f32; 2] {
        self.levels.take_peaks()
    }

    /// Asks the audio thread what it is playing.
    pub fn state(&self) -> Result<PlayerState> {
        let (reply, rx) = mpsc::channel();
        self.send(Command::State { reply })?;
        rx.recv().map_err(|_| PlayerError::Disconnected)
    }

    /// Waveform peaks for `path` at `width` buckets, cached by file identity.
    /// Runs on the caller's thread; it never touches the audio thread.
    pub fn peaks(&self, path: &Path, width: usize) -> Result<Peaks> {
        self.peaks
            .get_or_compute(path, width)
            .map(Arc::unwrap_or_clone)
    }

    /// Number of cached waveforms.
    pub fn peaks_cache_len(&self) -> usize {
        self.peaks.len()
    }

    fn send(&self, cmd: Command) -> Result<()> {
        self.tx.send(cmd).map_err(|_| PlayerError::Disconnected)
    }
}

// ---------------------------------------------------------------------------
// audio thread
// ---------------------------------------------------------------------------

/// How far a voice has got: the next sample of its pass, counted from the
/// start of the file.
#[derive(Clone)]
struct Position {
    next: Arc<AtomicU64>,
    channels: u64,
    pass: Pass,
    repeat: bool,
}

impl Position {
    /// Whether the last sample has been taken, though it may not have been
    /// heard yet.
    fn has_ended(&self) -> bool {
        let frame = self.next.load(Ordering::Relaxed) / self.channels;
        !self.repeat && self.pass.frames.is_some_and(|frames| frame >= frames)
    }

    /// As a fraction of the file.
    fn fraction(&self) -> f64 {
        let frame = self.next.load(Ordering::Relaxed) / self.channels;
        let frame = match self.pass.frames {
            Some(frames) if frames > 0 && self.repeat => frame % frames,
            _ => frame,
        };
        self.pass.fraction(frame)
    }
}

/// Where a voice starts.
#[derive(Clone)]
enum Start {
    At(f64),
    /// Where another voice is by then.
    From(Position),
}

impl Start {
    fn fraction(&self) -> f64 {
        match self {
            Start::At(fraction) => *fraction,
            Start::From(position) => position.fraction(),
        }
    }
}

/// A play that is still being loaded.
struct Loading {
    path: PathBuf,
    start: Start,
}

struct Playing {
    path: PathBuf,
    mode: SourceMode,
    position: Position,
}

/// A sample that is ready to be played.
struct Loaded {
    path: PathBuf,
    sample_rate: u32,
    channels: u16,
    pass: Pass,
    repeat: bool,
    audio: Audio,
}

enum Audio {
    /// Every sample; where to start is decided when it does.
    Memory(Arc<Vec<f32>>, Start),
    /// What the pump sends, and the frame that starts with.
    Stream(StreamSamples, u64),
}

impl Loaded {
    fn into_voice(self, levels: &Levels) -> (Voice, Playing, Started) {
        let channels = u64::from(self.channels);
        let next = Arc::new(AtomicU64::new(0));
        let position = Position {
            next: Arc::clone(&next),
            channels,
            pass: self.pass,
            repeat: self.repeat,
        };
        let (mode, samples, total_frames): (_, SampleIter, _) = match self.audio {
            Audio::Memory(samples, start) => {
                let frames = samples.len() as u64 / channels;
                let mut first = ((start.fraction() * self.pass.span) as u64).min(frames);
                if self.repeat && first == frames {
                    first = 0;
                }
                next.store(first * channels, Ordering::Relaxed);
                let samples = MemorySamples {
                    samples,
                    at: (first * channels) as usize,
                    repeat: self.repeat,
                    next,
                };
                let total = (!self.repeat).then_some(frames - first);
                (SourceMode::Memory, Box::new(samples), total)
            }
            Audio::Stream(mut samples, first) => {
                next.store(first * channels, Ordering::Relaxed);
                samples.next = next;
                let total = self.pass.frames.filter(|_| !self.repeat);
                (SourceMode::Streaming, Box::new(samples), total)
            }
        };
        let rate = f64::from(self.sample_rate);
        let started = Started {
            at: position.fraction(),
            seconds: self.pass.frames.map(|frames| frames as f64 / rate),
            speed: self.pass.fraction(1) * rate,
        };
        let playing = Playing {
            path: self.path.clone(),
            mode,
            position,
        };
        let voice = Voice {
            path: self.path,
            mode,
            sample_rate: self.sample_rate,
            channels: self.channels,
            total_frames,
            samples: levels.apply(samples, self.channels),
        };
        (voice, playing, started)
    }
}

fn audio_loop(
    mut output: Box<dyn AudioOutput>,
    rx: Receiver<Command>,
    tx: Sender<Command>,
    renders: Renders,
    levels: Levels,
) {
    // Shared with the loaders, so that a superseded one can give up.
    let generation = Arc::new(AtomicU64::new(0));
    let mut loading: Option<Loading> = None;
    let mut current: Option<Playing> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Command::Play {
                path,
                heard,
                start,
                reply,
            } => {
                let start = match start {
                    Some(start) => Start::At(start),
                    None => {
                        let playing = current.as_ref().filter(|_| output.is_playing());
                        // What is about to start counts before what still plays.
                        let start = match (&loading, playing) {
                            (Some(l), _) if l.path == path => Some(l.start.clone()),
                            (None, Some(p)) if p.path == path && !p.position.has_ended() => {
                                Some(Start::From(p.position.clone()))
                            }
                            _ => None,
                        };
                        let Some(start) = start else {
                            let _ = reply.send(Ok(None));
                            continue;
                        };
                        start
                    }
                };
                let number = generation.fetch_add(1, Ordering::SeqCst) + 1;
                loading = Some(Loading {
                    path: path.clone(),
                    start: start.clone(),
                });
                let loader = Loader {
                    path,
                    start,
                    heard,
                    renders: renders.clone(),
                    number,
                    generation: Arc::clone(&generation),
                };
                spawn_loader(loader, tx.clone(), reply);
            }
            Command::Loaded {
                generation: number,
                voice,
                reply,
            } => {
                if number != generation.load(Ordering::SeqCst) {
                    // Superseded by a newer play or a stop: drop the voice unplayed.
                    let _ = reply.send(Ok(None));
                    continue;
                }
                let start = loading.take().map(|l| l.start);
                // It was to go on from a voice that has ended meanwhile.
                let ended = |from: &Position| !output.is_playing() || from.has_ended();
                if matches!(&start, Some(Start::From(from)) if ended(from)) {
                    let _ = reply.send(Ok(None));
                    continue;
                }
                let result = voice.and_then(|loaded| {
                    let (voice, playing, started) = loaded.into_voice(&levels);
                    output.play(voice)?;
                    current = Some(playing);
                    Ok(Some(started))
                });
                let _ = reply.send(result);
            }
            Command::Stop { reply } => {
                generation.fetch_add(1, Ordering::SeqCst);
                output.stop();
                loading = None;
                current = None;
                let _ = reply.send(());
            }
            Command::State { reply } => {
                let playing = output.is_playing();
                if !playing {
                    current = None;
                }
                let (path, mode) = current.as_ref().map(|p| (p.path.clone(), p.mode)).unzip();
                let _ = reply.send(PlayerState {
                    playing: path,
                    mode,
                    voices: usize::from(playing),
                    taken: current
                        .as_ref()
                        .map_or(0, |p| p.position.next.load(Ordering::Relaxed)),
                });
            }
        }
    }
    output.stop();
}

/// What a loader thread has to do.
struct Loader {
    path: PathBuf,
    start: Start,
    heard: Heard,
    renders: Renders,
    number: u64,
    /// The number of the latest play or stop.
    generation: Arc<AtomicU64>,
}

/// Decodes a sample on its own thread and hands the voice back to the audio thread.
fn spawn_loader(loader: Loader, tx: Sender<Command>, reply: PlayReply) {
    // If the spawn fails the closure (and its reply sender) is dropped, so the
    // caller observes `Disconnected` rather than hanging.
    let _ = thread::Builder::new()
        .name("engine-audio-load".into())
        .spawn(move || {
            let is_cancelled = || loader.generation.load(Ordering::SeqCst) != loader.number;
            let (voice, pump) = match load(&loader, &is_cancelled) {
                Ok((voice, pump)) => (Ok(voice), pump),
                Err(e) => (Err(e), None),
            };
            let _ = tx.send(Command::Loaded {
                generation: loader.number,
                voice,
                reply,
            });
            drop(tx);
            if let Some(pump) = pump {
                pump.run();
            }
        });
}

/// Loads a sample as it is to be heard. A long one also returns the pump that
/// keeps decoding on the loader thread after the voice has been handed over.
fn load(loader: &Loader, is_cancelled: Cancel<'_>) -> Result<(Loaded, Option<StreamPump>)> {
    let Loader { path, start, .. } = loader;
    let repeat = loader.heard.repeat;
    let Some(change) = loader.heard.change else {
        return load_original(path, start, repeat);
    };
    match loader.renders.get(path, &change, true, is_cancelled)? {
        Render::Whole(rendered) => Ok((
            Loaded {
                path: path.clone(),
                sample_rate: rendered.sample_rate,
                channels: rendered.channels,
                pass: rendered.pass,
                repeat,
                audio: Audio::Memory(Arc::clone(&rendered.samples), start.clone()),
            },
            None,
        )),
        Render::Long(long) => {
            let render = LongRender::open(&long, &change, &|| start.fraction(), is_cancelled)?;
            let (pass, first) = (render.pass(), render.at());
            let from_start = move || {
                LongRender::open(&long, &change, &|| 0.0, &|| false)
                    .map(|r| Source::Rendered(Box::new(r)))
            };
            let (sample_rate, channels) = {
                let long = render.long();
                (long.sample_rate, long.channels)
            };
            let again = repeat.then(|| Box::new(from_start) as Reopen);
            let (audio, pump) = stream(
                Source::Rendered(Box::new(render)),
                channels,
                first,
                None,
                again,
            )?;
            let loaded = Loaded {
                path: path.clone(),
                sample_rate,
                channels,
                pass,
                repeat,
                audio,
            };
            Ok((loaded, Some(pump)))
        }
    }
}

/// [`load`] for a sample that stays as it is.
fn load_original(path: &Path, start: &Start, repeat: bool) -> Result<(Loaded, Option<StreamPump>)> {
    let mut dec = PlaybackDecoder::open(path)?;
    let channels = dec.channels();
    let width = usize::from(channels);
    let sample_rate = dec.sample_rate();
    let total_frames = dec.declared_frames();
    let secs = total_frames.map(|f| f as f64 / sample_rate as f64);
    let pass = |frames: Option<u64>| Pass {
        frames,
        span: frames.unwrap_or(0) as f64,
    };
    let loaded = |pass, audio| Loaded {
        path: path.to_path_buf(),
        sample_rate,
        channels,
        pass,
        repeat,
        audio,
    };
    match secs {
        Some(secs) if secs < STREAM_THRESHOLD_SECS => {
            let mut samples: Vec<f32> =
                Vec::with_capacity(total_frames.unwrap_or(0) as usize * width);
            while let Some(chunk) = dec.next_chunk()? {
                samples.extend_from_slice(chunk);
            }
            let pass = pass(Some((samples.len() / width) as u64));
            let audio = Audio::Memory(Arc::new(samples), start.clone());
            Ok((loaded(pass, audio), None))
        }
        _ => {
            let first = || total_frames.map_or(0, |f| (f as f64 * start.fraction()) as u64);
            // Decode and discard up to the start point; the part of the
            // chunk that straddles it becomes the first audio sent.
            let mut read = 0;
            let mut begin = Vec::new();
            while first() > read {
                let Some(chunk) = dec.next_chunk()? else {
                    break;
                };
                let end = read + (chunk.len() / width) as u64;
                let from = first().max(read);
                if end > from {
                    begin = chunk[(from - read) as usize * width..].to_vec();
                    read = from;
                    break;
                }
                read = end;
            }
            let reopened = path.to_path_buf();
            let from_start = move || {
                Ok(Source::Original(Box::new(PlaybackDecoder::open(
                    &reopened,
                )?)))
            };
            let again = repeat.then(|| Box::new(from_start) as Reopen);
            let begin = (!begin.is_empty()).then_some(begin);
            let (audio, pump) = stream(
                Source::Original(Box::new(dec)),
                channels,
                read,
                begin,
                again,
            )?;
            Ok((loaded(pass(total_frames), audio), Some(pump)))
        }
    }
}

/// Starts streaming `source`, of which `begin` has been read already.
fn stream(
    source: Source,
    channels: u16,
    first: u64,
    begin: Option<Vec<f32>>,
    again: Option<Reopen>,
) -> Result<(Audio, StreamPump)> {
    let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(STREAM_AHEAD_CHUNKS);
    if let Some(begin) = begin {
        let _ = tx.try_send(begin);
    }
    let mut pump = StreamPump {
        source,
        again,
        tx,
        held: None,
    };
    // Prime the channel so the first device callback finds audio ready.
    pump.prime()?;
    let samples = StreamSamples {
        rx,
        buf: Vec::new(),
        pos: 0,
        channels: usize::from(channels),
        silence: 0,
        next: Arc::default(),
    };
    Ok((Audio::Stream(samples, first), pump))
}

/// Interleaved samples held in memory, repeated without a gap if asked for.
struct MemorySamples {
    samples: Arc<Vec<f32>>,
    at: usize,
    repeat: bool,
    /// See [`Position`].
    next: Arc<AtomicU64>,
}

impl Iterator for MemorySamples {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.repeat && self.at == self.samples.len() {
            self.at = 0;
        }
        let sample = *self.samples.get(self.at)?;
        self.at += 1;
        self.next.store(self.at as u64, Ordering::Relaxed);
        Some(sample)
    }
}

enum Source {
    Original(Box<PlaybackDecoder>),
    Rendered(Box<LongRender>),
}

impl Source {
    fn next_chunk(&mut self) -> Result<Option<Vec<f32>>> {
        match self {
            Source::Original(dec) => Ok(dec.next_chunk()?.map(<[f32]>::to_vec)),
            Source::Rendered(render) => render.next_chunk(),
        }
    }
}

/// Opens a source again from its beginning.
type Reopen = Box<dyn Fn() -> Result<Source> + Send>;

/// Decoder side of a streaming voice: lives on the loader thread.
struct StreamPump {
    source: Source,
    /// For a voice that repeats.
    again: Option<Reopen>,
    tx: SyncSender<Vec<f32>>,
    /// A chunk that found the channel full.
    held: Option<Vec<f32>>,
}

impl StreamPump {
    /// Fills the channel without blocking; surfaces decode errors in the first chunks.
    fn prime(&mut self) -> Result<()> {
        for _ in 0..STREAM_AHEAD_CHUNKS {
            let Some(chunk) = self.next_chunk()? else {
                break;
            };
            if let Err(e) = self.tx.try_send(chunk) {
                self.held = match e {
                    mpsc::TrySendError::Full(chunk) => Some(chunk),
                    mpsc::TrySendError::Disconnected(_) => None,
                };
                break;
            }
        }
        Ok(())
    }

    fn next_chunk(&mut self) -> Result<Option<Vec<f32>>> {
        if let Some(chunk) = self.source.next_chunk()? {
            return Ok(Some(chunk));
        }
        let Some(again) = &self.again else {
            return Ok(None);
        };
        self.source = again()?;
        self.source.next_chunk()
    }

    /// Pumps until the file ends, decoding fails, or the output drops the voice.
    fn run(mut self) {
        if let Some(chunk) = self.held.take() {
            if self.tx.send(chunk).is_err() {
                return;
            }
        }
        while let Ok(Some(chunk)) = self.next_chunk() {
            if self.tx.send(chunk).is_err() {
                break;
            }
        }
    }
}

/// Output side of a streaming voice: pulled by the device callback, so it
/// never blocks; an underrun yields silence and a closed channel ends the voice.
struct StreamSamples {
    rx: Receiver<Vec<f32>>,
    /// The current chunk; chunks hold whole frames.
    buf: Vec<f32>,
    pos: usize,
    channels: usize,
    /// Samples of silence still owed to complete a frame.
    silence: usize,
    /// See [`Position`].
    next: Arc<AtomicU64>,
}

impl Iterator for StreamSamples {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        loop {
            if self.silence > 0 {
                self.silence -= 1;
                return Some(0.0);
            }
            if self.pos < self.buf.len() {
                let s = self.buf[self.pos];
                self.pos += 1;
                self.next.fetch_add(1, Ordering::Relaxed);
                return Some(s);
            }
            match self.rx.try_recv() {
                Ok(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                // A whole frame, or the next chunk would start on the wrong
                // channel and swap left and right from there on.
                Err(TryRecvError::Empty) => self.silence = self.channels,
                Err(TryRecvError::Disconnected) => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_underrun_keeps_left_and_right_apart() {
        let (tx, rx) = mpsc::sync_channel(4);
        let mut samples = StreamSamples {
            rx,
            buf: Vec::new(),
            pos: 0,
            channels: 2,
            silence: 0,
            next: Arc::default(),
        };
        tx.send(vec![0.1, -0.1]).unwrap();
        let mut pulled: Vec<f32> = samples.by_ref().take(3).collect();
        // The chunk arrives in the middle of a frame of silence.
        tx.send(vec![0.2, -0.2]).unwrap();
        drop(tx);
        pulled.extend(samples);
        assert_eq!(pulled, [0.1, -0.1, 0.0, 0.0, 0.2, -0.2]);
    }
}
