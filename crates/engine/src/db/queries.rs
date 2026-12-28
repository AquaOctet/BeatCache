//! Every SQL statement the engine runs lives here. Functions take a
//! connection (or transaction) and speak in typed values; `Library` wraps them
//! behind its mutex.

use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use rusqlite::functions::FunctionFlags;
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};

use super::{
    AnalysisState, Descriptors, Error, Neighbor, Observation, ObserveOutcome, PathEntry, Result,
    Root, RootId, RootState, Sample, SampleEntry, SampleId, StoredPath, VECTOR_DIM,
};
use crate::analyze::tone::{common_embedding, Tone};
use crate::hash::ContentHash;
use crate::path::{fold_key, normalize_absolute, RelPath};
use crate::progress::RootProgress;
use crate::tempo;

// ---------------------------------------------------------------------------
// Roots
// ---------------------------------------------------------------------------

pub fn add_root(conn: &Connection, path: &Path) -> Result<RootId> {
    let display = normalize_absolute(path);
    let key = fold_key(&display);

    let mut stmt = conn.prepare("SELECT path, path_key FROM roots WHERE state != 'removed'")?;
    let existing = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in existing {
        let (other_display, other_key) = row?;
        if other_key == key {
            return Err(Error::RootAlreadyExists(display));
        }
        if is_under(&key, &other_key) {
            return Err(Error::RootInsideExisting {
                new: display,
                existing: other_display,
            });
        }
        if is_under(&other_key, &key) {
            return Err(Error::RootContainsExisting {
                new: display,
                existing: other_display,
            });
        }
    }

    conn.execute(
        "INSERT INTO roots (path, path_key, state) VALUES (?1, ?2, 'available')",
        params![display, key],
    )?;
    Ok(RootId(conn.last_insert_rowid()))
}

/// True when `child` is strictly inside `parent` (both folded keys).
fn is_under(child: &str, parent: &str) -> bool {
    let parent = parent.trim_end_matches('/');
    child.len() > parent.len() + 1
        && child.starts_with(parent)
        && child.as_bytes()[parent.len()] == b'/'
}

/// Takes a root out of the library at once. Its row stays, hidden and with a
/// key no folder has (so the folder can be added again), until
/// [`purge_removed_root`] has deleted everything under it.
pub fn mark_root_removed(conn: &Connection, id: RootId) -> Result<()> {
    let n = conn.execute(
        "UPDATE roots SET state = 'removed', path_key = 'removed:' || id \
         WHERE id = ?1 AND state != 'removed'",
        [id.0],
    )?;
    if n == 0 {
        return Err(Error::UnknownRoot(id.0));
    }
    Ok(())
}

/// Roots whose removal has not finished.
pub fn removed_roots(conn: &Connection) -> Result<Vec<RootId>> {
    let mut stmt = conn.prepare("SELECT id FROM roots WHERE state = 'removed' ORDER BY id")?;
    let rows = stmt.query_map([], |r| r.get(0).map(RootId))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Deletes path rows of a removed root, and the samples left without a path,
/// for about `budget`. Returns whether anything may be left to delete; never
/// touches a later root that was given the same id.
pub fn purge_removed_root(conn: &mut Connection, id: RootId, budget: Duration) -> Result<bool> {
    let started = Instant::now();
    let tx = conn.transaction()?;
    let rows: Vec<(i64, SampleId)> = {
        let mut stmt = tx.prepare(
            "SELECT id, sample_id FROM paths WHERE root_id = ?1 \
                 AND EXISTS (SELECT 1 FROM roots WHERE id = ?1 AND state = 'removed') LIMIT 1000",
        )?;
        let rows = stmt.query_map([id.0], |r| Ok((r.get(0)?, SampleId(r.get(1)?))))?;
        rows.collect::<std::result::Result<_, _>>()?
    };
    for (path, sample) in &rows {
        tx.execute("DELETE FROM paths WHERE id = ?1", [path])?;
        if !delete_if_orphan(&tx, *sample)? {
            demote_if_unreachable(&tx, *sample)?;
        }
        if started.elapsed() >= budget {
            break;
        }
    }
    tx.commit()?;
    Ok(!rows.is_empty())
}

/// Deletes the row of a removed root that has no path rows left.
pub fn delete_removed_root(conn: &Connection, id: RootId) -> Result<()> {
    conn.execute(
        "DELETE FROM roots WHERE id = ?1 AND state = 'removed'",
        [id.0],
    )?;
    Ok(())
}

pub fn list_roots(conn: &Connection) -> Result<Vec<Root>> {
    let mut stmt =
        conn.prepare("SELECT id, path, state FROM roots WHERE state != 'removed' ORDER BY id")?;
    let rows = stmt.query_map([], |r| {
        Ok(Root {
            id: RootId(r.get(0)?),
            path: r.get::<_, String>(1)?.into(),
            state: RootState::parse(&r.get::<_, String>(2)?),
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

pub fn get_root(conn: &Connection, id: RootId) -> Result<Option<Root>> {
    conn.query_row(
        "SELECT id, path, state FROM roots WHERE id = ?1 AND state != 'removed'",
        [id.0],
        |r| {
            Ok(Root {
                id: RootId(r.get(0)?),
                path: r.get::<_, String>(1)?.into(),
                state: RootState::parse(&r.get::<_, String>(2)?),
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

/// Where a root is, also while it is being removed.
pub fn root_path(conn: &Connection, id: RootId) -> Result<Option<String>> {
    conn.query_row("SELECT path FROM roots WHERE id = ?1", [id.0], |r| r.get(0))
        .optional()
        .map_err(Into::into)
}

pub fn set_root_state(conn: &Connection, id: RootId, state: RootState) -> Result<()> {
    let n = conn.execute(
        "UPDATE roots SET state = ?2 WHERE id = ?1 AND state != 'removed'",
        params![id.0, state.as_str()],
    )?;
    if n == 0 {
        return Err(Error::UnknownRoot(id.0));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Identity: observations from the scanner
// ---------------------------------------------------------------------------

pub fn observe(conn: &mut Connection, obs: &Observation<'_>) -> Result<ObserveOutcome> {
    let tx = conn.transaction()?;
    if get_root(&tx, obs.root)?.is_none() {
        return Err(Error::UnknownRoot(obs.root.0));
    }
    let rel = RelPath::new(obs.rel_path);
    let rel_key = rel.key();
    let hash_key = obs.hash.key();

    let by_hash: Option<SampleId> = tx
        .query_row(
            "SELECT id FROM samples WHERE content_hash = ?1",
            [&hash_key],
            |r| r.get(0).map(SampleId),
        )
        .optional()?;
    let at_path: Option<(i64, SampleId, i64)> = tx
        .query_row(
            "SELECT id, sample_id, mtime FROM paths WHERE root_id = ?1 AND rel_path_key = ?2",
            params![obs.root.0, rel_key],
            |r| Ok((r.get(0)?, SampleId(r.get(1)?), r.get(2)?)),
        )
        .optional()?;

    let outcome = match (by_hash, at_path) {
        // Same content at the same path: refresh metadata only.
        (Some(sample), Some((path_id, owner, old_mtime))) if owner == sample => {
            tx.execute(
                "UPDATE paths SET present = 1, mtime = ?2, rel_path = ?3 WHERE id = ?1",
                params![path_id, obs.mtime, rel.as_str()],
            )?;
            restore_if_missing(&tx, sample)?;
            if old_mtime != obs.mtime {
                retry_if_failed(&tx, sample)?;
            }
            ObserveOutcome::Unchanged { sample }
        }
        // The path now holds different content (KTD12: content change).
        (by_hash, Some((path_id, old_sample, _))) => {
            let new_sample = match by_hash {
                Some(id) => id,
                None => insert_sample(&tx, &obs.hash)?,
            };
            tx.execute(
                "UPDATE paths SET sample_id = ?2, present = 1, mtime = ?3, rel_path = ?4 \
                 WHERE id = ?1",
                params![path_id, new_sample.0, obs.mtime, rel.as_str()],
            )?;
            restore_if_missing(&tx, new_sample)?;
            demote_if_unreachable(&tx, old_sample)?;
            ObserveOutcome::ContentChanged {
                old_sample,
                new_sample,
            }
        }
        // Known content at a new path: a move if its old path is already
        // gone, otherwise a duplicate sharing the analysis row.
        (Some(sample), None) => {
            let stale = tx.execute(
                "DELETE FROM paths WHERE sample_id = ?1 AND present = 0",
                [sample.0],
            )?;
            insert_path(&tx, sample, obs.root, &rel, obs.mtime)?;
            restore_if_missing(&tx, sample)?;
            if stale > 0 {
                ObserveOutcome::Moved { sample }
            } else {
                ObserveOutcome::Duplicate { sample }
            }
        }
        (None, None) => {
            let sample = insert_sample(&tx, &obs.hash)?;
            insert_path(&tx, sample, obs.root, &rel, obs.mtime)?;
            ObserveOutcome::Added { sample }
        }
    };
    tx.commit()?;
    Ok(outcome)
}

/// Prepares the write connection for [`insert_sample`]: a table of its own
/// that remembers the highest sample id of this session.
pub fn track_sample_ids(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TEMP TABLE highest_sample AS SELECT COALESCE(MAX(id), 0) AS id FROM samples",
    )?;
    Ok(())
}

/// Adds a sample under an id that no sample had since the library was opened.
/// SQLite would hand out the highest id again once its row is deleted, and
/// an analysis still running for the old sample would be stored for this one.
fn insert_sample(tx: &Transaction<'_>, hash: &ContentHash) -> Result<SampleId> {
    tx.execute(
        "UPDATE temp.highest_sample \
         SET id = 1 + MAX(id, (SELECT COALESCE(MAX(s.id), 0) FROM samples s))",
        [],
    )?;
    tx.execute(
        "INSERT INTO samples (id, content_hash, size, analysis_state) \
         SELECT id, ?1, ?2, 'listed' FROM temp.highest_sample",
        params![hash.key(), hash.size as i64],
    )?;
    Ok(SampleId(tx.last_insert_rowid()))
}

fn insert_path(
    tx: &Transaction<'_>,
    sample: SampleId,
    root: RootId,
    rel: &RelPath,
    mtime: i64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO paths (sample_id, root_id, rel_path, rel_path_key, mtime, present) \
         VALUES (?1, ?2, ?3, ?4, ?5, 1)",
        params![sample.0, root.0, rel.as_str(), rel.key(), mtime],
    )?;
    Ok(())
}

/// Missing -> previous state when a path with the same hash reappears.
fn restore_if_missing(tx: &Transaction<'_>, sample: SampleId) -> Result<()> {
    tx.execute(
        "UPDATE samples SET analysis_state = COALESCE(state_before_missing, 'listed'), \
         state_before_missing = NULL, updated_at = unixepoch() \
         WHERE id = ?1 AND analysis_state = 'missing'",
        [sample.0],
    )?;
    Ok(())
}

/// Failed -> Listed when the file's mtime changed (KTD12).
fn retry_if_failed(tx: &Transaction<'_>, sample: SampleId) -> Result<()> {
    tx.execute(
        "UPDATE samples SET analysis_state = 'listed', failure_reason = NULL, \
         updated_at = unixepoch() WHERE id = ?1 AND analysis_state = 'failed'",
        [sample.0],
    )?;
    Ok(())
}

/// Any state -> Missing when the sample has no present path left.
fn demote_if_unreachable(tx: &Transaction<'_>, sample: SampleId) -> Result<()> {
    tx.execute(
        "UPDATE samples SET state_before_missing = analysis_state, analysis_state = 'missing', \
         updated_at = unixepoch() \
         WHERE id = ?1 AND analysis_state != 'missing' \
           AND NOT EXISTS (SELECT 1 FROM paths WHERE sample_id = ?1 AND present = 1)",
        [sample.0],
    )?;
    Ok(())
}

pub fn mark_path_missing(conn: &mut Connection, root: RootId, rel_path: &str) -> Result<()> {
    let tx = conn.transaction()?;
    let rel = RelPath::new(rel_path);
    let sample: Option<SampleId> = tx
        .query_row(
            "SELECT sample_id FROM paths WHERE root_id = ?1 AND rel_path_key = ?2",
            params![root.0, rel.key()],
            |r| r.get(0).map(SampleId),
        )
        .optional()?;
    let Some(sample) = sample else {
        return Err(Error::UnknownPath {
            root: root.0,
            rel_path: rel.as_str().to_string(),
        });
    };
    tx.execute(
        "UPDATE paths SET present = 0 WHERE root_id = ?1 AND rel_path_key = ?2",
        params![root.0, rel.key()],
    )?;
    demote_if_unreachable(&tx, sample)?;
    tx.commit()?;
    Ok(())
}

/// Demotes the samples with a path in `root` that have no present path left
/// and yet are not `Missing`. Up to v0.1.0 the result of an analysis could be
/// stored after the scan had found the file gone, and stayed.
pub fn demote_unreachable(conn: &Connection, root: RootId) -> Result<()> {
    conn.execute(
        "UPDATE samples SET state_before_missing = analysis_state, analysis_state = 'missing', \
         updated_at = unixepoch() \
         WHERE id IN (SELECT sample_id FROM paths WHERE root_id = ?1 AND present = 0) \
           AND analysis_state != 'missing' \
           AND NOT EXISTS (SELECT 1 FROM paths WHERE sample_id = samples.id AND present = 1)",
        [root.0],
    )?;
    Ok(())
}

/// Samples with no path rows at all.
pub fn orphans(conn: &Connection) -> Result<Vec<SampleId>> {
    let mut stmt = conn.prepare(
        "SELECT id FROM samples s WHERE NOT EXISTS \
         (SELECT 1 FROM paths p WHERE p.sample_id = s.id)",
    )?;
    let rows = stmt.query_map([], |r| r.get(0).map(SampleId))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Deletes those of `ids` that (still) have no path rows, for about `budget`.
/// Returns how many ids were looked at and how many samples were deleted.
pub fn purge_orphans(
    conn: &mut Connection,
    ids: &[SampleId],
    budget: Duration,
) -> Result<(usize, usize)> {
    let started = Instant::now();
    let tx = conn.transaction()?;
    let (mut seen, mut deleted) = (0, 0);
    for id in ids {
        seen += 1;
        deleted += usize::from(delete_if_orphan(&tx, *id)?);
        if started.elapsed() >= budget {
            break;
        }
    }
    tx.commit()?;
    Ok((seen, deleted))
}

/// Deletes a sample with no path rows, along with its vector and corrections.
fn delete_if_orphan(tx: &Transaction<'_>, id: SampleId) -> Result<bool> {
    let n = tx.execute(
        "DELETE FROM samples WHERE id = ?1 \
         AND NOT EXISTS (SELECT 1 FROM paths WHERE sample_id = ?1)",
        [id.0],
    )?;
    if n > 0 {
        // vec0 has no foreign keys; drop the vector explicitly.
        tx.execute("DELETE FROM vec_samples WHERE rowid = ?1", [id.0])?;
    }
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// Samples
// ---------------------------------------------------------------------------

const SAMPLE_COLUMNS: &str = "id, content_hash, size, duration, analysis_state, failure_reason, \
     bpm, bpm_confidence, key, key_confidence, loudness_lufs, true_peak, brightness, is_loop, \
     loop_confidence, category, category_confidence, corrected_category, corrected_bpm";

fn sample_from_row(r: &Row<'_>) -> rusqlite::Result<Sample> {
    let hash_key: String = r.get(1)?;
    let content_hash = ContentHash::parse_key(&hash_key).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            format!("malformed content hash {hash_key:?}").into(),
        )
    })?;
    Ok(Sample {
        id: SampleId(r.get(0)?),
        content_hash,
        size: r.get::<_, i64>(2)? as u64,
        duration: r.get(3)?,
        analysis_state: AnalysisState::parse(&r.get::<_, String>(4)?),
        failure_reason: r.get(5)?,
        descriptors: Descriptors {
            bpm: r.get(6)?,
            bpm_confidence: r.get(7)?,
            key: r.get(8)?,
            key_confidence: r.get(9)?,
            loudness_lufs: r.get(10)?,
            true_peak: r.get(11)?,
            brightness: r.get(12)?,
            is_loop: r.get::<_, Option<i64>>(13)?.map(|v| v != 0),
            loop_confidence: r.get(14)?,
        },
        category: r.get(15)?,
        category_confidence: r.get(16)?,
        corrected_category: r.get(17)?,
        corrected_bpm: r.get(18)?,
    })
}

pub fn get_sample(conn: &Connection, id: SampleId) -> Result<Option<Sample>> {
    conn.query_row(
        &format!("SELECT {SAMPLE_COLUMNS} FROM samples WHERE id = ?1"),
        [id.0],
        sample_from_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn get_sample_by_hash(conn: &Connection, hash: &ContentHash) -> Result<Option<Sample>> {
    conn.query_row(
        &format!("SELECT {SAMPLE_COLUMNS} FROM samples WHERE content_hash = ?1"),
        [hash.key()],
        sample_from_row,
    )
    .optional()
    .map_err(Into::into)
}

pub fn sample_count(conn: &Connection) -> Result<u64> {
    let n: i64 = conn.query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))?;
    Ok(n as u64)
}

pub fn set_analysis_state(
    conn: &Connection,
    id: SampleId,
    state: AnalysisState,
    failure_reason: Option<&str>,
) -> Result<()> {
    let n = conn.execute(
        "UPDATE samples SET analysis_state = ?2, failure_reason = ?3, updated_at = unixepoch() \
         WHERE id = ?1",
        params![id.0, state.as_str(), failure_reason],
    )?;
    if n == 0 {
        return Err(Error::UnknownSample(id.0));
    }
    Ok(())
}

pub fn set_descriptors(
    conn: &Connection,
    id: SampleId,
    duration: Option<f64>,
    d: &Descriptors,
) -> Result<()> {
    let n = conn.execute(
        "UPDATE samples SET duration = ?2, bpm = ?3, bpm_confidence = ?4, key = ?5, \
         key_confidence = ?6, loudness_lufs = ?7, true_peak = ?8, brightness = ?9, \
         is_loop = ?10, loop_confidence = ?11, updated_at = unixepoch() WHERE id = ?1",
        params![
            id.0,
            duration,
            d.bpm,
            d.bpm_confidence,
            d.key,
            d.key_confidence,
            d.loudness_lufs,
            d.true_peak,
            d.brightness,
            d.is_loop.map(i64::from),
            d.loop_confidence,
        ],
    )?;
    if n == 0 {
        return Err(Error::UnknownSample(id.0));
    }
    Ok(())
}

pub fn set_category(
    conn: &Connection,
    id: SampleId,
    category: &str,
    confidence: f64,
) -> Result<()> {
    let n = conn.execute(
        "UPDATE samples SET category = ?2, category_confidence = ?3, updated_at = unixepoch() \
         WHERE id = ?1",
        params![id.0, category, confidence],
    )?;
    if n == 0 {
        return Err(Error::UnknownSample(id.0));
    }
    Ok(())
}

pub fn correct_category(conn: &mut Connection, id: SampleId, category: Option<&str>) -> Result<()> {
    let tx = conn.transaction()?;
    let n = tx.execute(
        "UPDATE samples SET corrected_category = ?2, updated_at = unixepoch() WHERE id = ?1",
        params![id.0, category],
    )?;
    if n == 0 {
        return Err(Error::UnknownSample(id.0));
    }
    tx.execute(
        "INSERT INTO corrections (sample_id, category) VALUES (?1, ?2)",
        params![id.0, category],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn correct_bpm(conn: &Connection, id: SampleId, bpm: Option<f64>) -> Result<()> {
    if let Some(bad) = bpm.filter(|b| !tempo::CORRECTED_RANGE.contains(b)) {
        return Err(Error::InvalidBpm(bad));
    }
    let n = conn.execute(
        "UPDATE samples SET corrected_bpm = ?2, updated_at = unixepoch() WHERE id = ?1",
        params![id.0, bpm],
    )?;
    if n == 0 {
        return Err(Error::UnknownSample(id.0));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// Orders path rows so that copies in available roots come first: the first
/// present path is then one that opens, if there is any.
const REACHABLE_FIRST: &str =
    "(SELECT r.state != 'available' FROM roots r WHERE r.id = root_id), root_id, rel_path_key";

/// Every path row of a sample, those in available roots first.
pub fn paths_for_sample(conn: &Connection, id: SampleId) -> Result<Vec<PathEntry>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT sample_id, root_id, rel_path, mtime, present FROM paths \
         WHERE sample_id = ?1 ORDER BY {REACHABLE_FIRST}",
    ))?;
    let rows = stmt.query_map([id.0], path_from_row)?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

fn path_from_row(r: &Row<'_>) -> rusqlite::Result<PathEntry> {
    Ok(PathEntry {
        sample_id: SampleId(r.get(0)?),
        root_id: RootId(r.get(1)?),
        rel_path: r.get(2)?,
        mtime: r.get(3)?,
        present: r.get::<_, i64>(4)? != 0,
    })
}

/// Path rows of `scope` itself and of everything below it, with their
/// sample's size (scanner reconcile input).
pub fn paths_in_scope(conn: &Connection, root: RootId, scope: &str) -> Result<Vec<StoredPath>> {
    let key = RelPath::new(scope).key();
    let mut stmt = conn.prepare(&paths_in_scope_sql(&key))?;
    let rows = stmt.query_map(params![root.0, key], |r| {
        Ok(StoredPath {
            sample_id: SampleId(r.get(0)?),
            rel_path: r.get(1)?,
            mtime: r.get(2)?,
            size: r.get::<_, i64>(3)? as u64,
            present: r.get::<_, i64>(4)? != 0,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// The statement behind [`paths_in_scope`] for a folded scope key. The scope
/// itself and what is below it are two lookups in the unique index on
/// (root_id, rel_path_key): written as one `OR`, SQLite reads every index
/// entry of the root unless the database has planner statistics. `0` is the
/// character after `/`.
pub(super) fn paths_in_scope_sql(key: &str) -> String {
    let select = "SELECT p.sample_id, p.rel_path, p.mtime, s.size, p.present, p.rel_path_key \
         FROM paths p CROSS JOIN samples s ON s.id = p.sample_id WHERE p.root_id = ?1";
    if key.is_empty() {
        return format!("{select} AND ?2 = '' ORDER BY p.rel_path_key");
    }
    format!(
        "{select} AND p.rel_path_key = ?2 UNION ALL \
         {select} AND p.rel_path_key > ?2 || '/' AND p.rel_path_key < ?2 || '0' \
         ORDER BY 6"
    )
}

/// Whether any path in a root was on disk when last looked at.
pub fn has_present_paths(conn: &Connection, root: RootId) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM paths WHERE root_id = ?1 AND present = 1)",
        [root.0],
        |r| r.get(0),
    )?)
}

/// Stores new spellings (case or Unicode form) of paths already known under
/// the same key.
pub fn respell_paths(conn: &mut Connection, root: RootId, paths: &[&RelPath]) -> Result<()> {
    let tx = conn.transaction()?;
    for rel in paths {
        tx.execute(
            "UPDATE paths SET rel_path = ?3 WHERE root_id = ?1 AND rel_path_key = ?2",
            params![root.0, rel.key(), rel.as_str()],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Present paths in a root whose samples are not missing, optionally limited
/// to a case-insensitive relative-path prefix. What the index holds, also
/// for an offline root; [`search`] is what the producer browses.
pub fn list_samples(
    conn: &Connection,
    root: RootId,
    prefix: Option<&str>,
) -> Result<Vec<SampleEntry>> {
    let prefix_key = prefix.map(|p| RelPath::new(p).key()).unwrap_or_default();
    let mut stmt = conn.prepare(
        "SELECT p.sample_id, p.rel_path, s.analysis_state \
         FROM paths p JOIN samples s ON s.id = p.sample_id \
         WHERE p.root_id = ?1 AND p.present = 1 AND s.analysis_state != 'missing' \
           AND substr(p.rel_path_key, 1, length(?2)) = ?2 \
         ORDER BY p.rel_path_key",
    )?;
    let rows = stmt.query_map(params![root.0, prefix_key], |r| {
        Ok(SampleEntry {
            sample_id: SampleId(r.get(0)?),
            rel_path: r.get(1)?,
            analysis_state: AnalysisState::parse(&r.get::<_, String>(2)?),
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

// ---------------------------------------------------------------------------
// Vectors (sqlite-vec)
// ---------------------------------------------------------------------------

fn vector_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_ne_bytes()).collect()
}

fn vector_from_bytes(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn check_dim(v: &[f32]) -> Result<()> {
    if v.len() != VECTOR_DIM {
        return Err(Error::VectorDimension {
            expected: VECTOR_DIM,
            got: v.len(),
        });
    }
    Ok(())
}

/// Largest component a stored vector may have. The model's vectors have unit
/// length, so anything beyond this is damaged.
const MAX_COMPONENT: f32 = 1e3;

/// Whether a vector holds only sane numbers. One NaN is enough to make every
/// distance to it NULL and a head trained on it useless.
pub(crate) fn is_usable_vector(vector: &[f32]) -> bool {
    vector.iter().all(|x| x.abs() <= MAX_COMPONENT)
}

pub fn store_vector(conn: &mut Connection, id: SampleId, vector: &[f32]) -> Result<()> {
    check_dim(vector)?;
    let tx = conn.transaction()?;
    let exists: Option<i64> = tx
        .query_row("SELECT id FROM samples WHERE id = ?1", [id.0], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(Error::UnknownSample(id.0));
    }
    tx.execute("DELETE FROM vec_samples WHERE rowid = ?1", [id.0])?;
    tx.execute(
        "INSERT INTO vec_samples (rowid, embedding) VALUES (?1, ?2)",
        params![id.0, vector_bytes(vector)],
    )?;
    note_common(&tx, id, vector)?;
    tx.commit()?;
    Ok(())
}

pub fn get_vector(conn: &Connection, id: SampleId) -> Result<Option<Vec<f32>>> {
    let blob: Option<Vec<u8>> = conn
        .query_row(
            "SELECT embedding FROM vec_samples WHERE rowid = ?1",
            [id.0],
            |r| r.get(0),
        )
        .optional()?;
    Ok(blob.map(|b| vector_from_bytes(&b)))
}

/// Brute-force KNN over the vec0 table, optionally restricted to candidate
/// sample ids (`rowid IN (...)` pre-filter).
pub fn nearest(
    conn: &Connection,
    query: &[f32],
    k: usize,
    candidates: Option<&[SampleId]>,
) -> Result<Vec<Neighbor>> {
    check_dim(query)?;
    if k == 0 || candidates.is_some_and(|c| c.is_empty()) {
        return Ok(Vec::new());
    }
    let mut sql =
        String::from("SELECT rowid, distance FROM vec_samples WHERE embedding MATCH ?1 AND k = ?2");
    if let Some(ids) = candidates {
        // Ids are integers, so an inline list is injection-safe.
        let list = ids
            .iter()
            .map(|id| id.0.to_string())
            .collect::<Vec<_>>()
            .join(",");
        sql.push_str(&format!(" AND rowid IN ({list})"));
    }
    sql.push_str(" ORDER BY distance");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![vector_bytes(query), k as i64], |r| {
        Ok(Neighbor {
            sample_id: SampleId(r.get(0)?),
            distance: r.get::<_, f64>(1)? as f32,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

pub fn journal_mode(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?)
}

pub fn vec_version(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("SELECT vec_version()", [], |r| r.get(0))?)
}

// ---- search (U9) ----------------------------------------------------------
// Folder-scoped listing, text search, similarity, and the folder tree. Types
// live in `crate::search`; the SQL stays here.

use rusqlite::types::Value;

use crate::search::{
    build_folder_tree, Filter, FolderNode, Page, SampleRow, Scope, SimilarHit, SimilarResult, Sort,
    SortKey,
};

/// SQL conditions and their bound values, built up clause by clause.
#[derive(Default)]
pub(super) struct Where {
    clauses: Vec<String>,
    values: Vec<Value>,
}

impl Where {
    fn push(&mut self, clause: &str, values: impl IntoIterator<Item = Value>) {
        self.clauses.push(clause.to_string());
        self.values.extend(values);
    }

    fn push_in(&mut self, column: &str, items: &[String]) {
        if items.is_empty() {
            return;
        }
        let marks = vec!["?"; items.len()].join(",");
        self.push(
            &format!("{column} IN ({marks})"),
            items.iter().map(|s| Value::Text(s.clone())),
        );
    }

    fn sql(&self) -> String {
        if self.clauses.is_empty() {
            "1".to_string()
        } else {
            self.clauses.join(" AND ")
        }
    }
}

/// Scope conditions on `p` (paths): root and segment-bounded folder prefix.
fn scope_conditions(w: &mut Where, scope: &Scope) {
    if let Some(root) = scope.root_id() {
        w.push("p.root_id = ?", [Value::Integer(root.0)]);
    }
    let prefix = scope.prefix_key();
    if !prefix.is_empty() {
        w.push(
            "substr(p.rel_path_key, 1, length(?)) = ?",
            [Value::Text(prefix.clone()), Value::Text(prefix)],
        );
    }
}

/// Excludes the paths of offline and removed roots, whose rows are kept.
/// `NOT IN`, so that it stays a filter and the listing keeps walking its
/// index in order.
const IN_AVAILABLE_ROOT: &str =
    "p.root_id NOT IN (SELECT id FROM roots WHERE state != 'available')";

/// Presence conditions: present paths of non-missing samples, unless the
/// caller asked for missing samples (AE8), in available roots only (AE9).
fn presence_conditions(w: &mut Where, include_missing: bool) {
    w.push(IN_AVAILABLE_ROOT, []);
    if include_missing {
        w.push("(p.present = 1 OR s.analysis_state = 'missing')", []);
    } else {
        w.push("p.present = 1 AND s.analysis_state != 'missing'", []);
    }
}

/// Escapes LIKE metacharacters so a token matches literally.
fn like_needle(token: &str) -> String {
    let mut out = String::with_capacity(token.len() + 2);
    out.push('%');
    for ch in token.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('%');
    out
}

const EFFECTIVE_CATEGORY: &str = "COALESCE(s.corrected_category, s.category)";

/// The tempo of a path as the app shows it; NULL when it has none.
const SHOWN_BPM: &str = "shown_bpm(p.rel_path, s.duration, s.is_loop, s.corrected_bpm)";

/// Gives a connection the function that listings by BPM call.
pub(crate) fn add_functions(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_scalar_function(
        "shown_bpm",
        4,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let is_loop = ctx.get::<Option<bool>>(2)? == Some(true);
            let path = ctx.get_raw(0).as_str()?;
            let tempo = tempo::resolve(path, ctx.get(1)?, is_loop, ctx.get(3)?);
            Ok(tempo.map(|t| tempo::shown(t.bpm)))
        },
    )
}

fn filter_conditions(w: &mut Where, filter: &Filter) {
    presence_conditions(w, filter.includes_missing());
    let states: Vec<String> = filter
        .analysis_states
        .iter()
        .map(|s| s.as_str().to_string())
        .collect();
    w.push_in("s.analysis_state", &states);
    w.push_in(EFFECTIVE_CATEGORY, &filter.categories);
    w.push_in("s.key", &filter.keys);
    if let Some(is_loop) = filter.is_loop {
        w.push("s.is_loop = ?", [Value::Integer(i64::from(is_loop))]);
    }
    for (column, range) in [
        (SHOWN_BPM, filter.bpm),
        ("s.duration", filter.duration),
        ("s.loudness_lufs", filter.loudness),
    ] {
        if let Some((lo, hi)) = range {
            w.push(
                &format!("{column} BETWEEN ? AND ?"),
                [Value::Real(lo), Value::Real(hi)],
            );
        }
    }
    for token in filter.text_tokens() {
        w.push(
            "p.rel_path_key LIKE ? ESCAPE '\\'",
            [Value::Text(like_needle(&token))],
        );
    }
}

fn order_by(sort: Sort) -> String {
    // rtrim strips the file name, leaving the folder prefix; the remainder
    // is the name.
    const NAME: &str =
        "substr(p.rel_path_key, length(rtrim(p.rel_path_key, replace(p.rel_path_key, '/', ''))) + 1)";
    let column = match sort.key {
        SortKey::Path => "p.rel_path_key",
        SortKey::Name => NAME,
        SortKey::Duration => "s.duration",
        SortKey::Bpm => SHOWN_BPM,
        SortKey::Loudness => "s.loudness_lufs",
        SortKey::Category => EFFECTIVE_CATEGORY,
        SortKey::AnalysisState => "s.analysis_state",
    };
    let dir = if sort.descending { "DESC" } else { "ASC" };
    if sort.key == SortKey::Path {
        // The key is never NULL and is its own tie-break; the bare column
        // lets SQLite walk an index instead of sorting the scope.
        return format!("{column} {dir}");
    }
    format!("{column} {dir} NULLS LAST, p.rel_path_key ASC")
}

const LISTING_FROM: &str = "FROM paths p JOIN samples s ON s.id = p.sample_id";

pub(super) fn listing_conditions(scope: &Scope, filter: &Filter) -> Where {
    let mut w = Where::default();
    scope_conditions(&mut w, scope);
    filter_conditions(&mut w, filter);
    w
}

/// One page of the listing; takes the values of `w`, a limit, and an offset.
pub(super) fn listing_sql(w: &Where, sort: Sort) -> String {
    format!(
        "SELECT p.sample_id, p.root_id, p.rel_path, s.analysis_state, {EFFECTIVE_CATEGORY}, \
         s.duration, s.key, s.loudness_lufs, s.brightness, s.is_loop, s.corrected_bpm \
         {LISTING_FROM} WHERE {} ORDER BY {} LIMIT ? OFFSET ?",
        w.sql(),
        order_by(sort)
    )
}

pub fn search(
    conn: &Connection,
    scope: &Scope,
    filter: &Filter,
    sort: Sort,
    offset: usize,
    limit: usize,
) -> Result<Page> {
    let w = listing_conditions(scope, filter);
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) {LISTING_FROM} WHERE {}", w.sql()),
        rusqlite::params_from_iter(w.values.iter()),
        |r| r.get(0),
    )?;

    let sql = listing_sql(&w, sort);
    let mut values = w.values;
    values.push(Value::Integer(limit as i64));
    values.push(Value::Integer(offset as i64));
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |r| {
        Ok(SampleRow {
            sample_id: SampleId(r.get(0)?),
            root_id: RootId(r.get(1)?),
            rel_path: r.get(2)?,
            analysis_state: AnalysisState::parse(&r.get::<_, String>(3)?),
            category: r.get(4)?,
            duration: r.get(5)?,
            key: r.get(6)?,
            loudness_lufs: r.get(7)?,
            brightness: r.get(8)?,
            is_loop: r.get::<_, Option<i64>>(9)?.map(|v| v != 0),
            corrected_bpm: r.get(10)?,
        })
    })?;
    Ok(Page {
        rows: rows.collect::<std::result::Result<_, _>>()?,
        total: total as usize,
    })
}

/// How many of the nearest vectors are ranked by everything else. Ten times as
/// many find nothing better and take longer.
const SIMILAR_CANDIDATES: i64 = 400;
/// What counts besides the vector, each measured against names of samples in
/// a library of 139,000: twice as much or half as much is hardly different.
const TONE_WEIGHT: f32 = 0.35;
/// For a length e times as long.
const LENGTH_WEIGHT: f32 = 0.05;
/// For a loop beside a one-shot.
const LOOP_WEIGHT: f32 = 0.1;
/// Taken for samples whose tone is not known yet.
const TYPICAL_LIKENESS: f32 = 0.4;

/// What the similarity ranking knows about a sample besides its vector.
struct Sounding {
    duration: f64,
    is_loop: bool,
    tone: Option<Tone>,
    /// How much of the vector is what all sounds have in common.
    common: f32,
}

/// The columns [`Sounding::from_row`] reads, of `samples s` and `tones t`.
const SOUNDING_COLUMNS: &str = "s.duration, s.is_loop, t.tone, t.common";

impl Sounding {
    fn from_row(r: &Row, first: usize) -> rusqlite::Result<Self> {
        let tone: Option<Vec<u8>> = r.get(first + 2)?;
        Ok(Self {
            duration: r.get::<_, Option<f64>>(first)?.unwrap_or(0.0),
            is_loop: r.get::<_, Option<bool>>(first + 1)? == Some(true),
            tone: tone.and_then(|t| Tone::from_bytes(&t)),
            // Versions before 0.5.0 can add samples without one.
            common: r
                .get::<_, Option<f64>>(first + 3)?
                .map_or_else(typical_common, |c| c as f32),
        })
    }

    /// From the distance between the two unit vectors and everything else.
    fn distance(&self, other: &Self, vectors: f32) -> f32 {
        // The angle between the vectors without their common part.
        let shared = typical_common();
        let own = |s: &Self| (1.0 - 2.0 * s.common + shared).max(1e-4);
        let product = 1.0 - vectors * vectors / 2.0 - self.common - other.common + shared;
        let likeness = product / (own(self) * own(other)).sqrt();
        let tones = match (&self.tone, &other.tone) {
            (Some(a), Some(b)) => a.likeness(b),
            _ => TYPICAL_LIKENESS,
        };
        // Below 50 ms no one hears a difference.
        let length = |s: &Self| s.duration.max(0.05).ln() as f32;
        let lengths = (length(self) - length(other)).abs().min(3.0);
        let loops = f32::from(u8::from(self.is_loop != other.is_loop));
        1.0 - likeness + TONE_WEIGHT * (1.0 - tones) + LENGTH_WEIGHT * lengths + LOOP_WEIGHT * loops
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

fn typical_common() -> f32 {
    static TYPICAL: LazyLock<f32> = LazyLock::new(|| dot(common_embedding(), common_embedding()));
    *TYPICAL
}

/// KNN from `reference`'s stored vector, pre-filtered (before the cut) to
/// present, non-missing samples in `scope` other than the reference, in
/// available roots; then the best `k` by [`Sounding::distance`].
/// `None` when the reference has no (usable) vector.
pub fn similar(
    conn: &Connection,
    reference: SampleId,
    scope: &Scope,
    k: usize,
) -> Result<Option<SimilarResult>> {
    let Some(query) = get_vector(conn, reference)?.filter(|v| is_usable_vector(v)) else {
        return Ok(None);
    };
    let mut w = Where::default();
    scope_conditions(&mut w, scope);
    presence_conditions(&mut w, false);
    w.push("p.sample_id != ?", [Value::Integer(reference.0)]);
    let in_scope = format!("SELECT p.sample_id {LISTING_FROM} WHERE {}", w.sql());

    let excluded_without_vector: i64 = conn.query_row(
        &format!(
            "SELECT COUNT(DISTINCT p.sample_id) {LISTING_FROM} WHERE {} \
             AND p.sample_id NOT IN (SELECT rowid FROM vec_samples)",
            w.sql()
        ),
        rusqlite::params_from_iter(w.values.iter()),
        |r| r.get(0),
    )?;

    let mut neighbors = Vec::new();
    if k > 0 {
        let sounding = conn.query_row(
            &format!(
                "SELECT {SOUNDING_COLUMNS} FROM samples s \
                 LEFT JOIN tones t ON t.sample_id = s.id WHERE s.id = ?1"
            ),
            [reference.0],
            |r| Sounding::from_row(r, 0),
        )?;
        let sql = format!(
            "WITH near AS MATERIALIZED (SELECT rowid AS id, distance FROM vec_samples \
             WHERE embedding MATCH ? AND k = ? AND rowid IN ({in_scope})) \
             SELECT near.id, near.distance, {SOUNDING_COLUMNS} FROM near \
             JOIN samples s ON s.id = near.id LEFT JOIN tones t ON t.sample_id = near.id"
        );
        let mut values = vec![
            Value::Blob(vector_bytes(&query)),
            Value::Integer(SIMILAR_CANDIDATES),
        ];
        values.extend(w.values);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |r| {
            // No distance to a vector that is not finite.
            let Some(vectors) = r.get::<_, Option<f64>>(1)? else {
                return Ok(None);
            };
            Ok(Some(SimilarHit {
                sample_id: SampleId(r.get(0)?),
                distance: sounding.distance(&Sounding::from_row(r, 2)?, vectors as f32),
            }))
        })?;
        for hit in rows {
            neighbors.extend(hit?);
        }
        neighbors.sort_by(|a, b| {
            let by_id = || a.sample_id.0.cmp(&b.sample_id.0);
            a.distance.total_cmp(&b.distance).then_with(by_id)
        });
        neighbors.truncate(k);
    }
    Ok(Some(SimilarResult {
        neighbors,
        excluded_without_vector: excluded_without_vector as usize,
    }))
}

/// Child folders of `prefix` in `root` with descendant counts (R22).
pub fn folder_tree(
    conn: &Connection,
    root: RootId,
    prefix: Option<&str>,
) -> Result<Vec<FolderNode>> {
    let scope = Scope::folder(root, prefix.unwrap_or_default());
    let prefix_key = scope.prefix_key();
    let mut w = Where::default();
    scope_conditions(&mut w, &scope);
    presence_conditions(&mut w, true);
    let mut stmt = conn.prepare(&format!(
        "SELECT p.rel_path, s.analysis_state {LISTING_FROM} WHERE {}",
        w.sql()
    ))?;
    let rows = stmt.query_map(rusqlite::params_from_iter(w.values.iter()), |r| {
        Ok((
            r.get::<_, String>(0)?,
            AnalysisState::parse(&r.get::<_, String>(1)?),
        ))
    })?;
    let rows: Vec<(String, AnalysisState)> = rows.collect::<std::result::Result<_, _>>()?;
    Ok(build_folder_tree(&prefix_key, rows))
}

/// SQLite's default bound-parameter limit is 999; stay well under it.
const ID_CHUNK: usize = 500;

/// Sorted, de-duplicated ids so the chunked results below come back in one
/// global id order.
fn sorted_ids(ids: &[SampleId]) -> Vec<i64> {
    let mut ids: Vec<i64> = ids.iter().map(|id| id.0).collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// The samples with the given ids, ascending by id; unknown ids are skipped.
pub fn samples_by_ids(conn: &Connection, ids: &[SampleId]) -> Result<Vec<Sample>> {
    let mut out = Vec::with_capacity(ids.len());
    for chunk in sorted_ids(ids).chunks(ID_CHUNK) {
        let mut stmt = conn.prepare(&format!(
            "SELECT {SAMPLE_COLUMNS} FROM samples WHERE id IN ({}) ORDER BY id",
            placeholders(chunk.len())
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), sample_from_row)?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

/// Every path row of the given samples, ordered by sample id and then as
/// [`paths_for_sample`] orders them.
pub fn paths_for_samples(conn: &Connection, ids: &[SampleId]) -> Result<Vec<PathEntry>> {
    let mut out = Vec::with_capacity(ids.len());
    for chunk in sorted_ids(ids).chunks(ID_CHUNK) {
        let mut stmt = conn.prepare(&format!(
            "SELECT sample_id, root_id, rel_path, mtime, present FROM paths \
             WHERE sample_id IN ({}) ORDER BY sample_id, {REACHABLE_FIRST}",
            placeholders(chunk.len())
        ))?;
        let rows = stmt.query_map(rusqlite::params_from_iter(chunk.iter()), path_from_row)?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

// ---- category head (U7) ----------------------------------------------------

use super::StoredHead;

/// The persisted category head, if one has been trained.
pub fn load_head(conn: &Connection) -> Result<Option<StoredHead>> {
    conn.query_row(
        "SELECT version, weights, last_correction_id, trained_at FROM category_head WHERE id = 1",
        [],
        |r| {
            Ok(StoredHead {
                version: r.get(0)?,
                weights: r.get(1)?,
                last_correction_id: r.get(2)?,
                trained_at: r.get(3)?,
            })
        },
    )
    .optional()
    .map_err(Into::into)
}

/// Replaces the persisted category head.
pub fn store_head(conn: &Connection, head: &StoredHead) -> Result<()> {
    conn.execute(
        "INSERT INTO category_head (id, version, weights, last_correction_id, trained_at) \
         VALUES (1, ?1, ?2, ?3, ?4) \
         ON CONFLICT (id) DO UPDATE SET version = excluded.version, \
         weights = excluded.weights, last_correction_id = excluded.last_correction_id, \
         trained_at = excluded.trained_at, vectors_at_training = 0",
        params![
            head.version,
            head.weights,
            head.last_correction_id,
            head.trained_at
        ],
    )?;
    Ok(())
}

/// Records that the stored head has been applied to the whole library,
/// which held `vectors` embedded samples when it was trained.
pub fn mark_head_applied(conn: &Connection, vectors: u64) -> Result<()> {
    conn.execute(
        "UPDATE category_head SET vectors_at_training = ?1",
        [i64::try_from(vectors).unwrap_or(i64::MAX)],
    )?;
    Ok(())
}

/// The count passed to [`mark_head_applied`]; 0 when there is no head or it
/// was never fully applied.
pub fn vectors_at_training(conn: &Connection) -> Result<u64> {
    let n: Option<i64> = conn
        .query_row("SELECT vectors_at_training FROM category_head", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(n.and_then(|n| u64::try_from(n).ok()).unwrap_or(0))
}

/// Samples past the embedding stage (`Embedded` or `Categorized`).
pub fn embedded_count(conn: &Connection) -> Result<u64> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM samples WHERE analysis_state IN ('embedded', 'categorized')",
        [],
        |r| r.get(0),
    )?;
    Ok(u64::try_from(n).unwrap_or(0))
}

/// Id of the newest `corrections` row, or 0 when there are none.
pub fn latest_correction_id(conn: &Connection) -> Result<i64> {
    Ok(
        conn.query_row("SELECT COALESCE(MAX(id), 0) FROM corrections", [], |r| {
            r.get(0)
        })?,
    )
}

/// Number of `corrections` rows newer than `after`.
pub fn corrections_after(conn: &Connection, after: i64) -> Result<u64> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM corrections WHERE id > ?1",
        [after],
        |r| r.get(0),
    )?;
    Ok(n as u64)
}

/// Samples in any of `states`, ordered by id.
pub fn samples_in_states(conn: &Connection, states: &[AnalysisState]) -> Result<Vec<Sample>> {
    let mut out = Vec::new();
    for state in states {
        let mut stmt = conn.prepare(&format!(
            "SELECT {SAMPLE_COLUMNS} FROM samples WHERE analysis_state = ?1 ORDER BY id"
        ))?;
        let rows = stmt.query_map([state.as_str()], sample_from_row)?;
        out.extend(rows.collect::<std::result::Result<Vec<_>, _>>()?);
    }
    out.sort_by_key(|s| s.id);
    Ok(out)
}

/// Samples carrying an owner correction, ordered by id (U12 label export).
pub fn corrected_samples(conn: &Connection) -> Result<Vec<Sample>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SAMPLE_COLUMNS} FROM samples WHERE corrected_category IS NOT NULL ORDER BY id"
    ))?;
    let rows = stmt.query_map([], sample_from_row)?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Streams every stored vector to `f`, one chunk (about 1,000 vectors) in
/// memory at a time, so a large library is never loaded whole. Stops early
/// when `f` returns `Ok(false)`.
///
/// Reads the vec0 table's own storage: a chunk is one blob of vectors, one of
/// rowids, and a bitmap of the slots in use. Selecting from the virtual table
/// instead seeks into a 4 MB blob again for every row, which took 21 s
/// rather than about one on a 139,000-sample library.
pub fn for_each_vector(
    conn: &Connection,
    mut f: impl FnMut(SampleId, Vec<f32>) -> Result<bool>,
) -> Result<()> {
    let mut stmt = conn.prepare(
        "SELECT c.validity, c.rowids, v.vectors FROM vec_samples_chunks c \
         JOIN vec_samples_vector_chunks00 v ON v.rowid = c.chunk_id ORDER BY c.chunk_id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let validity: Vec<u8> = r.get(0)?;
        let rowids: Vec<u8> = r.get(1)?;
        let vectors = r.get_ref(2)?.as_blob().map_err(rusqlite::Error::from)?;
        let slots = rowids
            .chunks_exact(8)
            .zip(vectors.chunks_exact(4 * VECTOR_DIM));
        for (slot, (rowid, vector)) in slots.enumerate() {
            if validity
                .get(slot / 8)
                .is_none_or(|byte| byte >> (slot % 8) & 1 == 0)
            {
                continue;
            }
            let mut id = [0u8; 8];
            id.copy_from_slice(rowid);
            if !f(SampleId(i64::from_ne_bytes(id)), vector_from_bytes(vector))? {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Every present path outside removed roots as `(sample id, relative path)`,
/// ordered by sample id then path, so a sample's first entry is a stable
/// choice.
pub fn present_paths(conn: &Connection) -> Result<Vec<(SampleId, String)>> {
    let mut stmt = conn.prepare(
        "SELECT sample_id, rel_path FROM paths WHERE present = 1 \
         AND root_id NOT IN (SELECT id FROM roots WHERE state = 'removed') \
         ORDER BY sample_id, rel_path_key",
    )?;
    let rows = stmt.query_map([], |r| Ok((SampleId(r.get(0)?), r.get(1)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Commits the category stage (KTD12): stores the prediction (`None` when
/// the head was not confident) with its confidence and moves the sample to
/// `Categorized`.
pub fn set_prediction(
    conn: &Connection,
    id: SampleId,
    category: Option<&str>,
    confidence: f64,
) -> Result<()> {
    conn.execute(
        "UPDATE samples SET category = ?2, category_confidence = ?3, \
         analysis_state = 'categorized', failure_reason = NULL, updated_at = unixepoch() \
         WHERE id = ?1 AND analysis_state != 'missing'",
        params![id.0, category, confidence],
    )?;
    Ok(())
}

/// [`set_prediction`] for many samples in one transaction. Samples that left
/// `Embedded` / `Categorized` meanwhile (gone missing, say) are skipped.
pub fn set_predictions(
    conn: &mut Connection,
    predictions: &[(SampleId, Option<&str>, f64)],
) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(
            "UPDATE samples SET category = ?2, category_confidence = ?3, \
             analysis_state = 'categorized', failure_reason = NULL, updated_at = unixepoch() \
             WHERE id = ?1 AND analysis_state IN ('embedded', 'categorized')",
        )?;
        for (id, category, confidence) in predictions {
            stmt.execute(params![id.0, category, confidence])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// The sample stored at a path in a root (present or not), if any.
pub fn sample_id_by_path(
    conn: &Connection,
    root: RootId,
    rel_path: &str,
) -> Result<Option<SampleId>> {
    conn.query_row(
        "SELECT sample_id FROM paths WHERE root_id = ?1 AND rel_path_key = ?2",
        params![root.0, RelPath::new(rel_path).key()],
        |r| r.get(0).map(SampleId),
    )
    .optional()
    .map_err(Into::into)
}

// ---------------------------------------------------------------------------
// Pipeline stage commits and progress (U8, KTD12)
// ---------------------------------------------------------------------------

/// Commits the descriptors stage in one transaction: the descriptor columns
/// plus the `Described` state, only when the sample is still `Listed`.
/// Returns whether the commit applied.
pub fn commit_descriptors(
    conn: &mut Connection,
    id: SampleId,
    duration: Option<f64>,
    d: &Descriptors,
) -> Result<bool> {
    let tx = conn.transaction()?;
    let exists: Option<i64> = tx
        .query_row("SELECT id FROM samples WHERE id = ?1", [id.0], |r| r.get(0))
        .optional()?;
    if exists.is_none() {
        return Err(Error::UnknownSample(id.0));
    }
    let n = tx.execute(
        "UPDATE samples SET duration = ?2, bpm = ?3, bpm_confidence = ?4, key = ?5, \
         key_confidence = ?6, loudness_lufs = ?7, true_peak = ?8, brightness = ?9, \
         is_loop = ?10, loop_confidence = ?11, analysis_state = 'described', \
         failure_reason = NULL, updated_at = unixepoch() \
         WHERE id = ?1 AND analysis_state = 'listed'",
        params![
            id.0,
            duration,
            d.bpm,
            d.bpm_confidence,
            d.key,
            d.key_confidence,
            d.loudness_lufs,
            d.true_peak,
            d.brightness,
            d.is_loop.map(i64::from),
            d.loop_confidence,
        ],
    )?;
    tx.commit()?;
    Ok(n == 1)
}

/// Commits the embedding stage in one transaction: the vector plus the
/// `Embedded` state, only when the sample is still `Described`. Returns
/// whether the commit applied (nothing is written otherwise). An unusable
/// vector is an error, so that none gets into the library.
pub fn commit_vector(conn: &mut Connection, id: SampleId, vector: &[f32]) -> Result<bool> {
    check_dim(vector)?;
    if !is_usable_vector(vector) {
        return Err(Error::UnusableVector);
    }
    let tx = conn.transaction()?;
    let n = tx.execute(
        "UPDATE samples SET analysis_state = 'embedded', failure_reason = NULL, \
         updated_at = unixepoch() WHERE id = ?1 AND analysis_state = 'described'",
        [id.0],
    )?;
    if n == 0 {
        let exists: Option<i64> = tx
            .query_row("SELECT id FROM samples WHERE id = ?1", [id.0], |r| r.get(0))
            .optional()?;
        if exists.is_none() {
            return Err(Error::UnknownSample(id.0));
        }
        return Ok(false);
    }
    tx.execute("DELETE FROM vec_samples WHERE rowid = ?1", [id.0])?;
    tx.execute(
        "INSERT INTO vec_samples (rowid, embedding) VALUES (?1, ?2)",
        params![id.0, vector_bytes(vector)],
    )?;
    note_common(&tx, id, vector)?;
    tx.commit()?;
    Ok(true)
}

/// Per-root analysis counts over present paths (R22): waiting covers
/// `Listed`, `Described`, and `Embedded`; done is `Categorized`; failed is
/// `Failed`. Roots without present paths are still listed with zeros, and so
/// are offline roots: nothing in them can be analyzed or browsed. What they
/// hold is counted apart.
pub fn analysis_progress(conn: &Connection) -> Result<Vec<RootProgress>> {
    let mut by_root: std::collections::BTreeMap<i64, RootProgress> = list_roots(conn)?
        .into_iter()
        .map(|r| {
            (
                r.id.0,
                RootProgress {
                    root: r.id,
                    waiting: 0,
                    done: 0,
                    failed: 0,
                    offline_waiting: 0,
                    offline_total: 0,
                },
            )
        })
        .collect();
    let mut stmt = conn.prepare(&format!(
        "SELECT p.root_id, s.analysis_state, COUNT(DISTINCT s.id) \
         FROM paths p JOIN samples s ON s.id = p.sample_id \
         WHERE p.present = 1 AND {IN_AVAILABLE_ROOT} GROUP BY p.root_id, s.analysis_state",
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;
    for row in rows {
        let (root, state, n) = row?;
        let n = u64::try_from(n).unwrap_or(0);
        let entry = by_root.entry(root).or_insert(RootProgress {
            root: RootId(root),
            waiting: 0,
            done: 0,
            failed: 0,
            offline_waiting: 0,
            offline_total: 0,
        });
        match AnalysisState::parse(&state) {
            AnalysisState::Listed | AnalysisState::Described | AnalysisState::Embedded => {
                entry.waiting += n
            }
            AnalysisState::Categorized => entry.done += n,
            AnalysisState::Failed => entry.failed += n,
            AnalysisState::Missing => {}
        }
    }
    let mut stmt = conn.prepare(
        "SELECT p.root_id, COUNT(DISTINCT s.id), COUNT(DISTINCT CASE \
             WHEN s.analysis_state IN ('listed', 'described', 'embedded') THEN s.id END) \
         FROM roots r JOIN paths p ON p.root_id = r.id JOIN samples s ON s.id = p.sample_id \
         WHERE r.state = 'offline' AND p.present = 1 AND NOT EXISTS \
               (SELECT 1 FROM paths c JOIN roots cr ON cr.id = c.root_id \
                WHERE c.sample_id = s.id AND c.present = 1 AND cr.state = 'available') \
         GROUP BY p.root_id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        if let Some(entry) = by_root.get_mut(&r.get(0)?) {
            entry.offline_total = u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0);
            entry.offline_waiting = u64::try_from(r.get::<_, i64>(2)?).unwrap_or(0);
        }
    }
    Ok(by_root.into_values().collect())
}

/// Deletes the vectors of `ids` and moves those samples from `Embedded` or
/// `Categorized` back to `Described`, so the embedding stage runs again; for a
/// missing one, once its file is back.
pub fn discard_vectors(conn: &Connection, ids: &[SampleId]) -> Result<()> {
    for id in ids {
        conn.execute("DELETE FROM vec_samples WHERE rowid = ?1", [id.0])?;
        for (column, missing) in [("analysis_state", "!="), ("state_before_missing", "=")] {
            conn.execute(
                &format!(
                    "UPDATE samples SET {column} = 'described', category = NULL, \
                     category_confidence = NULL, updated_at = unixepoch() \
                     WHERE id = ?1 AND analysis_state {missing} 'missing' \
                       AND {column} IN ('embedded', 'categorized')"
                ),
                [id.0],
            )?;
        }
    }
    Ok(())
}

/// [`discard_vectors`] for every vector that is not usable.
pub fn discard_unusable_vectors(conn: &Connection) -> Result<()> {
    let mut unusable = Vec::new();
    for_each_vector(conn, |id, vector| {
        if !is_usable_vector(&vector) {
            unusable.push(id);
        }
        Ok(true)
    })?;
    discard_vectors(conn, &unusable)
}

/// Every sample the pipeline still has work for, by id: `Listed` or
/// `Described` ones with a present path in an available root (those stages
/// read the file), and `Embedded` ones unless their root is being removed.
pub fn pending_samples(conn: &Connection) -> Result<Vec<(SampleId, AnalysisState)>> {
    let mut stmt = conn.prepare(
        "SELECT s.id, s.analysis_state FROM samples s \
         WHERE s.analysis_state IN ('listed', 'described', 'embedded') AND EXISTS \
               (SELECT 1 FROM paths p JOIN roots r ON r.id = p.root_id \
                WHERE p.sample_id = s.id AND p.present = 1 \
                  AND (r.state = 'available' \
                       OR (r.state = 'offline' AND s.analysis_state = 'embedded'))) \
         ORDER BY s.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            SampleId(r.get(0)?),
            AnalysisState::parse(&r.get::<_, String>(1)?),
        ))
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Re-lists samples (one, or all) with a present path in `root` that failed
/// because their file could not be read, as opposed to decoded. Only an
/// operating system error carries "(os error N)"; the prefixes are those of
/// `AnalyzeError::Io` and of an I/O error in the middle of decoding.
pub fn retry_read_failures(
    conn: &Connection,
    root: RootId,
    sample: Option<SampleId>,
) -> Result<usize> {
    // One sample is looked up by key: the scanner asks once per file.
    let which = match sample {
        Some(id) => format!("id = {}", id.0),
        None => "1".to_string(),
    };
    Ok(conn.execute(
        &format!(
            "UPDATE samples SET analysis_state = 'listed', failure_reason = NULL, \
             updated_at = unixepoch() \
             WHERE {which} AND analysis_state = 'failed' \
               AND (failure_reason LIKE 'cannot read %(os error %' \
                    OR failure_reason LIKE 'decode error: io: %(os error %') \
               AND EXISTS (SELECT 1 FROM paths p \
                           WHERE p.sample_id = samples.id AND p.root_id = ?1 AND p.present = 1)"
        ),
        [root.0],
    )?)
}

/// Analyzed samples in `root` too short for the loudness measurement of
/// v0.1.0 (400 ms) that have none, each with one of its present paths.
/// Silent files, which rightly have none, also have no true peak.
pub fn short_clips_without_loudness(
    conn: &Connection,
    root: RootId,
) -> Result<Vec<(SampleId, String)>> {
    let mut stmt = conn.prepare(
        "SELECT s.id, MIN(p.rel_path) FROM samples s JOIN paths p ON p.sample_id = s.id \
         WHERE s.analysis_state IN ('described', 'embedded', 'categorized') \
           AND s.loudness_lufs IS NULL AND s.true_peak IS NOT NULL \
           AND s.duration > 0 AND s.duration < 0.401 \
           AND p.root_id = ?1 AND p.present = 1 \
         GROUP BY s.id ORDER BY s.id",
    )?;
    let rows = stmt.query_map([root.0], |r| Ok((SampleId(r.get(0)?), r.get(1)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Stores loudness for samples that still have none, in one transaction.
pub fn fill_loudness(conn: &mut Connection, measured: &[(SampleId, f64)]) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare(
            "UPDATE samples SET loudness_lufs = ?2, updated_at = unixepoch() \
             WHERE id = ?1 AND loudness_lufs IS NULL",
        )?;
        for (id, lufs) in measured {
            stmt.execute(params![id.0, lufs])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Samples in `root` with a vector but no tone, each with one of its present
/// paths.
pub fn samples_without_tone(conn: &Connection, root: RootId) -> Result<Vec<(SampleId, String)>> {
    let mut stmt = conn.prepare(
        "SELECT s.id, MIN(p.rel_path) FROM samples s JOIN paths p ON p.sample_id = s.id \
         WHERE s.analysis_state IN ('embedded', 'categorized') \
           AND s.id NOT IN (SELECT sample_id FROM tones WHERE tone IS NOT NULL) \
           AND p.root_id = ?1 AND p.present = 1 \
         GROUP BY s.id ORDER BY s.id",
    )?;
    let rows = stmt.query_map([root.0], |r| Ok((SampleId(r.get(0)?), r.get(1)?)))?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

/// Stores tones in one transaction, for the samples that have a vector.
pub fn store_tones(conn: &mut Connection, tones: &[(SampleId, Tone)]) -> Result<()> {
    let tx = conn.transaction()?;
    for (id, tone) in tones {
        let known = tx
            .prepare_cached("SELECT 1 FROM tones WHERE sample_id = ?1")?
            .exists([id.0])?;
        if !known {
            let Some(vector) = get_vector(&tx, *id)? else {
                continue;
            };
            note_common(&tx, *id, &vector)?;
        }
        tx.prepare_cached("UPDATE tones SET tone = ?2 WHERE sample_id = ?1")?
            .execute(params![id.0, tone.to_bytes()])?;
    }
    tx.commit()?;
    Ok(())
}

/// Notes how much of a new vector is common to all sounds. Its tone follows.
fn note_common(conn: &Connection, id: SampleId, vector: &[f32]) -> Result<()> {
    let common = f64::from(dot(vector, common_embedding()));
    // SQLite has no NaN.
    let common = if common.is_nan() { 0.0 } else { common };
    conn.prepare_cached("INSERT OR REPLACE INTO tones (sample_id, common) VALUES (?1, ?2)")?
        .execute(params![id.0, common])?;
    Ok(())
}

/// Migration to schema version 9.
pub fn add_tones(conn: &Connection) -> Result<()> {
    conn.execute_batch(include_str!("schema_v9_tones.sql"))?;
    for_each_vector(conn, |id, vector| {
        // A vector can have outlived its sample.
        let exists = conn
            .prepare_cached("SELECT 1 FROM samples WHERE id = ?1")?
            .exists([id.0])?;
        if exists {
            note_common(conn, id, &vector)?;
        }
        Ok(true)
    })
}

/// Deletes the stored head and what it predicted, as if none had been trained:
/// categorized samples go back to `Embedded`. Corrections stay.
pub fn withdraw_head(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute("DELETE FROM category_head", [])?;
    tx.execute(
        "UPDATE samples SET category = NULL, category_confidence = NULL, \
         analysis_state = CASE analysis_state WHEN 'categorized' THEN 'embedded' \
                          ELSE analysis_state END, \
         state_before_missing = CASE state_before_missing WHEN 'categorized' THEN 'embedded' \
                                ELSE state_before_missing END, \
         updated_at = unixepoch() \
         WHERE 'categorized' IN (analysis_state, state_before_missing)",
        [],
    )?;
    tx.commit()?;
    Ok(())
}

/// Fails a sample that still has analysis ahead of it. In one statement: a
/// scan may find its file gone at any moment, and `Missing` has to stay.
pub fn fail_pending(conn: &Connection, id: SampleId, reason: &str) -> Result<()> {
    conn.execute(
        "UPDATE samples SET analysis_state = 'failed', failure_reason = ?2, \
         updated_at = unixepoch() \
         WHERE id = ?1 AND analysis_state IN ('listed', 'described', 'embedded')",
        params![id.0, reason],
    )?;
    Ok(())
}

/// Sends an `Embedded` sample without a vector back to the embedding stage.
pub fn redo_embedding(conn: &Connection, id: SampleId) -> Result<()> {
    conn.execute(
        "UPDATE samples SET analysis_state = 'described', updated_at = unixepoch() \
         WHERE id = ?1 AND analysis_state = 'embedded' \
           AND NOT EXISTS (SELECT 1 FROM vec_samples WHERE rowid = ?1)",
        [id.0],
    )?;
    Ok(())
}
