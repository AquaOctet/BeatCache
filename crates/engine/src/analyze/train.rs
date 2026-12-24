//! Pure-Rust multinomial logistic regression (softmax head) trained with
//! weighted mini-batch SGD and L2 regularization (KTD4).
//!
//! Features are standardized per dimension (mean, inverse standard
//! deviation) and scaled by `1 / sqrt(dim)` so the squared norm of an input
//! is about one regardless of dimension; that keeps one learning rate valid
//! for the 964-wide embedding-plus-descriptor input. The standardization is
//! part of [`Weights`] so inference applies the same transform.
//!
//! Training is deterministic: the shuffle uses a fixed-seed xorshift and the
//! arithmetic is sequential `f32`, so equal inputs give byte-equal weights.

/// One labeled training example.
#[derive(Debug, Clone, PartialEq)]
pub struct Example {
    pub features: Vec<f32>,
    /// Class index in `0..classes`.
    pub label: usize,
    /// Relative importance in the loss (corrections outrank seeds).
    pub weight: f32,
}

/// Hyperparameters.
#[derive(Debug, Clone, PartialEq)]
pub struct TrainConfig {
    /// Passes over the data; raised so that at least `min_steps` mini-batch
    /// updates happen, which keeps tiny sets (a few seeds per class) from
    /// stopping while the head is still near uniform.
    pub epochs: usize,
    pub min_steps: usize,
    pub learning_rate: f32,
    /// L2 penalty coefficient on the weight matrix (not the biases).
    pub l2: f32,
    pub batch_size: usize,
    /// Shuffle seed; equal seeds give equal results.
    pub seed: u64,
}

impl Default for TrainConfig {
    fn default() -> Self {
        Self {
            epochs: 10,
            min_steps: 200,
            learning_rate: 2.0,
            l2: 1e-4,
            batch_size: 32,
            seed: 0x5eed_cafe,
        }
    }
}

/// Serialization format version written into the byte blob.
pub const WEIGHTS_FORMAT: u32 = 1;
const MAGIC: &[u8; 4] = b"SOCH";

/// A trained softmax head: standardization plus a `classes x dim` weight
/// matrix and a bias per class.
#[derive(Debug, Clone, PartialEq)]
pub struct Weights {
    classes: usize,
    dim: usize,
    mean: Vec<f32>,
    /// `1 / (std * sqrt(dim))`, or 0 for a constant feature.
    scale: Vec<f32>,
    /// Row-major `classes x dim`.
    w: Vec<f32>,
    b: Vec<f32>,
}

impl Weights {
    pub fn classes(&self) -> usize {
        self.classes
    }

    pub fn dim(&self) -> usize {
        self.dim
    }

    /// Standardized copy of `x` (missing trailing features count as the mean).
    fn transform(&self, x: &[f32]) -> Vec<f32> {
        (0..self.dim)
            .map(|j| (x.get(j).copied().unwrap_or(self.mean[j]) - self.mean[j]) * self.scale[j])
            .collect()
    }

    fn logits_of(&self, z: &[f32]) -> Vec<f32> {
        (0..self.classes)
            .map(|c| {
                let row = &self.w[c * self.dim..(c + 1) * self.dim];
                row.iter().zip(z).map(|(w, x)| w * x).sum::<f32>() + self.b[c]
            })
            .collect()
    }

    /// Class posterior for raw (unstandardized) features.
    pub fn probabilities(&self, x: &[f32]) -> Vec<f32> {
        softmax(&self.logits_of(&self.transform(x)))
    }

    /// Most probable class for raw features.
    pub fn argmax(&self, x: &[f32]) -> usize {
        argmax(&self.probabilities(x))
    }

    /// Little-endian blob: magic, format, classes, dim, then mean, scale,
    /// w, b as `f32`s.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + 4 * (2 * self.dim + self.w.len() + self.b.len()));
        out.extend_from_slice(MAGIC);
        for v in [WEIGHTS_FORMAT, self.classes as u32, self.dim as u32] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        for f in self
            .mean
            .iter()
            .chain(&self.scale)
            .chain(&self.w)
            .chain(&self.b)
        {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out
    }

    /// Whether every number is finite. One that is not makes every
    /// probability NaN, so such weights are useless for any input.
    pub fn is_finite(&self) -> bool {
        [&self.mean, &self.scale, &self.w, &self.b]
            .into_iter()
            .flatten()
            .all(|x| x.is_finite())
    }

    /// Whether the training examples covered at least two classes. Classes
    /// without examples all start at zero and get the same updates, so their
    /// rows stay identical; a class with examples differs from them. (With two
    /// classes in total the question cannot be answered; the head has 13.)
    pub fn tells_classes_apart(&self) -> bool {
        let row = |c: usize| (&self.w[c * self.dim..(c + 1) * self.dim], self.b[c]);
        // Two of any three rows are without examples if at most one has some.
        let untrained = if self.classes > 2 && row(0) != row(1) && row(0) != row(2) {
            1
        } else {
            0
        };
        (0..self.classes)
            .filter(|&c| row(c) != row(untrained))
            .count()
            > 1
    }

    /// Inverse of [`Weights::to_bytes`]; `None` for a malformed or foreign
    /// blob, or one with weights that are not finite.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 16 || &bytes[..4] != MAGIC {
            return None;
        }
        let u32_at =
            |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let (format, classes, dim) = (u32_at(4), u32_at(8) as usize, u32_at(12) as usize);
        if format != WEIGHTS_FORMAT || classes == 0 || dim == 0 {
            return None;
        }
        let expected = 2 * dim + classes * dim + classes;
        let body = &bytes[16..];
        if body.len() != expected * 4 {
            return None;
        }
        let mut floats = body
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        let mut take = |n: usize| floats.by_ref().take(n).collect::<Vec<f32>>();
        let weights = Self {
            classes,
            dim,
            mean: take(dim),
            scale: take(dim),
            w: take(classes * dim),
            b: take(classes),
        };
        weights.is_finite().then_some(weights)
    }
}

/// Numerically stable softmax.
pub fn softmax(logits: &[f32]) -> Vec<f32> {
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = logits.iter().map(|l| (l - max).exp()).collect();
    let sum: f32 = exps.iter().sum();
    exps.iter().map(|e| e / sum).collect()
}

/// Index of the largest value (first on ties).
pub fn argmax(values: &[f32]) -> usize {
    values
        .iter()
        .enumerate()
        .fold((0, f32::NEG_INFINITY), |best, (i, &v)| {
            if v > best.1 {
                (i, v)
            } else {
                best
            }
        })
        .0
}

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = (self.next() % (i as u64 + 1)) as usize;
            items.swap(i, j);
        }
    }
}

/// Trains a `classes`-way softmax head on `examples`. Labels at or beyond
/// `classes` are ignored. Every example must have the same feature length.
pub fn train(examples: &[Example], classes: usize, cfg: &TrainConfig) -> Weights {
    let examples: Vec<&Example> = examples
        .iter()
        .filter(|e| e.label < classes && e.weight > 0.0)
        .collect();
    let dim = examples.first().map_or(0, |e| e.features.len());
    let (mean, scale) = standardization(&examples, dim);
    let mut weights = Weights {
        classes,
        dim,
        mean,
        scale,
        w: vec![0.0; classes * dim],
        b: vec![0.0; classes],
    };
    if examples.is_empty() {
        return weights;
    }
    let inputs: Vec<Vec<f32>> = examples
        .iter()
        .map(|e| weights.transform(&e.features))
        .collect();
    let mut order: Vec<usize> = (0..examples.len()).collect();
    let mut rng = XorShift(cfg.seed | 1);
    let batch = cfg.batch_size.max(1);
    let mut grad_w = vec![0.0f32; classes * dim];
    let mut grad_b = vec![0.0f32; classes];
    let batches_per_epoch = examples.len().div_ceil(batch);
    let epochs = cfg.epochs.max(cfg.min_steps.div_ceil(batches_per_epoch));

    for epoch in 0..epochs {
        let lr = cfg.learning_rate / (1.0 + 0.05 * epoch as f32);
        rng.shuffle(&mut order);
        for chunk in order.chunks(batch) {
            grad_w.iter_mut().for_each(|g| *g = 0.0);
            grad_b.iter_mut().for_each(|g| *g = 0.0);
            let total: f32 = chunk.iter().map(|&i| examples[i].weight).sum();
            for &i in chunk {
                let z = &inputs[i];
                let p = softmax(&weights.logits_of(z));
                let scale = examples[i].weight / total;
                for c in 0..classes {
                    let g = scale * (p[c] - if c == examples[i].label { 1.0 } else { 0.0 });
                    // Classes the model already rules out contribute nothing
                    // measurable; skipping them is most of the speed on a
                    // 13-way head.
                    if g.abs() < 1e-6 {
                        continue;
                    }
                    let row = &mut grad_w[c * dim..(c + 1) * dim];
                    for (gw, x) in row.iter_mut().zip(z) {
                        *gw += g * x;
                    }
                    grad_b[c] += g;
                }
            }
            for (w, g) in weights.w.iter_mut().zip(&grad_w) {
                *w -= lr * (g + cfg.l2 * *w);
            }
            for (b, g) in weights.b.iter_mut().zip(&grad_b) {
                *b -= lr * g;
            }
        }
    }
    weights
}

/// Per-feature mean and `1 / (std * sqrt(dim))`; 0 for constant features.
fn standardization(examples: &[&Example], dim: usize) -> (Vec<f32>, Vec<f32>) {
    let n = examples.len().max(1) as f32;
    let mut mean = vec![0.0f32; dim];
    for e in examples {
        for (m, x) in mean.iter_mut().zip(&e.features) {
            *m += x / n;
        }
    }
    let mut var = vec![0.0f32; dim];
    for e in examples {
        for ((v, x), m) in var.iter_mut().zip(&e.features).zip(&mean) {
            *v += (x - m) * (x - m) / n;
        }
    }
    let norm = (dim.max(1) as f32).sqrt();
    let scale = var
        .iter()
        .map(|v| {
            if *v > 1e-12 {
                1.0 / (v.sqrt() * norm)
            } else {
                0.0
            }
        })
        .collect();
    (mean, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_training_set_yields_zero_head() {
        let w = train(&[], 3, &TrainConfig::default());
        assert_eq!(w.classes(), 3);
        assert_eq!(w.dim(), 0);
        assert_eq!(w.probabilities(&[]), vec![1.0 / 3.0; 3]);
        assert_eq!(
            Weights::from_bytes(&w.to_bytes()),
            None,
            "zero dim is rejected"
        );
    }

    #[test]
    fn softmax_sums_to_one_and_argmax_breaks_ties_first() {
        let p = softmax(&[1.0, 2.0, 3.0]);
        assert!((p.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        assert_eq!(argmax(&[0.5, 0.5]), 0);
        assert_eq!(argmax(&[]), 0);
    }

    #[test]
    fn two_point_problem_is_learned() {
        let examples = vec![
            Example {
                features: vec![1.0, 0.0],
                label: 0,
                weight: 1.0,
            },
            Example {
                features: vec![0.0, 1.0],
                label: 1,
                weight: 1.0,
            },
        ];
        let w = train(&examples, 2, &TrainConfig::default());
        assert_eq!(w.argmax(&[1.0, 0.0]), 0);
        assert_eq!(w.argmax(&[0.0, 1.0]), 1);
        assert_eq!(w.argmax(&[1.0]), 0, "short input pads with the mean");
    }

    #[test]
    fn a_head_trained_on_one_class_is_told_from_a_real_one() {
        let example = |label: usize, x: f32| Example {
            features: vec![x, 1.0 - x, x * x],
            label,
            weight: 1.0,
        };
        for a in 0..5 {
            let one: Vec<_> = (0..20).map(|i| example(a, i as f32 / 20.0)).collect();
            let head = train(&one, 5, &TrainConfig::default());
            assert!(!head.tells_classes_apart(), "only class {a}");
            for b in (0..5).filter(|b| *b != a) {
                let mut two = one.clone();
                two.push(example(b, 0.5));
                let head = train(&two, 5, &TrainConfig::default());
                assert!(head.tells_classes_apart(), "classes {a} and {b}");
            }
        }
        assert!(!train(&[], 5, &TrainConfig::default()).tells_classes_apart());
    }
}
