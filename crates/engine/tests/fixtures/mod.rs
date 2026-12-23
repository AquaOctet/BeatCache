//! Synthetic audio fixtures for the descriptor tests.
//!
//! Every signal is generated deterministically at test time and written into a
//! per-test-binary temporary directory, so the repository only carries the
//! small pre-encoded format-parity files (see `README.md` in this directory
//! and `make_parity_fixtures.sh`). Expected values live in `EXPECTED` next to
//! the generators so the table can be reviewed alongside the synthesis.

#![allow(dead_code)]

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const RATE: u32 = 44_100;

/// Ground truth for every synthetic fixture.
pub struct Expected {
    pub name: &'static str,
    pub duration_secs: f64,
    pub is_loop: Option<bool>,
    pub bpm: Option<f64>,
    pub key: &'static [&'static str],
    pub lufs: Option<f64>,
}

pub const EXPECTED: &[Expected] = &[
    Expected {
        name: "kick.wav",
        duration_secs: 1.0,
        is_loop: Some(false),
        bpm: None,
        key: &[],
        lufs: None,
    },
    Expected {
        name: "drum_loop_120.wav",
        duration_secs: 4.0,
        is_loop: Some(true),
        bpm: Some(120.0),
        key: &[],
        lufs: None,
    },
    Expected {
        name: "drum_loop_95.wav",
        duration_secs: 4.0 * 120.0 / 95.0,
        is_loop: Some(true),
        bpm: Some(95.0),
        key: &[],
        lufs: None,
    },
    Expected {
        name: "pad_c_major.wav",
        duration_secs: 8.0,
        is_loop: Some(true),
        bpm: Some(120.0),
        key: &["C", "Am"],
        lufs: None,
    },
    Expected {
        name: "tone_minus14.wav",
        duration_secs: 5.0,
        is_loop: None,
        bpm: None,
        key: &[],
        lufs: Some(-14.0),
    },
    Expected {
        name: "noise.wav",
        duration_secs: 2.0,
        is_loop: None,
        bpm: None,
        key: &[],
        lufs: None,
    },
    Expected {
        name: "sine200.wav",
        duration_secs: 2.0,
        is_loop: None,
        bpm: None,
        key: &[],
        lufs: None,
    },
    Expected {
        name: "sine200_48k.wav",
        duration_secs: 2.0,
        is_loop: None,
        bpm: None,
        key: &[],
        lufs: None,
    },
];

/// Loop fixtures whose BPM / key are validated and printed as a table.
pub const LOOPS: &[&str] = &["drum_loop_120.wav", "drum_loop_95.wav", "pad_c_major.wav"];

pub fn expected(name: &str) -> &'static Expected {
    EXPECTED
        .iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("no expected entry for {name}"))
}

/// Amplitude of a 997 Hz sine that measures at `lufs` (a full-scale sine reads -3.01 LUFS).
pub fn sine_amplitude_for_lufs(lufs: f64) -> f32 {
    10f64.powf((lufs + 3.01) / 20.0) as f32
}

// ---------------------------------------------------------------------------
// Signal generators
// ---------------------------------------------------------------------------

struct Lcg(u64);

impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32 / (1u64 << 24) as f32) * 2.0 - 1.0
    }
}

pub fn sine(freq: f64, amp: f32, secs: f64, rate: u32) -> Vec<f32> {
    let n = (secs * rate as f64).round() as usize;
    (0..n)
        .map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin() as f32 * amp)
        .collect()
}

pub fn white_noise(amp: f32, secs: f64, rate: u32, seed: u64) -> Vec<f32> {
    let mut rng = Lcg(seed);
    let n = (secs * rate as f64).round() as usize;
    (0..n).map(|_| rng.next_f32() * amp).collect()
}

fn add_at(dst: &mut [f32], at: usize, src: &[f32]) {
    for (i, s) in src.iter().enumerate() {
        if let Some(d) = dst.get_mut(at + i) {
            *d += *s;
        }
    }
}

/// A kick-like burst: pitch sweep 160 -> 45 Hz with an exponential decay, silent after ~0.5 s.
pub fn kick(rate: u32, len_secs: f64) -> Vec<f32> {
    let n = (len_secs * rate as f64).round() as usize;
    let mut phase = 0.0f64;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let f = 45.0 + 115.0 * (-t / 0.04).exp();
            phase += 2.0 * std::f64::consts::PI * f / rate as f64;
            let env = (-t / 0.12).exp();
            (phase.sin() * env * 0.9) as f32
        })
        .collect()
}

fn hat(rate: u32, seed: u64) -> Vec<f32> {
    let mut rng = Lcg(seed);
    let n = (0.06 * rate as f64) as usize;
    let mut prev = 0.0f32;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let x = rng.next_f32();
            // crude high-pass: first difference
            let hp = x - prev;
            prev = x;
            (hp as f64 * (-t / 0.015).exp() * 0.35) as f32
        })
        .collect()
}

fn snare(rate: u32, seed: u64) -> Vec<f32> {
    let mut rng = Lcg(seed);
    let n = (0.2 * rate as f64) as usize;
    (0..n)
        .map(|i| {
            let t = i as f64 / rate as f64;
            let tone = (2.0 * std::f64::consts::PI * 190.0 * t).sin() * (-t / 0.05).exp();
            let noise = rng.next_f32() as f64 * (-t / 0.08).exp();
            ((0.5 * tone + 0.5 * noise) * 0.7) as f32
        })
        .collect()
}

/// A seamless two-bar 4/4 drum loop at `bpm`: kick on every beat, snare on 2 and 4, hats on eighths.
pub fn drum_loop(bpm: f64, rate: u32) -> Vec<f32> {
    let beat = 60.0 / bpm;
    let len = (8.0 * beat * rate as f64).round() as usize;
    let mut out = vec![0.0f32; len];
    let k = kick(rate, 0.4);
    let s = snare(rate, 7);
    for b in 0..8 {
        let at = (b as f64 * beat * rate as f64).round() as usize;
        add_at(&mut out, at, &k);
        if b % 2 == 1 {
            add_at(&mut out, at, &s);
        }
        for e in 0..2 {
            let hat_at = ((b as f64 + e as f64 * 0.5) * beat * rate as f64).round() as usize;
            add_at(&mut out, hat_at, &hat(rate, 100 + b * 2 + e));
        }
    }
    out
}

fn midi_hz(m: i32) -> f64 {
    440.0 * 2f64.powf((m - 69) as f64 / 12.0)
}

/// Four one-bar chords in C major (C - Am - F - G) over 4 bars at 120 BPM, seamless.
pub fn pad_c_major(rate: u32) -> Vec<f32> {
    let chords: [&[i32]; 4] = [
        &[48, 60, 64, 67, 72], // C
        &[45, 57, 60, 64, 69], // Am
        &[41, 53, 57, 60, 65], // F
        &[43, 55, 59, 62, 67], // G
    ];
    let chord_len = (2.0 * rate as f64) as usize;
    let mut out = vec![0.0f32; chord_len * chords.len()];
    for (c, notes) in chords.iter().enumerate() {
        for i in 0..chord_len {
            let t = i as f64 / rate as f64;
            // soft attack, sustained, short release so the chord change is audible
            let env = (t / 0.05).min(1.0) * ((2.0 - t) / 0.05).min(1.0);
            let mut v = 0.0;
            for (h, note) in notes.iter().enumerate() {
                let f = midi_hz(*note);
                let a = if h == 0 { 0.25 } else { 0.18 };
                v += a * (2.0 * std::f64::consts::PI * f * t).sin();
                v += a * 0.3 * (2.0 * std::f64::consts::PI * 2.0 * f * t).sin();
            }
            out[c * chord_len + i] = (v * env * 0.5) as f32;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Writers
// ---------------------------------------------------------------------------

pub fn write_wav(path: &Path, rate: u32, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("create wav");
    for s in samples {
        w.write_sample((s.clamp(-1.0, 1.0) * 32767.0).round() as i16)
            .expect("write sample");
    }
    w.finalize().expect("finalize wav");
}

/// Stereo 16-bit WAV with identical channels (exercises the downmix path).
pub fn write_wav_stereo(path: &Path, rate: u32, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("create wav");
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        w.write_sample(v).expect("write sample");
        w.write_sample(v).expect("write sample");
    }
    w.finalize().expect("finalize wav");
}

/// Writes a 10-minute 16-bit mono WAV in chunks without holding it in memory.
pub fn write_long_wav(path: &Path, rate: u32, secs: f64, freq: f64, amp: f32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("create wav");
    let n = (secs * rate as f64).round() as u64;
    let mut wr = w.get_i16_writer(n as u32);
    for i in 0..n {
        let v = (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin() as f32 * amp;
        wr.write_sample((v * 32767.0).round() as i16);
    }
    wr.flush().expect("flush");
    w.finalize().expect("finalize wav");
}

/// IEEE 754 80-bit extended encoding of a positive sample rate, as AIFF's COMM chunk requires.
fn f80(rate: u32) -> [u8; 10] {
    let mut out = [0u8; 10];
    if rate == 0 {
        return out;
    }
    let exp = 31 - rate.leading_zeros();
    let mantissa = (rate as u64) << (63 - exp);
    let e = 16383u16 + exp as u16;
    out[0..2].copy_from_slice(&e.to_be_bytes());
    out[2..10].copy_from_slice(&mantissa.to_be_bytes());
    out
}

/// Minimal hand-rolled AIFF writer (FORM/AIFF with COMM + SSND, 16-bit big-endian mono).
pub fn write_aiff(path: &Path, rate: u32, samples: &[f32]) {
    let frames = samples.len() as u32;
    let ssnd_len = 8 + frames * 2;
    let form_len = 4 + (8 + 18) + (8 + ssnd_len);
    let mut buf = Vec::with_capacity(form_len as usize + 8);
    buf.extend_from_slice(b"FORM");
    buf.extend_from_slice(&form_len.to_be_bytes());
    buf.extend_from_slice(b"AIFF");
    buf.extend_from_slice(b"COMM");
    buf.extend_from_slice(&18u32.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes());
    buf.extend_from_slice(&frames.to_be_bytes());
    buf.extend_from_slice(&16u16.to_be_bytes());
    buf.extend_from_slice(&f80(rate));
    buf.extend_from_slice(b"SSND");
    buf.extend_from_slice(&ssnd_len.to_be_bytes());
    buf.extend_from_slice(&0u32.to_be_bytes()); // offset
    buf.extend_from_slice(&0u32.to_be_bytes()); // block size
    for s in samples {
        buf.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_be_bytes());
    }
    File::create(path)
        .expect("create aiff")
        .write_all(&buf)
        .expect("write aiff");
}

// ---------------------------------------------------------------------------
// Fixture set
// ---------------------------------------------------------------------------

pub struct Fixtures {
    pub dir: PathBuf,
    _keep: tempfile::TempDir,
}

impl Fixtures {
    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

/// The committed format-parity fixtures (`clip.*`), produced by `make_parity_fixtures.sh`.
pub fn committed_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Builds (once per test binary) every synthetic fixture into a temp dir.
pub fn fixtures() -> &'static Fixtures {
    static FX: OnceLock<Fixtures> = OnceLock::new();
    FX.get_or_init(|| {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().to_path_buf();

        write_wav(&dir.join("kick.wav"), RATE, &kick(RATE, 1.0));
        write_wav(
            &dir.join("drum_loop_120.wav"),
            RATE,
            &drum_loop(120.0, RATE),
        );
        write_wav(&dir.join("drum_loop_95.wav"), RATE, &drum_loop(95.0, RATE));
        write_wav(&dir.join("pad_c_major.wav"), RATE, &pad_c_major(RATE));
        write_wav(
            &dir.join("tone_minus14.wav"),
            RATE,
            &sine(997.0, sine_amplitude_for_lufs(-14.0), 5.0, RATE),
        );
        write_wav_stereo(
            &dir.join("tone_minus14_stereo.wav"),
            RATE,
            &sine(997.0, sine_amplitude_for_lufs(-14.0), 5.0, RATE),
        );
        write_wav(
            &dir.join("noise.wav"),
            RATE,
            &white_noise(0.3, 2.0, RATE, 42),
        );
        write_wav(&dir.join("sine200.wav"), RATE, &sine(200.0, 0.5, 2.0, RATE));
        write_wav(
            &dir.join("sine200_48k.wav"),
            48_000,
            &sine(200.0, 0.5, 2.0, 48_000),
        );

        // Truncated: cut the tone file at 40% of its bytes (well inside the data chunk).
        let bytes = std::fs::read(dir.join("tone_minus14.wav")).expect("read tone");
        let cut = bytes.len() * 2 / 5;
        std::fs::write(dir.join("truncated.wav"), &bytes[..cut]).expect("write truncated");

        // Hand-rolled AIFF of the parity clip source so the aiff path is always exercised.
        let clip = parity_clip();
        write_aiff(&dir.join("clip_handrolled.aiff"), RATE, &clip);

        Fixtures { dir, _keep: tmp }
    })
}

/// The one-second clip that the committed `clip.*` parity fixtures were encoded from.
pub fn parity_clip() -> Vec<f32> {
    let mut s = sine(440.0, 0.4, 1.0, RATE);
    add_at(&mut s, 0, &kick(RATE, 0.3));
    add_at(&mut s, RATE as usize / 2, &kick(RATE, 0.3));
    s
}

/// Peak resident set size of this process in bytes. Not `getrusage`: on Linux
/// its peak survives `exec`, so a child also reports that of its parent.
#[cfg(target_os = "linux")]
pub fn max_rss_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("read /proc/self/status");
    let kib = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|v| v.trim().strip_suffix(" kB"))
        .and_then(|v| v.parse::<u64>().ok())
        .expect("VmHWM in /proc/self/status");
    kib * 1024
}

/// Peak resident set size of this process in bytes.
#[cfg(target_os = "macos")]
pub fn max_rss_bytes() -> u64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    assert_eq!(rc, 0, "getrusage failed");
    ru.ru_maxrss as u64
}

/// Peak resident set size of this process in bytes (peak working set).
#[cfg(windows)]
pub fn max_rss_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut pmc: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
    assert_ne!(ok, 0, "GetProcessMemoryInfo failed");
    pmc.PeakWorkingSetSize as u64
}
