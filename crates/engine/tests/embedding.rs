//! U6 embedding tests: parity with the PyTorch reference, padding, batching,
//! throughput, and the missing-model error.
//!
//! The reference vectors in `fixtures/embedding_reference.npy` are produced by
//! `models/export_mn10_as.py` (see `models/EXPORT.md`); row 0 is `clip.wav`,
//! row 1 is `clip_tone_noise.wav`, both L2-normalized 960-float features.

use std::path::{Path, PathBuf};
use std::time::Instant;

use engine::analyze::decode_mono;
use engine::analyze::embedding::{
    default_model_path, Embedder, Embedding, EMBED_DIM, MODEL_SAMPLE_RATE,
};
use engine::analyze::{AnalyzeError, Mono};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn load_reference() -> Vec<[f32; EMBED_DIM]> {
    let bytes = std::fs::read(fixture("embedding_reference.npy")).expect("read reference npy");
    let npy = npyz::NpyFile::new(&bytes[..]).expect("parse npy header");
    let shape = npy.shape().to_vec();
    assert_eq!(shape.len(), 2, "reference shape {shape:?}");
    assert_eq!(shape[1] as usize, EMBED_DIM, "reference shape {shape:?}");
    let data: Vec<f32> = npy.into_vec().expect("read f32 reference data");
    data.chunks_exact(EMBED_DIM)
        .map(|row| {
            let mut out = [0f32; EMBED_DIM];
            out.copy_from_slice(row);
            out
        })
        .collect()
}

fn cosine_distance(a: &[f32], b: &[f32]) -> f64 {
    let (mut dot, mut na, mut nb) = (0f64, 0f64, 0f64);
    for (x, y) in a.iter().zip(b) {
        dot += f64::from(*x) * f64::from(*y);
        na += f64::from(*x) * f64::from(*x);
        nb += f64::from(*y) * f64::from(*y);
    }
    1.0 - dot / (na.sqrt() * nb.sqrt())
}

fn embedder() -> Embedder {
    Embedder::load(&default_model_path()).expect("load mn10_as.onnx")
}

fn decode(name: &str) -> Mono {
    decode_mono(&fixture(name), None).unwrap_or_else(|e| panic!("decode {name}: {e}"))
}

fn assert_unit_and_finite(e: &Embedding) {
    assert!(
        e.features.iter().all(|v| v.is_finite()),
        "non-finite feature"
    );
    let norm: f32 = e.features.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-3, "L2 norm {norm}");
    assert_eq!(e.top_labels.len(), 3);
    assert!(e
        .top_labels
        .iter()
        .all(|(i, s)| (*i as usize) < 527 && s.is_finite()));
    assert!(e.top_labels[0].1 >= e.top_labels[1].1 && e.top_labels[1].1 >= e.top_labels[2].1);
}

#[test]
fn fixture_clips_match_python_reference() {
    let reference = load_reference();
    assert_eq!(reference.len(), 2, "expected two reference rows");
    let mut emb = embedder();
    let clips = [decode("clip.wav"), decode("clip_tone_noise.wav")];
    let out = emb.embed_batch(&clips).expect("embed");
    assert_eq!(out.len(), 2);
    for (i, (got, want)) in out.iter().zip(&reference).enumerate() {
        assert_unit_and_finite(got);
        let dist = cosine_distance(&got.features, want);
        let max_abs = got
            .features
            .iter()
            .zip(want)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        println!("parity clip {i}: cosine distance {dist:.3e}, max abs diff {max_abs:.3e}, top labels {:?}", got.top_labels);
        assert!(dist < 1e-4, "clip {i}: cosine distance {dist} >= 1e-4");
    }
}

#[test]
fn short_clip_is_padded_and_finite() {
    let mut emb = embedder();
    // 0.25 s at 44.1 kHz: well under the two-second window.
    let short = Mono {
        sample_rate: 44_100,
        samples: (0..11_025)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 44_100.0).sin() * 0.5)
            .collect(),
        duration_secs: 0.25,
    };
    let out = emb
        .embed_batch(std::slice::from_ref(&short))
        .expect("embed short clip");
    assert_eq!(out.len(), 1);
    assert_unit_and_finite(&out[0]);
    // An empty clip must not panic either.
    let empty = Mono {
        sample_rate: 48_000,
        samples: Vec::new(),
        duration_secs: 0.0,
    };
    let out = emb
        .embed_batch(std::slice::from_ref(&empty))
        .expect("embed empty clip");
    assert_eq!(out.len(), 1);
    assert!(out[0].features.iter().all(|v| v.is_finite()));
}

#[test]
fn batch_of_sixteen_keeps_input_order() {
    let mut emb = embedder();
    let a = decode("clip.wav");
    let b = decode("clip_tone_noise.wav");
    let singles = emb
        .embed_batch(&[a.clone(), b.clone()])
        .expect("embed singles");
    let batch: Vec<Mono> = (0..16)
        .map(|i| if i % 3 == 0 { b.clone() } else { a.clone() })
        .collect();
    let out = emb.embed_batch(&batch).expect("embed batch of 16");
    assert_eq!(out.len(), 16);
    for (i, e) in out.iter().enumerate() {
        let want = if i % 3 == 0 { &singles[1] } else { &singles[0] };
        let dist = cosine_distance(&e.features, &want.features);
        assert!(
            dist < 1e-5,
            "batch item {i} out of order or unstable: {dist}"
        );
    }
    // More than one batch (17 clips) still returns everything in order.
    let mut seventeen = batch.clone();
    seventeen.push(b.clone());
    let out = emb.embed_batch(&seventeen).expect("embed 17");
    assert_eq!(out.len(), 17);
    assert!(cosine_distance(&out[16].features, &singles[1].features) < 1e-5);
}

#[test]
fn throughput_single_threaded_is_at_least_ten_clips_per_second() {
    let mut emb = Embedder::load_with_threads(&default_model_path(), 1).expect("load");
    let clip = decode("clip_tone_noise.wav");
    let clips: Vec<Mono> = (0..16).map(|_| clip.clone()).collect();
    // Warm up once so the first-run allocations do not count.
    emb.embed_batch(&clips[..2]).expect("warm up");
    let rounds = 3;
    let start = Instant::now();
    for _ in 0..rounds {
        emb.embed_batch(&clips).expect("embed");
    }
    let secs = start.elapsed().as_secs_f64();
    let clips_per_sec = (rounds * clips.len()) as f64 / secs;
    println!("embedding throughput: {clips_per_sec:.1} clips/s (1 intra-op thread, batches of 16)");
    assert!(
        clips_per_sec >= 10.0,
        "throughput {clips_per_sec:.1} clips/s < 10"
    );
}

#[test]
fn missing_model_error_names_expected_path() {
    let path = fixture("does_not_exist/mn10_as.onnx");
    let err = match Embedder::load(&path) {
        Ok(_) => panic!("loading a missing model must fail"),
        Err(e) => e,
    };
    let msg = err.to_string();
    assert!(
        msg.contains(&path.display().to_string()),
        "error does not name the path: {msg}"
    );
}

#[test]
fn default_model_path_points_at_committed_model() {
    let p = default_model_path();
    assert!(
        p.ends_with(Path::new("models").join("mn10_as.onnx")),
        "{}",
        p.display()
    );
}

#[test]
fn a_clip_that_overflows_the_model_is_an_error_not_a_nan_vector() {
    let mut embedder = Embedder::load(&default_model_path()).expect("load model");
    let clip = |value: f32| Mono {
        sample_rate: MODEL_SAMPLE_RATE,
        samples: vec![value; 1000],
        duration_secs: 1000.0 / f64::from(MODEL_SAMPLE_RATE),
    };
    let batch = [clip(0.5), clip(1e20)];
    let err = embedder.embed_batch(&batch).map(|e| e.len()).unwrap_err();
    assert!(matches!(err, AnalyzeError::Model(_)), "{err}");
    assert_eq!(embedder.embed_batch(&[clip(0.5)]).unwrap().len(), 1);
}
