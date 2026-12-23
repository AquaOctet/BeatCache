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

pub mod output;
pub mod peaks;

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread;

use crate::analyze::{AnalyzeError, PlaybackDecoder};

pub use output::{
    AudioOutput, NullOutput, NullProbe, NullSnapshot, PlayedVoice, RetryOutput, RodioOutput, Voice,
};
pub use peaks::{bucket, compute_peaks, Peaks, PeaksCache};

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
}

enum Command {
    Play {
        path: PathBuf,
        /// Where to start, as a fraction of the file's length in `0..1`.
        start: f64,
        reply: Sender<Result<()>>,
    },
    Loaded {
        generation: u64,
        voice: Result<Voice>,
        reply: Sender<Result<()>>,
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
                audio_loop(output, rx, thread_tx);
            })
            .map_err(|e| PlayerError::Output(format!("spawn audio thread: {e}")))?;
        ready_rx.recv().map_err(|_| PlayerError::Disconnected)??;
        Ok(Player {
            tx,
            peaks: PeaksCache::new(PEAKS_CACHE_CAPACITY),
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
        let (reply, rx) = mpsc::channel();
        self.send(Command::Play {
            path: path.to_path_buf(),
            start: if start.is_finite() {
                start.clamp(0.0, 1.0)
            } else {
                0.0
            },
            reply,
        })?;
        rx.recv().map_err(|_| PlayerError::Disconnected)?
    }

    /// Silences the current voice and cancels any load in flight.
    pub fn stop(&self) -> Result<()> {
        let (reply, rx) = mpsc::channel();
        self.send(Command::Stop { reply })?;
        rx.recv().map_err(|_| PlayerError::Disconnected)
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

fn audio_loop(mut output: Box<dyn AudioOutput>, rx: Receiver<Command>, tx: Sender<Command>) {
    let mut generation: u64 = 0;
    let mut current: Option<(PathBuf, SourceMode)> = None;
    while let Ok(cmd) = rx.recv() {
        match cmd {
            Command::Play { path, start, reply } => {
                generation += 1;
                spawn_loader(path, start, generation, tx.clone(), reply);
            }
            Command::Loaded {
                generation: gen,
                voice,
                reply,
            } => {
                if gen != generation {
                    // Superseded by a newer play or a stop: drop the voice unplayed.
                    let _ = reply.send(Ok(()));
                    continue;
                }
                let result = voice.and_then(|voice| {
                    let info = (voice.path.clone(), voice.mode);
                    output.play(voice)?;
                    current = Some(info);
                    Ok(())
                });
                let _ = reply.send(result);
            }
            Command::Stop { reply } => {
                generation += 1;
                output.stop();
                current = None;
                let _ = reply.send(());
            }
            Command::State { reply } => {
                let playing = output.is_playing();
                if !playing {
                    current = None;
                }
                let (path, mode) = current.clone().unzip();
                let _ = reply.send(PlayerState {
                    playing: path,
                    mode,
                    voices: usize::from(playing),
                });
            }
        }
    }
    output.stop();
}

/// Decodes `path` on its own thread and hands the voice back to the audio thread.
fn spawn_loader(
    path: PathBuf,
    start: f64,
    generation: u64,
    tx: Sender<Command>,
    reply: Sender<Result<()>>,
) {
    // If the spawn fails the closure (and its reply sender) is dropped, so the
    // caller observes `Disconnected` rather than hanging.
    let _ = thread::Builder::new()
        .name("engine-audio-load".into())
        .spawn(move || {
            let (voice, pump) = match load(&path, start) {
                Ok((voice, pump)) => (Ok(voice), pump),
                Err(e) => (Err(e), None),
            };
            let _ = tx.send(Command::Loaded {
                generation,
                voice,
                reply,
            });
            drop(tx);
            if let Some(pump) = pump {
                pump.run();
            }
        });
}

/// Opens `path` and builds its voice, starting `start` (a fraction in
/// `0..1`) of the way in; long files also return the pump that keeps
/// decoding on the loader thread after the voice has been handed over.
fn load(path: &Path, start: f64) -> Result<(Voice, Option<StreamPump>)> {
    let mut dec = PlaybackDecoder::open(path)?;
    let channels = dec.channels();
    let width = usize::from(channels);
    let sample_rate = dec.sample_rate();
    let total_frames = dec.declared_frames();
    let secs = total_frames.map(|f| f as f64 / sample_rate as f64);
    let skip = total_frames.map_or(0, |f| (f as f64 * start) as u64);
    match secs {
        Some(secs) if secs < STREAM_THRESHOLD_SECS => {
            let mut samples: Vec<f32> =
                Vec::with_capacity(total_frames.unwrap_or(0) as usize * width);
            while let Some(chunk) = dec.next_chunk()? {
                samples.extend_from_slice(chunk);
            }
            samples.drain(..(skip as usize * width).min(samples.len()));
            Ok((
                Voice {
                    path: path.to_path_buf(),
                    mode: SourceMode::Memory,
                    sample_rate,
                    channels,
                    total_frames: Some((samples.len() / width) as u64),
                    samples: Box::new(samples.into_iter()),
                },
                None,
            ))
        }
        _ => {
            let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(STREAM_AHEAD_CHUNKS);
            // Decode and discard up to the start point; the part of the
            // chunk that straddles it becomes the first audio sent.
            let mut to_skip = skip * u64::from(channels);
            while to_skip > 0 {
                let Some(chunk) = dec.next_chunk()? else {
                    break;
                };
                if (chunk.len() as u64) > to_skip {
                    let _ = tx.try_send(chunk[to_skip as usize..].to_vec());
                    break;
                }
                to_skip -= chunk.len() as u64;
            }
            let mut pump = StreamPump { dec, tx };
            // Prime the channel so the first device callback finds audio ready.
            pump.prime()?;
            Ok((
                Voice {
                    path: path.to_path_buf(),
                    mode: SourceMode::Streaming,
                    sample_rate,
                    channels,
                    total_frames,
                    samples: Box::new(StreamSamples {
                        rx,
                        buf: Vec::new(),
                        pos: 0,
                        channels: width,
                        silence: 0,
                    }),
                },
                Some(pump),
            ))
        }
    }
}

/// Decoder side of a streaming voice: lives on the loader thread.
struct StreamPump {
    dec: PlaybackDecoder,
    tx: SyncSender<Vec<f32>>,
}

impl StreamPump {
    /// Fills the channel without blocking; surfaces decode errors in the first chunks.
    fn prime(&mut self) -> Result<()> {
        for _ in 0..STREAM_AHEAD_CHUNKS {
            match self.dec.next_chunk()? {
                Some(chunk) => {
                    if self.tx.try_send(chunk.to_vec()).is_err() {
                        break;
                    }
                }
                None => break,
            }
        }
        Ok(())
    }

    /// Pumps until the file ends, decoding fails, or the output drops the voice.
    fn run(mut self) {
        while let Ok(Some(chunk)) = self.dec.next_chunk() {
            if self.tx.send(chunk.to_vec()).is_err() {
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
