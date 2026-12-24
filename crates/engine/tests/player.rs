//! U10 preview player tests against the null output (no audio device needed).

mod fixtures;

use std::path::Path;
use std::thread;
use std::time::Duration;

use engine::player::{
    AudioOutput, NullOutput, Player, PlayerError, RetryOutput, SourceMode, STREAM_THRESHOLD_SECS,
};
use fixtures::{fixtures, write_long_wav, RATE};

fn null_player() -> (Player, engine::player::NullProbe) {
    let (output, probe) = NullOutput::new();
    let player = Player::start(Box::new(output)).expect("start player");
    (player, probe)
}

#[test]
fn play_twice_within_50ms_leaves_exactly_one_voice() {
    let (player, probe) = null_player();
    let kick = fixtures().path("kick.wav");
    let sine = fixtures().path("sine200.wav");

    player.play(&kick).expect("play kick");
    thread::sleep(Duration::from_millis(10));
    player.play(&sine).expect("play sine");

    let state = player.state().expect("state");
    assert_eq!(state.voices, 1, "state: {state:?}");
    assert_eq!(state.playing.as_deref(), Some(sine.as_path()));
    assert_eq!(state.mode, Some(SourceMode::Memory));

    let snap = probe.snapshot();
    assert_eq!(snap.active_voices, 1, "null output: {snap:?}");
    assert_eq!(snap.plays.len(), 2);
    assert_eq!(snap.plays[0].path, kick);
    assert_eq!(snap.plays[1].path, sine);
    assert_eq!(snap.plays[1].sample_rate, RATE);
    assert_eq!(snap.plays[1].channels, 1, "a mono file is not doubled");
    // Short files are decoded fully before they reach the output.
    assert_eq!(snap.plays[1].mode, SourceMode::Memory);
}

#[test]
fn missing_device_fails_the_play_not_the_start_and_is_retried() {
    let (output, probe) = NullOutput::new();
    let mut device = Some(output);
    let mut attempts = 0;
    let player = Player::start_with(move || {
        Ok(Box::new(RetryOutput::new(move || {
            attempts += 1;
            if attempts < 3 {
                return Err(PlayerError::Output("no device".into()));
            }
            Ok(Box::new(device.take().expect("opened once")) as Box<dyn AudioOutput>)
        })))
    })
    .expect("starts without a device");
    let kick = fixtures().path("kick.wav");
    assert!(matches!(player.play(&kick), Err(PlayerError::Output(_))));
    player.stop().expect("stop without a device");
    player.play(&kick).expect("device is back");
    player.play(&kick).expect("and stays open");
    assert_eq!(probe.snapshot().plays.len(), 2);
}

#[test]
fn stop_clears_the_voice() {
    let (player, probe) = null_player();
    player.play(&fixtures().path("kick.wav")).expect("play");
    assert_eq!(player.state().unwrap().voices, 1);
    player.stop().expect("stop");
    let state = player.state().unwrap();
    assert_eq!(state.voices, 0, "{state:?}");
    assert!(state.playing.is_none());
    assert_eq!(probe.snapshot().active_voices, 0);
    assert_eq!(probe.snapshot().stops, 1);
}

#[test]
fn peaks_for_one_second_fixture_at_width_200() {
    let (player, _probe) = null_player();
    let kick = fixtures().path("kick.wav");
    let peaks = player.peaks(&kick, 200).expect("peaks");
    assert_eq!(peaks.len(), 200);
    for (i, (lo, hi)) in peaks.iter().enumerate() {
        assert!((-1.0..=1.0).contains(lo), "bucket {i} min {lo}");
        assert!((-1.0..=1.0).contains(hi), "bucket {i} max {hi}");
        assert!(lo <= hi, "bucket {i} min {lo} > max {hi}");
    }
    // The kick has energy at the start and decays: the first bucket must swing wider than the last.
    let first = peaks[0].1 - peaks[0].0;
    let last = peaks[199].1 - peaks[199].0;
    assert!(first > last, "first {first} last {last}");

    // Second call is served from the cache and identical.
    let again = player.peaks(&kick, 200).expect("peaks again");
    assert_eq!(peaks, again);
    assert_eq!(player.peaks_cache_len(), 1);
}

#[test]
fn peaks_rejects_zero_width() {
    let (player, _probe) = null_player();
    let err = player.peaks(&fixtures().path("kick.wav"), 0).unwrap_err();
    assert!(matches!(err, PlayerError::InvalidWidth), "{err}");
}

#[test]
fn missing_file_returns_error_not_panic() {
    let (player, probe) = null_player();
    let missing = fixtures().path("does_not_exist.wav");
    let err = player.play(&missing).unwrap_err();
    assert!(matches!(err, PlayerError::Analyze(_)), "{err}");
    assert_eq!(probe.snapshot().plays.len(), 0);
    assert_eq!(player.state().unwrap().voices, 0);

    let err = player.peaks(&missing, 10).unwrap_err();
    assert!(matches!(err, PlayerError::Analyze(_)), "{err}");

    // The player is still usable afterwards.
    player
        .play(&fixtures().path("kick.wav"))
        .expect("play after error");
    assert_eq!(player.state().unwrap().voices, 1);
}

#[test]
fn undecodable_file_returns_error() {
    let (player, _probe) = null_player();
    let dir = tempfile::tempdir().unwrap();
    let junk = dir.path().join("junk.wav");
    std::fs::write(&junk, b"definitely not a wav file").unwrap();
    let err = player.play(&junk).unwrap_err();
    assert!(matches!(err, PlayerError::Analyze(_)), "{err}");
}

#[test]
fn long_file_selects_streaming_source() {
    let dir = tempfile::tempdir().unwrap();
    let long = dir.path().join("long.wav");
    write_long_wav(&long, RATE, STREAM_THRESHOLD_SECS + 1.0, 220.0, 0.3);

    let (player, probe) = null_player();
    player.play(&long).expect("play long");
    let state = player.state().unwrap();
    assert_eq!(state.mode, Some(SourceMode::Streaming), "{state:?}");
    assert_eq!(state.voices, 1);
    let snap = probe.snapshot();
    assert_eq!(snap.plays.len(), 1);
    assert_eq!(snap.plays[0].mode, SourceMode::Streaming);

    // The streaming source actually yields audio when pulled.
    let pulled = probe.pull(RATE as usize / 10);
    assert_eq!(pulled.len(), RATE as usize / 10);
    assert!(pulled.iter().any(|s| s.abs() > 0.1), "streamed silence");

    // Replacing a streaming voice with a short one works and drops the stream.
    player
        .play(&fixtures().path("kick.wav"))
        .expect("play short");
    assert_eq!(player.state().unwrap().mode, Some(SourceMode::Memory));
    assert_eq!(probe.snapshot().active_voices, 1);
}

#[test]
fn player_handle_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Player>();
}

#[test]
fn peaks_free_function_works_without_a_player() {
    let peaks = engine::player::compute_peaks(Path::new(&fixtures().path("sine200.wav")), 50)
        .expect("peaks");
    assert_eq!(peaks.len(), 50);
    // A 0.5-amplitude sine fills every bucket near +-0.5.
    for (lo, hi) in &peaks {
        assert!((*lo + 0.5).abs() < 0.05, "min {lo}");
        assert!((*hi - 0.5).abs() < 0.05, "max {hi}");
    }
}

/// Manual AE7 check: plays the kick through the real default output device.
/// Run with `cargo test -p engine --test player -- --ignored real_output`.
#[test]
#[ignore]
fn real_output_plays_kick_fixture() {
    let player = Player::start_default().expect("open default output");
    player.play(&fixtures().path("kick.wav")).expect("play");
    thread::sleep(Duration::from_millis(1200));
    player.stop().expect("stop");
}

/// A mono 16-bit file whose sample `i` holds `i / step`, so a pulled value
/// says which frame playback started from.
fn write_staircase(path: &Path, frames: u64, step: u64) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("create wav");
    for i in 0..frames {
        w.write_sample((i / step) as i16).expect("write");
    }
    w.finalize().expect("finalize wav");
}

#[test]
fn play_from_starts_a_short_file_at_the_requested_fraction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stairs.wav");
    let frames = u64::from(RATE); // one second
    write_staircase(&path, frames, 10);

    let (player, probe) = null_player();
    player.play_from(&path, 0.25).expect("play from 25%");
    assert_eq!(player.state().unwrap().mode, Some(SourceMode::Memory));
    let pulled = probe.pull(2 * RATE as usize);
    assert_eq!(pulled.len() as u64, frames - frames / 4);
    let expected = (frames / 4 / 10) as f32 / 32768.0;
    assert!((pulled[0] - expected).abs() < 1e-4, "first {}", pulled[0]);

    // Out-of-range and non-finite starts are clamped, not errors.
    player.play_from(&path, 7.0).expect("clamped to the end");
    assert!(probe.pull(16).is_empty());
    player.play_from(&path, f64::NAN).expect("nan plays from 0");
    assert_eq!(probe.pull(2 * RATE as usize).len() as u64, frames);
}

#[test]
fn play_from_starts_a_streamed_file_at_the_requested_fraction() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long-stairs.wav");
    let frames = ((STREAM_THRESHOLD_SECS + 2.0) * f64::from(RATE)) as u64;
    let step = u64::from(RATE) / 10;
    write_staircase(&path, frames, step);

    let (player, probe) = null_player();
    player.play_from(&path, 0.5).expect("play from 50%");
    assert_eq!(player.state().unwrap().mode, Some(SourceMode::Streaming));
    let pulled = probe.pull(64);
    assert_eq!(pulled.len(), 64);
    let expected = (frames / 2 / step) as f32 / 32768.0;
    assert!((pulled[0] - expected).abs() < 1e-4, "first {}", pulled[0]);
}

/// Writes a float WAV with `channels` channels; `value(frame, channel)`.
fn write_channels(path: &Path, channels: u16, frames: u32, value: impl Fn(u32, u16) -> f32) {
    let spec = hound::WavSpec {
        channels,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("create wav");
    for frame in 0..frames {
        for channel in 0..channels {
            w.write_sample(value(frame, channel)).expect("write");
        }
    }
    w.finalize().expect("finalize wav");
}

/// Left counts frames upward, right is its negative: averaged, silence.
fn anti_phase(frame: u32, channel: u16) -> f32 {
    let v = (frame % 30_000) as f32 / 32_768.0;
    if channel == 0 {
        v
    } else {
        -v
    }
}

#[test]
fn a_stereo_file_plays_in_stereo_from_memory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wide.wav");
    write_channels(&path, 2, 1000, anti_phase);

    let (player, probe) = null_player();
    player.play_from(&path, 0.5).expect("play");
    let voice = &probe.snapshot().plays[0];
    assert_eq!((voice.channels, voice.total_frames), (2, Some(500)));
    let pulled = probe.pull(5000);
    let expected: Vec<f32> = (500..1000)
        .flat_map(|f| [anti_phase(f, 0), anti_phase(f, 1)])
        .collect();
    assert_eq!(pulled, expected);
}

#[test]
fn a_long_stereo_file_streams_in_stereo_from_the_requested_frame() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wide-long.wav");
    let frames = (STREAM_THRESHOLD_SECS as u32 + 2) * RATE;
    write_channels(&path, 2, frames, anti_phase);

    let (player, probe) = null_player();
    player.play_from(&path, 0.501).expect("play");
    assert_eq!(player.state().unwrap().mode, Some(SourceMode::Streaming));
    let first = (f64::from(frames) * 0.501) as u32;
    let expected: Vec<f32> = (first..first + 2000)
        .flat_map(|f| [anti_phase(f, 0), anti_phase(f, 1)])
        .collect();
    assert_eq!(probe.pull(4000), expected);
}

#[test]
fn surround_files_are_mixed_down_to_stereo() {
    let dir = tempfile::tempdir().unwrap();
    // 5.1 order: front left, front right, centre, LFE, back left, back right.
    let play_only = |channel: u16| {
        let path = dir.path().join(format!("only-{channel}.wav"));
        write_channels(&path, 6, 10, |_, c| if c == channel { 1.0 } else { 0.0 });
        let (player, probe) = null_player();
        player.play(&path).expect("play");
        let pulled = probe.pull(1000);
        assert_eq!(pulled.len(), 20, "ten stereo frames");
        (pulled[0], pulled[1])
    };
    let (left, centre) = (play_only(0), play_only(2));
    assert!(left.0 > 0.3 && left.1 == 0.0, "{left:?}");
    assert_eq!(play_only(1), (left.1, left.0));
    assert!(centre.0 == centre.1 && centre.0 > 0.2, "{centre:?}");
    assert_eq!(play_only(3), (0.0, 0.0), "LFE is left out");
    let back = play_only(4);
    assert!(back.0 > 0.2 && back.1 == 0.0, "{back:?}");
    assert_eq!(play_only(5), (back.1, back.0));
    // All channels at full scale must not clip.
    let sum = left.0 + centre.0 + back.0;
    assert!((sum - 1.0).abs() < 1e-6, "{sum}");
}

#[test]
fn broken_sample_values_reach_the_output_as_silence() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nan.wav");
    write_channels(&path, 2, 4, |f, c| match (f, c) {
        (1, 0) => f32::NAN,
        (2, 1) => f32::INFINITY,
        _ => 0.5,
    });
    let (player, probe) = null_player();
    player.play(&path).expect("play");
    assert_eq!(probe.pull(100), [0.5, 0.5, 0.0, 0.5, 0.5, 0.0, 0.5, 0.5]);
}

#[test]
fn peaks_of_a_stereo_file_still_show_the_average() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("panned.wav");
    write_channels(&path, 2, 1000, |_, c| if c == 0 { 0.5 } else { 0.0 });
    let peaks = engine::player::compute_peaks(&path, 4).unwrap();
    assert_eq!(peaks, vec![(0.25, 0.25); 4]);
}
