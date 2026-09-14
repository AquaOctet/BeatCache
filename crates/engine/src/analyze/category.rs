//! The category head (KTD4, R8): feature assembly, prediction with a
//! confidence floor, the training set drawn from the library, persistence of
//! the trained weights, and producer corrections.
//!
//! Every embedded sample gets a category from [`CategoryHead::predict`] over
//! the 960 mn10_as features plus four normalized descriptors. The training
//! set is built by [`TrainingSet::from_library`]: a producer correction is
//! the label whenever one exists (weight [`CORRECTION_WEIGHT`]), otherwise a
//! keyword seed from the path (weight by tier), otherwise the sample is not
//! a training row. Predictions under [`CONFIDENCE_FLOOR`] are stored with no
//! category and shown as "uncertain"; [`effective_category`] is the single
//! place that decides what a sample shows.

use std::time::{SystemTime, UNIX_EPOCH};

use super::embedding::EMBED_DIM;
use super::seed_labels::{seed_label, seed_weight, LabelSource};
use super::taxonomy::Category;
use super::train::{train, Example, TrainConfig, Weights};
use crate::db::{self, AnalysisState, Descriptors, Library, Sample, SampleId, StoredHead};

/// Predictions with a top probability below this are "uncertain": the
/// sample is categorized but shows no category. 0.5 means the head must
/// prefer one class over all others combined; on a 13-way softmax a
/// well-separated sample sits far above it while a genuinely ambiguous one
/// (kick versus 808 bass) sits below.
pub const CONFIDENCE_FLOOR: f32 = 0.5;

/// A retrain is requested once this many corrections have been recorded
/// since the last training run (KTD4). Small enough that a session of
/// fixing one pack's labels is rewarded, large enough that each click does
/// not retrain.
pub const RETRAIN_CORRECTIONS_THRESHOLD: usize = 25;

/// Training weight of a producer correction; a strong seed weighs 1.0.
pub const CORRECTION_WEIGHT: f32 = 4.0;

/// Number of normalized descriptors appended to the embedding.
pub const NUM_DESCRIPTOR_FEATURES: usize = 4;

/// Input width of the head.
pub const FEATURE_DIM: usize = EMBED_DIM + NUM_DESCRIPTOR_FEATURES;

/// Duration that maps to 1.0 on the log duration scale.
const DURATION_CEIL_SECS: f64 = 60.0;

/// Builds the head input: the embedding followed by duration (log scale,
/// 0..1 up to 60 s), brightness (0..100 -> 0..1), loudness (-60..0 LUFS ->
/// 0..1), and the loop flag (0/1). Missing descriptors map to a neutral 0.5.
pub fn assemble_features(embedding: &[f32], duration: Option<f64>, d: &Descriptors) -> Vec<f32> {
    let unit = |v: Option<f64>, f: fn(f64) -> f64| v.map_or(0.5, |v| f(v).clamp(0.0, 1.0) as f32);
    let mut out = Vec::with_capacity(FEATURE_DIM);
    out.extend_from_slice(embedding);
    out.push(unit(duration, |s| {
        (1.0 + s.max(0.0)).ln() / (1.0 + DURATION_CEIL_SECS).ln()
    }));
    out.push(unit(d.brightness, |b| b / 100.0));
    out.push(unit(d.loudness_lufs, |l| (l + 60.0) / 60.0));
    out.push(d.is_loop.map_or(0.5, |l| if l { 1.0 } else { 0.0 }));
    out
}

/// The head's answer for one sample.
#[derive(Debug, Clone, PartialEq)]
pub struct Prediction {
    /// The category to assign, or `None` when the head is not confident.
    pub category: Option<Category>,
    /// Probability of the best class, whether or not it cleared the floor.
    pub confidence: f32,
    /// The best class even when uncertain (for diagnostics).
    pub best: Option<Category>,
    /// Full posterior in class-index order.
    pub probabilities: Vec<f32>,
}

impl Prediction {
    pub fn is_uncertain(&self) -> bool {
        self.category.is_none()
    }
}

/// A trained head plus its bookkeeping.
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryHead {
    weights: Weights,
    version: i64,
    last_correction_id: i64,
}

impl CategoryHead {
    /// Wraps freshly trained weights (version 0, no corrections seen).
    pub fn from_weights(weights: Weights) -> Self {
        Self {
            weights,
            version: 0,
            last_correction_id: 0,
        }
    }

    pub fn weights(&self) -> &Weights {
        &self.weights
    }

    /// Training run number; increments on every [`CategoryHead::train_from_library`].
    pub fn version(&self) -> i64 {
        self.version
    }

    /// Predicts from an assembled feature vector (see [`assemble_features`]).
    pub fn predict(&self, features: &[f32]) -> Prediction {
        let probabilities = self.weights.probabilities(features);
        let best_index = super::train::argmax(&probabilities);
        let confidence = probabilities.get(best_index).copied().unwrap_or(0.0);
        let best = Category::from_index(best_index);
        Prediction {
            category: if confidence >= CONFIDENCE_FLOOR {
                best
            } else {
                None
            },
            confidence,
            best,
            probabilities,
        }
    }

    /// Trains a new head from the library's corrections and seeds with the
    /// default configuration. The version is one above the stored head's.
    pub fn train_from_library(lib: &Library) -> db::Result<Self> {
        Self::train_from_library_with(lib, &TrainConfig::default())
    }

    pub fn train_from_library_with(lib: &Library, cfg: &TrainConfig) -> db::Result<Self> {
        let set = TrainingSet::from_library(lib)?;
        let previous = lib.load_head()?.map_or(0, |h| h.version);
        let examples: Vec<Example> = set
            .rows
            .iter()
            .map(|r| Example {
                features: r.features.clone(),
                label: r.category.index(),
                weight: r.weight,
            })
            .collect();
        Ok(Self {
            weights: train(&examples, Category::COUNT, cfg),
            version: previous + 1,
            last_correction_id: set.last_correction_id,
        })
    }

    /// Persists the head, replacing any stored one.
    pub fn save(&self, lib: &Library) -> db::Result<()> {
        lib.store_head(&StoredHead {
            version: self.version,
            weights: self.weights.to_bytes(),
            last_correction_id: self.last_correction_id,
            trained_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64),
        })
    }

    /// Loads the persisted head; `None` when none was trained yet or the
    /// stored blob is from an incompatible format.
    pub fn load(lib: &Library) -> db::Result<Option<Self>> {
        Ok(lib.load_head()?.and_then(|h| {
            Weights::from_bytes(&h.weights).map(|weights| Self {
                weights,
                version: h.version,
                last_correction_id: h.last_correction_id,
            })
        }))
    }
}

/// One labeled row of the training set.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainingRow {
    pub sample_id: SampleId,
    pub category: Category,
    pub source: LabelSource,
    pub weight: f32,
    pub features: Vec<f32>,
}

/// The labeled subset of the library: every embedded or categorized sample
/// with a stored vector and either a correction or a keyword seed.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainingSet {
    rows: Vec<TrainingRow>,
    last_correction_id: i64,
}

impl TrainingSet {
    pub fn from_library(lib: &Library) -> db::Result<Self> {
        let last_correction_id = lib.latest_correction_id()?;
        let samples =
            lib.samples_in_states(&[AnalysisState::Embedded, AnalysisState::Categorized])?;
        let mut vectors: std::collections::HashMap<SampleId, Vec<f32>> = lib
            .all_vectors()?
            .into_iter()
            .map(|v| (v.sample_id, v.vector))
            .collect();
        let mut paths: std::collections::HashMap<SampleId, Vec<String>> =
            std::collections::HashMap::new();
        for (id, rel) in lib.present_paths()? {
            paths.entry(id).or_default().push(rel);
        }
        let mut rows = Vec::new();
        for s in samples {
            let Some(vector) = vectors.remove(&s.id) else {
                continue;
            };
            let label = match s.corrected_category.as_deref().and_then(Category::parse) {
                Some(c) => Some((c, LabelSource::Correction, CORRECTION_WEIGHT)),
                None => paths
                    .get(&s.id)
                    .into_iter()
                    .flatten()
                    .filter_map(|p| seed_label(p))
                    .max_by_key(|seed| seed.tier)
                    .map(|seed| (seed.category, seed.source, seed_weight(seed.tier))),
            };
            let Some((category, source, weight)) = label else {
                continue;
            };
            rows.push(TrainingRow {
                sample_id: s.id,
                category,
                source,
                weight,
                features: assemble_features(&vector, s.duration, &s.descriptors),
            });
        }
        Ok(Self {
            rows,
            last_correction_id,
        })
    }

    pub fn rows(&self) -> &[TrainingRow] {
        &self.rows
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn labeled_ids(&self) -> Vec<SampleId> {
        self.rows.iter().map(|r| r.sample_id).collect()
    }

    pub fn label_for(&self, id: SampleId) -> Option<&TrainingRow> {
        self.rows.iter().find(|r| r.sample_id == id)
    }

    /// Newest correction id included in this set.
    pub fn last_correction_id(&self) -> i64 {
        self.last_correction_id
    }
}

/// Predicts and stores a category for every sample in `Embedded`, moving
/// each to `Categorized` (one transactional stage commit per sample, KTD12).
/// Samples without a stored vector are left in `Embedded`. Returns how many
/// samples were categorized.
pub fn categorize_embedded(lib: &Library, head: &CategoryHead) -> db::Result<usize> {
    let mut n = 0;
    for s in lib.samples_in_states(&[AnalysisState::Embedded])? {
        let Some(vector) = lib.get_vector(s.id)? else {
            continue;
        };
        let p = head.predict(&assemble_features(&vector, s.duration, &s.descriptors));
        lib.set_prediction(
            s.id,
            p.category.map(Category::as_str),
            f64::from(p.confidence),
        )?;
        n += 1;
    }
    Ok(n)
}

/// Records a producer correction (`None` clears it). The stored prediction
/// is kept; [`effective_category`] prefers the correction from now on, and
/// the next retrain uses it as the label.
pub fn correct(lib: &Library, id: SampleId, category: Option<Category>) -> db::Result<()> {
    lib.correct_category(id, category.map(Category::as_str))
}

/// Corrections recorded since the stored head was trained (all of them when
/// no head is stored).
pub fn corrections_since_training(lib: &Library) -> db::Result<u64> {
    let after = lib.load_head()?.map_or(0, |h| h.last_correction_id);
    lib.corrections_after(after)
}

/// True when no head is stored or at least
/// [`RETRAIN_CORRECTIONS_THRESHOLD`] corrections arrived since training.
pub fn needs_retrain(lib: &Library) -> db::Result<bool> {
    let Some(head) = lib.load_head()? else {
        return Ok(true);
    };
    Ok(lib.corrections_after(head.last_correction_id)? >= RETRAIN_CORRECTIONS_THRESHOLD as u64)
}

/// The category a sample shows: the producer's correction, else the stored
/// prediction when it cleared [`CONFIDENCE_FLOOR`], else `None` (uncertain
/// or not yet categorized).
pub fn effective_category(sample: &Sample) -> Option<Category> {
    if let Some(c) = sample
        .corrected_category
        .as_deref()
        .and_then(Category::parse)
    {
        return Some(c);
    }
    let confident = sample
        .category_confidence
        .is_some_and(|c| c >= f64::from(CONFIDENCE_FLOOR));
    if !confident {
        return None;
    }
    sample.category.as_deref().and_then(Category::parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_normalization_is_bounded_and_neutral_when_missing() {
        let e = vec![0.0; EMBED_DIM];
        let none = assemble_features(&e, None, &Descriptors::default());
        assert_eq!(&none[EMBED_DIM..], &[0.5, 0.5, 0.5, 0.5]);
        let d = Descriptors {
            brightness: Some(250.0),
            loudness_lufs: Some(-120.0),
            is_loop: Some(false),
            ..Descriptors::default()
        };
        let f = assemble_features(&e, Some(60.0), &d);
        assert_eq!(&f[EMBED_DIM..], &[1.0, 1.0, 0.0, 0.0]);
        let short = assemble_features(&e, Some(0.0), &d);
        assert_eq!(short[EMBED_DIM], 0.0);
    }
}
