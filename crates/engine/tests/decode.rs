//! Decode robustness: WAV files with headers symphonia rejects but every DAW
//! plays, and the resampler's exact-multiple edge. Each case mirrors a
//! failure class seen on a real 140,000-file library.

use std::path::{Path, PathBuf};

use engine::analyze::{decode_mono, resample, AnalyzeError, MonoDecoder};

/// Builds a RIFF/WAVE byte stream. `fmt_extra` pads the `fmt ` chunk past
/// its 16 standard bytes; `riff_size` overrides the declared RIFF size.
fn wav_bytes(
    tag: u16,
    channels: u16,
    rate: u32,
    bits: u16,
    fmt_extra: usize,
    data: &[u8],
    riff_size: Option<u32>,
) -> Vec<u8> {
    let block = channels * (bits / 8);
    let fmt_len = 16 + fmt_extra as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    let honest = 4 + 8 + fmt_len + 8 + data.len() as u32;
    out.extend_from_slice(&riff_size.unwrap_or(honest).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&fmt_len.to_le_bytes());
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * u32::from(block)).to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend(std::iter::repeat_n(0u8, fmt_extra));
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write fixture");
    path
}

/// One second of a 16-bit ramp, `channels` identical channels.
fn pcm16(frames: usize, channels: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(frames * channels * 2);
    for i in 0..frames {
        let v = ((i % 2000) as i16 - 1000) * 16;
        for _ in 0..channels {
            data.extend_from_slice(&v.to_le_bytes());
        }
    }
    data
}

#[test]
fn riff_size_smaller_than_the_data_chunk_still_decodes() {
    let dir = tempfile::tempdir().unwrap();
    let data = pcm16(8000, 1);
    // Game-rip style header: the RIFF size is short by 28 bytes.
    let honest = 36 + data.len() as u32;
    let path = write(
        dir.path(),
        "short_riff.wav",
        &wav_bytes(1, 1, 28_000, 16, 0, &data, Some(honest - 28)),
    );
    let mono = decode_mono(&path, None).expect("decodes");
    assert_eq!(mono.sample_rate, 28_000);
    assert_eq!(mono.samples.len(), 8000);
    assert!((mono.samples[0] - (-1000.0 * 16.0 / 32768.0)).abs() < 1e-6);
    assert!((mono.samples[1500] - (500.0 * 16.0 / 32768.0)).abs() < 1e-6);
}

#[test]
fn pcm_fmt_chunk_with_trailing_padding_still_decodes() {
    let dir = tempfile::tempdir().unwrap();
    let data = pcm16(4410, 2);
    let path = write(
        dir.path(),
        "fmt20.wav",
        &wav_bytes(1, 2, 44_100, 16, 4, &data, None),
    );
    let mut dec = MonoDecoder::open(&path).expect("opens");
    assert_eq!(dec.channels(), 2);
    assert_eq!(dec.declared_frames(), Some(4410));
    let mut total = 0;
    let mut first = None;
    while let Some(chunk) = dec.next_chunk().expect("chunk") {
        first.get_or_insert(chunk[0]);
        total += chunk.len();
    }
    assert_eq!(total, 4410);
    // Identical channels average to the channel value.
    assert!((first.unwrap() - (-1000.0 * 16.0 / 32768.0)).abs() < 1e-6);
}

#[test]
fn float_fmt_chunk_with_oversized_extension_still_decodes() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = Vec::new();
    for i in 0..3000 {
        data.extend_from_slice(&((i as f32 / 3000.0) - 0.5).to_le_bytes());
    }
    let path = write(
        dir.path(),
        "float60.wav",
        &wav_bytes(3, 1, 44_100, 32, 44, &data, None),
    );
    let mono = decode_mono(&path, None).expect("decodes");
    assert_eq!(mono.samples.len(), 3000);
    assert!((mono.samples[0] + 0.5).abs() < 1e-6);
    assert!((mono.samples[1500] - 0.0).abs() < 1e-6);
}

#[test]
fn twenty_four_bit_samples_keep_their_sign() {
    let dir = tempfile::tempdir().unwrap();
    let mut data = Vec::new();
    for v in [-8_388_608i32, -1, 0, 4_194_304] {
        data.extend_from_slice(&v.to_le_bytes()[..3]);
    }
    // Padded fmt chunk so the raw reader is the one decoding.
    let path = write(
        dir.path(),
        "pcm24.wav",
        &wav_bytes(1, 1, 48_000, 24, 4, &data, None),
    );
    let mono = decode_mono(&path, None).expect("decodes");
    assert_eq!(mono.samples.len(), 4);
    assert!((mono.samples[0] + 1.0).abs() < 1e-6);
    assert!(mono.samples[1] < 0.0 && mono.samples[1] > -1e-6);
    assert_eq!(mono.samples[2], 0.0);
    assert!((mono.samples[3] - 0.5).abs() < 1e-6);
}

#[test]
fn compressed_wav_and_garbage_keep_the_original_error() {
    let dir = tempfile::tempdir().unwrap();
    // MPEG-in-WAV (tag 0x55) is not something the raw reader may guess at.
    let mp3 = write(
        dir.path(),
        "mp3.wav",
        &wav_bytes(0x55, 1, 16_000, 0, 14, &[0xFF; 512], None),
    );
    assert!(matches!(
        MonoDecoder::open(&mp3),
        Err(AnalyzeError::Unsupported(_) | AnalyzeError::Decode(_))
    ));
    let junk = write(dir.path(), "junk.wav", b"not audio at all, just text");
    assert!(MonoDecoder::open(&junk).is_err());
}

#[test]
fn resample_accepts_lengths_that_are_exact_chunk_multiples() {
    // 1024-frame multiples used to leave an empty tail that the resampler
    // rejected ("Insufficient buffer size 0"); 384,000 frames is a real case.
    for len in [1024usize, 2048, 30_720, 384_000] {
        let input: Vec<f32> = (0..len).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let out = resample(&input, 44_100, 32_000).expect("resamples");
        let expected = (len as f64 * 32_000.0 / 44_100.0).round() as usize;
        assert_eq!(out.len(), expected, "len {len}");
        assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    }
    // Lengths around the boundary keep working too.
    for len in [1, 1023, 1025, 4097] {
        let input = vec![0.25f32; len];
        assert!(resample(&input, 48_000, 16_000).is_ok(), "len {len}");
    }
}

/// Silent MP3 frames, 128 kbit/s at 44.1 kHz in stereo, 1152 samples each.
/// Those in `damaged` cannot be decoded: the first needs data from a frame
/// before it, the others are mono.
fn mp3(frames: usize, damaged: impl Fn(usize) -> bool) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..frames {
        let mut frame = [0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        if damaged(i) && i > 0 {
            frame[3] = 0xc0;
        } else if damaged(i) {
            // main_data_begin is 200 and the first part2_3_length 4000.
            frame[4..8].copy_from_slice(&[0b0110_0100, 0, 0b0000_1111, 0b1010_0000]);
        }
        out.extend_from_slice(&frame);
    }
    out
}

fn secs(path: &Path) -> f64 {
    decode_mono(path, None).expect("decodes").duration_secs
}

#[test]
fn mp3_inside_a_wav_file_decodes() {
    let dir = tempfile::tempdir().unwrap();
    let mp3 = mp3(100, |_| false);
    let plain = secs(&write(dir.path(), "plain.mp3", &mp3));
    assert!((plain - 2.6).abs() < 0.1, "{plain}");
    let mut wav = wav_bytes(0x55, 2, 44_100, 0, 14, &mp3, None);
    // What follows the audio is not part of it.
    wav.extend_from_slice(b"LIST\x04\x00\x00\x00INFO");
    let inside = secs(&write(dir.path(), "mp3.wav", &wav));
    assert!((inside - plain).abs() < 0.03, "{inside} instead of {plain}");
    // One that ends early plays as far as it goes.
    let part = secs(&write(dir.path(), "part.wav", &wav[..wav.len() / 2]));
    assert!((part - plain / 2.0).abs() < 0.1, "{part}");
}

#[test]
fn single_damaged_mp3_frames_become_silence() {
    let dir = tempfile::tempdir().unwrap();
    let whole = secs(&write(dir.path(), "whole.mp3", &mp3(100, |_| false)));
    let bytes = mp3(100, |i| i == 0 || i == 50);
    let some = secs(&write(dir.path(), "some.mp3", &bytes));
    assert!((some - whole).abs() < 0.03, "{some} instead of {whole}");
}

#[test]
fn an_mp3_that_is_mostly_damaged_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "noise.mp3", &mp3(100, |i| i % 2 == 0));
    let error = decode_mono(&path, None).unwrap_err();
    assert!(matches!(error, AnalyzeError::Decode(_)), "{error}");
}

#[test]
fn a_protected_ableton_sample_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut aifc = b"FORM\0\0\0\x60AIFCFVER\0\0\0\x04\xa2\x80\x51\x40COMM\0\0\0\x26".to_vec();
    aifc.extend_from_slice(
        b"\0\x02\0\0\0\x10\0\x10\x40\x0e\xac\x44\0\0\0\0\0\0able\x0fAbleton Content",
    );
    aifc.extend_from_slice(b"SSND\0\0\0\x18\0\0\0\0\0\0\0\0aaaaaaaaaaaaaaaa");
    let path = write(dir.path(), "live.aif", &aifc);
    let error = decode_mono(&path, None).unwrap_err().to_string();
    assert!(error.contains("Ableton Live Pack"), "{error}");
}
