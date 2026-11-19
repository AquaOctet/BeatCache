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
