//! Search API: folder-scoped listing and filtering (R12, R13), text
//! search over paths (R16), similarity (R14), and the folder tree (R22).
//!
//! Every query takes a [`Scope`] and, for listing, a [`Filter`]. The SQL
//! lives in `db::queries`; the entry points are methods on
//! [`Library`](crate::db::Library): `search`, `similar`, and `folder_tree`.
//!
//! Missing samples (deleted on disk, AE8) are hidden unless the filter asks
//! for `AnalysisState::Missing`. Paths in offline roots are always hidden and
//! come back with the root (AE9). Similarity pre-filters the vec0 KNN with a
//! `rowid IN (subquery)` on the scope *before* the k cut (KTD5), excludes the
//! reference, and reports how many in-scope samples have no vector yet.

use crate::db::{AnalysisState, RootId, SampleId};
use crate::path::{fold_key, RelPath};

/// Where a query looks: the whole library, or a root optionally narrowed to
/// a folder (every descendant of the folder is in scope).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    Library,
    Folder {
        root: RootId,
        /// `None` means the whole root.
        prefix: Option<RelPath>,
    },
}

impl Scope {
    /// The whole root.
    pub fn root(root: RootId) -> Self {
        Scope::Folder { root, prefix: None }
    }

    /// One folder (and its descendants) inside a root. An empty folder path
    /// means the whole root.
    pub fn folder(root: RootId, folder: &str) -> Self {
        let rel = RelPath::new(folder);
        let prefix = if rel.as_str().is_empty() {
            None
        } else {
            Some(rel)
        };
        Scope::Folder { root, prefix }
    }

    /// The folded prefix key the SQL compares against: `"drums/kicks/"` for a
    /// folder, `""` for a whole root. Segment-bounded, so `Drums` never
    /// matches `Drums Extra`.
    pub(crate) fn prefix_key(&self) -> String {
        match self {
            Scope::Library | Scope::Folder { prefix: None, .. } => String::new(),
            Scope::Folder {
                prefix: Some(rel), ..
            } => format!("{}/", rel.key()),
        }
    }

    pub(crate) fn root_id(&self) -> Option<RootId> {
        match self {
            Scope::Library => None,
            Scope::Folder { root, .. } => Some(*root),
        }
    }
}

/// Filters applied within a scope (R13). Empty lists and `None` ranges mean
/// "no constraint"; ranges are inclusive.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Filter {
    /// Effective categories (a producer correction wins over the prediction).
    pub categories: Vec<String>,
    pub is_loop: Option<bool>,
    pub bpm: Option<(f64, f64)>,
    pub keys: Vec<String>,
    /// Seconds.
    pub duration: Option<(f64, f64)>,
    /// LUFS.
    pub loudness: Option<(f64, f64)>,
    /// Restrict to these states. Missing samples only appear when this
    /// includes `AnalysisState::Missing`.
    pub analysis_states: Vec<AnalysisState>,
    /// Free text: whitespace-separated tokens, all of which must occur in the
    /// case-folded relative path (R16).
    pub text: Option<String>,
}

impl Filter {
    /// True when the filter asks for missing samples explicitly.
    pub fn includes_missing(&self) -> bool {
        self.analysis_states.contains(&AnalysisState::Missing)
    }

    /// The folded, non-empty text tokens.
    pub fn text_tokens(&self) -> Vec<String> {
        self.text
            .as_deref()
            .unwrap_or_default()
            .split_whitespace()
            .map(fold_key)
            .filter(|t| !t.is_empty())
            .collect()
    }
}

/// Listing sort keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    /// Relative path, case-insensitive.
    #[default]
    Path,
    /// File name only, case-insensitive.
    Name,
    Duration,
    Bpm,
    Loudness,
    Category,
    AnalysisState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sort {
    pub key: SortKey,
    pub descending: bool,
}

impl Sort {
    pub fn new(key: SortKey, descending: bool) -> Self {
        Self { key, descending }
    }
}

/// One listing row: a path and the sample behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct SampleRow {
    pub sample_id: SampleId,
    pub root_id: RootId,
    /// Relative to the root: forward slashes, NFC, original case.
    pub rel_path: String,
    pub analysis_state: AnalysisState,
    /// Effective category: the producer's correction, else the prediction.
    pub category: Option<String>,
    pub duration: Option<f64>,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    pub loudness_lufs: Option<f64>,
    /// Spectral centroid in Hz.
    pub brightness: Option<f64>,
    pub is_loop: Option<bool>,
}

/// A page of listing results with the total match count.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Page {
    pub rows: Vec<SampleRow>,
    /// Matches across the whole scope and filter, not just this page.
    pub total: usize,
}

/// One similarity hit; `distance` is the vec0 L2 distance (smaller is closer).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimilarHit {
    pub sample_id: SampleId,
    pub distance: f32,
}

/// Result of a similarity query.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SimilarResult {
    /// Nearest first; never contains the reference or a missing sample.
    pub neighbors: Vec<SimilarHit>,
    /// In-scope, non-missing samples (other than the reference) that have no
    /// vector yet and so could not be ranked.
    pub excluded_without_vector: usize,
}

/// A child folder in the tree with its descendant counts (R22 badges).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FolderNode {
    /// Last path segment, original case.
    pub name: String,
    /// Folder path relative to the root, original case.
    pub path: String,
    /// Descendant files, including missing ones.
    pub sample_count: usize,
    /// Descendant files per analysis state, in `AnalysisState` order:
    /// listed, described, embedded, categorized, failed, missing.
    pub state_counts: [usize; 6],
}

impl FolderNode {
    pub fn state_count(&self, state: AnalysisState) -> usize {
        self.state_counts[state_index(state)]
    }
}

pub(crate) fn state_index(state: AnalysisState) -> usize {
    match state {
        AnalysisState::Listed => 0,
        AnalysisState::Described => 1,
        AnalysisState::Embedded => 2,
        AnalysisState::Categorized => 3,
        AnalysisState::Failed => 4,
        AnalysisState::Missing => 5,
    }
}

/// Builds the folder tree from the (rel_path, state) rows under `prefix_key`.
/// `prefix_key` is the folded, slash-terminated prefix (or empty).
pub(crate) fn build_folder_tree(
    prefix_key: &str,
    rows: impl IntoIterator<Item = (String, AnalysisState)>,
) -> Vec<FolderNode> {
    let mut nodes: Vec<FolderNode> = Vec::new();
    let mut index: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let depth = prefix_key.matches('/').count();
    for (rel_path, state) in rows {
        // Folding can change byte lengths, so split by segment count.
        let mut rest = rel_path.split('/').skip(depth);
        let Some(child) = rest.next() else { continue };
        if rest.next().is_none() {
            continue; // a file at this level, not a folder
        }
        let key = fold_key(child);
        let i = *index.entry(key).or_insert_with(|| {
            let path = rel_path
                .split('/')
                .take(depth + 1)
                .collect::<Vec<_>>()
                .join("/");
            nodes.push(FolderNode {
                name: child.to_string(),
                path,
                ..Default::default()
            });
            nodes.len() - 1
        });
        nodes[i].sample_count += 1;
        nodes[i].state_counts[state_index(state)] += 1;
    }
    nodes.sort_by_cached_key(|n| fold_key(&n.name));
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_prefix_is_folded_and_segment_bounded() {
        assert_eq!(
            Scope::folder(RootId(1), "Drums/Kicks").prefix_key(),
            "drums/kicks/"
        );
        assert_eq!(Scope::folder(RootId(1), "").prefix_key(), "");
        assert_eq!(Scope::folder(RootId(1), "/").prefix_key(), "");
        assert_eq!(Scope::root(RootId(1)).prefix_key(), "");
        assert_eq!(Scope::Library.prefix_key(), "");
    }

    #[test]
    fn text_tokens_are_folded_and_trimmed() {
        let f = Filter {
            text: Some("  Kick   HARD\t".into()),
            ..Default::default()
        };
        assert_eq!(f.text_tokens(), vec!["kick", "hard"]);
        assert!(Filter::default().text_tokens().is_empty());
    }

    #[test]
    fn folder_tree_groups_children_case_insensitively() {
        let rows = vec![
            ("Drums/a.wav".to_string(), AnalysisState::Listed),
            ("drums/Sub/b.wav".to_string(), AnalysisState::Missing),
            ("Synths/c.wav".to_string(), AnalysisState::Categorized),
            ("top.wav".to_string(), AnalysisState::Listed),
        ];
        let tree = build_folder_tree("", rows);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].name, "Drums");
        assert_eq!(tree[0].sample_count, 2);
        assert_eq!(tree[0].state_count(AnalysisState::Missing), 1);
        assert_eq!(tree[1].path, "Synths");
    }
}
