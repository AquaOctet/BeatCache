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
use crate::db::queries::is_usable_vector as is_usable;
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

/// Most keyword-seeded rows per category in a training set. Sample packs are
/// lopsided (tens of thousands of loops, a couple of thousand pads), so an
/// uncapped set both biases the head and grows without bound; on a
/// 139,000-sample library more rows than this did not improve held-out
/// accuracy. Corrections are never capped.
pub const MAX_SEED_ROWS_PER_CATEGORY: usize = 2000;

/// Predictions written per transaction by [`recategorize`].
const PREDICTION_BATCH: usize = 2000;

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
    /// An unusable vector is uncertain with no confidence at all.
    pub fn predict(&self, features: &[f32]) -> Prediction {
        if !is_usable(features) {
            return Prediction {
                category: None,
                confidence: 0.0,
                best: None,
                probabilities: vec![0.0; self.weights.classes()],
            };
        }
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
        Self::train_next(lib, &TrainingSet::from_library(lib)?, cfg)
    }

    /// Trains on an already loaded `set`, numbered after the stored head.
    pub fn train_next(lib: &Library, set: &TrainingSet, cfg: &TrainConfig) -> db::Result<Self> {
        let previous = lib.load_head()?.map_or(0, |h| h.version);
        let mut head = Self::train_on(set, cfg, |_| true);
        head.version = previous + 1;
        Ok(head)
    }

    /// Trains on the rows of `set` whose sample passes `keep` (version 0).
    pub fn train_on(set: &TrainingSet, cfg: &TrainConfig, keep: impl Fn(SampleId) -> bool) -> Self {
        let examples: Vec<Example> = set
            .rows
            .iter()
            .filter(|r| keep(r.sample_id))
            .map(|r| Example {
                features: r.features.clone(),
                label: r.category.index(),
                weight: r.weight,
            })
            .collect();
        Self {
            weights: train(&examples, Category::COUNT, cfg),
            version: 0,
            last_correction_id: set.last_correction_id,
        }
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
    /// stored blob is from an incompatible format, not finite, or knows a
    /// single category.
    pub fn load(lib: &Library) -> db::Result<Option<Self>> {
        Ok(Self::load_any(lib)?.filter(|h| h.weights.tells_classes_apart()))
    }

    fn load_any(lib: &Library) -> db::Result<Option<Self>> {
        Ok(lib.load_head()?.and_then(|h| {
            Weights::from_bytes(&h.weights).map(|weights| Self {
                weights,
                version: h.version,
                last_correction_id: h.last_correction_id,
            })
        }))
    }

    /// Discards a stored head that was trained on a single category, as
    /// v0.1.0 did, with the predictions it made: it gives every sample that
    /// category. Corrections stay.
    pub fn withdraw_one_sided(lib: &Library) -> db::Result<()> {
        if Self::load_any(lib)?.is_some_and(|h| !h.weights.tells_classes_apart()) {
            lib.withdraw_head()?;
        }
        Ok(())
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
/// with a usable stored vector and either a correction or a keyword seed, at
/// most [`MAX_SEED_ROWS_PER_CATEGORY`] seeds per category.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainingSet {
    rows: Vec<TrainingRow>,
    last_correction_id: i64,
}

impl TrainingSet {
    pub fn from_library(lib: &Library) -> db::Result<Self> {
        Self::from_library_capped(lib, MAX_SEED_ROWS_PER_CATEGORY)
    }

    /// [`from_library`](Self::from_library) with at most `max_seeds` keyword
    /// seeds per category.
    pub fn from_library_capped(lib: &Library, max_seeds: usize) -> db::Result<Self> {
        let last_correction_id = lib.latest_correction_id()?;
        let samples =
            lib.samples_in_states(&[AnalysisState::Embedded, AnalysisState::Categorized])?;
        let mut paths: std::collections::HashMap<SampleId, Vec<String>> =
            std::collections::HashMap::new();
        for (id, rel) in lib.present_paths()? {
            paths.entry(id).or_default().push(rel);
        }
        // Label first, then load only the vectors that are kept.
        let mut labeled: Vec<(Sample, (Category, LabelSource, f32))> = Vec::new();
        for s in samples {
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
            if let Some(label) = label {
                labeled.push((s, label));
            }
        }
        // Content-hash order is a stable shuffle, so the seeds kept for a
        // category are spread over every pack rather than the first ones.
        labeled.sort_by_key(|(s, _)| (s.content_hash.digest, s.id));
        let mut seeds = [0usize; Category::COUNT];
        labeled.retain(|(_, (category, source, _))| {
            if *source == LabelSource::Correction {
                return true;
            }
            seeds[category.index()] += 1;
            seeds[category.index()] <= max_seeds
        });
        let mut wanted: std::collections::HashMap<SampleId, _> = labeled
            .into_iter()
            .map(|(s, label)| (s.id, (s, label)))
            .collect();
        let mut rows = Vec::with_capacity(wanted.len());
        lib.for_each_vector(|id, vector| {
            let row = wanted.remove(&id).filter(|_| is_usable(&vector));
            if let Some((s, (category, source, weight))) = row {
                rows.push(TrainingRow {
                    sample_id: id,
                    category,
                    source,
                    weight,
                    features: assemble_features(&vector, s.duration, &s.descriptors),
                });
            }
            Ok(!wanted.is_empty())
        })?;
        rows.sort_by_key(|r| r.sample_id);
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

    /// Whether the rows cover at least two categories. A head trained on one
    /// has nothing to tell it from and gives every sample that category.
    pub fn is_trainable(&self) -> bool {
        self.rows
            .first()
            .is_some_and(|first| self.rows.iter().any(|r| r.category != first.category))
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

/// Applies `head` to every embedded sample, already categorized ones
/// included, so a retrain improves the whole library and not only what is
/// analyzed afterwards. Producer corrections are untouched. A sample whose
/// stored vector is unusable goes back to the embedding stage instead.
/// Checks `keep_going` between batches and returns `None` when it stopped
/// early, else how many samples were predicted.
pub fn recategorize(
    lib: &Library,
    head: &CategoryHead,
    keep_going: impl Fn() -> bool,
) -> db::Result<Option<usize>> {
    let samples: std::collections::HashMap<SampleId, (Option<f64>, Descriptors)> = lib
        .samples_in_states(&[AnalysisState::Embedded, AnalysisState::Categorized])?
        .into_iter()
        .map(|s| (s.id, (s.duration, s.descriptors)))
        .collect();
    let mut batch = Vec::with_capacity(PREDICTION_BATCH);
    let mut unusable = Vec::new();
    let mut n = 0;
    let mut finished = true;
    lib.for_each_vector(|id, vector| {
        let Some((duration, descriptors)) = samples.get(&id) else {
            return Ok(true);
        };
        if !is_usable(&vector) {
            unusable.push(id);
            return Ok(true);
        }
        let p = head.predict(&assemble_features(&vector, *duration, descriptors));
        batch.push((
            id,
            p.category.map(Category::as_str),
            f64::from(p.confidence),
        ));
        n += 1;
        if batch.len() == PREDICTION_BATCH {
            lib.set_predictions(&batch)?;
            batch.clear();
            finished = keep_going();
        }
        Ok(finished)
    })?;
    lib.set_predictions(&batch)?;
    lib.discard_vectors(&unusable)?;
    Ok(finished.then_some(n))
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
