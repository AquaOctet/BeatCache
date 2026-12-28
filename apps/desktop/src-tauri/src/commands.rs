//! Tauri commands: one thin wrapper per engine call. Every command is async
//! and runs the (synchronous) engine call on the blocking pool so the
//! webview never waits on analysis or disk (R11, AE2). Ids cross the bridge
//! as plain `i64`; analysis states are collapsed to the four the producer
//! sees (waiting, analyzed, failed, missing; R22).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use engine::analyze::category::{self, CONFIDENCE_FLOOR};
use engine::analyze::taxonomy::Category;
use engine::db::{AnalysisState, Library, PathEntry, RootId, RootState, Sample, SampleId};
use engine::player::{Heard, Line, Mode, Quantize, Started, TempoChange};
use engine::search::{self, Filter, Scope, Sort, SortKey, MAX_SIMILAR_DISTANCE};
use engine::tempo::{self, Tempo, TempoSource};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::State;

use crate::state::{AppState, ProgressEvent};

type AppStateRef<'a> = State<'a, Arc<AppState>>;

/// Runs `f` on the blocking pool with a clone of the app state.
async fn blocking<T, F>(state: &AppStateRef<'_>, f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&AppState) -> Result<T, String> + Send + 'static,
{
    let st = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || f(&st))
        .await
        .map_err(err)?
}

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

// ---- DTOs -----------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RootDto {
    pub id: i64,
    pub path: String,
    pub state: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FolderNodeDto {
    pub name: String,
    pub path: String,
    pub sample_count: usize,
    pub waiting: usize,
    pub analyzed: usize,
    pub failed: usize,
    pub missing: usize,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SampleRowDto {
    pub sample_id: i64,
    pub root_id: i64,
    pub rel_path: String,
    pub name: String,
    /// "waiting" | "analyzed" | "failed" | "missing".
    pub state: String,
    /// Effective category; `None` while unanalyzed or when the prediction is
    /// uncertain (the frontend tells those apart by `state`).
    pub category: Option<String>,
    pub duration: Option<f64>,
    pub key: Option<String>,
    pub loudness_lufs: Option<f64>,
    pub brightness: Option<f64>,
    pub is_loop: Option<bool>,
    /// `None` for one-shots and loops without a usable tempo.
    pub tempo: Option<TempoDto>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TempoDto {
    pub bpm: f64,
    /// "you" | "name" | "folder" | "length".
    pub source: &'static str,
    /// The tempo without the owner's choice, and its source.
    pub auto: Option<f64>,
    pub auto_source: Option<&'static str>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PageDto {
    pub rows: Vec<SampleRowDto>,
    pub total: usize,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ScopeSummaryDto {
    pub total: usize,
    pub analyzed: usize,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SimilarRowDto {
    pub row: SampleRowDto,
    pub distance: f32,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SimilarDto {
    pub neighbors: Vec<SimilarRowDto>,
    pub excluded_without_vector: usize,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SampleDetailDto {
    pub sample_id: i64,
    pub state: String,
    pub has_vector: bool,
    pub failure_reason: Option<String>,
    pub predicted_category: Option<String>,
    pub category_confidence: Option<f64>,
    pub corrected_category: Option<String>,
    pub uncertain: bool,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct FailedSampleDto {
    pub sample_id: i64,
    pub root_id: Option<i64>,
    pub rel_path: Option<String>,
    pub reason: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct CategoryDto {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PlayerStateDto {
    pub playing: Option<String>,
}

/// `root == None` means the whole library; `folder == None` the whole root.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScopeDto {
    pub root: Option<i64>,
    pub folder: Option<String>,
}

impl ScopeDto {
    fn to_scope(&self) -> Scope {
        match self.root {
            None => Scope::Library,
            Some(r) => match self.folder.as_deref() {
                Some(f) if !f.is_empty() => Scope::folder(RootId(r), f),
                _ => Scope::root(RootId(r)),
            },
        }
    }
}

/// Mirrors [`engine::search::Filter`]; `show_missing` expands to every
/// analysis state (missing samples are hidden by default, AE8).
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FilterDto {
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub is_loop: Option<bool>,
    #[serde(default)]
    pub bpm: Option<(f64, f64)>,
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub duration: Option<(f64, f64)>,
    #[serde(default)]
    pub loudness: Option<(f64, f64)>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub show_missing: bool,
}

impl FilterDto {
    fn to_filter(&self) -> Filter {
        Filter {
            categories: self.categories.clone(),
            is_loop: self.is_loop,
            bpm: self.bpm,
            keys: self.keys.clone(),
            duration: self.duration,
            loudness: self.loudness,
            analysis_states: if self.show_missing {
                vec![
                    AnalysisState::Listed,
                    AnalysisState::Described,
                    AnalysisState::Embedded,
                    AnalysisState::Categorized,
                    AnalysisState::Failed,
                    AnalysisState::Missing,
                ]
            } else {
                Vec::new()
            },
            text: self.text.clone().filter(|t| !t.trim().is_empty()),
        }
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct SortDto {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub descending: bool,
}

impl SortDto {
    fn to_sort(&self) -> Sort {
        let key = match self.key.as_str() {
            "name" => SortKey::Name,
            "duration" => SortKey::Duration,
            "bpm" => SortKey::Bpm,
            "loudness" => SortKey::Loudness,
            "category" => SortKey::Category,
            "state" => SortKey::AnalysisState,
            _ => SortKey::Path,
        };
        Sort::new(key, self.descending)
    }
}

/// The producer-facing state (R22): waiting covers Listed, Described, and
/// Embedded.
pub fn ui_state(s: AnalysisState) -> &'static str {
    match s {
        AnalysisState::Listed | AnalysisState::Described | AnalysisState::Embedded => "waiting",
        AnalysisState::Categorized => "analyzed",
        AnalysisState::Failed => "failed",
        AnalysisState::Missing => "missing",
    }
}

fn file_name(rel_path: &str) -> String {
    rel_path.rsplit('/').next().unwrap_or(rel_path).to_string()
}

fn tempo_source(source: TempoSource) -> &'static str {
    match source {
        TempoSource::You => "you",
        TempoSource::Name => "name",
        TempoSource::Folder => "folder",
        TempoSource::Length => "length",
    }
}

fn tempo_dto(t: Tempo) -> TempoDto {
    TempoDto {
        bpm: t.bpm,
        source: tempo_source(t.source),
        auto: t.auto,
        auto_source: t.auto_source.map(tempo_source),
    }
}

fn row_dto(r: engine::search::SampleRow) -> SampleRowDto {
    let is_loop = r.is_loop == Some(true);
    let tempo = tempo::resolve(&r.rel_path, r.duration, is_loop, r.corrected_bpm);
    SampleRowDto {
        sample_id: r.sample_id.0,
        root_id: r.root_id.0,
        name: file_name(&r.rel_path),
        rel_path: r.rel_path,
        state: ui_state(r.analysis_state).to_string(),
        category: r.category,
        duration: r.duration,
        key: r.key,
        loudness_lufs: r.loudness_lufs,
        brightness: r.brightness,
        is_loop: r.is_loop,
        tempo: tempo.map(tempo_dto),
    }
}

/// The path a sample is shown under: its first present path, else its
/// first path at all.
fn primary_path(paths: &[PathEntry]) -> Option<&PathEntry> {
    paths.iter().find(|p| p.present).or(paths.first())
}

/// Builds a listing row from a sample and the path it is shown under.
fn sample_row(s: &Sample, p: &PathEntry) -> SampleRowDto {
    let is_loop = s.descriptors.is_loop == Some(true);
    let tempo = tempo::resolve(&p.rel_path, s.duration, is_loop, s.corrected_bpm);
    SampleRowDto {
        sample_id: s.id.0,
        root_id: p.root_id.0,
        name: file_name(&p.rel_path),
        rel_path: p.rel_path.clone(),
        state: ui_state(s.analysis_state).to_string(),
        category: category::effective_category(s).map(|c| c.as_str().to_string()),
        duration: s.duration,
        key: s.descriptors.key.clone(),
        loudness_lufs: s.descriptors.loudness_lufs,
        brightness: s.descriptors.brightness,
        is_loop: s.descriptors.is_loop,
        tempo: tempo.map(tempo_dto),
    }
}

/// Absolute path of a sample's first present path; a sample with no present
/// path is an error (a first-but-missing path is never played).
fn sample_path(lib: &Library, id: SampleId) -> Result<PathBuf, String> {
    let paths = lib.paths_for_sample(id).map_err(err)?;
    let p = primary_path(&paths)
        .filter(|p| p.present)
        .ok_or_else(|| format!("sample {} has no present path", id.0))?;
    if let Some(root) = lib.get_root(p.root_id).map_err(err)? {
        if root.state == RootState::Offline {
            return Err(format!("the folder {} is offline", root.path.display()));
        }
    }
    lib.full_path(p.root_id, &p.rel_path).map_err(err)
}

fn root_dto(r: engine::db::Root) -> RootDto {
    RootDto {
        id: r.id.0,
        path: r.path.to_string_lossy().into_owned(),
        state: r.state.as_str().to_string(),
    }
}

// ---- roots ----------------------------------------------------------------

/// Registers a root and reconciles it on a background thread; the tree
/// fills in through scan events while the walk runs (F1).
#[tauri::command]
pub async fn add_root(state: AppStateRef<'_>, path: String) -> Result<RootDto, String> {
    let st = Arc::clone(state.inner());
    blocking(&state, move |s| {
        let id = s.library.add_root(&PathBuf::from(path)).map_err(err)?;
        let root = s
            .library
            .get_root(id)
            .map_err(err)?
            .ok_or_else(|| "root vanished after add".to_string())?;
        spawn_reconcile(st, id);
        Ok(root_dto(root))
    })
    .await
}

/// The engine reports the outcome, failures included, as a scan event, and
/// queues what is new for analysis.
fn spawn_reconcile(st: Arc<AppState>, id: RootId) {
    std::thread::Builder::new()
        .name(format!("app-reconcile-{}", id.0))
        .spawn(move || {
            let _ = st.watcher.reconcile_now(id);
        })
        .expect("spawn reconcile thread");
}

/// The root is gone when this returns; its rows are deleted in the background.
#[tauri::command]
pub async fn remove_root(state: AppStateRef<'_>, root: i64) -> Result<(), String> {
    blocking(&state, move |s| {
        s.watcher.remove_root(RootId(root)).map_err(err)
    })
    .await
}

#[tauri::command]
pub async fn list_roots(state: AppStateRef<'_>) -> Result<Vec<RootDto>, String> {
    blocking(&state, |s| {
        Ok(s.library
            .list_roots()
            .map_err(err)?
            .into_iter()
            .map(root_dto)
            .collect())
    })
    .await
}

/// Manual rescan (R21): a full reconcile of one root, which also brings an
/// offline root back and starts watching it (AE9).
#[tauri::command]
pub async fn rescan_root(state: AppStateRef<'_>, root: i64) -> Result<(), String> {
    spawn_reconcile(Arc::clone(state.inner()), RootId(root));
    Ok(())
}

#[tauri::command]
pub async fn rescan_all(state: AppStateRef<'_>) -> Result<(), String> {
    blocking(&state, |s| s.watcher.rescan_all().map_err(err)).await
}

// ---- browsing --------------------------------------------------------------

#[tauri::command]
pub async fn folder_tree(
    state: AppStateRef<'_>,
    root: i64,
    prefix: Option<String>,
) -> Result<Vec<FolderNodeDto>, String> {
    blocking(&state, move |s| {
        let nodes = s
            .library
            .folder_tree(RootId(root), prefix.as_deref().filter(|p| !p.is_empty()))
            .map_err(err)?;
        Ok(nodes
            .into_iter()
            .map(|n| FolderNodeDto {
                waiting: n.state_count(AnalysisState::Listed)
                    + n.state_count(AnalysisState::Described)
                    + n.state_count(AnalysisState::Embedded),
                analyzed: n.state_count(AnalysisState::Categorized),
                failed: n.state_count(AnalysisState::Failed),
                missing: n.state_count(AnalysisState::Missing),
                name: n.name,
                path: n.path,
                sample_count: n.sample_count,
            })
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn search(
    state: AppStateRef<'_>,
    scope: ScopeDto,
    filter: FilterDto,
    sort: SortDto,
    offset: usize,
    limit: usize,
) -> Result<PageDto, String> {
    blocking(&state, move |s| {
        let page = s
            .library
            .search(
                &scope.to_scope(),
                &filter.to_filter(),
                sort.to_sort(),
                offset,
                limit,
            )
            .map_err(err)?;
        Ok(PageDto {
            rows: page.rows.into_iter().map(row_dto).collect(),
            total: page.total,
        })
    })
    .await
}

/// A row and the index the frontend shows it at.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ListingPosDto {
    pub index: usize,
    pub root: i64,
    pub rel_path: String,
}

/// Root id and relative path of a listing row.
type RowPath = (i64, String);

/// Every row of a listing, for a select-all over rows the frontend has not
/// loaded.
#[tauri::command]
pub async fn listing_all(
    state: AppStateRef<'_>,
    scope: ScopeDto,
    filter: FilterDto,
    sort: SortDto,
) -> Result<Vec<RowPath>, String> {
    blocking(&state, move |s| {
        let (scope, filter) = (scope.to_scope(), filter.to_filter());
        listing_paths(&s.library, &scope, &filter, sort.to_sort(), 0, ALL_ROWS)
    })
    .await
}

/// Every row between two rows of a listing, both included, for a Shift
/// selection. `None` when one of the two is no longer in the listing.
#[tauri::command]
pub async fn listing_range(
    state: AppStateRef<'_>,
    scope: ScopeDto,
    filter: FilterDto,
    sort: SortDto,
    from: ListingPosDto,
    to: ListingPosDto,
) -> Result<Option<Vec<RowPath>>, String> {
    blocking(&state, move |s| {
        let (scope, filter) = (scope.to_scope(), filter.to_filter());
        range_paths(&s.library, &scope, &filter, sort.to_sort(), &from, &to)
    })
    .await
}

/// Those of `keys` (`<root id>/<relative path>`, as the frontend names rows)
/// that are not in a listing, so that no row the user cannot see any more
/// stays selected.
#[tauri::command]
pub async fn listing_gone(
    state: AppStateRef<'_>,
    scope: ScopeDto,
    filter: FilterDto,
    keys: Vec<String>,
) -> Result<Vec<String>, String> {
    blocking(&state, move |s| {
        gone_from_listing(&s.library, &scope.to_scope(), &filter.to_filter(), keys)
    })
    .await
}

fn gone_from_listing(
    lib: &Library,
    scope: &Scope,
    filter: &Filter,
    keys: Vec<String>,
) -> Result<Vec<String>, String> {
    let split = |key: &str| {
        let (root, path) = key.split_once('/')?;
        Some((RootId(root.parse().ok()?), path.to_string()))
    };
    let rows: Vec<(RootId, String)> = keys.iter().filter_map(|k| split(k)).collect();
    let listed = search::listed(lib, scope, filter, &rows).map_err(err)?;
    let gone = |key: &String| split(key).is_none_or(|row| !listed.contains(&row));
    Ok(keys.into_iter().filter(gone).collect())
}

const ALL_ROWS: usize = i64::MAX as usize;

fn listing_paths(
    lib: &Library,
    scope: &Scope,
    filter: &Filter,
    sort: Sort,
    offset: usize,
    limit: usize,
) -> Result<Vec<RowPath>, String> {
    let page = lib
        .search(scope, filter, sort, offset, limit)
        .map_err(err)?;
    let paths = page.rows.into_iter().map(|r| (r.root_id.0, r.rel_path));
    Ok(paths.collect())
}

fn range_paths(
    lib: &Library,
    scope: &Scope,
    filter: &Filter,
    sort: Sort,
    from: &ListingPosDto,
    to: &ListingPosDto,
) -> Result<Option<Vec<RowPath>>, String> {
    let is = |row: Option<&RowPath>, pos: &ListingPosDto| {
        row.is_some_and(|(root, path)| *root == pos.root && *path == pos.rel_path)
    };
    let (first, last) = if from.index <= to.index {
        (from, to)
    } else {
        (to, from)
    };
    let count = last.index - first.index + 1;
    let rows = listing_paths(lib, scope, filter, sort, first.index, count)?;
    if is(rows.first(), first) && is(rows.last(), last) {
        return Ok(Some(rows));
    }
    // A scan moved the rows since they were shown: find both ends again.
    let mut all = listing_paths(lib, scope, filter, sort, 0, ALL_ROWS)?;
    let find = |pos| all.iter().position(|row| is(Some(row), pos));
    let (Some(a), Some(b)) = (find(first), find(last)) else {
        return Ok(None);
    };
    all.truncate(a.max(b) + 1);
    Ok(Some(all.split_off(a.min(b))))
}

/// "N of M analyzed in this scope" (missing samples excluded).
#[tauri::command]
pub async fn scope_summary(
    state: AppStateRef<'_>,
    scope: ScopeDto,
) -> Result<ScopeSummaryDto, String> {
    blocking(&state, move |s| {
        let scope = scope.to_scope();
        let total = s
            .library
            .search(&scope, &Filter::default(), Sort::default(), 0, 0)
            .map_err(err)?
            .total;
        let analyzed = s
            .library
            .search(
                &scope,
                &Filter {
                    analysis_states: vec![AnalysisState::Categorized],
                    ..Default::default()
                },
                Sort::default(),
                0,
                0,
            )
            .map_err(err)?
            .total;
        Ok(ScopeSummaryDto { total, analyzed })
    })
    .await
}

/// Sounds of one folder in the library-wide ranking. Without a limit, one
/// pack of alike sounds can fill the whole list; with a low one, sounds that
/// are less alike take the place of better ones.
const PER_FOLDER: usize = 15;
/// How many times more sounds are ranked than shown, to choose from.
const SPREAD_FROM: usize = 8;

fn folder_of(rel_path: &str) -> &str {
    rel_path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The nearest `k` with at most [`PER_FOLDER`] from one folder, or more when
/// there are not enough folders. Keeps the order.
fn spread<T, F: Eq + std::hash::Hash>(
    ranked: Vec<T>,
    k: usize,
    folder: impl Fn(&T) -> F,
) -> Vec<T> {
    let mut seen: HashMap<F, usize> = HashMap::new();
    let within: Vec<bool> = ranked
        .iter()
        .map(|hit| {
            let count = seen.entry(folder(hit)).or_default();
            *count += 1;
            *count <= PER_FOLDER
        })
        .collect();
    let mut others = k.saturating_sub(within.iter().filter(|w| **w).count());
    ranked
        .into_iter()
        .zip(within)
        .filter(|(_, within)| {
            *within || {
                let fits = others > 0;
                others = others.saturating_sub(1);
                fits
            }
        })
        .map(|(hit, _)| hit)
        .take(k)
        .collect()
}

/// Similar sounds (R14). `None` when the reference has no vector yet (AE10).
#[tauri::command]
pub async fn similar(
    state: AppStateRef<'_>,
    reference: i64,
    scope: ScopeDto,
    k: usize,
) -> Result<Option<SimilarDto>, String> {
    blocking(&state, move |s| {
        let scope = scope.to_scope();
        let ranked = match scope {
            Scope::Library => k.saturating_mul(SPREAD_FROM),
            Scope::Folder { .. } => k,
        };
        let Some(res) = s
            .library
            .similar(SampleId(reference), &scope, ranked)
            .map_err(err)?
        else {
            return Ok(None);
        };
        // Two batch reads instead of two round trips per neighbor; the
        // in-memory join keeps the neighbors' nearest-first order.
        let ids: Vec<SampleId> = res.neighbors.iter().map(|h| h.sample_id).collect();
        let samples: HashMap<SampleId, Sample> = s
            .library
            .samples_by_ids(&ids)
            .map_err(err)?
            .into_iter()
            .map(|smp| (smp.id, smp))
            .collect();
        let mut paths: HashMap<SampleId, Vec<PathEntry>> = HashMap::new();
        for p in s.library.paths_for_samples(&ids).map_err(err)? {
            paths.entry(p.sample_id).or_default().push(p);
        }
        let mut neighbors = Vec::with_capacity(res.neighbors.len());
        for hit in res.neighbors {
            // Nearest first; a small folder has nothing close to offer.
            if hit.distance > MAX_SIMILAR_DISTANCE {
                break;
            }
            let Some(sample) = samples.get(&hit.sample_id) else {
                continue;
            };
            let Some(p) = paths.get(&hit.sample_id).and_then(|ps| primary_path(ps)) else {
                continue;
            };
            neighbors.push(SimilarRowDto {
                row: sample_row(sample, p),
                distance: hit.distance,
            });
        }
        if scope == Scope::Library {
            neighbors = spread(neighbors, k, |n: &SimilarRowDto| {
                (n.row.root_id, folder_of(&n.row.rel_path).to_owned())
            });
        }
        Ok(Some(SimilarDto {
            neighbors,
            excluded_without_vector: res.excluded_without_vector,
        }))
    })
    .await
}

#[tauri::command]
pub async fn sample_detail(
    state: AppStateRef<'_>,
    sample: i64,
) -> Result<Option<SampleDetailDto>, String> {
    blocking(&state, move |s| {
        let id = SampleId(sample);
        let Some(smp) = s.library.get_sample(id).map_err(err)? else {
            return Ok(None);
        };
        let has_vector = s.library.get_vector(id).map_err(err)?.is_some();
        let uncertain = smp.analysis_state == AnalysisState::Categorized
            && smp.corrected_category.is_none()
            && !smp
                .category_confidence
                .is_some_and(|c| c >= f64::from(CONFIDENCE_FLOOR));
        Ok(Some(SampleDetailDto {
            sample_id: sample,
            state: ui_state(smp.analysis_state).to_string(),
            has_vector,
            failure_reason: smp.failure_reason.clone(),
            predicted_category: smp.category.clone(),
            category_confidence: smp.category_confidence,
            corrected_category: smp.corrected_category.clone(),
            uncertain,
        }))
    })
    .await
}

/// Failed samples with their reasons, newest ids first, capped at `limit`.
#[tauri::command]
pub async fn failed_samples(
    state: AppStateRef<'_>,
    limit: usize,
) -> Result<Vec<FailedSampleDto>, String> {
    blocking(&state, move |s| {
        let mut failed = s
            .library
            .samples_in_states(&[AnalysisState::Failed])
            .map_err(err)?;
        failed.sort_by_key(|x| std::cmp::Reverse(x.id.0));
        let mut out = Vec::new();
        for smp in failed.into_iter().take(limit) {
            let paths = s.library.paths_for_sample(smp.id).map_err(err)?;
            let p = primary_path(&paths);
            out.push(FailedSampleDto {
                sample_id: smp.id.0,
                root_id: p.map(|p| p.root_id.0),
                rel_path: p.map(|p| p.rel_path.clone()),
                reason: smp.failure_reason.unwrap_or_else(|| "unknown".into()),
            });
        }
        Ok(out)
    })
    .await
}

// ---- preview ---------------------------------------------------------------

/// How a sample is to be heard; without a `tempo` it plays as it is.
#[derive(Deserialize, Clone, Copy, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct HeardDto {
    pub tempo: Option<LoopTempoDto>,
    pub repeat: bool,
}

#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub struct LoopTempoDto {
    /// The loop's tempo as the app shows it, saved or not.
    pub bpm: f64,
    pub project_bpm: f64,
    pub mode: ModeDto,
    /// Neither taken for a loop nor whole bars long by its name.
    pub one_shot: bool,
    pub quantize: Option<QuantizeDto>,
}

/// Mirrors [`engine::player::Quantize`].
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct QuantizeDto {
    to: LineDto,
    /// Percent.
    strength: u8,
}

/// Mirrors [`engine::player::Line`].
#[derive(Deserialize, Clone, Copy, Debug)]
enum LineDto {
    #[serde(rename = "1/4")]
    Quarter,
    #[serde(rename = "1/8")]
    Eighth,
    #[serde(rename = "1/16")]
    Sixteenth,
    #[serde(rename = "1/32")]
    ThirtySecond,
    #[serde(rename = "1/8T")]
    EighthTriplet,
    #[serde(rename = "1/16T")]
    SixteenthTriplet,
}

impl QuantizeDto {
    pub fn to_quantize(self) -> Result<Quantize, String> {
        let line = match self.to {
            LineDto::Quarter => Line::Quarter,
            LineDto::Eighth => Line::Eighth,
            LineDto::Sixteenth => Line::Sixteenth,
            LineDto::ThirtySecond => Line::ThirtySecond,
            LineDto::EighthTriplet => Line::EighthTriplet,
            LineDto::SixteenthTriplet => Line::SixteenthTriplet,
        };
        Quantize::new(line, self.strength).map_err(err)
    }
}

/// Mirrors [`engine::player::Mode`].
#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub enum ModeDto {
    /// At its own tempo, whatever the project's is.
    Original,
    Repitch,
    Stretch,
}

impl ModeDto {
    pub fn to_change(self, bpm: f64, project_bpm: f64) -> Result<TempoChange, String> {
        match self {
            Self::Original => TempoChange::original(bpm),
            Self::Repitch => TempoChange::new(Mode::Repitch, bpm, project_bpm),
            Self::Stretch => TempoChange::new(Mode::Stretch, bpm, project_bpm),
        }
        .map_err(err)
    }
}

impl LoopTempoDto {
    fn to_change(self) -> Result<TempoChange, String> {
        let quantize = self.quantize.map(QuantizeDto::to_quantize).transpose()?;
        let change = self.mode.to_change(self.bpm, self.project_bpm)?;
        Ok(change.of_one_shot(self.one_shot).quantized(quantize))
    }
}

impl HeardDto {
    fn to_heard(self) -> Result<Heard, String> {
        Ok(Heard {
            change: self.tempo.map(LoopTempoDto::to_change).transpose()?,
            repeat: self.repeat,
        })
    }
}

/// Mirrors [`engine::player::Started`].
#[derive(Serialize, Clone, Copy, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StartedDto {
    pub at: f64,
    pub seconds: Option<f64>,
    pub speed: f64,
}

fn started_dto(s: Started) -> StartedDto {
    StartedDto {
        at: s.at,
        seconds: s.seconds,
        speed: s.speed,
    }
}

/// `None` when something else was played, or it was stopped, before the
/// sample could start.
#[tauri::command]
pub async fn play(
    state: AppStateRef<'_>,
    sample: i64,
    start: Option<f64>,
    heard: Option<HeardDto>,
) -> Result<Option<StartedDto>, String> {
    blocking(&state, move |s| {
        let heard = heard.unwrap_or_default().to_heard()?;
        let path = sample_path(&s.library, SampleId(sample))?;
        let started = s.player.play_as(&path, start.unwrap_or(0.0), heard);
        Ok(started.map_err(err)?.map(started_dto))
    })
    .await
}

/// Changes how the playing sample is heard, from where it is. `None` when it
/// is not playing any more.
#[tauri::command]
pub async fn change_heard(
    state: AppStateRef<'_>,
    sample: i64,
    heard: HeardDto,
) -> Result<Option<StartedDto>, String> {
    blocking(&state, move |s| {
        let heard = heard.to_heard()?;
        let path = sample_path(&s.library, SampleId(sample))?;
        let started = s.player.change(&path, heard);
        Ok(started.map_err(err)?.map(started_dto))
    })
    .await
}

/// Renders a loop ahead of time, so that playing or dragging it is quick. A
/// later call ends this one.
#[tauri::command]
pub async fn prepare_loop(
    state: AppStateRef<'_>,
    sample: i64,
    tempo: LoopTempoDto,
) -> Result<(), String> {
    blocking(&state, move |s| {
        let change = tempo.to_change()?;
        let path = sample_path(&s.library, SampleId(sample))?;
        s.player.prepare(&path, &change).map_err(err)
    })
    .await
}

/// Ends [`prepare_loop`] when its loop is not needed any more.
#[tauri::command]
pub fn cancel_prepare(state: AppStateRef<'_>) {
    state.player.cancel_prepare();
}

#[tauri::command]
pub async fn stop(state: AppStateRef<'_>) -> Result<(), String> {
    blocking(&state, |s| s.player.stop().map_err(err)).await
}

/// A factor in 0..1.
#[tauri::command]
pub fn set_volume(state: AppStateRef<'_>, volume: f32) {
    state.player.set_volume(volume);
}

/// The highest peaks, left and right, since the last call; 1 is full scale.
#[tauri::command]
pub fn take_peaks(state: AppStateRef<'_>) -> [f32; 2] {
    state.player.take_peaks()
}

#[tauri::command]
pub async fn player_state(state: AppStateRef<'_>) -> Result<PlayerStateDto, String> {
    blocking(&state, |s| {
        let st = s.player.state().map_err(err)?;
        Ok(PlayerStateDto {
            playing: st.playing.map(|p| p.to_string_lossy().into_owned()),
        })
    })
    .await
}

/// Waveform peaks: `width` (min, max) pairs in -1..1.
#[tauri::command]
pub async fn peaks(
    state: AppStateRef<'_>,
    sample: i64,
    width: usize,
) -> Result<Vec<(f32, f32)>, String> {
    blocking(&state, move |s| {
        let path = sample_path(&s.library, SampleId(sample))?;
        s.player.peaks(&path, width.clamp(1, 8192)).map_err(err)
    })
    .await
}

/// Where the hits start that Quantize moves, as fractions of the length.
#[tauri::command]
pub async fn hits(state: AppStateRef<'_>, sample: i64) -> Result<Vec<f64>, String> {
    blocking(&state, move |s| {
        let path = sample_path(&s.library, SampleId(sample))?;
        engine::player::hits_of(&path).map_err(err)
    })
    .await
}

// ---- categories ------------------------------------------------------------

#[tauri::command]
pub fn categories() -> Vec<CategoryDto> {
    Category::ALL
        .iter()
        .map(|c| CategoryDto {
            id: c.as_str().to_string(),
            name: c.display_name().to_string(),
        })
        .collect()
}

/// Records a producer correction (`None` clears it). Returns whether the
/// correction threshold now suggests retraining.
#[tauri::command]
pub async fn correct_category(
    state: AppStateRef<'_>,
    sample: i64,
    category: Option<String>,
) -> Result<bool, String> {
    blocking(&state, move |s| {
        let cat = match category.as_deref().filter(|c| !c.is_empty()) {
            None => None,
            Some(c) => Some(Category::parse(c).ok_or_else(|| format!("unknown category {c:?}"))?),
        };
        category::correct(&s.library, SampleId(sample), cat).map_err(err)?;
        category::needs_retrain(&s.library).map_err(err)
    })
    .await
}

/// Stores the tempo the owner chose for a sample; `None` clears it.
#[tauri::command]
pub async fn correct_bpm(
    state: AppStateRef<'_>,
    sample: i64,
    bpm: Option<f64>,
) -> Result<(), String> {
    blocking(&state, move |s| {
        s.library.correct_bpm(SampleId(sample), bpm).map_err(err)
    })
    .await
}

#[tauri::command]
pub async fn retrain(state: AppStateRef<'_>) -> Result<(), String> {
    blocking(&state, |s| s.handle.retrain().map_err(err)).await
}

/// "Analyze now" (AE10): moves one sample to the front of the queue.
#[tauri::command]
pub async fn analyze_now(state: AppStateRef<'_>, sample: i64) -> Result<(), String> {
    blocking(&state, move |s| {
        s.handle.prioritize(SampleId(sample)).map_err(err)
    })
    .await
}

// ---- progress --------------------------------------------------------------

/// Subscribes the frontend to progress snapshots and scanner events.
#[tauri::command]
pub fn subscribe_progress(state: AppStateRef<'_>, channel: Channel<ProgressEvent>) {
    state.subscribe(channel);
}

#[tauri::command]
pub fn engine_version() -> String {
    engine::version().to_string()
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use engine::scan::Watcher;

    use super::*;
    use crate::state::{progress_dto, spawn_forwarder, Subscribers};

    #[test]
    fn scope_dto_maps_to_engine_scope() {
        assert_eq!(ScopeDto::default().to_scope(), Scope::Library);
        assert_eq!(
            ScopeDto {
                root: Some(3),
                folder: Some(String::new())
            }
            .to_scope(),
            Scope::root(RootId(3))
        );
        assert_eq!(
            ScopeDto {
                root: Some(3),
                folder: Some("Drums/Kicks".into())
            }
            .to_scope(),
            Scope::folder(RootId(3), "Drums/Kicks")
        );
    }

    #[test]
    fn filter_dto_hides_missing_unless_asked() {
        let f: FilterDto = serde_json::from_str(r#"{"categories":["kick"],"text":"  "}"#).unwrap();
        let filter = f.to_filter();
        assert_eq!(filter.categories, vec!["kick"]);
        assert!(filter.analysis_states.is_empty());
        assert_eq!(filter.text, None);
        let f: FilterDto = serde_json::from_str(r#"{"showMissing":true}"#).unwrap();
        assert!(f.to_filter().includes_missing());
    }

    fn pos(index: usize, rel_path: &str) -> ListingPosDto {
        ListingPosDto {
            index,
            root: 1,
            rel_path: rel_path.into(),
        }
    }

    #[test]
    fn listing_range_returns_every_row_between_two_rows() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        let root = lib.add_root(dir.path()).unwrap();
        let add = |name: &str| {
            lib.observe(&engine::db::Observation {
                root,
                rel_path: name,
                hash: engine::hash::content_hash_bytes(name.as_bytes()),
                mtime: 0,
            })
            .unwrap();
        };
        let names: Vec<String> = (0..500).map(|i| format!("s-{i:03}.wav")).collect();
        names.iter().for_each(|n| add(n));
        let range = |sort, from: &ListingPosDto, to: &ListingPosDto| {
            range_paths(&lib, &Scope::Library, &Filter::default(), sort, from, to)
        };
        let path = Sort::default();
        let expected: Vec<(i64, String)> = names[10..=450]
            .iter()
            .map(|n| (root.0, n.clone()))
            .collect();
        assert_eq!(root.0, 1);

        let (a, b) = (pos(10, "s-010.wav"), pos(450, "s-450.wav"));
        assert_eq!(range(path, &a, &b).unwrap().unwrap(), expected);
        assert_eq!(range(path, &b, &a).unwrap().unwrap(), expected);

        // Rows were added ahead after the frontend loaded the listing.
        add("a.wav");
        assert_eq!(range(path, &a, &b).unwrap().unwrap(), expected);
        // The same rows under another order.
        let down = Sort::new(SortKey::Path, true);
        let mut reversed = expected.clone();
        reversed.reverse();
        assert_eq!(range(down, &b, &a).unwrap().unwrap(), reversed);

        assert_eq!(range(path, &a, &pos(450, "gone.wav")).unwrap(), None);

        let all = |filter: &Filter| {
            listing_paths(&lib, &Scope::Library, filter, path, 0, ALL_ROWS).unwrap()
        };
        assert_eq!(all(&Filter::default()).len(), 501);
        let filter = Filter {
            text: Some("s-01".into()),
            ..Default::default()
        };
        assert_eq!(all(&filter), expected[..10]);
    }

    #[test]
    fn rows_that_left_the_listing_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        let roots = ["one", "two"].map(|n| lib.add_root(&dir.path().join(n)).unwrap());
        let paths = [
            "top.wav",
            "Kicks/a.wav",
            "Kicks/Deep/b.wav",
            "Kicks Extra/c.wav",
            "Snares/d.wav",
        ];
        let mut all = Vec::new();
        for root in roots {
            for path in paths {
                lib.observe(&engine::db::Observation {
                    root,
                    rel_path: path,
                    hash: engine::hash::content_hash_bytes(format!("{root:?}{path}").as_bytes()),
                    mtime: 0,
                })
                .unwrap();
                all.push(format!("{}/{path}", root.0));
            }
        }
        let [one, two] = roots;
        let id = lib.sample_id_by_path(one, "Kicks/a.wav").unwrap().unwrap();
        lib.set_category(id, "kick", 0.9).unwrap();
        let missing = "Kicks/Deep/b.wav";
        lib.mark_path_missing(one, missing).unwrap();

        // Whatever is asked for, a few keys or all, the answer has to agree
        // with the listing.
        let check = || {
            let kicks = Filter {
                categories: vec!["kick".into()],
                ..Default::default()
            };
            for scope in [
                Scope::Library,
                Scope::root(one),
                Scope::folder(one, "kicks"),
                Scope::folder(two, "Kicks/Deep"),
            ] {
                for filter in [&Filter::default(), &kicks] {
                    let listing =
                        listing_paths(&lib, &scope, filter, Sort::default(), 0, ALL_ROWS).unwrap();
                    let listed: Vec<String> =
                        listing.iter().map(|(r, p)| format!("{r}/{p}")).collect();
                    let gone = |keys: &[String]| {
                        gone_from_listing(&lib, &scope, filter, keys.to_vec()).unwrap()
                    };
                    let expected: Vec<String> = all
                        .iter()
                        .filter(|k| !listed.contains(k))
                        .cloned()
                        .collect();
                    assert_eq!(gone(&all), expected, "{scope:?}");
                    for key in &all {
                        let one = std::slice::from_ref(key);
                        assert_eq!(gone(one).len(), usize::from(!listed.contains(key)), "{key}");
                    }
                }
            }
        };
        check();
        lib.set_root_state(two, RootState::Offline).unwrap();
        check();
        let gone = |key: &str| {
            let keys = vec![key.to_string()];
            gone_from_listing(&lib, &Scope::Library, &Filter::default(), keys).unwrap()
        };
        assert!(gone(&all[1]).is_empty());
        assert_eq!(gone(&all[2]).len(), 1); // missing
        assert_eq!(gone(&all[6]).len(), 1); // offline
        assert_eq!(gone("nonsense").len(), 1);
    }

    /// What the frontend gets on the progress channel, scanner events only.
    fn listen(subscribers: &Subscribers) -> mpsc::Receiver<serde_json::Value> {
        let (tx, rx) = mpsc::channel();
        subscribers.add(Channel::new(move |body| {
            let tauri::ipc::InvokeResponseBody::Json(json) = body else {
                panic!("expected JSON");
            };
            let event: serde_json::Value = serde_json::from_str(&json).unwrap();
            for e in event["events"].as_array().unwrap() {
                let _ = tx.send(e.clone());
            }
            Ok(())
        }));
        rx
    }

    /// The error messages up to the next finished scan.
    fn errors_until_scanned(events: &mpsc::Receiver<serde_json::Value>) -> Vec<String> {
        let mut errors = Vec::new();
        loop {
            let e = events.recv_timeout(Duration::from_secs(20)).unwrap();
            match e["type"].as_str().unwrap() {
                "rootReconciled" => return errors,
                "error" => errors.push(e["message"].as_str().unwrap().to_string()),
                _ => {}
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_scan_is_shown_exactly_once() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let samples = dir.path().join("samples");
        std::fs::create_dir(&samples).unwrap();
        let lib = Arc::new(Library::open(&dir.path().join("library.db")).unwrap());
        let id = lib.add_root(&samples).unwrap();
        let (watcher, scan) = Watcher::start(Arc::clone(&lib)).unwrap();
        let subscribers = Arc::new(Subscribers::default());
        let (_progress, progress) = mpsc::channel();
        spawn_forwarder(Arc::clone(&subscribers), progress, scan);
        let deny = |mode| {
            std::fs::set_permissions(&samples, std::fs::Permissions::from_mode(mode)).unwrap()
        };
        deny(0o000);
        if std::fs::read_dir(&samples).is_ok() {
            deny(0o755);
            return; // Root, as in the Linux container, can read it anyway.
        }
        // At startup, before the window has loaded and listens.
        watcher.startup().unwrap();
        let events = listen(&subscribers);
        let next_error = || {
            let e = events.recv_timeout(Duration::from_secs(20)).unwrap();
            assert_eq!(e["type"], "error", "{e}");
            let message = e["message"].as_str().unwrap();
            assert!(message.contains(&*samples.to_string_lossy()), "{e}");
        };
        next_error();
        // Adding or rescanning a folder.
        assert!(watcher.reconcile_now(id).is_err());
        next_error();
        // In the background.
        watcher.rescan_all().unwrap();
        next_error();
        deny(0o755);
        watcher.reconcile_now(id).unwrap();
        assert_eq!(errors_until_scanned(&events), Vec::<String>::new());
        assert_eq!(watcher.watched(), vec![id]);
    }

    #[test]
    fn a_failure_before_the_window_listens_is_kept_for_it() {
        let subscribers = Subscribers::default();
        subscribers.report_error("early".into());
        let first = listen(&subscribers);
        let second = listen(&subscribers);
        subscribers.report_error("late".into());
        let heard = |events: mpsc::Receiver<serde_json::Value>| {
            let messages = events.try_iter().map(|e| e["message"].clone());
            messages.collect::<Vec<_>>()
        };
        assert_eq!(heard(first), ["early", "late"]);
        assert_eq!(heard(second), ["late"]);
    }

    #[test]
    fn a_sample_in_an_offline_folder_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        let root = lib.add_root(&dir.path().join("drive")).unwrap();
        lib.observe(&engine::db::Observation {
            root,
            rel_path: "a.wav",
            hash: engine::hash::content_hash_bytes(b"a"),
            mtime: 0,
        })
        .unwrap();
        let id = lib.samples_in_states(&[AnalysisState::Listed]).unwrap()[0].id;
        assert!(sample_path(&lib, id).unwrap().ends_with("drive/a.wav"));
        lib.set_root_state(root, RootState::Offline).unwrap();
        let e = sample_path(&lib, id).unwrap_err();
        assert!(e.contains("drive") && e.contains("offline"), "{e}");
    }

    /// Listing rows and similar rows alike.
    #[test]
    fn every_row_carries_the_tempo_of_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        let root = lib.add_root(dir.path()).unwrap();
        for rel_path in ["a 130 bpm.wav", "b.wav", "90 BPM/c.wav"] {
            lib.observe(&engine::db::Observation {
                root,
                rel_path,
                hash: engine::hash::content_hash_bytes(b"loop"),
                mtime: 0,
            })
            .unwrap();
        }
        let id = lib.sample_id_by_path(root, "b.wav").unwrap().unwrap();
        let tempos = || {
            let page = lib
                .search(&Scope::Library, &Filter::default(), Sort::default(), 0, 10)
                .unwrap();
            let sample = lib.get_sample(id).unwrap().unwrap();
            let paths = lib.paths_for_sample(id).unwrap();
            let mut tempos = HashMap::new();
            for row in page.rows.into_iter().map(row_dto) {
                let path = paths.iter().find(|p| p.rel_path == row.rel_path).unwrap();
                assert_eq!(sample_row(&sample, path), row);
                let json = serde_json::to_value(&row).unwrap();
                tempos.insert(row.rel_path, json["tempo"].clone());
            }
            ["a 130 bpm.wav", "b.wav", "90 BPM/c.wav"].map(|p| tempos[p].clone())
        };
        let tempo = |bpm: f64, source: &str, auto: f64, auto_source: &str| serde_json::json!({ "bpm": bpm, "source": source, "auto": auto, "autoSource": auto_source });
        let none = serde_json::Value::Null;
        assert_eq!(tempos(), [none.clone(), none.clone(), none]);

        let describe = |is_loop| {
            let descriptors = engine::db::Descriptors {
                bpm: Some(111.0),
                is_loop: Some(is_loop),
                ..Default::default()
            };
            lib.set_descriptors(id, Some(4.0), &descriptors).unwrap();
        };
        describe(true);
        let found = [
            tempo(130.0, "name", 130.0, "name"),
            tempo(120.0, "length", 120.0, "length"),
            tempo(90.0, "folder", 90.0, "folder"),
        ];
        assert_eq!(tempos(), found);
        lib.correct_bpm(id, Some(65.0)).unwrap();
        let chosen = [(130.0, "name"), (120.0, "length"), (90.0, "folder")]
            .map(|(auto, source)| tempo(65.0, "you", auto, source));
        assert_eq!(tempos(), chosen);
        describe(false);
        // A choice also counts for a one-shot, which has no other tempo here.
        let only_chosen =
            serde_json::json!({ "bpm": 65.0, "source": "you", "auto": null, "autoSource": null });
        assert_eq!(tempos(), [&only_chosen; 3].map(Clone::clone));
        describe(true);
        lib.correct_bpm(id, None).unwrap();
        assert_eq!(tempos(), found);
    }

    #[test]
    fn progress_carries_what_waits_offline() {
        let dto = progress_dto(&[engine::progress::RootProgress {
            root: RootId(2),
            waiting: 0,
            done: 0,
            failed: 0,
            offline_waiting: 120,
            offline_total: 300,
        }]);
        let json = serde_json::to_value(&dto[0]).unwrap();
        assert_eq!(json["offlineWaiting"], 120);
        assert_eq!(json["offlineTotal"], 300);
    }

    /// The names the filter bar offers are the ones the engine stores.
    #[test]
    fn key_filter_names_match_the_engine() {
        use stratum_dsp::analysis::result::Key;
        let offered: HashMap<String, Vec<String>> =
            serde_json::from_str(include_str!("../../src/lib/keys.json")).unwrap();
        let stored = |key: fn(u32) -> Key| (0..12).map(|i| key(i).name()).collect::<Vec<_>>();
        assert_eq!(offered["major"], stored(Key::Major));
        assert_eq!(offered["minor"], stored(Key::Minor));
    }

    #[test]
    fn ui_state_collapses_internal_stages() {
        assert_eq!(ui_state(AnalysisState::Listed), "waiting");
        assert_eq!(ui_state(AnalysisState::Embedded), "waiting");
        assert_eq!(ui_state(AnalysisState::Categorized), "analyzed");
        assert_eq!(ui_state(AnalysisState::Missing), "missing");
    }

    #[test]
    fn one_folder_does_not_fill_the_library_ranking() {
        let hits = |spec: &[(char, usize)]| -> Vec<(char, usize)> {
            spec.iter()
                .flat_map(|&(f, n)| (0..n).map(move |i| (f, i)))
                .collect()
        };
        let folder = |hit: &(char, usize)| hit.0;
        assert_eq!(
            spread(hits(&[('a', 40), ('b', 9), ('c', 9)]), 26, folder),
            hits(&[('a', PER_FOLDER), ('b', 9), ('c', 2)])
        );
        // Too few folders: the nearest others fill the list.
        assert_eq!(
            spread(hits(&[('a', 40), ('b', 1)]), 26, folder),
            hits(&[('a', 25), ('b', 1)])
        );
        assert_eq!(spread(hits(&[('a', 3)]), 12, folder), hits(&[('a', 3)]));
        assert_eq!(folder_of("Pack/Kicks/one.wav"), "Pack/Kicks");
        assert_eq!(folder_of("one.wav"), "");
    }
}
