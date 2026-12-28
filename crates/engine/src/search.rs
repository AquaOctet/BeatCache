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
//! reference, ranks the nearest by tone and length too, and reports how many
//! in-scope samples have no vector yet.

use std::collections::HashSet;

use crate::db::{queries, AnalysisState, Library, RootId, SampleId};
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
    /// The tempo of the row's path, as the app shows it.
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
    /// The tempo of the row's path, as the app shows it.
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
    pub key: Option<String>,
    pub loudness_lufs: Option<f64>,
    /// Spectral centroid in Hz.
    pub brightness: Option<f64>,
    pub is_loop: Option<bool>,
    /// The tempo the owner chose.
    pub corrected_bpm: Option<f64>,
}

/// A page of listing results with the total match count.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Page {
    pub rows: Vec<SampleRow>,
    /// Matches across the whole scope and filter, not just this page.
    pub total: usize,
}

/// Beyond this distance hardly one sound in five is of the same kind as the
/// reference; half are at 0.35.
pub const MAX_SIMILAR_DISTANCE: f32 = 0.7;

/// One similarity hit; the smaller `distance` is, the closer: 0 for the same
/// sound, about 1.3 for unrelated ones.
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

/// Looks one path up by its unique key.
const WANTED_PATH: &str =
    "INSERT INTO temp.paths SELECT * FROM main.paths WHERE root_id = ?1 AND rel_path_key = ?2";

/// Those of `rows` (root and relative path) that [`Library::search`] would
/// list for this scope and filter. Each is looked up by key, so the cost
/// depends on how many are asked about and not on the size of the library.
///
/// The rows go into a temporary table that hides `paths` from the listing's own
/// query, which therefore decides, but sees no other rows. That needs a
/// connection of its own.
pub fn listed(
    lib: &Library,
    scope: &Scope,
    filter: &Filter,
    rows: &[(RootId, String)],
) -> crate::db::Result<HashSet<(RootId, String)>> {
    // In index order, each once.
    let wanted: std::collections::BTreeSet<(i64, String)> = rows
        .iter()
        .map(|(root, path)| (root.0, RelPath::new(path).key()))
        .collect();
    let mut conn = rusqlite::Connection::open_with_flags(
        lib.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    queries::add_functions(&conn)?;
    // Mapped, because a new connection has no pages cached. The file never
    // shrinks: nothing vacuums it.
    conn.execute_batch(
        "PRAGMA busy_timeout = 5000; \
         PRAGMA temp_store = MEMORY; \
         PRAGMA mmap_size = 1073741824;",
    )?;
    let tx = conn.transaction()?; // one state of the library throughout
    tx.execute_batch("CREATE TEMP TABLE paths AS SELECT * FROM main.paths WHERE 0")?;
    {
        let mut find = tx.prepare(WANTED_PATH)?;
        for (root, key) in &wanted {
            find.execute(rusqlite::params![root, key])?;
        }
    }
    let page = queries::search(&tx, scope, filter, Sort::default(), 0, wanted.len())?;
    let found = page.rows.into_iter().map(|r| (r.root_id, r.rel_path));
    Ok(found.collect())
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

    /// `listed` has to agree with the listing for every filter, also after a
    /// change on the library's own connections.
    #[test]
    fn listed_agrees_with_the_listing() {
        use crate::db::{Observation, RootState};
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        let roots = ["one", "two"].map(|n| lib.add_root(&dir.path().join(n)).unwrap());
        let paths = [
            "top.wav",
            "Kicks/Größe 100%.wav",
            "Kicks/Deep/b_1.wav",
            "Kicks/Deep/bx1.wav",
            "Kicks Extra/c.wav",
            "Snares/d.wav",
            "Snares/copy of top.wav",
        ];
        let mut all = Vec::new();
        for root in roots {
            for (i, path) in paths.iter().enumerate() {
                // The last one is a copy of the first.
                let content = format!("{root:?}{}", i % 6);
                lib.observe(&Observation {
                    root,
                    rel_path: path,
                    hash: crate::hash::content_hash_bytes(content.as_bytes()),
                    mtime: 0,
                })
                .unwrap();
                all.push((root, path.to_string()));
            }
        }
        all.push((roots[0], "never/there.wav".into()));
        all.push((RootId(99), "top.wav".into()));
        let id = |i: usize| lib.sample_id_by_path(roots[0], paths[i]).unwrap().unwrap();
        for (i, category) in ["kick", "kick", "snare", "kick"].iter().enumerate() {
            let descriptors = crate::db::Descriptors {
                bpm: Some(100.0 + i as f64),
                key: Some(if i < 2 { "Am" } else { "C" }.into()),
                loudness_lufs: Some(-10.0 - i as f64),
                is_loop: Some(i % 2 == 0),
                ..Default::default()
            };
            lib.set_descriptors(id(i), Some(i as f64), &descriptors)
                .unwrap();
            lib.set_category(id(i), category, 0.9).unwrap();
        }
        lib.correct_category(id(2), Some("kick")).unwrap();
        lib.correct_category(id(3), Some("snare")).unwrap();
        lib.correct_bpm(id(0), Some(65.0)).unwrap();

        let text = |t: &str| Filter {
            text: Some(t.into()),
            ..Default::default()
        };
        let mut filters = vec![
            Filter::default(),
            text("kicks größe"),
            text("100%"),
            text("b_1"),
        ];
        let mut with = |change: &dyn Fn(&mut Filter)| {
            let mut f = Filter::default();
            change(&mut f);
            filters.push(f);
        };
        with(&|f| f.categories = vec!["kick".into()]);
        with(&|f| f.keys = vec!["Am".into(), "F".into()]);
        with(&|f| f.is_loop = Some(true));
        with(&|f| f.bpm = Some((120.0, 120.0)));
        with(&|f| f.bpm = Some((60.0, 70.0)));
        with(&|f| f.duration = Some((0.0, 1.0)));
        with(&|f| f.loudness = Some((-11.5, 0.0)));
        with(&|f| f.analysis_states = vec![AnalysisState::Categorized]);
        with(&|f| f.analysis_states = vec![AnalysisState::Listed, AnalysisState::Missing]);
        let scopes = [
            Scope::Library,
            Scope::root(roots[0]),
            Scope::folder(roots[0], "kicks"),
            Scope::folder(roots[1], "Kicks/Deep"),
        ];
        let check = || {
            let mut sizes = HashSet::new();
            for scope in &scopes {
                for filter in &filters {
                    let page = lib.search(scope, filter, Sort::default(), 0, 1000).unwrap();
                    let expected: HashSet<_> = page
                        .rows
                        .into_iter()
                        .map(|r| (r.root_id, r.rel_path))
                        .collect();
                    let found = listed(&lib, scope, filter, &all).unwrap();
                    assert_eq!(found, expected, "{scope:?} {filter:?}");
                    for row in &all {
                        let found = listed(&lib, scope, filter, std::slice::from_ref(row)).unwrap();
                        assert_eq!(found.contains(row), expected.contains(row), "{row:?}");
                    }
                    sizes.insert(expected.len());
                }
            }
            assert!(sizes.len() > 3, "the filters tell rows apart: {sizes:?}");
        };
        check();
        // Missing where it has a copy, and where it has none.
        lib.mark_path_missing(roots[0], "top.wav").unwrap();
        lib.mark_path_missing(roots[0], "Kicks/Deep/b_1.wav")
            .unwrap();
        check();
        lib.set_root_state(roots[1], RootState::Offline).unwrap();
        check();
        lib.mark_root_removed(roots[1]).unwrap();
        check();
        assert!(listed(&lib, &Scope::Library, &Filter::default(), &[])
            .unwrap()
            .is_empty());
    }

    #[test]
    fn listed_looks_rows_up_by_key() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        let conn = rusqlite::Connection::open(lib.path()).unwrap();
        conn.execute_batch("CREATE TEMP TABLE paths AS SELECT * FROM main.paths WHERE 0")
            .unwrap();
        let plan = |sql: &str| -> Vec<String> {
            let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
            for i in 1..=stmt.parameter_count() {
                stmt.raw_bind_parameter(i, 1).unwrap();
            }
            let mut rows = stmt.raw_query();
            let mut steps = Vec::new();
            while let Some(row) = rows.next().unwrap() {
                steps.push(row.get(3).unwrap());
            }
            steps
        };
        let paths = plan(WANTED_PATH);
        assert_eq!(paths.len(), 1, "{paths:?}");
        assert!(
            paths[0].starts_with("SEARCH ") && paths[0].ends_with("(root_id=? AND rel_path_key=?)"),
            "{paths:?}"
        );
        // The listing then starts from the few rows found, as it does here.
        let listing = plan(
            "SELECT p.rel_path FROM paths p JOIN samples s ON s.id = p.sample_id \
             WHERE s.analysis_state != 'missing' AND s.category IN (?, ?) \
             ORDER BY p.rel_path_key",
        );
        assert_eq!(
            listing[..2],
            ["SCAN p", "SEARCH s USING INTEGER PRIMARY KEY (rowid=?)"],
            "{listing:?}"
        );
    }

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
