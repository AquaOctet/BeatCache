//! Integration tests for the library store: identity rules (KTD6), path
//! normalization (KTD13), root management (R4), WAL concurrency (KTD5, R15),
//! and sqlite-vec vector storage (KTD5).

use std::fs;
use std::path::{Path, PathBuf};

use engine::db::{
    AnalysisState, Descriptors, Error, Library, Observation, ObserveOutcome, RootId, RootState,
    SampleId, VECTOR_DIM,
};
use engine::hash::content_hash;
use engine::path::{fold_key, RelPath};
use engine::scan::reconcile_root;
use engine::search::{Filter, Scope, Sort};
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    db_path: PathBuf,
    roots: PathBuf,
    lib: Library,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("appdata").join("library.db");
    let roots = tmp.path().join("roots");
    fs::create_dir_all(&roots).unwrap();
    let lib = Library::open(&db_path).unwrap();
    Fixture {
        _tmp: tmp,
        db_path,
        roots,
        lib,
    }
}

fn write_file(root: &Path, rel: &str, content: &[u8]) -> PathBuf {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(&full, content).unwrap();
    full
}

fn observe(lib: &Library, root: RootId, root_dir: &Path, rel: &str) -> ObserveOutcome {
    let full = root_dir.join(rel);
    let hash = content_hash(&full).unwrap();
    let mtime = fs::metadata(&full)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    lib.observe(&Observation {
        root,
        rel_path: rel,
        hash,
        mtime,
    })
    .unwrap()
}

#[test]
fn identical_content_in_two_folders_shares_one_sample_row() {
    let f = fixture();
    let root_dir = f.roots.join("Packs");
    write_file(&root_dir, "A/kick.wav", b"same bytes");
    write_file(&root_dir, "B/kick copy.wav", b"same bytes");
    let root = f.lib.add_root(&root_dir).unwrap();

    let first = observe(&f.lib, root, &root_dir, "A/kick.wav");
    let second = observe(&f.lib, root, &root_dir, "B/kick copy.wav");

    let ObserveOutcome::Added { sample } = first else {
        panic!("first observation should add a sample, got {first:?}");
    };
    assert_eq!(second, ObserveOutcome::Duplicate { sample });

    let listing = f.lib.list_samples(root, None).unwrap();
    assert_eq!(listing.len(), 2, "two paths rows expected");
    assert!(listing.iter().all(|e| e.sample_id == sample));
    let paths = f.lib.paths_for_sample(sample).unwrap();
    assert_eq!(paths.len(), 2);
    assert_eq!(f.lib.sample_count().unwrap(), 1);
}

#[test]
fn rename_updates_path_and_keeps_analysis_state() {
    let f = fixture();
    let root_dir = f.roots.join("Packs");
    write_file(&root_dir, "old name.wav", b"kick content");
    let root = f.lib.add_root(&root_dir).unwrap();
    let ObserveOutcome::Added { sample } = observe(&f.lib, root, &root_dir, "old name.wav") else {
        panic!("expected Added");
    };
    f.lib
        .set_analysis_state(sample, AnalysisState::Categorized, None)
        .unwrap();

    // The scanner notices the old path is gone, then sees the new one.
    fs::rename(root_dir.join("old name.wav"), root_dir.join("new name.wav")).unwrap();
    f.lib.mark_path_missing(root, "old name.wav").unwrap();
    assert_eq!(
        f.lib.get_sample(sample).unwrap().unwrap().analysis_state,
        AnalysisState::Missing
    );

    let outcome = observe(&f.lib, root, &root_dir, "new name.wav");
    assert_eq!(outcome, ObserveOutcome::Moved { sample });

    let s = f.lib.get_sample(sample).unwrap().unwrap();
    assert_eq!(s.analysis_state, AnalysisState::Categorized);
    let paths = f.lib.paths_for_sample(sample).unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].rel_path, "new name.wav");
    assert!(paths[0].present);
    assert_eq!(f.lib.sample_count().unwrap(), 1);
}

#[test]
fn content_change_creates_new_listed_row_and_orphans_old() {
    let f = fixture();
    let root_dir = f.roots.join("Packs");
    write_file(&root_dir, "snare.wav", b"version one");
    let root = f.lib.add_root(&root_dir).unwrap();
    let ObserveOutcome::Added { sample: old } = observe(&f.lib, root, &root_dir, "snare.wav")
    else {
        panic!("expected Added");
    };
    f.lib
        .set_analysis_state(old, AnalysisState::Categorized, None)
        .unwrap();

    write_file(&root_dir, "snare.wav", b"version two, different bytes");
    let outcome = observe(&f.lib, root, &root_dir, "snare.wav");
    let ObserveOutcome::ContentChanged {
        old_sample,
        new_sample,
    } = outcome
    else {
        panic!("expected ContentChanged, got {outcome:?}");
    };
    assert_eq!(old_sample, old);
    assert_ne!(new_sample, old);

    let new = f.lib.get_sample(new_sample).unwrap().unwrap();
    assert_eq!(new.analysis_state, AnalysisState::Listed);
    let old_row = f.lib.get_sample(old).unwrap().unwrap();
    assert_eq!(old_row.analysis_state, AnalysisState::Missing);
    assert!(f.lib.paths_for_sample(old).unwrap().is_empty());
    assert_eq!(f.lib.paths_for_sample(new_sample).unwrap().len(), 1);

    let purged = f.lib.purge_orphans().unwrap();
    assert_eq!(purged, 1);
    assert!(f.lib.get_sample(old).unwrap().is_none());
    assert!(f.lib.get_sample(new_sample).unwrap().is_some());
}

#[test]
fn nested_and_overlapping_roots_are_rejected() {
    let f = fixture();
    let samples = f.roots.join("Samples");
    let drums = samples.join("Drums");
    let samples_other = f.roots.join("Samples2");
    fs::create_dir_all(&drums).unwrap();
    fs::create_dir_all(&samples_other).unwrap();

    f.lib.add_root(&samples).unwrap();
    let err = f.lib.add_root(&drums).unwrap_err();
    assert!(
        err.to_string().contains("inside existing root"),
        "unexpected message: {err}"
    );
    let err = f.lib.add_root(&samples).unwrap_err();
    assert!(
        err.to_string().contains("already"),
        "unexpected message: {err}"
    );
    // A sibling whose name merely shares a prefix is fine.
    f.lib.add_root(&samples_other).unwrap();

    // Reverse: adding a parent of an existing root.
    let err = f.lib.add_root(&f.roots).unwrap_err();
    assert!(
        err.to_string().contains("contains existing root"),
        "unexpected message: {err}"
    );
    assert_eq!(f.lib.list_roots().unwrap().len(), 2);
}

#[test]
fn removing_a_root_purges_only_its_orphans() {
    let f = fixture();
    let a_dir = f.roots.join("A");
    let b_dir = f.roots.join("B");
    write_file(&a_dir, "shared.wav", b"shared content");
    write_file(&a_dir, "only-a.wav", b"only in a");
    write_file(&b_dir, "shared.wav", b"shared content");
    write_file(&b_dir, "only-b.wav", b"only in b");
    let a = f.lib.add_root(&a_dir).unwrap();
    let b = f.lib.add_root(&b_dir).unwrap();
    let ObserveOutcome::Added { sample: shared } = observe(&f.lib, a, &a_dir, "shared.wav") else {
        panic!("expected Added");
    };
    let ObserveOutcome::Added { sample: only_a } = observe(&f.lib, a, &a_dir, "only-a.wav") else {
        panic!("expected Added");
    };
    assert_eq!(
        observe(&f.lib, b, &b_dir, "shared.wav"),
        ObserveOutcome::Duplicate { sample: shared }
    );
    let ObserveOutcome::Added { sample: only_b } = observe(&f.lib, b, &b_dir, "only-b.wav") else {
        panic!("expected Added");
    };
    f.lib.store_vector(shared, &[0.5; VECTOR_DIM]).unwrap();
    f.lib.store_vector(only_a, &[0.25; VECTOR_DIM]).unwrap();

    f.lib.remove_root(a).unwrap();

    assert_eq!(f.lib.list_roots().unwrap().len(), 1);
    assert!(f.lib.get_sample(only_a).unwrap().is_none());
    assert!(f.lib.get_vector(only_a).unwrap().is_none());
    assert!(f.lib.get_sample(shared).unwrap().is_some());
    assert!(f.lib.get_vector(shared).unwrap().is_some());
    assert!(f.lib.get_sample(only_b).unwrap().is_some());
    assert_eq!(f.lib.paths_for_sample(shared).unwrap().len(), 1);
    assert_eq!(f.lib.list_samples(b, None).unwrap().len(), 2);
    assert_eq!(f.lib.list_samples(a, None).unwrap().len(), 0);
}

#[test]
fn root_state_round_trips() {
    let f = fixture();
    let dir = f.roots.join("Ext");
    let id = f.lib.add_root(&dir).unwrap();
    assert_eq!(f.lib.list_roots().unwrap()[0].state, RootState::Available);
    f.lib.set_root_state(id, RootState::Offline).unwrap();
    assert_eq!(f.lib.list_roots().unwrap()[0].state, RootState::Offline);
}

#[test]
fn path_normalization_follows_ktd13() {
    let win = RelPath::new(r"C:\Packs\Kick 01.WAV");
    let posix = RelPath::new("/Packs/kick 01.wav");
    assert_eq!(win.as_str(), "Packs/Kick 01.WAV");
    assert_eq!(posix.as_str(), "Packs/kick 01.wav");
    assert_ne!(
        win.as_str(),
        posix.as_str(),
        "case is preserved for display"
    );
    assert_eq!(win.key(), posix.key(), "comparison is case-insensitive");
    assert!(win.eq_ignore_case(&posix));

    // NFD (e + combining acute) and NFC (precomposed e-acute) compare equal.
    let nfd = RelPath::new("Loops/Caf\u{0065}\u{0301}.wav");
    let nfc = RelPath::new("Loops/Caf\u{00e9}.wav");
    if cfg!(target_os = "macos") {
        assert_eq!(nfd.as_str(), nfc.as_str());
    }
    assert_eq!(nfd.key(), nfc.key());
    assert_eq!(fold_key("ÄBC"), fold_key("äbc"));

    // Relative to a root.
    let rel = RelPath::relative_to(
        Path::new("/Samples/Drums"),
        Path::new("/Samples/Drums/808/kick.wav"),
    )
    .unwrap();
    assert_eq!(rel.as_str(), "808/kick.wav");
    assert!(
        RelPath::relative_to(Path::new("/Samples/Drums"), Path::new("/Other/kick.wav")).is_none()
    );

    // The database applies the same rule: NFD and NFC observations hit one path row.
    let f = fixture();
    let dir = f.roots.join("U");
    write_file(&dir, "Caf\u{00e9}.wav", b"cafe");
    let root = f.lib.add_root(&dir).unwrap();
    observe(&f.lib, root, &dir, "Caf\u{00e9}.wav");
    let listing = f.lib.list_samples(root, Some("caf")).unwrap();
    assert_eq!(listing.len(), 1);
    assert_eq!(listing[0].rel_path, "Caf\u{00e9}.wav");
    let full = f.lib.full_path(root, &listing[0].rel_path).unwrap();
    assert_eq!(full, dir.join("Caf\u{00e9}.wav"));
}

#[test]
fn second_connection_reads_while_first_holds_write_transaction() {
    let f = fixture();
    let dir = f.roots.join("R");
    let root = f.lib.add_root(&dir).unwrap();
    write_file(&dir, "x.wav", b"x");
    observe(&f.lib, root, &dir, "x.wav");

    // Hold an open write transaction on a raw connection, as the app would
    // while the plugin reads concurrently (KTD5, R15).
    let writer = rusqlite::Connection::open(&f.db_path).unwrap();
    writer
        .execute_batch("BEGIN IMMEDIATE; UPDATE roots SET state = 'offline';")
        .unwrap();

    let reader = Library::open(&f.db_path).unwrap();
    let roots = reader.list_roots().unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(
        roots[0].state,
        RootState::Available,
        "uncommitted write is invisible"
    );
    assert_eq!(reader.list_samples(root, None).unwrap().len(), 1);
    assert_eq!(reader.journal_mode().unwrap(), "wal");
    writer.execute_batch("ROLLBACK;").unwrap();
}

#[test]
fn vectors_round_trip_and_knn_orders_by_distance() {
    let f = fixture();
    let dir = f.roots.join("V");
    write_file(&dir, "a.wav", b"a");
    write_file(&dir, "b.wav", b"b");
    write_file(&dir, "c.wav", b"c");
    let root = f.lib.add_root(&dir).unwrap();
    let ids: Vec<_> = ["a.wav", "b.wav", "c.wav"]
        .iter()
        .map(|p| match observe(&f.lib, root, &dir, p) {
            ObserveOutcome::Added { sample } => sample,
            other => panic!("expected Added, got {other:?}"),
        })
        .collect();

    let mut va = vec![0.0f32; VECTOR_DIM];
    va[0] = 1.0;
    let mut vb = vec![0.0f32; VECTOR_DIM];
    vb[0] = 0.9;
    vb[1] = 0.1;
    let mut vc = vec![0.0f32; VECTOR_DIM];
    vc[1] = 1.0;
    f.lib.store_vector(ids[0], &va).unwrap();
    f.lib.store_vector(ids[1], &vb).unwrap();
    f.lib.store_vector(ids[2], &vc).unwrap();

    assert_eq!(f.lib.get_vector(ids[1]).unwrap().unwrap(), vb);
    assert!(f.lib.get_vector(SampleId(9999)).unwrap().is_none());
    assert!(
        f.lib.store_vector(ids[0], &[0.0; 3]).is_err(),
        "wrong dimension rejected"
    );

    let hits = f.lib.nearest(&va, 3, None).unwrap();
    let order: Vec<_> = hits.iter().map(|h| h.sample_id).collect();
    assert_eq!(order, vec![ids[0], ids[1], ids[2]]);
    assert!(hits[0].distance <= hits[1].distance && hits[1].distance <= hits[2].distance);

    // Pre-filtering by candidate ids excludes the exact match.
    let filtered = f.lib.nearest(&va, 3, Some(&[ids[1], ids[2]])).unwrap();
    let order: Vec<_> = filtered.iter().map(|h| h.sample_id).collect();
    assert_eq!(order, vec![ids[1], ids[2]]);

    // Overwriting a vector replaces it.
    f.lib.store_vector(ids[0], &vc).unwrap();
    assert_eq!(f.lib.get_vector(ids[0]).unwrap().unwrap(), vc);
}

#[test]
fn default_database_lives_in_app_data_not_in_a_root() {
    let path = Library::default_db_path().unwrap();
    assert_eq!(path.file_name().unwrap(), "library.db");
    assert!(path.is_absolute());
    // `directories` keeps the app name's case on macOS and Windows and
    // lowercases it on Linux (`~/.local/share/sampleorganizer`).
    let s = path.to_string_lossy().to_lowercase();
    assert!(s.contains("sampleorganizer"), "unexpected location: {s}");
}

#[test]
fn content_hash_covers_size_head_and_tail() {
    let tmp = tempfile::tempdir().unwrap();
    let small = write_file(tmp.path(), "small.bin", b"hello");
    let same = write_file(tmp.path(), "same.bin", b"hello");
    let other = write_file(tmp.path(), "other.bin", b"hellp");
    let h1 = content_hash(&small).unwrap();
    assert_eq!(h1, content_hash(&same).unwrap());
    assert_ne!(h1, content_hash(&other).unwrap());
    assert_eq!(h1.size, 5);
    assert_eq!(h1.key().len(), "5:".len() + 64);

    // A large file: bytes in the middle are not part of the identity, the tail is.
    let mut big = vec![0u8; 5 * 1024 * 1024];
    let big_a = write_file(tmp.path(), "big-a.bin", &big);
    big[4 * 1024 * 1024 + 10] = 1; // inside the unhashed middle
    let big_b = write_file(tmp.path(), "big-b.bin", &big);
    let n = big.len();
    big[n - 1] = 7; // inside the tail
    let big_c = write_file(tmp.path(), "big-c.bin", &big);
    let ha = content_hash(&big_a).unwrap();
    assert_eq!(ha, content_hash(&big_b).unwrap());
    assert_ne!(ha, content_hash(&big_c).unwrap());
}

#[test]
fn reads_do_not_wait_behind_an_open_write_transaction() {
    // The UI's listing queries run on the library's read connections, so a
    // writer that holds the database (here: another connection inside an
    // immediate transaction) must not delay them.
    let f = fixture();
    let dir = f.roots.join("a");
    write_file(&dir, "kick.wav", b"kick");
    let root = f.lib.add_root(&dir).unwrap();
    observe(&f.lib, root, &dir, "kick.wav");

    let writer = rusqlite::Connection::open(&f.db_path).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    writer
        .execute("UPDATE samples SET size = size", [])
        .unwrap();
    let started = std::time::Instant::now();
    assert_eq!(f.lib.list_samples(root, None).unwrap().len(), 1);
    assert_eq!(f.lib.sample_count().unwrap(), 1);
    assert_eq!(f.lib.list_roots().unwrap().len(), 1);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(1),
        "reads waited on the writer: {:?}",
        started.elapsed()
    );
    writer.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn upgrade_relists_samples_failed_by_fixed_decoder_bugs() {
    let f = fixture();
    let dir = f.roots.join("a");
    fs::create_dir_all(&dir).unwrap();
    let root = f.lib.add_root(&dir).unwrap();
    let reasons = [
        "analysis error: resample: Insufficient buffer size 0 for input channel 0, expected 1024",
        "decode error: malformed stream: riff: chunk length exceeds parent (list) chunk length",
        "decode error: malformed stream: wav: malformed fmt_pcm chunk",
        "unsupported audio format: wav: unsupported wave format",
        "unsupported audio format: aifc: Compression type not implemented",
        "decode error: malformed stream: mpa: invalid main_data offset",
        "file is truncated: 92398 of 165712 frames decodable",
        "no audio track found",
    ];
    let mut ids = Vec::new();
    for (i, reason) in reasons.iter().enumerate() {
        let name = format!("s{i}.wav");
        write_file(&dir, &name, format!("content {i}").as_bytes());
        let id = match observe(&f.lib, root, &dir, &name) {
            ObserveOutcome::Added { sample } => sample,
            other => panic!("expected a new sample, got {other:?}"),
        };
        f.lib
            .set_analysis_state(id, AnalysisState::Failed, Some(reason))
            .unwrap();
        ids.push(id);
    }
    let db_path = f.db_path.clone();
    let Fixture { _tmp, lib, .. } = f;
    drop(lib);
    // Pretend the database was written by the previous schema version.
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    raw.execute_batch(
        "UPDATE schema_version SET version = 2;
         ALTER TABLE category_head DROP COLUMN vectors_at_training;
         ALTER TABLE samples DROP COLUMN corrected_bpm;",
    )
    .unwrap();
    drop(raw);

    let lib = Library::open(&db_path).unwrap();
    let state = |id: SampleId| lib.get_sample(id).unwrap().unwrap();
    for id in &ids[..7] {
        assert_eq!(state(*id).analysis_state, AnalysisState::Listed);
        assert_eq!(state(*id).failure_reason, None);
    }
    // A file with another problem stays failed with its reason.
    assert_eq!(state(ids[7]).analysis_state, AnalysisState::Failed);
    assert_eq!(state(ids[7]).failure_reason.as_deref(), Some(reasons[7]));
}

#[test]
fn an_interrupted_removal_is_hidden_at_once_and_finished_later() {
    let f = fixture();
    let dir = f.roots.join("A");
    let kept_dir = f.roots.join("B");
    let files: Vec<String> = (0..20).map(|i| format!("Drums/{i:02}.wav")).collect();
    for rel in &files {
        write_file(&dir, rel, rel.as_bytes());
    }
    write_file(&kept_dir, "gone.wav", b"Drums/00.wav");
    write_file(&kept_dir, "here.wav", b"Drums/01.wav");
    let root = f.lib.add_root(&dir).unwrap();
    let kept = f.lib.add_root(&kept_dir).unwrap();
    for rel in &files {
        observe(&f.lib, root, &dir, rel);
    }
    observe(&f.lib, kept, &kept_dir, "gone.wav");
    observe(&f.lib, kept, &kept_dir, "here.wav");
    f.lib.mark_path_missing(kept, "gone.wav").unwrap();
    let id = |rel: &str| f.lib.sample_id_by_path(root, rel).unwrap().unwrap();
    let (gone, here) = (id("Drums/00.wav"), id("Drums/01.wav"));

    f.lib.mark_root_removed(root).unwrap();
    // The app is closed before (or while) the rows are deleted.
    assert_eq!(f.lib.list_roots().unwrap().len(), 1);
    assert!(f.lib.get_root(root).unwrap().is_none());
    let listed = f
        .lib
        .search(&Scope::Library, &Filter::default(), Sort::default(), 0, 100)
        .unwrap();
    assert_eq!(listed.total, 1, "only the other root's file");
    assert_eq!(f.lib.analysis_progress().unwrap().len(), 1);
    assert_eq!(f.lib.present_paths().unwrap().len(), 1);
    assert!(f.lib.mark_root_removed(root).is_err(), "already removed");
    assert!(
        f.lib.set_root_state(root, RootState::Available).is_err(),
        "a scan still running cannot bring it back"
    );
    let late = Observation {
        root,
        rel_path: "late.wav",
        hash: content_hash(&dir.join(&files[2])).unwrap(),
        mtime: 1,
    };
    assert!(f.lib.observe(&late).is_err(), "nor add to it");
    f.lib.purge_removed_roots(|| false).unwrap();

    let Fixture {
        _tmp, db_path, lib, ..
    } = f;
    drop(lib);
    let lib = Library::open(&db_path).unwrap();
    assert_eq!(lib.list_roots().unwrap().len(), 1);
    lib.purge_removed_roots(|| true).unwrap();
    assert_eq!(lib.sample_count().unwrap(), 2);
    assert_eq!(lib.paths_for_sample(here).unwrap().len(), 1);
    assert_eq!(
        lib.get_sample(gone).unwrap().unwrap().analysis_state,
        AnalysisState::Missing,
        "its last present copy went with the root"
    );
    let raw = rusqlite::Connection::open(&db_path).unwrap();
    let roots: i64 = raw
        .query_row("SELECT COUNT(*) FROM roots", [], |r| r.get(0))
        .unwrap();
    assert_eq!(roots, 1);
}

#[test]
fn a_folder_added_again_while_its_removal_runs_keeps_what_is_seen_again() {
    let f = fixture();
    let dir = f.roots.join("A");
    write_file(&dir, "a.wav", b"a");
    write_file(&dir, "b.wav", b"b");
    let first = f.lib.add_root(&dir).unwrap();
    observe(&f.lib, first, &dir, "a.wav");
    observe(&f.lib, first, &dir, "b.wav");
    let a = f.lib.sample_id_by_path(first, "a.wav").unwrap().unwrap();
    f.lib
        .set_analysis_state(a, AnalysisState::Categorized, None)
        .unwrap();
    f.lib.store_vector(a, &[0.5; VECTOR_DIM]).unwrap();

    f.lib.mark_root_removed(first).unwrap();
    let again = f.lib.add_root(&dir).unwrap();
    assert_ne!(first, again);
    assert_eq!(
        observe(&f.lib, again, &dir, "a.wav"),
        ObserveOutcome::Duplicate { sample: a }
    );
    f.lib.purge_removed_roots(|| true).unwrap();

    assert_eq!(f.lib.sample_count().unwrap(), 1, "b.wav was not seen yet");
    let sample = f.lib.get_sample(a).unwrap().unwrap();
    assert_eq!(sample.analysis_state, AnalysisState::Categorized);
    assert!(f.lib.get_vector(a).unwrap().is_some());
    assert_eq!(f.lib.paths_for_sample(a).unwrap().len(), 1);
    assert_eq!(f.lib.list_roots().unwrap()[0].id, again);
}

/// A library of `n` samples in one root, each with a path and a vector.
fn large_library(f: &Fixture, n: usize) -> RootId {
    let root = f.lib.add_root(&f.roots.join("Large")).unwrap();
    let mut conn = rusqlite::Connection::open(&f.db_path).unwrap();
    let tx = conn.transaction().unwrap();
    {
        let mut sample = tx
            .prepare(
                "INSERT INTO samples (id, content_hash, size, analysis_state) \
                 VALUES (?1, ?2, 1, 'categorized')",
            )
            .unwrap();
        let mut path = tx
            .prepare(
                "INSERT INTO paths (sample_id, root_id, rel_path, rel_path_key, mtime) \
                 VALUES (?1, ?2, ?3, ?4, 1)",
            )
            .unwrap();
        let mut vector = tx
            .prepare("INSERT INTO vec_samples (rowid, embedding) VALUES (?1, ?2)")
            .unwrap();
        for i in 1..=n {
            let hash = engine::hash::content_hash_bytes(&i.to_le_bytes());
            let rel = format!("Vendor {:03}/Pack/Kick {i:06}.wav", i % 300);
            let bytes: Vec<u8> = (0..VECTOR_DIM)
                .flat_map(|d| ((i * 31 + d * 17) as f32 % 97.0).to_ne_bytes())
                .collect();
            sample.execute((i as i64, hash.key())).unwrap();
            path.execute((i as i64, root.0, &rel, fold_key(&rel)))
                .unwrap();
            vector.execute((i as i64, bytes)).unwrap();
        }
    }
    tx.commit().unwrap();
    let truncate = "PRAGMA wal_checkpoint(TRUNCATE)";
    conn.query_row(truncate, [], |_| Ok(())).unwrap();
    root
}

/// Timing on a library of real size; run with
/// `cargo test --release -p engine --test db -- --ignored --nocapture`.
#[test]
#[ignore = "writes about 0.6 GB; meaningful in release builds only"]
fn looking_up_one_file_does_not_depend_on_library_size() {
    let f = fixture();
    let root = large_library(&f, 139_000);
    let started = std::time::Instant::now();
    for i in 1..=1000 {
        let rel = format!("Vendor {:03}/Pack/Kick {i:06}.wav", i % 300);
        assert_eq!(f.lib.paths_in_scope(root, &rel).unwrap().len(), 1);
    }
    let each = started.elapsed() / 1000;
    println!("one-file lookup at 139,000 paths: {each:?}");
    assert!(each < std::time::Duration::from_millis(1), "{each:?}");
}

#[test]
#[ignore = "writes about 0.6 GB; meaningful in release builds only"]
fn removing_a_large_root_lets_other_writes_through() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    let f = fixture();
    let root = large_library(&f, 139_000);
    let other = f.roots.join("Other");
    write_file(&other, "kept.wav", b"kept");
    let other_root = f.lib.add_root(&other).unwrap();
    let ObserveOutcome::Added { sample } = observe(&f.lib, other_root, &other, "kept.wav") else {
        panic!("expected Added");
    };
    let removed = AtomicBool::new(false);
    let (longest, writes) = std::thread::scope(|s| {
        s.spawn(|| {
            let started = Instant::now();
            f.lib.remove_root(root).unwrap();
            removed.store(true, Ordering::Release);
            println!("removal took {:?}", started.elapsed());
        });
        let (mut longest, mut writes) = (Duration::ZERO, 0);
        while !removed.load(Ordering::Acquire) {
            let started = Instant::now();
            f.lib.correct_category(sample, Some("kick")).unwrap();
            longest = longest.max(started.elapsed());
            writes += 1;
            std::thread::sleep(Duration::from_millis(3));
        }
        (longest, writes)
    });
    let wal = fs::metadata(f.db_path.with_extension("db-wal")).unwrap();
    println!(
        "{writes} writes meanwhile, longest wait {longest:?}; WAL {} MB",
        wal.len() / 1_000_000
    );
    assert_eq!(f.lib.sample_count().unwrap(), 1);
    assert!(longest < Duration::from_secs(1), "{longest:?}");
}

#[test]
fn progress_tells_what_an_offline_root_holds() {
    let f = fixture();
    let mut roots = Vec::new();
    for (name, files) in [
        ("Drive", &["a", "b", "c", "both"][..]),
        ("Disk", &["both", "d"]),
    ] {
        let dir = f.roots.join(name);
        let root = f.lib.add_root(&dir).unwrap();
        for file in files {
            let rel = format!("{file}.wav");
            write_file(&dir, &rel, file.as_bytes());
            observe(&f.lib, root, &dir, &rel);
        }
        roots.push(root);
    }
    let analyzed = f.lib.sample_id_by_path(roots[0], "a.wav").unwrap().unwrap();
    f.lib.set_prediction(analyzed, None, 0.0).unwrap();
    let progress = || {
        let progress = engine::progress::Progress {
            roots: f.lib.analysis_progress().unwrap(),
            predictions: 0,
            at: std::time::Instant::now(),
        };
        let of = |i: usize| {
            let r = progress.roots.iter().find(|r| r.root == roots[i]).unwrap();
            (r.waiting, r.done, r.offline_waiting, r.offline_total)
        };
        (of(0), of(1), progress.is_complete())
    };
    assert_eq!(progress(), ((3, 1, 0, 0), (2, 0, 0, 0), false));

    // The file that is also on the disk does not wait for the drive.
    f.lib.set_root_state(roots[0], RootState::Offline).unwrap();
    assert_eq!(progress(), ((0, 0, 2, 3), (2, 0, 0, 0), false));
    for file in ["both.wav", "d.wav"] {
        let id = f.lib.sample_id_by_path(roots[1], file).unwrap().unwrap();
        f.lib.set_prediction(id, None, 0.0).unwrap();
    }
    assert_eq!(progress(), ((0, 0, 2, 3), (0, 2, 0, 0), false));
}

#[test]
fn analysis_of_a_deleted_sample_is_never_stored_for_a_later_file() {
    let f = fixture();
    let dir = f.roots.join("A");
    write_file(&dir, "old.wav", b"old");
    write_file(&dir, "new.wav", b"new");
    // The sample is from an earlier session.
    let first = f.lib.add_root(&dir).unwrap();
    observe(&f.lib, first, &dir, "old.wav");
    let old = f.lib.sample_id_by_path(first, "old.wav").unwrap().unwrap();
    let Fixture {
        _tmp, db_path, lib, ..
    } = f;
    drop(lib);
    let lib = Library::open(&db_path).unwrap();

    // Its analysis is still running when the root is removed and added again.
    lib.remove_root(first).unwrap();
    let again = lib.add_root(&dir).unwrap();
    observe(&lib, again, &dir, "new.wav");
    let new = lib.sample_id_by_path(again, "new.wav").unwrap().unwrap();
    assert_ne!(old, new);
    let stale = lib.commit_descriptors(old, Some(9.0), &Default::default());
    assert!(stale.is_err());
    assert_eq!(lib.get_sample(new).unwrap().unwrap().duration, None);
}

#[test]
fn a_purge_leaves_a_root_alone_that_took_over_the_id() {
    let f = fixture();
    let dir = f.roots.join("A");
    write_file(&dir, "a.wav", b"a");
    let root = f.lib.add_root(&dir).unwrap();
    observe(&f.lib, root, &dir, "a.wav");
    f.lib.mark_root_removed(root).unwrap();

    // Between two batches another process finishes the removal and adds a
    // folder, which gets the same id.
    let other = rusqlite::Connection::open(&f.db_path).unwrap();
    let taken = std::cell::Cell::new(false);
    f.lib
        .purge_removed_roots(|| {
            if !taken.replace(true) {
                other
                    .execute_batch(&format!(
                        "DELETE FROM roots;
                         INSERT INTO roots (id, path, path_key) VALUES ({0}, '/b', '/b');
                         INSERT INTO samples (id, content_hash, size) VALUES (77, '1:{1}', 1);
                         INSERT INTO paths (sample_id, root_id, rel_path, rel_path_key, mtime)
                         VALUES (77, {0}, 'b.wav', 'b.wav', 1);",
                        root.0,
                        "0".repeat(64)
                    ))
                    .unwrap();
            }
            true
        })
        .unwrap();
    assert!(taken.get());
    assert_eq!(f.lib.list_samples(root, None).unwrap().len(), 1);
    assert_eq!(f.lib.list_roots().unwrap().len(), 1);
}

/// The chosen tempo of a sample, from its own row and from the listing.
fn corrected_bpm(lib: &Library, id: SampleId) -> Option<f64> {
    let stored = lib.get_sample(id).unwrap().unwrap().corrected_bpm;
    let page = lib
        .search(&Scope::Library, &Filter::default(), Sort::default(), 0, 100)
        .unwrap();
    let mut rows = page.rows.iter().filter(|r| r.sample_id == id).peekable();
    assert!(rows.peek().is_some(), "{id:?} is listed");
    assert!(rows.all(|r| r.corrected_bpm == stored), "{id:?}");
    stored
}

#[test]
fn a_chosen_tempo_is_stored_cleared_and_checked() {
    let f = fixture();
    let dir = f.roots.join("a");
    write_file(&dir, "loop.wav", b"loop");
    write_file(&dir, "copy.wav", b"loop");
    write_file(&dir, "other.wav", b"other");
    let root = f.lib.add_root(&dir).unwrap();
    for name in ["loop.wav", "copy.wav", "other.wav"] {
        observe(&f.lib, root, &dir, name);
    }
    let id = |name| f.lib.sample_id_by_path(root, name).unwrap().unwrap();
    let (sample, other) = (id("loop.wav"), id("other.wav"));
    assert_eq!(corrected_bpm(&f.lib, sample), None);

    for bpm in [20.0, 500.0, 65.0] {
        f.lib.correct_bpm(sample, Some(bpm)).unwrap();
        assert_eq!(corrected_bpm(&f.lib, sample), Some(bpm));
    }
    assert_eq!(corrected_bpm(&f.lib, other), None);
    for bad in [f64::NAN, f64::INFINITY, 0.0, -65.0, 19.9, 500.1, 1000.0] {
        let result = f.lib.correct_bpm(sample, Some(bad));
        assert!(matches!(result, Err(Error::InvalidBpm(_))), "{bad}");
    }
    assert_eq!(corrected_bpm(&f.lib, sample), Some(65.0));

    f.lib.correct_bpm(sample, None).unwrap();
    assert_eq!(corrected_bpm(&f.lib, sample), None);
    for bpm in [Some(65.0), None] {
        let result = f.lib.correct_bpm(SampleId(999), bpm);
        assert!(matches!(result, Err(Error::UnknownSample(999))));
    }
}

#[test]
fn a_chosen_tempo_survives_analysis_rescans_and_a_restart() {
    let f = fixture();
    let dir = f.roots.join("a");
    write_file(&dir, "loop.wav", b"loop");
    let root = f.lib.add_root(&dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    let sample = f.lib.sample_id_by_path(root, "loop.wav").unwrap().unwrap();
    let descriptors = Descriptors {
        bpm: Some(130.0),
        is_loop: Some(true),
        ..Default::default()
    };
    f.lib
        .commit_descriptors(sample, Some(4.0), &descriptors)
        .unwrap();

    f.lib.correct_bpm(sample, Some(65.0)).unwrap();
    let row = f.lib.get_sample(sample).unwrap().unwrap();
    assert_eq!(row.analysis_state, AnalysisState::Described, "not redone");
    assert_eq!(row.descriptors, descriptors, "the detected tempo stays");

    f.lib
        .set_descriptors(sample, Some(4.0), &descriptors)
        .unwrap();
    f.lib
        .set_analysis_state(sample, AnalysisState::Listed, None)
        .unwrap();
    f.lib
        .commit_descriptors(sample, Some(4.0), &descriptors)
        .unwrap();
    assert_eq!(corrected_bpm(&f.lib, sample), Some(65.0));

    // Gone in one scan, back under another name in the next.
    fs::rename(dir.join("loop.wav"), f.roots.join("away.wav")).unwrap();
    write_file(&dir, "other.wav", b"other");
    reconcile_root(&f.lib, root).unwrap();
    let row = f.lib.get_sample(sample).unwrap().unwrap();
    assert_eq!(row.analysis_state, AnalysisState::Missing);
    fs::rename(f.roots.join("away.wav"), dir.join("back.wav")).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    let back = f.lib.sample_id_by_path(root, "back.wav").unwrap();
    assert_eq!(back, Some(sample));
    assert_eq!(corrected_bpm(&f.lib, sample), Some(65.0));

    let Fixture {
        _tmp, lib, db_path, ..
    } = f;
    drop(lib);
    let lib = Library::open(&db_path).unwrap();
    assert_eq!(corrected_bpm(&lib, sample), Some(65.0));
}

#[test]
fn a_library_of_schema_6_upgrades_with_its_rows() {
    let f = fixture();
    let dir = f.roots.join("a");
    write_file(&dir, "loop.wav", b"loop");
    let root = f.lib.add_root(&dir).unwrap();
    observe(&f.lib, root, &dir, "loop.wav");
    let sample = f.lib.sample_id_by_path(root, "loop.wav").unwrap().unwrap();
    let descriptors = Descriptors {
        bpm: Some(130.0),
        is_loop: Some(true),
        ..Default::default()
    };
    f.lib
        .set_descriptors(sample, Some(4.0), &descriptors)
        .unwrap();
    f.lib.set_category(sample, "drum_loop", 0.9).unwrap();
    f.lib.correct_category(sample, Some("kick")).unwrap();
    let before = f.lib.get_sample(sample).unwrap();
    let paths = f.lib.paths_for_sample(sample).unwrap();
    let Fixture {
        _tmp, lib, db_path, ..
    } = f;
    drop(lib);
    rusqlite::Connection::open(&db_path)
        .unwrap()
        .execute_batch(
            "UPDATE schema_version SET version = 6;
             ALTER TABLE samples DROP COLUMN corrected_bpm;",
        )
        .unwrap();

    let lib = Library::open(&db_path).unwrap();
    assert_eq!(lib.schema_version().unwrap(), engine::db::SCHEMA_VERSION);
    assert_eq!(lib.get_sample(sample).unwrap(), before);
    assert_eq!(lib.paths_for_sample(sample).unwrap(), paths);
    lib.correct_bpm(sample, Some(65.0)).unwrap();
    assert_eq!(corrected_bpm(&lib, sample), Some(65.0));
}
