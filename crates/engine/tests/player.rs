//! U10 preview player tests against the null output (no audio device needed).

mod fixtures;

use std::path::Path;
use std::thread;
use std::time::Duration;

use engine::player::{NullOutput, Player, PlayerError, SourceMode, STREAM_THRESHOLD_SECS};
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
    // Short files are decoded fully before they reach the output.
    assert_eq!(snap.plays[1].mode, SourceMode::Memory);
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
