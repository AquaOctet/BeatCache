//! Integration tests for the taxonomy, seed labels, category head, training,
//! corrections, and the SC1 evaluation report (U7, KTD4, R8).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use engine::analyze::category::{
    assemble_features, categorize_embedded, correct, corrections_since_training,
    effective_category, needs_retrain, recategorize, CategoryHead, Prediction, TrainingSet,
    CONFIDENCE_FLOOR, FEATURE_DIM, RETRAIN_CORRECTIONS_THRESHOLD,
};
use engine::analyze::embedding::EMBED_DIM;
use engine::analyze::evaluate::{
    evaluate, evaluate_library, export_labels, labels_to_csv, parse_labels_csv, Observed, Report,
};
use engine::analyze::seed_labels::{seed_label, LabelSource, SeedTier};
use engine::analyze::taxonomy::Category;
use engine::analyze::train::{train, Example, TrainConfig, Weights};
use engine::db::{
    AnalysisState, Descriptors, Library, Observation, ObserveOutcome, RootId, SampleId,
};
use engine::hash::content_hash_bytes;
use engine::path::normalize_absolute;
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// Taxonomy and seed labels
// ---------------------------------------------------------------------------

#[test]
fn taxonomy_covers_r8_and_round_trips_names() {
    let names: Vec<&str> = Category::ALL.iter().map(|c| c.as_str()).collect();
    for expected in [
        "kick",
        "snare",
        "clap",
        "hi-hat",
        "cymbal",
        "percussion",
        "bass",
        "lead",
        "pad",
        "chord",
        "vocal",
        "fx",
        "loop",
    ] {
        assert!(names.contains(&expected), "taxonomy is missing {expected}");
    }
    for c in Category::ALL {
        assert_eq!(Category::parse(c.as_str()), Some(c));
        assert_eq!(Category::parse(c.display_name()), Some(c));
        assert_eq!(Category::from_index(c.index()), Some(c));
        assert!(!c.display_name().is_empty());
    }
    assert_eq!(Category::parse("Hi-Hat"), Some(Category::HiHat));
    assert_eq!(Category::parse("HiHat"), Some(Category::HiHat));
    assert_eq!(Category::parse("FX"), Some(Category::Fx));
    assert_eq!(Category::parse("nothing"), None);
}

#[test]
fn filename_keyword_seeds_kick() {
    let seed = seed_label("Kick_808_Hard.wav").expect("keyword hit");
    assert_eq!(seed.category, Category::Kick);
    assert_eq!(seed.source, LabelSource::Filename);
    assert_eq!(seed.tier, SeedTier::Strong);
}

#[test]
fn folder_keyword_seeds_hi_hat_when_filename_has_none() {
    let seed = seed_label("Drums/HiHats/closed_01.wav").expect("folder hit");
    assert_eq!(seed.category, Category::HiHat);
    assert_eq!(seed.source, LabelSource::Folder);
}

#[test]
fn filename_keyword_beats_folder_keyword() {
    let seed = seed_label("Drums/HiHats/snare_01.wav").unwrap();
    assert_eq!(seed.category, Category::Snare);
    assert_eq!(seed.source, LabelSource::Filename);
}

#[test]
fn abbreviations_are_weak_tier_hints() {
    let seed = seed_label("bd_01.wav").unwrap();
    assert_eq!(seed.category, Category::Kick);
    assert_eq!(seed.tier, SeedTier::Weak);
    let seed = seed_label("Loops/hh_loop_120.wav").unwrap();
    assert_eq!(seed.category, Category::HiHat, "filename wins over folder");
}

#[test]
fn no_keyword_seeds_unknown() {
    assert!(seed_label("Pack/Misc/take_07.wav").is_none());
    assert!(
        seed_label("chat_with_kicker.wav").is_none(),
        "no substring matches"
    );
}

#[test]
fn keywords_split_camel_case_and_digits() {
    assert_eq!(
        seed_label("HardKick01.wav").unwrap().category,
        Category::Kick
    );
    assert_eq!(seed_label("808kick.wav").unwrap().category, Category::Kick);
    assert_eq!(
        seed_label("Vox/take.wav").unwrap().category,
        Category::Vocal
    );
    assert_eq!(seed_label("FX/riser.wav").unwrap().category, Category::Fx);
}

// ---------------------------------------------------------------------------
// Trainer on a synthetic separable set
// ---------------------------------------------------------------------------

/// Deterministic pseudo-random generator for fixtures.
struct Lcg(u64);

impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 40) as f32) / ((1u64 << 24) as f32)
    }
}

/// A unit-norm feature vector for `class` with a little noise, shaped like a
/// real (L2-normalized 960-d embedding + 4 descriptor) input.
fn synthetic_features(class: usize, rng: &mut Lcg) -> Vec<f32> {
    let mut v = vec![0.0f32; FEATURE_DIM];
    for (i, x) in v.iter_mut().enumerate().take(EMBED_DIM) {
        *x = (rng.next_f32() - 0.5) * 0.02;
        if i % 5 == class {
            *x += 0.05;
        }
    }
    let norm = v[..EMBED_DIM].iter().map(|x| x * x).sum::<f32>().sqrt();
    for x in v.iter_mut().take(EMBED_DIM) {
        *x /= norm;
    }
    v[EMBED_DIM] = 0.3 + 0.1 * class as f32; // duration
    v[EMBED_DIM + 1] = 0.5; // brightness
    v[EMBED_DIM + 2] = 0.6; // loudness
    v[EMBED_DIM + 3] = 0.0; // loop flag
    v
}

fn synthetic_set(per_class: usize) -> Vec<Example> {
    let mut rng = Lcg(7);
    let mut examples = Vec::new();
    for class in 0..5 {
        for _ in 0..per_class {
            examples.push(Example {
                features: synthetic_features(class, &mut rng),
                label: class,
                weight: 1.0,
            });
        }
    }
    examples
}

#[test]
fn synthetic_five_class_set_reaches_99_percent_in_under_a_second() {
    let examples = synthetic_set(60);
    let started = Instant::now();
    let weights = train(&examples, 5, &TrainConfig::default());
    let elapsed = started.elapsed();
    let correct_count = examples
        .iter()
        .filter(|e| weights.argmax(&e.features) == e.label)
        .count();
    let accuracy = correct_count as f64 / examples.len() as f64;
    assert!(accuracy >= 0.99, "training accuracy {accuracy}");
    // The one-second budget is a release-build expectation (R-level "retrain
    // on demand" responsiveness). Unoptimized builds on shared CI runners take
    // well over a second, so the bound is only enforced when optimized.
    if cfg!(debug_assertions) {
        eprintln!("training took {elapsed:?} (debug build; bound not enforced)");
    } else {
        assert!(elapsed.as_secs_f64() < 1.0, "training took {elapsed:?}");
    }
}

#[test]
fn training_is_deterministic_and_weights_round_trip_through_bytes() {
    let examples = synthetic_set(20);
    let a = train(&examples, 5, &TrainConfig::default());
    let b = train(&examples, 5, &TrainConfig::default());
    assert_eq!(a.to_bytes(), b.to_bytes());
    let decoded = Weights::from_bytes(&a.to_bytes()).expect("decodes");
    assert_eq!(decoded.classes(), 5);
    assert_eq!(decoded.dim(), FEATURE_DIM);
    let probs_a = a.probabilities(&examples[0].features);
    let probs_b = decoded.probabilities(&examples[0].features);
    assert_eq!(probs_a, probs_b);
    assert!((probs_a.iter().sum::<f32>() - 1.0).abs() < 1e-4);
    assert!(Weights::from_bytes(b"garbage").is_none());
}

#[test]
fn sample_weights_bias_the_decision() {
    // Two identical feature vectors with conflicting labels: the heavier one wins.
    let x = synthetic_features(0, &mut Lcg(3));
    let examples = vec![
        Example {
            features: x.clone(),
            label: 0,
            weight: 1.0,
        },
        Example {
            features: x.clone(),
            label: 1,
            weight: 4.0,
        },
    ];
    let weights = train(&examples, 2, &TrainConfig::default());
    assert_eq!(weights.argmax(&x), 1);
}

// ---------------------------------------------------------------------------
// Head: feature assembly, confidence floor
// ---------------------------------------------------------------------------

#[test]
fn feature_assembly_appends_four_normalized_descriptors() {
    let embedding = vec![0.5f32; EMBED_DIM];
    let d = Descriptors {
        brightness: Some(50.0),
        loudness_lufs: Some(-30.0),
        is_loop: Some(true),
        ..Descriptors::default()
    };
    let f = assemble_features(&embedding, Some(1.0), &d);
    assert_eq!(f.len(), FEATURE_DIM);
    assert_eq!(&f[..EMBED_DIM], &embedding[..]);
    let tail = &f[EMBED_DIM..];
    assert!(tail.iter().all(|x| (0.0..=1.0).contains(x)), "{tail:?}");
    assert!((tail[1] - 0.5).abs() < 1e-6, "brightness 50/100");
    assert!(
        (tail[2] - 0.5).abs() < 1e-6,
        "loudness -30 LUFS on a -60..0 scale"
    );
    assert_eq!(tail[3], 1.0, "loop flag");

    let missing = assemble_features(&embedding, None, &Descriptors::default());
    assert!(missing[EMBED_DIM..].iter().all(|x| x.is_finite()));
    let long = assemble_features(&embedding, Some(1e6), &d);
    assert!(long[EMBED_DIM] <= 1.0);
}

#[test]
fn predictions_below_the_floor_are_uncertain() {
    let examples = synthetic_set(30);
    let head = CategoryHead::from_weights(train(&examples, 5, &TrainConfig::default()));
    let sure: Prediction = head.predict(&examples[0].features);
    assert_eq!(sure.category, Some(Category::from_index(0).unwrap()));
    assert!(sure.confidence >= CONFIDENCE_FLOOR);
    assert!(!sure.is_uncertain());

    // A vector equidistant from every class prototype: near-uniform posterior.
    let mut x = vec![0.0f32; FEATURE_DIM];
    for (i, v) in x.iter_mut().enumerate().take(EMBED_DIM) {
        *v = if i % 5 < 5 { 0.05 } else { 0.0 };
    }
    let flat = head.predict(&x);
    assert!(
        flat.confidence < CONFIDENCE_FLOOR,
        "confidence {}",
        flat.confidence
    );
    assert_eq!(flat.category, None);
    assert!(flat.is_uncertain());
    assert!(
        flat.best.is_some(),
        "the argmax is still reported for diagnostics"
    );
}

// ---------------------------------------------------------------------------
// Library round trip: seeds, corrections, retrain, categorize
// ---------------------------------------------------------------------------

struct Fixture {
    _tmp: TempDir,
    lib: Library,
    root: RootId,
    root_dir: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root_dir = tmp.path().join("Samples");
    fs::create_dir_all(&root_dir).unwrap();
    let lib = Library::open(&tmp.path().join("library.db")).unwrap();
    let root = lib.add_root(&root_dir).unwrap();
    Fixture {
        _tmp: tmp,
        lib,
        root,
        root_dir,
    }
}

/// Adds an embedded sample at `rel` whose feature vector is the synthetic
/// prototype of `class`, without touching the disk.
fn add_embedded(f: &Fixture, rel: &str, class: usize, rng: &mut Lcg, is_loop: bool) -> SampleId {
    let hash = content_hash_bytes(rel.as_bytes());
    let outcome = f
        .lib
        .observe(&Observation {
            root: f.root,
            rel_path: rel,
            hash,
            mtime: 1,
        })
        .unwrap();
    let ObserveOutcome::Added { sample } = outcome else {
        panic!("expected a new sample for {rel}, got {outcome:?}");
    };
    let features = synthetic_features(class, rng);
    f.lib
        .set_descriptors(
            sample,
            Some(0.5),
            &Descriptors {
                brightness: Some(40.0),
                loudness_lufs: Some(-20.0),
                is_loop: Some(is_loop),
                loop_confidence: Some(0.9),
                ..Descriptors::default()
            },
        )
        .unwrap();
    f.lib.store_vector(sample, &features[..EMBED_DIM]).unwrap();
    f.lib
        .set_analysis_state(sample, AnalysisState::Embedded, None)
        .unwrap();
    sample
}

const CLASSES: [Category; 5] = [
    Category::Kick,
    Category::Snare,
    Category::HiHat,
    Category::Bass,
    Category::Pad,
];

fn seeded_library(per_class: usize) -> (Fixture, Vec<Vec<SampleId>>) {
    let f = fixture();
    let mut rng = Lcg(11);
    let mut ids = Vec::new();
    for (class, cat) in CLASSES.iter().enumerate() {
        let folder = match cat {
            Category::Kick => "Drums/Kicks",
            Category::Snare => "Drums/Snares",
            Category::HiHat => "Drums/HiHats",
            Category::Bass => "Bass",
            Category::Pad => "Pads",
            _ => unreachable!(),
        };
        let mut class_ids = Vec::new();
        for i in 0..per_class {
            let rel = format!("{folder}/{cat}_{i:02}.wav", cat = cat.as_str());
            class_ids.push(add_embedded(&f, &rel, class, &mut rng, false));
        }
        ids.push(class_ids);
    }
    (f, ids)
}

#[test]
fn training_set_uses_seeds_and_skips_unknown_samples() {
    let (f, ids) = seeded_library(4);
    let mut rng = Lcg(99);
    let unknown = add_embedded(&f, "Misc/take_01.wav", 0, &mut rng, false);

    let set = TrainingSet::from_library(&f.lib).unwrap();
    assert_eq!(set.len(), 20, "unknown-seed samples are not training rows");
    assert!(set.labeled_ids().iter().all(|id| *id != unknown));
    for (class, cat) in CLASSES.iter().enumerate() {
        for id in &ids[class] {
            let row = set.label_for(*id).expect("seeded row");
            assert_eq!(row.category, *cat);
            assert_ne!(row.source, LabelSource::Correction);
        }
    }
}

#[test]
fn head_trains_from_library_persists_and_categorizes_embedded_samples() {
    let (f, ids) = seeded_library(12);
    let mut rng = Lcg(5);
    let unknown = add_embedded(&f, "Misc/take_01.wav", 2, &mut rng, true);

    assert!(CategoryHead::load(&f.lib).unwrap().is_none());
    assert!(needs_retrain(&f.lib).unwrap(), "no head yet");

    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    head.save(&f.lib).unwrap();
    let loaded = CategoryHead::load(&f.lib).unwrap().expect("persisted head");
    assert_eq!(loaded.weights().to_bytes(), head.weights().to_bytes());
    assert_eq!(loaded.version(), head.version());
    assert!(!needs_retrain(&f.lib).unwrap());

    let n = categorize_embedded(&f.lib, &loaded).unwrap();
    assert_eq!(n, 61);

    let s = f.lib.get_sample(unknown).unwrap().unwrap();
    assert_eq!(s.analysis_state, AnalysisState::Categorized);
    assert_eq!(s.category.as_deref(), Some("hi-hat"));
    assert!(s.category_confidence.unwrap() >= f64::from(CONFIDENCE_FLOOR));
    assert_eq!(effective_category(&s), Some(Category::HiHat));
    assert_eq!(
        s.descriptors.is_loop,
        Some(true),
        "loop flag is independent"
    );

    let kick = f.lib.get_sample(ids[0][0]).unwrap().unwrap();
    assert_eq!(kick.category.as_deref(), Some("kick"));

    // Nothing left in Embedded; a second pass is a no-op.
    assert_eq!(categorize_embedded(&f.lib, &loaded).unwrap(), 0);
}

#[test]
fn correction_changes_the_stored_category_and_feeds_the_next_retrain() {
    let (f, ids) = seeded_library(8);
    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    head.save(&f.lib).unwrap();
    categorize_embedded(&f.lib, &head).unwrap();

    let target = ids[0][0]; // seeded and predicted as kick
    let before = f.lib.get_sample(target).unwrap().unwrap();
    assert_eq!(before.category.as_deref(), Some("kick"));
    assert_eq!(effective_category(&before), Some(Category::Kick));

    correct(&f.lib, target, Some(Category::Snare)).unwrap();

    let after = f.lib.get_sample(target).unwrap().unwrap();
    assert_eq!(after.corrected_category.as_deref(), Some("snare"));
    assert_eq!(
        after.category.as_deref(),
        Some("kick"),
        "prediction is kept"
    );
    assert_eq!(effective_category(&after), Some(Category::Snare));
    assert_eq!(corrections_since_training(&f.lib).unwrap(), 1);
    assert!(
        !needs_retrain(&f.lib).unwrap(),
        "one correction is below the threshold"
    );

    let set = TrainingSet::from_library(&f.lib).unwrap();
    let row = set.label_for(target).unwrap();
    assert_eq!(row.category, Category::Snare);
    assert_eq!(row.source, LabelSource::Correction);
    assert!(
        row.weight > set.label_for(ids[1][0]).unwrap().weight,
        "corrections outrank seeds"
    );

    let retrained = CategoryHead::train_from_library(&f.lib).unwrap();
    retrained.save(&f.lib).unwrap();
    assert!(retrained.version() > head.version());
    assert_eq!(corrections_since_training(&f.lib).unwrap(), 0);

    // Clearing the correction returns to the prediction.
    correct(&f.lib, target, None).unwrap();
    let cleared = f.lib.get_sample(target).unwrap().unwrap();
    assert_eq!(cleared.corrected_category, None);
    assert_eq!(effective_category(&cleared), Some(Category::Kick));
}

#[test]
fn streaming_vectors_matches_reading_them_one_by_one() {
    let (f, ids) = seeded_library(4);
    let all: Vec<SampleId> = ids.iter().flatten().copied().collect();
    // Rewriting a vector frees its slot, so the chunk has holes.
    let mut v = vec![0.0f32; EMBED_DIM];
    v[7] = 1.0;
    f.lib.store_vector(all[0], &v).unwrap();
    f.lib.store_vector(all[5], &v).unwrap();
    let mut seen = std::collections::HashMap::new();
    f.lib
        .for_each_vector(|id, vector| {
            assert!(seen.insert(id, vector).is_none(), "{id:?} twice");
            Ok(true)
        })
        .unwrap();
    assert_eq!(seen.len(), all.len());
    for id in all {
        assert_eq!(seen.get(&id), f.lib.get_vector(id).unwrap().as_ref());
    }
    let mut n = 0;
    f.lib
        .for_each_vector(|_, _| {
            n += 1;
            Ok(n < 3)
        })
        .unwrap();
    assert_eq!(n, 3, "stops when asked");
}

#[test]
fn an_unusable_stored_vector_is_left_out_of_training_and_prediction() {
    let (f, ids) = seeded_library(8);
    let bad = [ids[0][0], ids[1][0], ids[2][0]];
    for (id, value) in bad.into_iter().zip([f32::NAN, f32::INFINITY, 1e30]) {
        f.lib.store_vector(id, &[value; EMBED_DIM]).unwrap();
    }

    let set = TrainingSet::from_library(&f.lib).unwrap();
    assert_eq!(set.len(), 37);
    assert!(bad.iter().all(|id| set.label_for(*id).is_none()));

    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    head.save(&f.lib).unwrap();
    assert!(CategoryHead::load(&f.lib).unwrap().is_some());
    assert_eq!(categorize_embedded(&f.lib, &head).unwrap(), 40);
    for (class, cat) in CLASSES.iter().enumerate() {
        for id in &ids[class][1..] {
            let s = f.lib.get_sample(*id).unwrap().unwrap();
            assert_eq!(s.category.as_deref(), Some(cat.as_str()), "{id:?}");
        }
    }
    for id in bad {
        let s = f.lib.get_sample(id).unwrap().unwrap();
        assert_eq!((s.category, s.category_confidence), (None, Some(0.0)));
    }
}

#[test]
fn a_stored_head_with_non_finite_weights_is_not_loaded() {
    let (f, _) = seeded_library(4);
    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    head.save(&f.lib).unwrap();
    assert!(CategoryHead::load(&f.lib).unwrap().is_some());
    let mut stored = f.lib.load_head().unwrap().unwrap();
    let len = stored.weights.len();
    stored.weights[len - 4..].copy_from_slice(&f32::NAN.to_le_bytes());
    f.lib.store_head(&stored).unwrap();
    assert!(CategoryHead::load(&f.lib).unwrap().is_none());
}

#[test]
fn seeds_are_capped_per_category_but_corrections_are_not() {
    let (f, ids) = seeded_library(8);
    for id in &ids[0][..5] {
        correct(&f.lib, *id, Some(Category::Snare)).unwrap();
    }
    let set = TrainingSet::from_library_capped(&f.lib, 3).unwrap();
    let count = |c: Category, source: Option<LabelSource>| {
        set.rows()
            .iter()
            .filter(|r| r.category == c && source.is_none_or(|s| r.source == s))
            .count()
    };
    assert_eq!(count(Category::Kick, None), 3, "8 minus 5 corrected");
    assert_eq!(count(Category::Snare, Some(LabelSource::Correction)), 5);
    assert_eq!(count(Category::Snare, None), 8, "5 corrections, 3 seeds");
    assert_eq!(count(Category::Pad, None), 3);
}

#[test]
fn recategorize_replaces_old_predictions_and_keeps_corrections() {
    let (f, ids) = seeded_library(8);
    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    categorize_embedded(&f.lib, &head).unwrap();
    let (stale, corrected) = (ids[1][0], ids[2][0]);
    f.lib.set_prediction(stale, Some("fx"), 0.9).unwrap();
    f.lib.set_prediction(corrected, Some("fx"), 0.9).unwrap();
    correct(&f.lib, corrected, Some(Category::Clap)).unwrap();

    assert_eq!(recategorize(&f.lib, &head, || true).unwrap(), Some(40));
    let s = f.lib.get_sample(stale).unwrap().unwrap();
    assert_eq!(s.category.as_deref(), Some("snare"));
    let s = f.lib.get_sample(corrected).unwrap().unwrap();
    assert_eq!(s.category.as_deref(), Some("hi-hat"));
    assert_eq!(effective_category(&s), Some(Category::Clap));
}

#[test]
fn enough_corrections_request_a_retrain() {
    let (f, ids) = seeded_library(6);
    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    head.save(&f.lib).unwrap();
    let all: Vec<SampleId> = ids.iter().flatten().copied().collect();
    for id in all.iter().take(RETRAIN_CORRECTIONS_THRESHOLD - 1) {
        correct(&f.lib, *id, Some(Category::Clap)).unwrap();
    }
    assert!(!needs_retrain(&f.lib).unwrap());
    correct(&f.lib, all[0], Some(Category::Clap)).unwrap();
    assert!(needs_retrain(&f.lib).unwrap());
}

#[test]
fn uncertain_predictions_store_no_category() {
    let (f, _ids) = seeded_library(8);
    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    let mut rng = Lcg(1);
    // Store a flat vector the head cannot place.
    let flat = add_embedded(&f, "Misc/flat.wav", 0, &mut rng, false);
    let mut v = vec![0.0f32; EMBED_DIM];
    for x in v.iter_mut() {
        *x = 1.0 / (EMBED_DIM as f32).sqrt();
    }
    f.lib.store_vector(flat, &v).unwrap();
    categorize_embedded(&f.lib, &head).unwrap();
    let s = f.lib.get_sample(flat).unwrap().unwrap();
    assert_eq!(s.analysis_state, AnalysisState::Categorized);
    assert_eq!(s.category, None, "uncertain: no category assigned");
    assert!(s.category_confidence.unwrap() < f64::from(CONFIDENCE_FLOOR));
    assert_eq!(effective_category(&s), None);
}

// ---------------------------------------------------------------------------
// Evaluation (SC1)
// ---------------------------------------------------------------------------

#[test]
fn labels_csv_parses_headers_quotes_and_loop_spellings() {
    let csv = "path,category,is_loop\n\
               /lib/Kicks/k1.wav,kick,false\n\
               \"/lib/Loops/with, comma.wav\",loop,true\n\
               /lib/Hats/h.wav,Hi-Hat,0\n\
               /lib/L/x.wav,FX,one-shot\n\
               /lib/L/y.wav,pad,loop\n";
    let rows = parse_labels_csv(csv).unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[1].path, "/lib/Loops/with, comma.wav");
    assert_eq!(rows[1].category, Category::Loop);
    assert!(rows[1].is_loop);
    assert_eq!(rows[2].category, Category::HiHat);
    assert!(!rows[2].is_loop);
    assert_eq!(rows[3].category, Category::Fx);
    assert!(!rows[3].is_loop);
    assert!(rows[4].is_loop);
    assert!(parse_labels_csv("path,category,is_loop\n/x.wav,tuba,true\n").is_err());
}

#[test]
fn evaluate_reports_per_category_numbers_and_pass_fail() {
    // 20 rows: 4 categories x 5. Predictions: kicks all right, snares 4/5,
    // claps 5/5, hats 3/5 (two called snare); loops: 19/20 right.
    let mut rows = Vec::new();
    let mut observed = std::collections::HashMap::new();
    let cats = [
        Category::Kick,
        Category::Snare,
        Category::Clap,
        Category::HiHat,
    ];
    for (ci, cat) in cats.iter().enumerate() {
        for i in 0..5 {
            let path = format!("/lib/{}/{i}.wav", cat.as_str());
            let predicted = match (ci, i) {
                (1, 0) => Category::Clap,
                (3, 0) | (3, 1) => Category::Snare,
                _ => *cat,
            };
            let is_loop = ci == 3;
            let seen_loop = if ci == 0 && i == 0 { true } else { is_loop };
            observed.insert(
                path.clone(),
                Observed {
                    category: Some(predicted),
                    is_loop: Some(seen_loop),
                },
            );
            rows.push(engine::analyze::evaluate::LabeledRow {
                path,
                category: *cat,
                is_loop,
            });
        }
    }
    let report: Report = evaluate(&rows, |p| observed.get(p).cloned());
    assert_eq!(report.total, 20);
    assert_eq!(report.missing, 0);
    assert!((report.accuracy - 17.0 / 20.0).abs() < 1e-9);
    assert!((report.loop_accuracy - 19.0 / 20.0).abs() < 1e-9);
    let snare = report.category(Category::Snare).unwrap();
    assert_eq!((snare.tp, snare.fp, snare.fn_), (4, 2, 1));
    assert!((snare.precision() - 4.0 / 6.0).abs() < 1e-9);
    assert!((snare.recall() - 0.8).abs() < 1e-9);
    assert!(report.category_pass, "85% <= 85%");
    assert!(report.loop_pass);
    assert!(report.pass());

    let text = report.to_string();
    assert!(text.contains("kick"), "{text}");
    assert!(text.contains("precision"), "{text}");
    assert!(text.contains("recall"), "{text}");
    assert!(text.contains("PASS"), "{text}");
    assert!(!text.contains("FAIL"), "{text}");

    // One more wrong category drops below 85% and fails SC1.
    observed.get_mut("/lib/kick/1.wav").unwrap().category = Some(Category::Bass);
    let report = evaluate(&rows, |p| observed.get(p).cloned());
    assert!(!report.category_pass);
    assert!(!report.pass());
    assert!(report.to_string().contains("FAIL"));

    // Paths not in the library count as missing and as wrong.
    let report = evaluate(&rows, |_| None);
    assert_eq!(report.missing, 20);
    assert_eq!(report.accuracy, 0.0);
}

#[test]
fn evaluate_library_resolves_csv_paths_against_roots() {
    let (f, ids) = seeded_library(4);
    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    categorize_embedded(&f.lib, &head).unwrap();
    let _ = ids;

    let mut csv = String::from("path,category,is_loop\n");
    for cat in CLASSES {
        let folder = match cat {
            Category::Kick => "Drums/Kicks",
            Category::Snare => "Drums/Snares",
            Category::HiHat => "Drums/HiHats",
            Category::Bass => "Bass",
            Category::Pad => "Pads",
            _ => unreachable!(),
        };
        for i in 0..4 {
            let full = f
                .root_dir
                .join(format!("{folder}/{}_{i:02}.wav", cat.as_str()));
            csv.push_str(&format!("{},{},false\n", full.display(), cat.as_str()));
        }
    }
    let csv_path = f.root_dir.parent().unwrap().join("labels.csv");
    fs::write(&csv_path, &csv).unwrap();

    let rows = parse_labels_csv(&fs::read_to_string(&csv_path).unwrap()).unwrap();
    assert_eq!(rows.len(), 20);
    let report = evaluate_library(&f.lib, &rows).unwrap();
    assert_eq!(report.total, 20);
    assert_eq!(report.missing, 0);
    assert!(report.accuracy >= 0.85, "{report}");
    assert!((report.loop_accuracy - 1.0).abs() < 1e-9);
    assert!(report.pass(), "{report}");

    let outside = vec![engine::analyze::evaluate::LabeledRow {
        path: Path::new("/nowhere/kick.wav").display().to_string(),
        category: Category::Kick,
        is_loop: false,
    }];
    let report = evaluate_library(&f.lib, &outside).unwrap();
    assert_eq!(report.missing, 1);
}

// ---------------------------------------------------------------------------
// Label export (U12): in-app corrections become the SC1 labels CSV
// ---------------------------------------------------------------------------

#[test]
fn export_labels_writes_corrected_samples_that_parse_back_as_labels() {
    let (f, ids) = seeded_library(3);
    let mut rng = Lcg(21);
    let looped = add_embedded(&f, "Loops/Drum Loop ünïcode 01.wav", 2, &mut rng, true);

    // Nothing corrected yet: the export is empty, only the header remains.
    let none = export_labels(&f.lib).unwrap();
    assert!(none.is_empty());
    assert_eq!(labels_to_csv(&none), "path,category,is_loop\n");
    assert!(parse_labels_csv(&labels_to_csv(&none)).unwrap().is_empty());

    correct(&f.lib, ids[0][1], Some(Category::Snare)).unwrap();
    correct(&f.lib, looped, Some(Category::HiHat)).unwrap();

    let exported = export_labels(&f.lib).unwrap();
    assert_eq!(exported.len(), 2, "one row per corrected sample");
    let csv = labels_to_csv(&exported);
    let out = f.root_dir.parent().unwrap().join("labels.csv");
    fs::write(&out, &csv).unwrap();

    let rows = parse_labels_csv(&fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(rows, exported, "round-trips through the labels parser");

    let by_path = |suffix: &str| {
        rows.iter()
            .find(|r| r.path.ends_with(suffix))
            .unwrap_or_else(|| panic!("no exported row ends with {suffix}: {rows:?}"))
    };
    let kick = by_path("kick_01.wav");
    assert_eq!(kick.category, Category::Snare);
    assert!(!kick.is_loop);
    assert!(
        Path::new(&kick.path).is_absolute(),
        "paths are absolute: {}",
        kick.path
    );
    assert!(
        kick.path.starts_with(&normalize_absolute(&f.root_dir)),
        "root joined with rel_path: {}",
        kick.path
    );
    let hat = by_path("Drum Loop ünïcode 01.wav");
    assert_eq!(hat.category, Category::HiHat);
    assert!(hat.is_loop);

    // Scoring uses held-out predictions, not the corrections themselves: the
    // kick relabeled as a snare still sounds like a kick, so it counts as
    // wrong even though the app now shows "snare" for it.
    let head = CategoryHead::train_from_library(&f.lib).unwrap();
    categorize_embedded(&f.lib, &head).unwrap();
    let report = evaluate_library(&f.lib, &rows).unwrap();
    assert_eq!(report.missing, 0);
    assert_eq!(report.category(Category::Snare).unwrap().tp, 0, "{report}");
    assert!(!report.category_pass, "{report}");
    assert!(report.loop_pass, "{report}");
}
