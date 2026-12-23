//! Integration tests for scanning (U4): the walker's allowlist and skip rules,
//! reconcile against the store (KTD7), root availability (AE9), and the
//! notify-based watcher (R10, R21).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::db::{AnalysisState, Library, ObserveOutcome, RootId, RootState};
use engine::path::RelPath;
use engine::scan::watcher::{notify, DebouncedEvent};
use engine::scan::{reconcile_path, reconcile_root, walk, ScanEvent, Watcher};
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    root_dir: PathBuf,
    lib: Arc<Library>,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("appdata").join("library.db");
    let root_dir = tmp.path().join("Samples");
    fs::create_dir_all(&root_dir).unwrap();
    let lib = Arc::new(Library::open(&db_path).unwrap());
    Fixture {
        _tmp: tmp,
        root_dir,
        lib,
    }
}

fn write_file(root: &Path, rel: &str, content: &[u8]) -> PathBuf {
    let full = root.join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(&full, content).unwrap();
    full
}

fn rel_paths(lib: &Library, root: RootId) -> Vec<String> {
    lib.list_samples(root, None)
        .unwrap()
        .into_iter()
        .map(|e| e.rel_path)
        .collect()
}

/// Polls `cond` until it holds or `timeout` elapses; returns whether it held.
fn wait_for(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---------------------------------------------------------------------------
// Walker
// ---------------------------------------------------------------------------

#[test]
fn walking_lists_only_allowlisted_audio_files() {
    let f = fixture();
    for name in [
        "kick.wav",
        "snare.AIF",
        "hat.aiff",
        "bass.flac",
        "vox.mp3",
        "pad.ogg",
        "lead.m4a",
        "fx.caf",
        "Drums/clap.WAV",
    ] {
        write_file(&f.root_dir, name, b"audio");
    }
    for name in [
        "readme.txt",
        "kick.wav.asd",
        "preset.adg",
        "cover.png",
        "noext",
        "Drums/notes.md",
    ] {
        write_file(&f.root_dir, name, b"other");
    }

    let mut found: Vec<String> = walk(&f.root_dir)
        .unwrap()
        .into_iter()
        .map(|w| w.rel_path.as_str().to_string())
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            "Drums/clap.WAV",
            "bass.flac",
            "fx.caf",
            "hat.aiff",
            "kick.wav",
            "lead.m4a",
            "pad.ogg",
            "snare.AIF",
            "vox.mp3",
        ]
    );
}

#[test]
fn walker_skips_hidden_asd_ableton_and_symlinks() {
    let f = fixture();
    write_file(&f.root_dir, "keep.wav", b"keep");
    write_file(&f.root_dir, ".hidden.wav", b"hidden file");
    write_file(&f.root_dir, ".hidden/inside.wav", b"hidden dir");
    write_file(&f.root_dir, "keep.wav.asd", b"sidecar");
    write_file(&f.root_dir, "Ableton Project Info/thumb.wav", b"ableton");
    write_file(
        &f.root_dir,
        "Song Project/Ableton Project Info/x.wav",
        b"ableton",
    );
    write_file(&f.root_dir, "Song Project/real.wav", b"real");

    // Symlinked folder and file pointing outside the root.
    let outside = f.root_dir.parent().unwrap().join("outside");
    write_file(&outside, "linked.wav", b"linked");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, f.root_dir.join("Linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("linked.wav"), f.root_dir.join("link.wav"))
            .unwrap();
    }

    let mut found: Vec<String> = walk(&f.root_dir)
        .unwrap()
        .into_iter()
        .map(|w| w.rel_path.as_str().to_string())
        .collect();
    found.sort();
    assert_eq!(found, ["Song Project/real.wav", "keep.wav"]);
}

// ---------------------------------------------------------------------------
// Reconcile
// ---------------------------------------------------------------------------

#[test]
fn reconcile_lists_new_files_and_marks_absent_paths_missing() {
    let f = fixture();
    write_file(&f.root_dir, "a.wav", b"aaa");
    write_file(&f.root_dir, "Drums/b.wav", b"bbb");
    let root = f.lib.add_root(&f.root_dir).unwrap();

    let report = reconcile_root(&f.lib, root).unwrap();
    assert_eq!(report.state, RootState::Available);
    assert_eq!(report.hashed, 2);
    assert_eq!(report.added, 2);
    assert_eq!(rel_paths(&f.lib, root), ["a.wav", "Drums/b.wav"]);
    let b = f.lib.list_samples(root, Some("Drums")).unwrap()[0].sample_id;

    // Second pass: nothing changed, nothing rehashed.
    let report = reconcile_root(&f.lib, root).unwrap();
    assert_eq!(report.hashed, 0);
    assert_eq!(report.unchanged, 2);

    fs::remove_file(f.root_dir.join("Drums/b.wav")).unwrap();
    let report = reconcile_root(&f.lib, root).unwrap();
    assert_eq!(report.missing, 1);
    assert_eq!(rel_paths(&f.lib, root), ["a.wav"]);
    let paths = f.lib.paths_for_sample(b).unwrap();
    assert_eq!(paths.len(), 1);
    assert!(!paths[0].present);
    assert_eq!(
        f.lib.get_sample(b).unwrap().unwrap().analysis_state,
        AnalysisState::Missing
    );
}

#[test]
fn manual_rescan_rehashes_only_the_changed_file() {
    let f = fixture();
    write_file(&f.root_dir, "same.wav", b"same content");
    write_file(&f.root_dir, "edited.wav", b"before");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    let before = f.lib.list_samples(root, Some("edited")).unwrap()[0].sample_id;

    // A different length guarantees (size, mtime) differs even within the
    // same second on coarse filesystems.
    write_file(&f.root_dir, "edited.wav", b"after the edit");

    let report = reconcile_root(&f.lib, root).unwrap();
    assert_eq!(report.hashed, 1, "only the edited file is rehashed");
    assert_eq!(report.unchanged, 1);
    assert_eq!(report.changed, 1);
    let after = f.lib.list_samples(root, Some("edited")).unwrap()[0].sample_id;
    assert_ne!(before, after, "edited content is a new sample");
    assert_eq!(
        f.lib.get_sample(after).unwrap().unwrap().analysis_state,
        AnalysisState::Listed
    );
}

#[test]
fn startup_with_missing_root_path_marks_offline_and_keeps_rows() {
    let f = fixture();
    write_file(&f.root_dir, "a.wav", b"aaa");
    write_file(&f.root_dir, "b.wav", b"bbb");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    let a = f.lib.list_samples(root, Some("a")).unwrap()[0].sample_id;
    f.lib
        .set_analysis_state(a, AnalysisState::Categorized, None)
        .unwrap();

    // "Unmount" the drive.
    let parked = f.root_dir.with_file_name("parked");
    fs::rename(&f.root_dir, &parked).unwrap();

    let (watcher, _events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.startup().unwrap();
    assert_eq!(
        f.lib.get_root(root).unwrap().unwrap().state,
        RootState::Offline
    );
    assert_eq!(f.lib.sample_count().unwrap(), 2, "rows are kept");
    assert_eq!(f.lib.paths_for_sample(a).unwrap().len(), 1);

    // The drive returns: back to available, nothing re-analyzed (AE9).
    fs::rename(&parked, &f.root_dir).unwrap();
    let report = watcher.reconcile_now(root).unwrap();
    assert_eq!(report.state, RootState::Available);
    assert_eq!(report.hashed, 0, "matching (size, mtime) skips hashing");
    assert_eq!(
        f.lib.get_root(root).unwrap().unwrap().state,
        RootState::Available
    );
    assert_eq!(
        f.lib.get_sample(a).unwrap().unwrap().analysis_state,
        AnalysisState::Categorized
    );
    watcher.stop();
}

// ---------------------------------------------------------------------------
// Watcher
// ---------------------------------------------------------------------------

#[test]
fn new_file_in_watched_root_is_listed_within_two_seconds() {
    let f = fixture();
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.startup().unwrap();

    write_file(&f.root_dir, "Loops/new.wav", b"fresh bytes");

    assert!(
        wait_for(Duration::from_secs(2), || rel_paths(&f.lib, root)
            == ["Loops/new.wav"]),
        "new file was not listed within two seconds: {:?}",
        rel_paths(&f.lib, root)
    );
    let entry = &f.lib.list_samples(root, None).unwrap()[0];
    assert_eq!(entry.analysis_state, AnalysisState::Listed);

    let saw_event = events.try_iter().any(|e| {
        matches!(
            e,
            ScanEvent::Observed {
                outcome: ObserveOutcome::Added { .. },
                ..
            }
        )
    });
    assert!(saw_event, "an Observed/Added scan event is emitted");
    watcher.stop();
}

#[test]
fn deleting_a_watched_file_marks_path_and_sample_missing() {
    let f = fixture();
    write_file(&f.root_dir, "gone.wav", b"soon gone");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, _events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.startup().unwrap();
    let sample = f.lib.list_samples(root, None).unwrap()[0].sample_id;

    fs::remove_file(f.root_dir.join("gone.wav")).unwrap();

    assert!(
        wait_for(Duration::from_secs(2), || rel_paths(&f.lib, root)
            .is_empty()),
        "deleted file still listed"
    );
    let paths = f.lib.paths_for_sample(sample).unwrap();
    assert_eq!(paths.len(), 1);
    assert!(!paths[0].present);
    assert_eq!(
        f.lib.get_sample(sample).unwrap().unwrap().analysis_state,
        AnalysisState::Missing
    );
    watcher.stop();
}

#[test]
fn moving_a_file_within_a_root_updates_one_path_row_without_reanalysis() {
    let f = fixture();
    write_file(&f.root_dir, "Old/kick.wav", b"kick bytes");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, _events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.startup().unwrap();
    let sample = f.lib.list_samples(root, None).unwrap()[0].sample_id;
    f.lib
        .set_analysis_state(sample, AnalysisState::Categorized, None)
        .unwrap();

    fs::create_dir_all(f.root_dir.join("New")).unwrap();
    fs::rename(
        f.root_dir.join("Old/kick.wav"),
        f.root_dir.join("New/kick.wav"),
    )
    .unwrap();

    assert!(
        wait_for(Duration::from_secs(2), || rel_paths(&f.lib, root)
            == ["New/kick.wav"]),
        "moved file not relisted: {:?}",
        rel_paths(&f.lib, root)
    );
    // Give any trailing event for the old path time to land, then check.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(f.lib.sample_count().unwrap(), 1, "no new sample row");
    let paths = f.lib.paths_for_sample(sample).unwrap();
    assert_eq!(paths.len(), 1, "one path row: {paths:?}");
    assert_eq!(paths[0].rel_path, "New/kick.wav");
    assert!(paths[0].present);
    assert_eq!(
        f.lib.get_sample(sample).unwrap().unwrap().analysis_state,
        AnalysisState::Categorized,
        "analysis state survives the move"
    );
    watcher.stop();
}

#[test]
fn simulated_overflow_triggers_full_root_reconcile() {
    let f = fixture();
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    // The file lands before the root is watched, so no create event is seen.
    write_file(&f.root_dir, "during-gap.wav", b"missed by the watcher");
    watcher.watch(root).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        rel_paths(&f.lib, root).is_empty(),
        "watching alone does not scan"
    );

    let rescan = notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan);
    watcher.inject(Ok(vec![DebouncedEvent::new(rescan, Instant::now())]));

    assert!(
        wait_for(Duration::from_secs(2), || rel_paths(&f.lib, root)
            == ["during-gap.wav"]),
        "overflow did not trigger a full reconcile"
    );
    assert!(events
        .try_iter()
        .any(|e| matches!(e, ScanEvent::RootReconciled { root: r, .. } if r == root)));

    // Errors from the backend are treated the same way. Unwatching first
    // guarantees the file below is only found through the error path.
    watcher.unwatch(root).unwrap();
    write_file(&f.root_dir, "after-error.wav", b"also missed");
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(rel_paths(&f.lib, root).len(), 1);
    watcher.inject(Err(vec![notify::Error::generic("buffer overflow")]));
    assert!(
        wait_for(Duration::from_secs(2), || rel_paths(&f.lib, root).len()
            == 2),
        "error did not trigger a full reconcile"
    );
    watcher.stop();
}

#[test]
fn decomposed_names_from_mac_packs_still_open_after_a_scan() {
    let tmp = tempfile::tempdir().unwrap();
    // "Drüm/Café.wav" with combining marks, as macOS tools write it.
    let dir = tmp.path().join("Packs u\u{0308}").join("Dru\u{0308}m");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("Cafe\u{0301} C#.wav"), b"RIFF one").unwrap();
    let lib = Library::open(&tmp.path().join("db").join("library.db")).unwrap();
    let root = lib.add_root(dir.parent().unwrap()).unwrap();
    reconcile_root(&lib, root).unwrap();

    let listed = lib.list_samples(root, None).unwrap();
    assert_eq!(listed.len(), 1);
    let full = lib.full_path(root, &listed[0].rel_path).unwrap();
    assert!(full.is_file(), "cannot open {full:?}");
    // Either form finds it, and a second pass sees nothing new.
    let composed = lib
        .sample_id_by_path(root, "Dr\u{00fc}m/Caf\u{00e9} C#.wav")
        .unwrap();
    assert!(composed.is_some());
    reconcile_root(&lib, root).unwrap();
    assert_eq!(lib.list_samples(root, None).unwrap().len(), 1);
}

#[test]
fn scoped_reconcile_leaves_similarly_named_siblings_alone() {
    let f = fixture();
    for rel in [
        "Pack/a.wav",
        "Pack/Sub/b.wav",
        "Pack 2/c.wav",
        "Pack-x.wav",
        "Pack0/d.wav",
        "PackZ.wav",
    ] {
        write_file(&f.root_dir, rel, rel.as_bytes());
    }
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();

    let scoped = |scope: &str| -> Vec<String> {
        f.lib
            .paths_in_scope(root, scope)
            .unwrap()
            .into_iter()
            .map(|p| p.rel_path)
            .collect()
    };
    assert_eq!(scoped("").len(), 6);
    assert_eq!(scoped("pack"), ["Pack/a.wav", "Pack/Sub/b.wav"]);
    assert_eq!(scoped("Pack/a.wav"), ["Pack/a.wav"]);

    fs::remove_dir_all(f.root_dir.join("Pack")).unwrap();
    let report = reconcile_path(&f.lib, root, &RelPath::new("Pack"), &mut |_| {}).unwrap();
    assert_eq!(report.missing, 2);
    assert_eq!(rel_paths(&f.lib, root).len(), 4);
}
