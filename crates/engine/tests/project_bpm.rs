//! Loops at the project's tempo: what is played and what is dragged.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use engine::player::files::render_files;
use engine::player::{
    hits_of, Heard, Line, NullOutput, NullProbe, Player, PlayerError, Quantize, SourceMode,
    TempoChange,
};

const RATE: u32 = 44_100;

fn null_player() -> (Player, NullProbe) {
    let (output, probe) = NullOutput::new();
    (Player::start(Box::new(output)).unwrap(), probe)
}

fn write_wav(path: &Path, channels: u16, frames: usize, value: impl Fn(usize, usize) -> f32) {
    let spec = hound::WavSpec {
        channels,
        sample_rate: RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec).unwrap();
    for frame in 0..frames {
        for channel in 0..usize::from(channels) {
            w.write_sample(value(frame, channel)).unwrap();
        }
    }
    w.finalize().unwrap();
}

fn read_wav(path: &Path) -> (hound::WavSpec, Vec<f32>) {
    let mut r = hound::WavReader::open(path).unwrap();
    (r.spec(), r.samples::<f32>().map(|s| s.unwrap()).collect())
}

fn bars(count: f64, bpm: f64) -> usize {
    (count * 240.0 / bpm * f64::from(RATE)).round() as usize
}

/// A hit on every beat: a short burst, starting on the beat at full level.
fn hits(bpm: f64) -> impl Fn(usize, usize) -> f32 {
    move |frame, channel| {
        let beat = 60.0 / bpm * f64::from(RATE);
        let since = frame as f64 % beat;
        let burst = (-since / 60.0).exp() * (since * 0.3).cos();
        (burst * if channel == 0 { 0.9 } else { -0.4 }) as f32
    }
}

/// Where each burst of one channel starts.
fn onsets(samples: &[f32]) -> Vec<usize> {
    let mut found = Vec::new();
    let mut quiet = 1000;
    for (i, s) in samples.iter().enumerate() {
        if s.abs() > 0.2 {
            if quiet >= 1000 {
                found.push(i);
            }
            quiet = 0;
        } else {
            quiet += 1;
        }
    }
    found
}

fn heard(loop_bpm: f64, project_bpm: f64, repeat: bool) -> Heard {
    Heard {
        change: Some(TempoChange::repitch(loop_bpm, project_bpm).unwrap()),
        repeat,
    }
}

fn left(samples: &[f32]) -> Vec<f32> {
    samples.iter().step_by(2).copied().collect()
}

/// The files of a drag of one loop.
fn drag(player: &Player, folder: &Path, path: &Path, change: TempoChange) -> PathBuf {
    let loops = [(path.to_path_buf(), change)];
    let mut files = render_files(player.renders(), folder, &loops, &|| false).unwrap();
    assert_eq!(files.len(), 1);
    files.remove(0).unwrap()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn tempos_that_make_no_sense_are_refused() {
    for project in [f64::NAN, f64::INFINITY, 0.0, -120.0, 39.9, 250.1] {
        assert!(TempoChange::repitch(120.0, project).is_err(), "{project}");
    }
    for bpm in [f64::NAN, f64::INFINITY, 0.0, -1.0, 19.0, 501.0] {
        assert!(TempoChange::repitch(bpm, 120.0).is_err(), "{bpm}");
    }
    assert!(TempoChange::repitch(20.0, 40.0).is_ok() && TempoChange::repitch(500.0, 250.0).is_ok());
}

#[test]
fn half_and_double_time_keep_the_speed_closest() {
    for (bpm, project, target) in [
        (130.0, 128.0, 128.0),
        (174.0, 87.0, 174.0),
        (87.0, 174.0, 87.0),
        (70.0, 128.0, 64.0),
        (100.0, 140.0, 140.0),
        (100.0, 142.0, 71.0),
        (140.0, 100.0, 100.0),
        (142.0, 100.0, 200.0),
    ] {
        let change = TempoChange::repitch(bpm, project).unwrap();
        assert_eq!(change.target_bpm(), target, "{bpm} in {project}");
    }
}

#[test]
fn hits_land_on_the_beats_and_the_length_is_exact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    // The loop's bars, its tempo, the project's, the tempo it gets, and by how
    // much the file is longer than its bars.
    for (count, bpm, project, target, longer) in [
        (2.0, 130.0, 128.0, 128.0, 0.0),
        (4.0, 92.5, 100.3, 100.3, 0.0),
        (2.0, 174.0, 87.0, 174.0, 0.0),
        (2.0, 85.0, 174.0, 87.0, 0.0),
        (1.0, 120.0, 90.0, 90.0, 0.0),
        (2.0, 120.0, 132.0, 132.0, 0.008),
        (2.0, 120.0, 132.0, 132.0, -0.008),
        (2.0, 120.0, 120.0, 120.0, 0.008),
    ] {
        let case = format!("{count} bars at {bpm} in {project}, {longer}");
        let frames = (bars(count, bpm) as f64 * (1.0 + longer)) as usize;
        write_wav(&path, 2, frames, hits(bpm));
        let (player, probe) = null_player();
        let started = player.play_as(&path, 0.0, heard(bpm, project, false));
        let started = started.unwrap().unwrap();
        let samples = probe.pull(usize::MAX);
        let length = bars(count, target);
        assert_eq!(samples.len(), length * 2, "{case}");
        let seconds = length as f64 / f64::from(RATE);
        assert_eq!(started.seconds, Some(seconds), "{case}");
        // The last frames already lead into the first hit.
        let onsets = onsets(&left(&samples)[..length - 3]);
        assert_eq!(onsets.len(), count as usize * 4, "{case}");
        for (beat, at) in onsets.iter().enumerate() {
            let expected = beat as f64 * 60.0 / target * f64::from(RATE);
            let off = *at as f64 - expected;
            assert!(off.abs() <= 3.0, "{case}: beat {beat} is off by {off}");
        }
        // The first hit is neither early, late nor softened.
        assert!(samples[0] > 0.6, "{case}: {}", samples[0]);
        // The channels stay apart: here the right is a part of the left.
        for (i, frame) in samples.chunks(2).enumerate() {
            let expected = frame[0] * -0.4 / 0.9;
            assert!((frame[1] - expected).abs() < 1e-3, "{case}: {i} {frame:?}");
        }
    }
}

/// How far a sine is from the one expected, at worst.
fn worst(samples: &[f32], expected: impl Fn(usize) -> f64) -> f64 {
    samples
        .iter()
        .enumerate()
        .map(|(i, s)| (f64::from(*s) - expected(i)).abs())
        .fold(0.0, f64::max)
}

#[test]
fn a_tone_goes_on_through_the_loop_point() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone.wav");
    let frames = bars(2.0, 130.0);
    // A whole number of waves; above full scale, which must not be clipped.
    let wave = |waves: f64, length: usize| {
        move |i: usize| 1.4 * (std::f64::consts::TAU * waves * i as f64 / length as f64 + 0.7).sin()
    };
    for (waves, project) in [(800.0, 128.0), (30_000.0, 137.0), (5.0, 110.0)] {
        let tone = wave(waves, frames);
        write_wav(&path, 1, frames, |i, _| tone(i) as f32);
        let (player, probe) = null_player();
        player
            .play_as(&path, 0.0, heard(130.0, project, true))
            .unwrap();
        let length = bars(2.0, project);
        let samples = probe.pull(length * 2 + length / 2);
        assert_eq!(samples.len(), length * 2 + length / 2);
        let off = worst(&samples, wave(waves, length));
        // A hundredth of a frame would be more than this.
        assert!(off < 0.01, "{waves} waves at {project}: off by {off}");
    }
}

#[test]
fn a_loop_that_is_cut_ends_softly() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    for longer in [1.008, 0.992] {
        let frames = (bars(2.0, 120.0) as f64 * longer) as usize;
        write_wav(&path, 1, frames, |_, _| 0.5);
        for project in [120.0, 126.0] {
            let (player, probe) = null_player();
            player
                .play_as(&path, 0.0, heard(120.0, project, false))
                .unwrap();
            let samples = probe.pull(usize::MAX);
            assert_eq!(samples.len(), bars(2.0, project));
            let step = samples[100..]
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0, f32::max);
            assert!(step < 0.01, "{longer} at {project}: a step of {step}");
        }
    }
}

#[test]
fn a_loop_without_whole_bars_keeps_its_shape() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    write_wav(&path, 1, 100_000, hits(130.0));
    let (player, probe) = null_player();
    player
        .play_as(&path, 0.0, heard(130.0, 104.0, false))
        .unwrap();
    assert_eq!(probe.pull(usize::MAX).len(), 125_000);

    // A loop that was not recognized does not fade out, and still repeats
    // without a click.
    let frames = bars(4.0, 70.0);
    let wave = std::f64::consts::TAU * 1500.0 / frames as f64;
    write_wav(&path, 1, frames, |i, _| {
        (0.5 * (wave * i as f64).sin()) as f32
    });
    for project in [60.0, 80.0, 90.0] {
        let change = TempoChange::stretch(70.0, project).unwrap();
        let heard = Heard {
            change: Some(change.of_one_shot(true)),
            repeat: true,
        };
        player.play_as(&path, 0.0, heard).unwrap();
        let samples = probe.pull(bars(4.0, project) * 2);
        let step = samples.windows(2).map(|w| (w[0] - w[1]).abs());
        let most = step.fold(0.0, f32::max);
        assert!(most < 0.5 * wave as f32 * 1.4, "{project}: {most}");
    }

    for frames in [0, 1, 50] {
        write_wav(&path, 2, frames, |_, _| 0.5);
        player
            .play_as(&path, 0.0, heard(130.0, 104.0, true))
            .unwrap();
        let expected = if frames == 0 { 0 } else { 1000 };
        assert_eq!(probe.pull(1000).len(), expected, "{frames} frames");
    }
}

#[test]
fn a_loop_repeats_without_a_gap_also_from_the_middle_and_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    let frames = bars(1.0, 120.0);
    write_wav(&path, 2, frames, |i, c| (i * 2 + c) as f32 / 1e6);
    let (player, probe) = null_player();
    let repeat = Heard {
        change: None,
        repeat: true,
    };
    let started = player.play_as(&path, 0.75, repeat).unwrap().unwrap();
    assert_eq!((started.at, started.seconds), (0.75, Some(2.0)));
    assert_eq!(probe.snapshot().plays[0].total_frames, None);
    let samples = probe.pull(frames * 5);
    let expected: Vec<f32> = (0..frames * 5)
        .map(|i| ((frames * 3 / 2 + i) % (frames * 2)) as f32 / 1e6)
        .collect();
    assert!(samples == expected);
    assert_eq!(player.state().unwrap().voices, 1);
    player.stop().unwrap();
    assert!(probe.pull(10).is_empty());

    // From the very end it starts over; without repeating there is nothing.
    player.play_as(&path, 1.0, repeat).unwrap();
    assert_eq!(probe.pull(2), [0.0, 1e-6]);
    player.play_from(&path, 1.0).unwrap();
    assert!(probe.pull(2).is_empty());

    // At another tempo the second pass is the same as the first.
    player
        .play_as(&path, 0.5, heard(120.0, 100.0, true))
        .unwrap();
    let length = bars(1.0, 100.0) * 2;
    let samples = probe.pull(length * 2 + length / 2);
    assert!(samples[..length] == samples[length..length * 2]);
    assert_eq!(
        samples[length / 2..][..2],
        samples[length + length / 2..][..2]
    );
}

/// At least `frames` of a streamed sample that is nowhere exactly zero. The
/// null output pulls faster than real time, and what is not read yet is
/// silence, which is left out here; any other silence is not.
fn pull_streamed(player: &Player, probe: &NullProbe, width: usize, frames: usize) -> Vec<f32> {
    let taken = || player.state().unwrap().taken as usize;
    let mut samples = Vec::new();
    while samples.len() < frames * width {
        std::thread::sleep(Duration::from_millis(5));
        let before = taken();
        let pulled = probe.pull(1024);
        let late = pulled.len() - (taken() - before);
        if late == 0 {
            samples.extend(pulled);
            continue;
        }
        let real = pulled.chunks(width).filter(|f| f.iter().any(|s| *s != 0.0));
        let real: Vec<f32> = real.flatten().copied().collect();
        assert_eq!(pulled.len() - real.len(), late, "silence in the sample");
        samples.extend(real);
    }
    samples
}

#[test]
fn long_loops_are_streamed_and_repeat_without_a_gap() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    // 32 seconds.
    let frames = bars(16.0, 120.0);
    let tone = |waves: f64, length: usize| {
        move |i: usize| 0.5 * (std::f64::consts::TAU * waves * i as f64 / length as f64 + 0.7).sin()
    };
    let original = tone(9000.0, frames);
    write_wav(&path, 2, frames, |i, c| original(i) as f32 * [1.0, -0.5][c]);
    for (project, length) in [(None, frames), (Some(125.0), bars(16.0, 125.0))] {
        let (player, probe) = null_player();
        let heard = Heard {
            change: project.map(|p| TempoChange::repitch(120.0, p).unwrap()),
            repeat: true,
        };
        let started = player.play_as(&path, 0.97, heard).unwrap().unwrap();
        assert!((started.at - 0.97).abs() < 1e-4, "{started:?}");
        assert_eq!(started.seconds, Some(length as f64 / f64::from(RATE)));
        assert_eq!(player.state().unwrap().mode, Some(SourceMode::Streaming));
        let first = (started.at * length as f64).round() as usize;
        let samples = pull_streamed(&player, &probe, 2, length / 10);
        let expected = tone(9000.0, length);
        // Skip what the filter settles in after a start in the middle.
        let heard = left(&samples)[200..].to_vec();
        let off = worst(&heard, |i| expected((first + 200 + i) % length));
        assert!(off < 0.06, "{project:?}: off by {off}");
        // In steps, so that a slightly shifted start does not hide a gap.
        let step = |i: usize| f64::from(heard[i + 1] - heard[i]);
        for i in 0..heard.len() - 1 {
            let at = first + 200 + i;
            let expected = expected(at + 1) - expected(at);
            assert!((step(i) - expected).abs() < 0.01, "{project:?}: {at}");
        }
    }

    let (player, _) = null_player();
    let folder = dir.path().join("Out");
    let file = drag(
        &player,
        &folder,
        &path,
        TempoChange::repitch(120.0, 125.0).unwrap(),
    );
    let (_, samples) = read_wav(&file);
    assert_eq!(samples.len(), bars(16.0, 125.0) * 2);
    let off = worst(&left(&samples), tone(9000.0, bars(16.0, 125.0)));
    assert!(off < 2e-3, "off by {off}");
    assert!(
        player.renders().bytes() < 500_000,
        "long loops are not kept"
    );
}

#[test]
fn a_long_loop_started_in_the_middle_has_the_frames_of_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    let frames = bars(16.0, 120.0);
    write_wav(&path, 1, frames, |i, _| {
        0.5 * (i as f32 % 44.1 / 44.1 * std::f32::consts::TAU).sin()
    });
    for project in [125.0, 113.7, 97.31, 120.0] {
        let (player, probe) = null_player();
        let change = TempoChange::repitch(120.0, project).unwrap();
        let file = drag(&player, &dir.path().join("Out"), &path, change);
        let (_, samples) = read_wav(&file);
        for start in [0.0, 0.001, 0.1234, 0.5, 0.876, 0.999] {
            let started = player.play_as(&path, start, heard(120.0, project, true));
            let at = started.unwrap().unwrap().at;
            let case = format!("{start} at {project}");
            assert!((at - start).abs() < 1e-5, "{case}: {at}");
            let first = (at * samples.len() as f64).round() as usize;
            let off = probe
                .pull(1500)
                .iter()
                .zip(samples.iter().cycle().skip(first))
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(off < 1e-4, "{case}: off by {off}");
        }
    }
}

#[test]
fn a_change_after_the_end_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let short = dir.path().join("loop.wav");
    let longer = dir.path().join("cut.wav");
    write_wav(&short, 2, bars(1.0, 120.0), hits(120.0));
    write_wav(&longer, 2, bars(1.0, 120.0) + 400, hits(120.0));
    for path in [&short, &longer] {
        for before in [Heard::default(), heard(120.0, 100.0, false)] {
            // The null output still counts as playing, like a device that has
            // taken the last samples but not played them yet.
            let (player, probe) = null_player();
            player.play_as(path, 0.5, before).unwrap();
            probe.pull(usize::MAX);
            for repeat in [true, false] {
                let change = player.change(path, heard(120.0, 110.0, repeat));
                assert_eq!(change.unwrap(), None);
            }
            assert_eq!(probe.snapshot().plays.len(), 1);
        }
    }
}

#[test]
fn preparing_ends_when_it_is_not_needed_any_more() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    write_wav(&path, 2, bars(60.0, 120.0), |_, _| 0.1);
    let change = TempoChange::repitch(120.0, 125.0).unwrap();
    let ends: [fn(&Player); 2] = [|p| p.stop().unwrap(), Player::cancel_prepare];
    for end in ends {
        let (player, _) = null_player();
        std::thread::scope(|scope| {
            let work = scope.spawn(|| player.prepare(&path, &change));
            // Again and again, because the first may come before it has begun.
            while !work.is_finished() {
                std::thread::sleep(Duration::from_millis(1));
                end(&player);
            }
            work.join().unwrap().unwrap();
        });
        assert_eq!(player.renders().bytes(), 0, "it ran to the end");
    }
}

#[test]
fn a_change_goes_on_from_the_same_musical_position() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    write_wav(&path, 2, bars(2.0, 130.0), hits(130.0));
    let (player, probe) = null_player();
    // Nothing is playing, so there is nothing to change.
    assert_eq!(
        player.change(&path, heard(130.0, 128.0, true)).unwrap(),
        None
    );
    assert!(probe.snapshot().plays.is_empty());

    player
        .play_as(&path, 0.0, heard(130.0, 128.0, true))
        .unwrap();
    // Two and a quarter times through.
    probe.pull(bars(2.0, 128.0) * 2 * 9 / 4);
    let started = player.change(&path, heard(130.0, 100.0, true)).unwrap();
    let started = started.unwrap();
    assert!((started.at - 0.25).abs() < 1e-4, "{started:?}");
    let length = bars(2.0, 100.0);
    let first = onsets(&left(&probe.pull(length)))[0];
    assert!(first <= 3, "the third beat comes {first} frames late");

    let as_it_is = player.change(&path, Heard::default()).unwrap().unwrap();
    assert!((as_it_is.at - 0.75).abs() < 1e-4, "{as_it_is:?}");
    let rest = probe.pull(usize::MAX).len() / 2;
    assert!(rest.abs_diff(bars(2.0, 130.0) / 4) <= 3, "{rest}");

    // Another sample plays by now.
    let other = dir.path().join("other.wav");
    write_wav(&other, 1, 1000, |_, _| 0.1);
    player.play(&other).unwrap();
    assert_eq!(player.change(&path, Heard::default()).unwrap(), None);
    assert_eq!(player.state().unwrap().playing, Some(other));
}

#[test]
fn only_the_latest_request_is_heard() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    let other = dir.path().join("other.wav");
    write_wav(&path, 2, bars(8.0, 130.0), hits(130.0));
    write_wav(&other, 1, 1000, |_, _| 0.1);
    let (player, probe) = null_player();
    let slow = |project: f64| {
        let (player, path) = (player.clone(), path.clone());
        let (started, running) = std::sync::mpsc::channel();
        let done = std::thread::spawn(move || {
            started.send(()).unwrap();
            player
                .play_as(&path, 0.5, heard(130.0, project, true))
                .unwrap()
        });
        running.recv().unwrap();
        std::thread::sleep(Duration::from_millis(10));
        done
    };
    // A tempo typed quickly; the last one is changed while it is rendered.
    let typed: Vec<_> = [100.0, 101.0, 102.0].map(slow).into();
    let last = player.change(&path, heard(130.0, 103.0, true)).unwrap();
    assert_eq!(last.map(|s| s.at), Some(0.5));
    for t in typed {
        assert_eq!(t.join().unwrap(), None);
    }
    assert_eq!(probe.snapshot().plays.len(), 1);

    // Another sample, and a stop, during a render.
    let render = slow(110.0);
    player.play(&other).unwrap();
    assert_eq!(render.join().unwrap(), None);
    assert_eq!(player.state().unwrap().playing, Some(other));
    let render = slow(111.0);
    player.stop().unwrap();
    assert_eq!(render.join().unwrap(), None);
    assert_eq!(player.state().unwrap().playing, None);
}

#[test]
fn a_dragged_file_holds_what_is_heard() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Break 130bpm.wav");
    write_wav(&path, 2, bars(2.0, 130.0), hits(130.0));
    let before = std::fs::read(&path).unwrap();
    let (player, probe) = null_player();
    player
        .play_as(&path, 0.0, heard(130.0, 128.0, false))
        .unwrap();
    let folder = dir.path().join("Out");
    let change = TempoChange::repitch(130.0, 128.0).unwrap();
    let file = drag(&player, &folder, &path, change);
    assert_eq!(file, folder.join("Break 130bpm [128 BPM].wav"));
    let (spec, samples) = read_wav(&file);
    assert_eq!((spec.channels, spec.sample_rate), (2, RATE));
    assert_eq!(spec.sample_format, hound::SampleFormat::Float);
    assert!(samples == probe.pull(usize::MAX));
    assert_eq!(std::fs::read(&path).unwrap(), before);

    // The same again uses the same file, also after a restart.
    let written = std::fs::metadata(&file).unwrap().modified().unwrap();
    assert_eq!(drag(&player, &folder, &path, change), file);
    assert_eq!(drag(&null_player().0, &folder, &path, change), file);
    assert_eq!(
        std::fs::metadata(&file).unwrap().modified().unwrap(),
        written
    );
    assert_eq!(names(&folder), ["Break 130bpm [128 BPM].wav"]);
}

#[test]
fn no_file_is_replaced_and_equal_names_do_not_collide() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("Out");
    let change = TempoChange::repitch(120.0, 128.0).unwrap();
    let loops: Vec<(PathBuf, TempoChange)> = (0..6)
        .map(|i| {
            let pack = dir.path().join(format!("pack {i}"));
            std::fs::create_dir(&pack).unwrap();
            let path = pack.join("loop.wav");
            write_wav(&path, 1, bars(1.0, 120.0), move |_, _| i as f32 / 10.0);
            (path, change)
        })
        .collect();
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("loop [128 BPM].wav"), "mine").unwrap();
    std::fs::create_dir(folder.join("loop [128 BPM] 2.wav")).unwrap();
    let (player, _) = null_player();
    let files = render_files(player.renders(), &folder, &loops, &|| false).unwrap();
    for (i, file) in files.iter().enumerate() {
        let (_, samples) = read_wav(file.as_ref().unwrap());
        assert!((samples[5000] - i as f32 / 10.0).abs() < 1e-3, "{i}");
    }
    let expected: Vec<String> = std::iter::once("loop [128 BPM].wav".to_string())
        .chain((2..=8).map(|n| format!("loop [128 BPM] {n}.wav")))
        .collect();
    let mut found = names(&folder);
    found.sort_by_key(|n| n.len());
    assert_eq!(found, expected);
    let mine = std::fs::read_to_string(folder.join("loop [128 BPM].wav")).unwrap();
    assert_eq!(mine, "mine");

    // A changed original is another loop.
    write_wav(&loops[0].0, 1, bars(1.0, 120.0) + 5, |_, _| 0.9);
    let changed = drag(&player, &folder, &loops[0].0, change);
    assert_eq!(changed, folder.join("loop [128 BPM] 9.wav"));
}

#[test]
fn a_cancelled_or_failed_drag_leaves_no_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    let junk = dir.path().join("junk.wav");
    write_wav(&path, 2, bars(16.0, 120.0), hits(120.0));
    std::fs::write(&junk, "no audio").unwrap();
    let change = TempoChange::repitch(120.0, 128.0).unwrap();
    let folder = dir.path().join("Out");
    let (player, _) = null_player();
    let loops = [(path.clone(), change), (junk, change)];
    let asked = AtomicUsize::new(0);
    let cancel = || asked.fetch_add(1, Ordering::Relaxed) > 400;
    let cancelled = render_files(player.renders(), &folder, &loops, &cancel);
    assert!(matches!(cancelled, Err(PlayerError::Cancelled)));
    assert!(names(&folder).is_empty(), "{:?}", names(&folder));

    // One that cannot be read does not hold up the others.
    let files = render_files(player.renders(), &folder, &loops, &|| false).unwrap();
    assert!(files[0].is_ok() && matches!(files[1], Err(PlayerError::Analyze(_))));

    // A missing music folder is created, but not the drive it is on.
    let new = dir.path().join("Music").join("Out");
    let files = render_files(player.renders(), &new, &loops[..1], &|| false).unwrap();
    assert!(files[0]
        .as_ref()
        .is_ok_and(|f| f.starts_with(&new) && f.is_file()));
    let nowhere = dir.path().join("No Drive").join("Music").join("Out");
    let error = render_files(player.renders(), &nowhere, &loops, &|| false).unwrap_err();
    let error = error.to_string();
    let missing = Path::new("No Drive").join("Music");
    let expected = format!("{} does not exist", missing.display());
    assert!(error.contains(&expected), "{error}");
    assert!(!dir.path().join("No Drive").exists());
}

#[test]
fn few_renders_are_kept_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("loop.wav");
    // 16 seconds, about 5.6 MB each.
    write_wav(&first, 2, bars(8.0, 120.0), |_, _| 0.5);
    let (player, _) = null_player();
    let change = TempoChange::repitch(120.0, 120.0).unwrap();
    for i in 0..20 {
        let path = dir.path().join(format!("{i}.wav"));
        std::fs::copy(&first, &path).unwrap();
        player.prepare(&path, &change).unwrap();
        assert!(player.renders().bytes() <= 64 * 1024 * 1024);
    }
    assert!(player.renders().bytes() > 40 * 1024 * 1024);
}

/// Render times, for `cargo test --release -- --ignored --nocapture times`.
#[test]
#[ignore]
fn render_times() {
    let dir = tempfile::tempdir().unwrap();
    for (secs, count) in [(2.0, 1.0), (8.0, 4.0), (29.9, 15.0), (120.0, 60.0)] {
        let path = dir.path().join(format!("{secs}.wav"));
        let bpm = count * 240.0 / secs;
        write_wav(&path, 2, bars(count, bpm), hits(bpm));
        let mut times = Vec::new();
        for i in 0..5 {
            let (player, _) = null_player();
            let start = Instant::now();
            player.play(&path).unwrap();
            let plain = start.elapsed();
            let start = Instant::now();
            player
                .play_as(&path, 0.0, heard(bpm, bpm * 1.02 + f64::from(i), true))
                .unwrap();
            let first = start.elapsed();
            let start = Instant::now();
            player
                .play_as(&path, 0.0, heard(bpm, bpm * 1.02 + f64::from(i), true))
                .unwrap();
            let again = start.elapsed();
            let start = Instant::now();
            let change = TempoChange::repitch(bpm, bpm * 1.02 + f64::from(i)).unwrap();
            drag(&player, &dir.path().join("Out"), &path, change);
            times.push([plain, first, again, start.elapsed()].map(|t| t.as_secs_f64() * 1e3));
        }
        times.sort_by(|a, b| a[1].total_cmp(&b[1]));
        println!(
            "{secs} s: plain, first, again, file in ms: {:.1?}",
            times[2]
        );
    }
}

fn stretched(loop_bpm: f64, project_bpm: f64, repeat: bool) -> Heard {
    Heard {
        change: Some(TempoChange::stretch(loop_bpm, project_bpm).unwrap()),
        repeat,
    }
}

/// How often one channel rises through zero in a second.
fn pitch(samples: &[f32]) -> f64 {
    let rises = samples.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0);
    rises.count() as f64 * f64::from(RATE) / samples.len() as f64
}

/// The loudest frame within 12 ms of `at`, which may lie before the start.
fn peak_near(samples: &[f32], at: usize) -> usize {
    let around = RATE as usize * 12 / 1000;
    (at.saturating_sub(around)..(at + around).min(samples.len()))
        .max_by(|a, b| samples[*a].abs().total_cmp(&samples[*b].abs()))
        .unwrap()
}

#[test]
fn stretched_hits_stay_on_the_beats_and_the_length_is_exact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    for (count, bpm, project, target, longer) in [
        (2.0, 130.0, 128.0, 128.0, 0.0),
        (4.0, 92.5, 100.3, 100.3, 0.0),
        (2.0, 85.0, 174.0, 87.0, 0.0),
        (1.0, 120.0, 90.0, 90.0, 0.0),
        (2.0, 120.0, 160.0, 160.0, 0.0),
        (2.0, 120.0, 132.0, 132.0, 0.008),
        (2.0, 120.0, 132.0, 132.0, -0.008),
    ] {
        let case = format!("{count} bars at {bpm} in {project}, {longer}");
        let frames = (bars(count, bpm) as f64 * (1.0 + longer)) as usize;
        write_wav(&path, 2, frames, hits(bpm));
        let (player, probe) = null_player();
        let started = player.play_as(&path, 0.0, stretched(bpm, project, false));
        let length = bars(count, target);
        let seconds = length as f64 / f64::from(RATE);
        assert_eq!(started.unwrap().unwrap().seconds, Some(seconds), "{case}");
        let samples = probe.pull(usize::MAX);
        assert_eq!(samples.len(), length * 2, "{case}");
        let left = left(&samples);
        for beat in 0..count as usize * 4 {
            let expected = (beat as f64 * 60.0 / target * f64::from(RATE)) as usize;
            let at = peak_near(&left, expected);
            let off = at.abs_diff(expected);
            assert!(off < 180, "{case}: beat {beat} is off by {off}");
            assert!(left[at].abs() > 0.5, "{case}: beat {beat}: {}", left[at]);
        }
        for (i, frame) in samples.chunks(2).enumerate() {
            let expected = frame[0] * -0.4 / 0.9;
            assert!((frame[1] - expected).abs() < 1e-3, "{case}: {i} {frame:?}");
        }
    }
}

#[test]
fn stretching_keeps_the_pitch_and_goes_on_through_the_loop_point() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tone.wav");
    let frames = bars(2.0, 130.0);
    let step = std::f64::consts::TAU * 1600.0 / frames as f64;
    write_wav(&path, 1, frames, |i, _| {
        (0.5 * (step * i as f64).sin()) as f32
    });
    let hertz = 1600.0 * f64::from(RATE) / frames as f64;
    for project in [110.0, 128.0, 150.0] {
        let (player, probe) = null_player();
        player
            .play_as(&path, 0.0, stretched(130.0, project, true))
            .unwrap();
        let length = bars(2.0, project);
        let samples = probe.pull(length * 2);
        assert!(samples[..length] == samples[length..]);
        let heard = pitch(&samples[..length]);
        assert!((heard / hertz - 1.0).abs() < 0.002, "{heard} for {hertz}");
        // No step anywhere that is larger than those of the tone.
        let most = samples.windows(2).map(|w| (w[1] - w[0]).abs());
        let most = f64::from(most.fold(0.0, f32::max));
        assert!(most < 0.5 * step * 1.25, "{project}: a step of {most}");
        let quiet = samples
            .chunks(441)
            .map(|c| c.iter().fold(0.0f32, |m, s| m.max(s.abs())));
        let quiet = quiet.fold(1.0, f32::min);
        assert!(quiet > 0.2, "{project}: a gap of {quiet}");
    }
}

#[test]
fn a_stretched_one_shot_does_not_hear_its_start_at_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hit.wav");
    write_wav(&path, 1, 94_000, |i, _| {
        (0.9 * (-(i as f64) / 2000.0).exp() * (i as f64 * 0.05).cos()) as f32
    });
    let (player, probe) = null_player();
    player
        .play_as(&path, 0.0, stretched(70.0, 80.0, false))
        .unwrap();
    let samples = probe.pull(usize::MAX);
    assert_eq!(samples.len(), 82_250);
    assert!(samples[..400].iter().any(|s| s.abs() > 0.6));
    let end = samples[80_000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(end < 1e-3, "{end}");

    // Also when it happens to be whole bars long.
    let frames = bars(1.0, 120.0);
    write_wav(&path, 1, frames, |i, _| {
        (0.9 * (-(i as f64) / 2000.0).exp() * (i as f64 * 0.05).cos()) as f32
    });
    for project in [100.0, 130.0] {
        let change = TempoChange::stretch(120.0, project).unwrap();
        let end = |one_shot| {
            let heard = Heard {
                change: Some(change.of_one_shot(one_shot)),
                repeat: false,
            };
            player.play_as(&path, 0.0, heard).unwrap();
            let samples = probe.pull(usize::MAX);
            assert_eq!(samples.len(), bars(1.0, project));
            let last = &samples[samples.len() - 2000..];
            last.iter().fold(0.0f32, |m, s| m.max(s.abs()))
        };
        assert!(end(true) < 1e-3, "{project}: {}", end(true));
        assert!(end(false) > 0.1, "a loop leads into its start");
    }

    for frames in [0, 1, 50] {
        write_wav(&path, 2, frames, |_, _| 0.5);
        let started = player.play_as(&path, 0.0, stretched(130.0, 104.0, true));
        started.unwrap();
        let expected = if frames == 0 { 0 } else { 1000 };
        assert_eq!(probe.pull(1000).len(), expected, "{frames} frames");
    }
}

#[test]
fn a_long_stretched_loop_is_the_same_streamed_and_dragged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    // 32 seconds.
    write_wav(&path, 1, bars(16.0, 120.0), hits(120.0));
    let folder = dir.path().join("Out");
    for project in [126.0, 97.31] {
        let (player, probe) = null_player();
        let change = TempoChange::stretch(120.0, project).unwrap();
        let file = drag(&player, &folder, &path, change);
        let name = file.file_name().unwrap().to_str().unwrap();
        assert_eq!(name, format!("long stretched [{project} BPM].wav"));
        let (_, samples) = read_wav(&file);
        assert_eq!(samples.len(), bars(16.0, project));
        let beat = 60.0 / project * f64::from(RATE);
        for i in 0..64 {
            let expected = (f64::from(i) * beat) as usize;
            let off = peak_near(&samples, expected).abs_diff(expected);
            assert!(off < 180, "{project}: beat {i} is off by {off}");
        }
        player
            .play_as(&path, 0.0, stretched(120.0, project, true))
            .unwrap();
        assert!(probe.pull(4000) == samples[..4000]);
        // From the middle it begins at the right place.
        for start in [0.004, 0.1234, 0.5, 0.876, 0.999] {
            let started = player.play_as(&path, start, stretched(120.0, project, true));
            let at = started.unwrap().unwrap().at;
            assert!((at - start).abs() < 1e-5, "{start} at {project}: {at}");
            let heard = pull_streamed(&player, &probe, 1, beat as usize * 2);
            let first = at * samples.len() as f64;
            let next = ((first / beat).ceil() * beat - first) as usize;
            let off = peak_near(&heard, next).abs_diff(next);
            assert!(off < 180, "{start} at {project}: off by {off}");
        }
    }
}

#[test]
fn stretching_gives_the_same_file_every_time() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    write_wav(&path, 1, bars(4.0, 170.0), hits(170.0));
    let folder = dir.path().join("Out");
    for _ in 0..2 {
        // A new player has nothing rendered yet.
        let (player, _) = null_player();
        let change = TempoChange::stretch(170.0, 40.0).unwrap();
        drag(&player, &folder, &path, change);
    }
    assert_eq!(names(&folder), ["loop stretched [40 BPM].wav"]);
}

#[test]
fn stretching_survives_damaged_and_odd_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.wav");
    write_wav(&path, 1, 100_000, |i, _| {
        if i == 30_000 {
            1e30
        } else {
            0.3 * (i as f32 * 0.1).sin()
        }
    });
    let (player, probe) = null_player();
    player
        .play_as(&path, 0.0, stretched(120.0, 110.0, false))
        .unwrap();
    let samples = probe.pull(usize::MAX);
    assert!(samples.iter().all(|s| s.is_finite()));
    assert!(samples[samples.len() - 5000..]
        .iter()
        .any(|s| s.abs() > 0.1));

    // What was before a silence is not heard after it, however fast it gets.
    let second = RATE as usize;
    write_wav(&path, 1, second * 5, |i, _| {
        let on = i < second || i >= second * 4;
        if on {
            0.5 * (i as f32 * 0.1).sin()
        } else {
            0.0
        }
    });
    for project in [170.0, 250.0] {
        let change = TempoChange::stretch(21.0, project).unwrap();
        let times = 21.0 / change.target_bpm();
        player
            .play_as(&path, 0.0, stretched(21.0, project, false))
            .unwrap();
        let samples = probe.pull(usize::MAX);
        let at = |seconds: f64| (seconds * times * f64::from(RATE)) as usize;
        let silence = &samples[at(1.0) + 3500..at(4.0) - 3500];
        let loudest = silence.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(loudest < 0.01, "{project}: {loudest}");
    }

    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 30,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(&path, spec).unwrap();
    for _ in 0..100 {
        w.write_sample(0.1f32).unwrap();
    }
    w.finalize().unwrap();
    let odd = player.play_as(&path, 0.0, stretched(120.0, 110.0, false));
    assert!(odd.unwrap_err().to_string().contains("cannot be stretched"));
}

/// A hit on every beat, each this many seconds off it.
fn loose(bpm: f64, off: &'static [f64]) -> impl Fn(usize, usize) -> f32 {
    move |frame, channel| {
        let beat = 60.0 / bpm * f64::from(RATE);
        let nearest = (frame as f64 / beat) as usize;
        let starts = (nearest.saturating_sub(1)..=nearest + 1)
            .map(|i| i as f64 * beat + off[i % off.len()] * f64::from(RATE));
        let since = starts
            .map(|start| frame as f64 - start)
            .filter(|since| *since >= 0.0)
            .fold(f64::MAX, f64::min);
        let burst = (-since / 60.0).exp() * (since * 0.3).cos();
        (burst * if channel == 0 { 0.9 } else { -0.4 }) as f32
    }
}

#[test]
fn quantized_hits_are_on_the_beat_in_every_mode_and_in_the_dragged_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Loose 120bpm.wav");
    let off = &[0.0, 0.03, -0.025, 0.018];
    write_wav(&path, 2, bars(2.0, 120.0), loose(120.0, off));
    let before = std::fs::read(&path).unwrap();
    let marks = hits_of(&path).unwrap();
    assert_eq!(marks.len(), 8, "{marks:?}");
    assert!((marks[1] - 0.53 / 4.0).abs() < 0.001, "{marks:?}");

    let quantize = Quantize::new(Line::Quarter, 100).ok();
    let (player, probe) = null_player();
    let folder = dir.path().join("Out");
    for (change, bpm, name) in [
        (TempoChange::original(120.0), 120.0, "[120 BPM]"),
        (TempoChange::repitch(120.0, 128.0), 128.0, "[128 BPM]"),
        (
            TempoChange::stretch(120.0, 100.0),
            100.0,
            "stretched [100 BPM]",
        ),
    ] {
        let change = change.unwrap().quantized(quantize);
        let heard = Heard {
            change: Some(change),
            repeat: false,
        };
        player.play_as(&path, 0.0, heard).unwrap();
        let samples = probe.pull(usize::MAX);
        assert_eq!(samples.len(), bars(2.0, bpm) * 2);
        let beat = 60.0 / bpm * f64::from(RATE);
        let mut found = onsets(&left(&samples));
        // Stretched, the end of a loop already leads into its start.
        found.retain(|at| *at < bars(2.0, bpm) - 441);
        assert_eq!(found.len(), 8, "{name}: {found:?}");
        for (i, at) in found.iter().enumerate() {
            let ms = (*at as f64 - i as f64 * beat) / 44.1;
            // Stretching spreads a hit a little.
            assert!(ms.abs() < 12.0, "{name}, beat {i}: {ms} ms");
        }
        let file = drag(&player, &folder, &path, change);
        let name = format!("Loose 120bpm quantized 1-4 {name}.wav");
        assert_eq!(file, folder.join(name));
        assert!(read_wav(&file).1 == samples);
    }
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn a_long_loop_is_not_quantized() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.wav");
    let frames = bars(16.0, 120.0);
    write_wav(&path, 1, frames, loose(120.0, &[0.0, 0.03]));
    assert_eq!(hits_of(&path).unwrap(), Vec::<f64>::new());
    let quantize = Quantize::new(Line::Quarter, 100).ok();
    let (player, probe) = null_player();
    let heard = Heard {
        change: Some(TempoChange::original(120.0).unwrap().quantized(quantize)),
        repeat: false,
    };
    player.play_as(&path, 0.0, heard).unwrap();
    let samples = pull_streamed(&player, &probe, 1, frames);
    assert!(samples == read_wav(&path).1);
}
