//! SC1 evaluation: compares a hand-labeled CSV (path, category, is_loop)
//! against what the head predicts for each file and reports per-category
//! precision and recall, overall accuracy, loop accuracy, and PASS/FAIL
//! against the SC1 thresholds. The `evaluate` binary is a thin wrapper.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;

use super::category::{assemble_features, CategoryHead, TrainingSet};
use super::taxonomy::Category;
use super::train::TrainConfig;
use crate::db::{self, AnalysisState, Library, Sample, SampleId};
use crate::path::{normalize_absolute, RelPath};

/// SC1: automatic category matches the owner's label for at least 85 percent.
pub const SC1_CATEGORY_THRESHOLD: f64 = 0.85;
/// SC1: loop versus one-shot matches for at least 95 percent.
pub const SC1_LOOP_THRESHOLD: f64 = 0.95;

/// One line of the labels CSV.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabeledRow {
    /// Absolute path as written in the CSV.
    pub path: String,
    pub category: Category,
    pub is_loop: bool,
}

/// Folds the labeled samples are split into for held-out prediction.
const FOLDS: usize = 5;

/// What the engine says about one labeled path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observed {
    /// The predicted category, `None` when uncertain.
    pub category: Option<Category>,
    pub is_loop: Option<bool>,
}

/// Errors while reading the labels file.
#[derive(Debug, thiserror::Error)]
pub enum LabelsError {
    #[error("line {line}: expected 3 columns (path, category, is_loop), got {got}")]
    Columns { line: usize, got: usize },
    #[error("line {line}: unknown category {0:?}", .category)]
    Category { line: usize, category: String },
    #[error("line {line}: cannot parse loop flag {0:?}", .value)]
    Loop { line: usize, value: String },
    #[error("line {line}: unterminated quote")]
    Quote { line: usize },
}

/// Parses `path,category,is_loop` lines. A header row (first cell `path`)
/// is skipped; blank lines are ignored; cells may be double-quoted with
/// `""` as an escaped quote. Loop flags accept true/false, 1/0, yes/no,
/// loop/one-shot.
pub fn parse_labels_csv(text: &str) -> Result<Vec<LabeledRow>, LabelsError> {
    let mut rows = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let line_no = index + 1;
        if line.trim().is_empty() {
            continue;
        }
        let cells = split_csv_line(line).ok_or(LabelsError::Quote { line: line_no })?;
        if index == 0 && cells.first().map(|c| c.trim().eq_ignore_ascii_case("path")) == Some(true)
        {
            continue;
        }
        if cells.len() != 3 {
            return Err(LabelsError::Columns {
                line: line_no,
                got: cells.len(),
            });
        }
        let category = Category::parse(cells[1].trim()).ok_or_else(|| LabelsError::Category {
            line: line_no,
            category: cells[1].trim().to_string(),
        })?;
        let is_loop = parse_loop_flag(cells[2].trim()).ok_or_else(|| LabelsError::Loop {
            line: line_no,
            value: cells[2].trim().to_string(),
        })?;
        rows.push(LabeledRow {
            path: cells[0].trim().to_string(),
            category,
            is_loop,
        });
    }
    Ok(rows)
}

fn parse_loop_flag(s: &str) -> Option<bool> {
    match s.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "y" | "loop" => Some(true),
        "false" | "0" | "no" | "n" | "one-shot" | "oneshot" | "one_shot" | "one shot" => {
            Some(false)
        }
        _ => None,
    }
}

/// Minimal RFC 4180 line splitter (no embedded newlines).
fn split_csv_line(line: &str) -> Option<Vec<String>> {
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = line.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            ('"', _) => quoted = !quoted,
            (',', false) => cells.push(std::mem::take(&mut cell)),
            _ => cell.push(c),
        }
    }
    if quoted {
        return None;
    }
    cells.push(cell);
    Some(cells)
}

/// Confusion counts for one category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CategoryStats {
    pub category: Category,
    /// Labeled rows with this category.
    pub support: usize,
    pub tp: usize,
    pub fp: usize,
    pub fn_: usize,
}

impl CategoryStats {
    /// `tp / (tp + fp)`; 1.0 when nothing was predicted as this category.
    pub fn precision(&self) -> f64 {
        ratio(self.tp, self.tp + self.fp, 1.0)
    }

    /// `tp / (tp + fn)`; 1.0 when no row carries this label.
    pub fn recall(&self) -> f64 {
        ratio(self.tp, self.tp + self.fn_, 1.0)
    }
}

fn ratio(num: usize, den: usize, empty: f64) -> f64 {
    if den == 0 {
        empty
    } else {
        num as f64 / den as f64
    }
}

/// The evaluation result. `Display` renders the human-readable report.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub total: usize,
    /// Labeled paths the library does not know; counted as wrong.
    pub missing: usize,
    pub correct: usize,
    pub loop_correct: usize,
    pub accuracy: f64,
    pub loop_accuracy: f64,
    /// One entry per taxonomy category, in class order.
    pub per_category: Vec<CategoryStats>,
    pub category_pass: bool,
    pub loop_pass: bool,
}

impl Report {
    pub fn category(&self, category: Category) -> Option<&CategoryStats> {
        self.per_category.iter().find(|s| s.category == category)
    }

    /// Both SC1 thresholds met.
    pub fn pass(&self) -> bool {
        self.category_pass && self.loop_pass
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{:<12} {:>7} {:>9} {:>7}   tp/fp/fn",
            "category", "support", "precision", "recall"
        )?;
        for s in &self.per_category {
            if s.support == 0 && s.fp == 0 {
                continue;
            }
            writeln!(
                f,
                "{:<12} {:>7} {:>8.1}% {:>6.1}%   {}/{}/{}",
                s.category.as_str(),
                s.support,
                s.precision() * 100.0,
                s.recall() * 100.0,
                s.tp,
                s.fp,
                s.fn_
            )?;
        }
        writeln!(f)?;
        writeln!(
            f,
            "category accuracy: {:.1}% ({}/{}, {} missing)  threshold {:.0}%",
            self.accuracy * 100.0,
            self.correct,
            self.total,
            self.missing,
            SC1_CATEGORY_THRESHOLD * 100.0
        )?;
        writeln!(
            f,
            "loop accuracy:     {:.1}% ({}/{})  threshold {:.0}%",
            self.loop_accuracy * 100.0,
            self.loop_correct,
            self.total,
            SC1_LOOP_THRESHOLD * 100.0
        )?;
        let verdict = |ok: bool| if ok { "PASS" } else { "FAIL" };
        writeln!(
            f,
            "SC1: {} (category {}, loop {})",
            verdict(self.pass()),
            verdict(self.category_pass),
            verdict(self.loop_pass)
        )
    }
}

/// Scores `rows` against `lookup`, which returns what the library shows for
/// a labeled path (`None` when the path is unknown, counted as wrong for
/// both measures).
pub fn evaluate(rows: &[LabeledRow], lookup: impl Fn(&str) -> Option<Observed>) -> Report {
    let mut stats: Vec<CategoryStats> = Category::ALL
        .iter()
        .map(|&category| CategoryStats {
            category,
            support: 0,
            tp: 0,
            fp: 0,
            fn_: 0,
        })
        .collect();
    let (mut missing, mut correct, mut loop_correct) = (0, 0, 0);
    for row in rows {
        stats[row.category.index()].support += 1;
        let Some(seen) = lookup(&row.path) else {
            missing += 1;
            stats[row.category.index()].fn_ += 1;
            continue;
        };
        match seen.category {
            Some(c) if c == row.category => {
                correct += 1;
                stats[c.index()].tp += 1;
            }
            Some(c) => {
                stats[c.index()].fp += 1;
                stats[row.category.index()].fn_ += 1;
            }
            None => stats[row.category.index()].fn_ += 1,
        }
        if seen.is_loop == Some(row.is_loop) {
            loop_correct += 1;
        }
    }
    let total = rows.len();
    let accuracy = ratio(correct, total, 0.0);
    let loop_accuracy = ratio(loop_correct, total, 0.0);
    Report {
        total,
        missing,
        correct,
        loop_correct,
        accuracy,
        loop_accuracy,
        per_category: stats,
        category_pass: total > 0 && accuracy >= SC1_CATEGORY_THRESHOLD,
        loop_pass: total > 0 && loop_accuracy >= SC1_LOOP_THRESHOLD,
    }
}

/// Resolves each labeled absolute path to a sample through the library's
/// roots and scores the engine's own answers: the descriptors' loop flag and
/// a *held-out* category prediction.
///
/// The labels usually are the owner's in-app corrections, so neither the
/// category the app shows (the correction itself) nor the stored prediction
/// (from a head trained on that correction) says anything about accuracy.
/// The labeled samples are therefore split into [`FOLDS`] parts, and each
/// part is predicted by a head trained without it.
pub fn evaluate_library(lib: &Library, rows: &[LabeledRow]) -> db::Result<Report> {
    let roots = lib.list_roots()?;
    let mut found: Vec<(&str, Sample)> = Vec::new();
    for row in rows {
        let full = normalize_absolute(Path::new(&row.path));
        let hit = roots.iter().find_map(|root| {
            RelPath::relative_to(&root.path, Path::new(&full)).map(|rel| (root.id, rel))
        });
        let Some((root_id, rel)) = hit else {
            continue;
        };
        let Some(id) = lib.sample_id_by_path(root_id, rel.as_str())? else {
            continue;
        };
        let Some(sample) = lib.get_sample(id)? else {
            continue;
        };
        found.push((row.path.as_str(), sample));
    }
    let predicted = held_out_predictions(lib, found.iter().map(|(_, s)| s))?;
    let observed: HashMap<&str, Observed> = found
        .iter()
        .map(|(path, s)| {
            let seen = Observed {
                category: predicted.get(&s.id).copied().flatten(),
                is_loop: s.descriptors.is_loop,
            };
            (*path, seen)
        })
        .collect();
    Ok(evaluate(rows, |p| observed.get(p).cloned()))
}

/// Predicts each categorized sample with a head that never saw it. Samples
/// that are not analyzed yet get no entry.
fn held_out_predictions<'a>(
    lib: &Library,
    samples: impl Iterator<Item = &'a Sample>,
) -> db::Result<HashMap<SampleId, Option<Category>>> {
    let mut samples: Vec<&Sample> = samples
        .filter(|s| s.analysis_state == AnalysisState::Categorized)
        .collect();
    samples.sort_by_key(|s| s.id);
    samples.dedup_by_key(|s| s.id);
    let mut out = HashMap::new();
    if samples.is_empty() {
        return Ok(out);
    }
    let set = TrainingSet::from_library(lib)?;
    for fold in 0..FOLDS {
        let part: Vec<&Sample> = samples.iter().copied().skip(fold).step_by(FOLDS).collect();
        if part.is_empty() {
            continue;
        }
        let held: HashSet<SampleId> = part.iter().map(|s| s.id).collect();
        let head = CategoryHead::train_on(&set, &TrainConfig::default(), |id| !held.contains(&id));
        for s in part {
            if let Some(vector) = lib.get_vector(s.id)? {
                let features = assemble_features(&vector, s.duration, &s.descriptors);
                out.insert(s.id, head.predict(&features).category);
            }
        }
    }
    Ok(out)
}

/// Collects every sample with a `corrected_category` as labeled rows, one
/// per present path, with absolute paths (root path joined with the stored
/// relative path) so the output feeds [`parse_labels_csv`] unchanged. The
/// loop flag is the descriptor's verdict; samples without one (never
/// analyzed) are skipped since the CSV requires a flag on every row.
pub fn export_labels(lib: &Library) -> db::Result<Vec<LabeledRow>> {
    let roots: HashMap<db::RootId, std::path::PathBuf> = lib
        .list_roots()?
        .into_iter()
        .map(|r| (r.id, r.path))
        .collect();
    let mut rows = Vec::new();
    for sample in lib.corrected_samples()? {
        let Some(category) = sample
            .corrected_category
            .as_deref()
            .and_then(Category::parse)
        else {
            continue;
        };
        let Some(is_loop) = sample.descriptors.is_loop else {
            continue;
        };
        for entry in lib.paths_for_sample(sample.id)? {
            if !entry.present {
                continue;
            }
            let Some(root) = roots.get(&entry.root_id) else {
                continue;
            };
            // Normalize the joined path: roots are stored with forward
            // slashes and `Path::join` would add a backslash on Windows,
            // which left mixed separators in the CSV.
            rows.push(LabeledRow {
                path: normalize_absolute(&root.join(&entry.rel_path)),
                category,
                is_loop,
            });
        }
    }
    Ok(rows)
}

/// Renders rows as the `path,category,is_loop` CSV that [`parse_labels_csv`]
/// reads, header included; paths are quoted when they need it.
pub fn labels_to_csv(rows: &[LabeledRow]) -> String {
    let mut out = String::from("path,category,is_loop\n");
    for row in rows {
        out.push_str(&csv_cell(&row.path));
        out.push(',');
        out.push_str(row.category.as_str());
        out.push(',');
        out.push_str(if row.is_loop { "true" } else { "false" });
        out.push('\n');
    }
    out
}

fn csv_cell(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_splitter_handles_quotes() {
        assert_eq!(split_csv_line("a,b,c").unwrap(), ["a", "b", "c"]);
        assert_eq!(
            split_csv_line("\"x, y\",\"he said \"\"hi\"\"\",z").unwrap(),
            ["x, y", "he said \"hi\"", "z"]
        );
        assert!(split_csv_line("\"open,b").is_none());
    }

    #[test]
    fn labels_csv_quotes_paths_with_commas_and_quotes() {
        let rows = vec![LabeledRow {
            path: "/a/b, \"c\"/kick.wav".into(),
            category: Category::Kick,
            is_loop: false,
        }];
        let csv = labels_to_csv(&rows);
        assert_eq!(
            csv,
            "path,category,is_loop\n\"/a/b, \"\"c\"\"/kick.wav\",kick,false\n"
        );
        assert_eq!(parse_labels_csv(&csv).unwrap(), rows);
    }

    #[test]
    fn empty_evaluation_fails_rather_than_passes() {
        let r = evaluate(&[], |_| None);
        assert_eq!(r.total, 0);
        assert!(!r.pass());
        assert!(r.to_string().contains("FAIL"));
    }
}
