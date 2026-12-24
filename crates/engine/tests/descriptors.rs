//! U5 descriptor tests against synthetic fixtures with known values.

mod fixtures;

use engine::analyze::{analyze_descriptors, decode_mono, AnalyzeError, Descriptors, MonoDecoder};
use fixtures::{expected, fixtures, LOOPS};

fn analyze(name: &str) -> Descriptors {
    let path = fixtures().path(name);
    analyze_descriptors(&path).unwrap_or_else(|e| panic!("analyze {name}: {e}"))
}

/// Relationship between an estimated tempo and the ground truth.
#[derive(Debug, PartialEq)]
enum TempoMatch {
    Exact,
    HalfTime,
    DoubleTime,
    Miss,
}

fn tempo_match(estimate: f64, truth: f64) -> TempoMatch {
    if (estimate - truth).abs() <= 2.0 {
        TempoMatch::Exact
    } else if (estimate - truth / 2.0).abs() <= 1.0 {
        TempoMatch::HalfTime
    } else if (estimate - truth * 2.0).abs() <= 4.0 {
        TempoMatch::DoubleTime
    } else {
        TempoMatch::Miss
    }
}

#[test]
fn kick_is_one_shot_with_high_confidence_and_no_bpm() {
    let d = analyze("kick.wav");
    assert!(
        (d.duration_secs - 1.0).abs() < 0.01,
        "duration {}",
        d.duration_secs
    );
    assert_eq!(d.is_loop, Some(false), "kick classified as loop: {d:?}");
    let conf = d.loop_confidence.expect("loop confidence");
    assert!(conf > 0.8, "one-shot confidence {conf} <= 0.8");
    assert!(d.bpm.is_none(), "one-shot must not get a BPM: {:?}", d.bpm);
    assert!(d.key.is_none(), "one-shot must not get a key: {:?}", d.key);
}

#[test]
fn drum_loop_120_is_loop_with_bpm_within_2() {
    let d = analyze("drum_loop_120.wav");
    assert_eq!(d.is_loop, Some(true), "loop misclassified: {d:?}");
    let bpm = d.bpm.expect("loop must get a BPM");
    let m = tempo_match(bpm, 120.0);
    assert_ne!(
        m,
        TempoMatch::Miss,
        "bpm {bpm} not within 2 of 120 (or half/double)"
    );
    if m != TempoMatch::Exact {
        eprintln!("FLAG: drum_loop_120 estimated {bpm:.2} BPM ({m:?})");
    }
    assert!(d.bpm_confidence.is_some(), "bpm confidence must be stored");
}

#[test]
fn pad_loop_key_is_c_major_or_a_minor() {
    let d = analyze("pad_c_major.wav");
    assert_eq!(d.is_loop, Some(true), "pad misclassified: {d:?}");
    let key = d.key.clone().expect("loop must get a key");
    assert!(
        expected("pad_c_major.wav").key.contains(&key.as_str()),
        "key {key} not in {:?}",
        expected("pad_c_major.wav").key
    );
    assert!(d.key_confidence.is_some(), "key confidence must be stored");
}

#[test]
fn loop_fixture_accuracy_table() {
    let mut rows = Vec::new();
    let mut misses = Vec::new();
    for name in LOOPS {
        let d = analyze(name);
        let exp = expected(name);
        let bpm = d.bpm.unwrap_or(f64::NAN);
        let m = exp.bpm.map(|t| tempo_match(bpm, t));
        let key = d.key.clone().unwrap_or_else(|| "-".into());
        let key_ok = if exp.key.is_empty() {
            "n/a".to_string()
        } else {
            exp.key.contains(&key.as_str()).to_string()
        };
        rows.push(format!(
            "{:<20} {:>8} {:>8.2} {:>6.2} {:<11} {:<5} {:<6} {:>6.2} {:>5.2}",
            name,
            exp.bpm
                .map(|b| format!("{b:.1}"))
                .unwrap_or_else(|| "-".into()),
            bpm,
            d.bpm_confidence.unwrap_or(f64::NAN),
            m.as_ref()
                .map(|m| format!("{m:?}"))
                .unwrap_or_else(|| "-".into()),
            key,
            key_ok,
            d.key_confidence.unwrap_or(f64::NAN),
            d.loop_confidence.unwrap_or(f64::NAN),
        ));
        if matches!(m, Some(TempoMatch::Miss)) || key_ok == "false" || d.is_loop != Some(true) {
            misses.push(name.to_string());
        }
    }
    eprintln!("\nLoop fixture accuracy");
    eprintln!(
        "{:<20} {:>8} {:>8} {:>6} {:<11} {:<5} {:<6} {:>6} {:>5}",
        "fixture", "exp_bpm", "bpm", "conf", "match", "key", "key_ok", "kconf", "lconf"
    );
    for r in &rows {
        eprintln!("{r}");
    }
    assert!(misses.is_empty(), "loop fixtures with misses: {misses:?}");
}

#[test]
fn minus_14_lufs_tone_measures_within_half_lu() {
    let d = analyze("tone_minus14.wav");
    let lufs = d.loudness_lufs.expect("loudness");
    assert!(
        (lufs + 14.0).abs() <= 0.5,
        "loudness {lufs} not within 0.5 LU of -14"
    );
    let tp = d.true_peak_dbtp.expect("true peak");
    let expected_tp = 20.0 * f64::from(fixtures::sine_amplitude_for_lufs(-14.0)).log10();
    assert!(
        (tp - expected_tp).abs() < 0.5,
        "true peak {tp} vs expected {expected_tp}"
    );

    // A stereo file with identical channels must measure the same (downmix must not halve it).
    let s = analyze("tone_minus14_stereo.wav");
    let lufs_stereo = s.loudness_lufs.expect("loudness");
    assert!(
        (lufs_stereo - lufs).abs() <= 0.5,
        "stereo {lufs_stereo} vs mono {lufs}"
    );
}

#[test]
fn a_clip_shorter_than_one_loudness_block_measures_as_if_silence_followed() {
    let dir = tempfile::tempdir().unwrap();
    let analyze = |samples: &[f32]| {
        let path = dir.path().join("clip.wav");
        fixtures::write_wav(&path, fixtures::RATE, samples);
        analyze_descriptors(&path).unwrap()
    };
    let tone = |ms: u32| fixtures::sine(997.0, 0.6, f64::from(ms) / 1000.0, fixtures::RATE);
    let block = analyze(&tone(400)).loudness_lufs.expect("one full block");
    for ms in [5, 50, 100, 399] {
        let short = analyze(&tone(ms));
        let lufs = short
            .loudness_lufs
            .unwrap_or_else(|| panic!("{ms} ms: none"));
        // The energy of the clip spread over the 400 ms block.
        let expected = block + 10.0 * (f64::from(ms) / 400.0).log10();
        assert!((lufs - expected).abs() < 0.3, "{ms} ms: {lufs}, {expected}");

        let mut padded = tone(ms);
        padded.resize(fixtures::RATE as usize * 4 / 10, 0.0);
        assert_eq!(Some(lufs), analyze(&padded).loudness_lufs, "{ms} ms");
        assert!((short.duration_secs - f64::from(ms) / 1000.0).abs() < 1e-3);
    }
    assert_eq!(analyze(&vec![0.0; 4410]).loudness_lufs, None, "silence");
}

#[test]
fn white_noise_is_brighter_than_200hz_sine() {
    let noise = analyze("noise.wav");
    let sine = analyze("sine200.wav");
    let (bn, bs) = (
        noise.brightness.expect("noise brightness"),
        sine.brightness.expect("sine brightness"),
    );
    assert!(bn > bs, "noise brightness {bn} <= sine brightness {bs}");
    assert!(
        (0.0..=100.0).contains(&bn) && (0.0..=100.0).contains(&bs),
        "brightness out of 0-100: {bn} {bs}"
    );
    assert!(
        bs < 40.0,
        "200 Hz sine brightness {bs} should sit low on the scale"
    );
    assert!(
        bn > 60.0,
        "white noise brightness {bn} should sit high on the scale"
    );
}

#[test]
fn non_44k_source_is_resampled_for_descriptors() {
    let a = analyze("sine200.wav");
    let b = analyze("sine200_48k.wav");
    assert_eq!(b.sample_rate, 48_000);
    assert!(
        (b.duration_secs - 2.0).abs() < 0.01,
        "duration {}",
        b.duration_secs
    );
    let (ba, bb) = (a.brightness.unwrap(), b.brightness.unwrap());
    assert!(
        (ba - bb).abs() < 3.0,
        "brightness differs across sample rates: {ba} vs {bb}"
    );
}

#[test]
fn a_wav_that_ends_early_is_analyzed_as_far_as_it_goes() {
    let path = fixtures().path("truncated.wav");
    let whole = analyze("tone_minus14.wav");
    let part = analyze("truncated.wav");
    let share = part.duration_secs / whole.duration_secs;
    assert!((share - 0.4).abs() < 0.01, "{share}");
    assert!((part.loudness_lufs.unwrap() - whole.loudness_lufs.unwrap()).abs() < 0.5);
    // The waveform and the start point go by the declared length.
    let declared = MonoDecoder::open(&path).unwrap().declared_frames().unwrap();
    let frames = decode_mono(&path, None).unwrap().samples.len() as u64;
    assert_eq!(declared, frames);
}

#[test]
fn ten_minute_file_yields_duration_and_loudness_in_bounded_memory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ten_minutes.wav");
    let amp = fixtures::sine_amplitude_for_lufs(-20.0);
    fixtures::write_long_wav(&path, 44_100, 600.0, 997.0, amp);

    // Peak RSS is process-wide and the other tests run concurrently, so the
    // measurement happens in a child process running only `ten_minute_memory_child`.
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "ten_minute_memory_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("TEN_MINUTE_WAV", &path)
        .output()
        .expect("spawn child test");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "child failed:\n{stdout}\n{stderr}");
    let value = |key: &str| -> f64 {
        stderr
            .lines()
            .find_map(|l| {
                l.strip_prefix(key)
                    .and_then(|v| v.trim().parse::<f64>().ok())
            })
            .unwrap_or_else(|| panic!("missing {key} in child output:\n{stderr}"))
    };
    let duration = value("DURATION_SECS=");
    let lufs = value("LUFS=");
    let peak_mb = value("PEAK_RSS_MB=");
    assert!((duration - 600.0).abs() < 0.01, "duration {duration}");
    assert!((lufs + 20.0).abs() <= 0.5, "loudness {lufs}");

    // The ceiling is set by the fixed analysis windows, not by file length: the 60 s
    // descriptor window is ~11 MB of f32 and stratum-dsp's tempo/key stages peak at
    // roughly 150 MB for their 24 s cap. A pipeline that loaded the whole file would
    // add another ~106 MB of f32 mono (twice that for stereo) on top of that.
    eprintln!("ten-minute analysis peak RSS: {peak_mb:.1} MB");
    assert!(peak_mb < 256.0, "peak RSS {peak_mb:.1} MB");
}

/// Child half of `ten_minute_file_yields_duration_and_loudness_in_bounded_memory`.
#[test]
#[ignore = "spawned by the ten-minute memory test"]
fn ten_minute_memory_child() {
    let path = std::env::var_os("TEN_MINUTE_WAV").expect("TEN_MINUTE_WAV");
    let d = analyze_descriptors(std::path::Path::new(&path)).expect("analyze long file");
    eprintln!("DURATION_SECS={}", d.duration_secs);
    eprintln!("LUFS={}", d.loudness_lufs.unwrap_or(f64::NAN));
    eprintln!(
        "PEAK_RSS_MB={}",
        fixtures::max_rss_bytes() as f64 / (1024.0 * 1024.0)
    );
}

#[test]
fn every_format_decodes_to_the_wav_duration_within_10ms() {
    let committed = fixtures::committed_dir();
    let reference = decode_mono(&committed.join("clip.wav"), None).expect("decode clip.wav");
    assert!(
        (reference.duration_secs - 1.0).abs() < 0.001,
        "reference {}",
        reference.duration_secs
    );

    let mut candidates: Vec<std::path::PathBuf> =
        ["clip.aiff", "clip.flac", "clip.m4a", "clip.caf", "clip.mp3"]
            .iter()
            .map(|n| committed.join(n))
            .filter(|p| p.exists())
            .collect();
    candidates.push(fixtures().path("clip_handrolled.aiff"));
    assert!(
        candidates
            .iter()
            .any(|p| p.extension().is_some_and(|e| e == "aiff")),
        "no AIFF fixture"
    );
    assert!(
        candidates
            .iter()
            .any(|p| p.extension().is_some_and(|e| e == "flac")),
        "no FLAC fixture"
    );

    for path in &candidates {
        let m =
            decode_mono(path, None).unwrap_or_else(|e| panic!("decode {}: {e}", path.display()));
        eprintln!(
            "{:<22} {:>6} Hz  {:.4} s",
            path.file_name().unwrap().to_string_lossy(),
            m.sample_rate,
            m.duration_secs
        );
        assert!(
            (m.duration_secs - reference.duration_secs).abs() <= 0.010,
            "{} duration {} differs from wav {}",
            path.display(),
            m.duration_secs,
            reference.duration_secs
        );
        let d =
            analyze_descriptors(path).unwrap_or_else(|e| panic!("analyze {}: {e}", path.display()));
        assert!((d.duration_secs - reference.duration_secs).abs() <= 0.010);
    }
}

#[test]
fn decode_mono_honours_max_seconds_and_downmixes() {
    let full = decode_mono(&fixtures().path("tone_minus14_stereo.wav"), None).unwrap();
    assert_eq!(full.sample_rate, 44_100);
    assert_eq!(full.samples.len(), 5 * 44_100);
    assert!((full.duration_secs - 5.0).abs() < 1e-6);
    let peak = full.samples.iter().fold(0f32, |m, s| m.max(s.abs()));
    let expect = fixtures::sine_amplitude_for_lufs(-14.0);
    assert!(
        (peak - expect).abs() < 0.01,
        "downmix peak {peak} vs {expect}"
    );

    let head = decode_mono(&fixtures().path("tone_minus14_stereo.wav"), Some(1.5)).unwrap();
    assert!(
        (head.samples.len() as f64 - 1.5 * 44_100.0).abs() < 4096.0,
        "got {}",
        head.samples.len()
    );
    assert!((head.duration_secs - 1.5).abs() < 0.1);
}

#[test]
fn descriptors_convert_to_the_store_shape() {
    let d = analyze("drum_loop_120.wav");
    let db = d.to_db();
    assert_eq!(db.bpm, d.bpm);
    assert_eq!(db.bpm_confidence, d.bpm_confidence);
    assert_eq!(db.key, d.key);
    assert_eq!(db.loudness_lufs, d.loudness_lufs);
    assert_eq!(db.true_peak, d.true_peak_dbtp);
    assert_eq!(db.brightness, d.brightness);
    assert_eq!(db.is_loop, d.is_loop);
    assert_eq!(db.loop_confidence, d.loop_confidence);
}

/// Regenerates `tests/fixtures/clip.wav`; `make_parity_fixtures.sh` runs this then encodes the rest.
#[test]
#[ignore = "fixture generator; run via make_parity_fixtures.sh"]
fn regenerate_parity_clip_wav() {
    fixtures::write_wav(
        &fixtures::committed_dir().join("clip.wav"),
        fixtures::RATE,
        &fixtures::parity_clip(),
    );
}

#[test]
fn missing_file_is_an_io_error() {
    let err = analyze_descriptors(std::path::Path::new("/nonexistent/sample.wav")).unwrap_err();
    assert!(matches!(err, AnalyzeError::Io { .. }), "{err:?}");
}
