//! Integration tests for scanning (U4): the walker's allowlist and skip rules,
//! reconcile against the store (KTD7), root availability (AE9), and the
//! notify-based watcher (R10, R21).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::db::{AnalysisState, Library, ObserveOutcome, RootId, RootState};
use engine::path::RelPath;
use engine::scan::reconcile::reconcile_root_with;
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

/// What the watcher does when the new place is reported on its own.
#[test]
fn a_move_reported_new_place_first_leaves_one_path_row() {
    let f = fixture();
    write_file(&f.root_dir, "Old/kick.wav", b"kick bytes");
    write_file(&f.root_dir, "Copy/kick.wav", b"kick bytes");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();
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

    for rel in ["New/kick.wav", "Old/kick.wav"] {
        reconcile_path(&f.lib, root, &RelPath::new(rel), &mut |_| {}).unwrap();
        let mut paths = f.lib.paths_for_sample(sample).unwrap();
        paths.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        let paths: Vec<_> = paths.iter().map(|p| (&*p.rel_path, p.present)).collect();
        assert_eq!(paths, [("Copy/kick.wav", true), ("New/kick.wav", true)]);
        let state = f.lib.get_sample(sample).unwrap().unwrap().analysis_state;
        assert_eq!(state, AnalysisState::Categorized);
    }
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

// ---------------------------------------------------------------------------
// Drives that go away, folders that cannot be read, renames in place
// ---------------------------------------------------------------------------

fn root_state(lib: &Library, root: RootId) -> RootState {
    lib.get_root(root).unwrap().unwrap().state
}

/// Makes a folder unreadable until dropped. `None` when the permission does
/// not bind (running as root), so there is nothing to test.
#[cfg(unix)]
struct Locked(PathBuf);

#[cfg(unix)]
impl Locked {
    fn new(dir: PathBuf) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
        let locked = Self(dir);
        fs::read_dir(&locked.0).is_err().then_some(locked)
    }
}

#[cfg(unix)]
impl Drop for Locked {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[test]
fn a_populated_root_that_turns_up_empty_goes_offline_and_returns_unhashed() {
    let f = fixture();
    write_file(&f.root_dir, "a.wav", b"aaa");
    write_file(&f.root_dir, "Drums/b.wav", b"bbb");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();

    // Unmounted, but the mount point stays behind (fstab, NFS), here with a
    // hidden marker file in it.
    let parked = f.root_dir.with_file_name("parked");
    fs::rename(&f.root_dir, &parked).unwrap();
    fs::create_dir(&f.root_dir).unwrap();
    write_file(&f.root_dir, ".nomount", b"");

    let report = reconcile_root(&f.lib, root).unwrap();
    assert_eq!(report.state, RootState::Offline);
    assert_eq!(report.missing, 0);
    assert_eq!(root_state(&f.lib, root), RootState::Offline);
    assert!(f
        .lib
        .paths_in_scope(root, "")
        .unwrap()
        .iter()
        .all(|p| p.present));

    fs::remove_dir_all(&f.root_dir).unwrap();
    fs::rename(&parked, &f.root_dir).unwrap();
    let report = reconcile_root(&f.lib, root).unwrap();
    assert_eq!(report.state, RootState::Available);
    assert_eq!((report.hashed, report.unchanged), (0, 2));
}

#[test]
fn an_empty_root_is_available_when_nothing_in_it_was_present() {
    let f = fixture();
    let root = f.lib.add_root(&f.root_dir).unwrap();
    assert_eq!(
        reconcile_root(&f.lib, root).unwrap().state,
        RootState::Available,
        "a new, still empty folder"
    );

    // Its only file is deleted while the app can see it happen.
    write_file(&f.root_dir, "a.wav", b"aaa");
    reconcile_root(&f.lib, root).unwrap();
    fs::remove_file(f.root_dir.join("a.wav")).unwrap();
    let gone = reconcile_path(&f.lib, root, &RelPath::new("a.wav"), &mut |_| {}).unwrap();
    assert_eq!(gone.missing, 1);
    assert_eq!(
        reconcile_root(&f.lib, root).unwrap().state,
        RootState::Available
    );
}

#[cfg(unix)]
#[test]
fn files_in_an_unreadable_folder_stay_listed_and_the_folder_is_reported() {
    let f = fixture();
    write_file(&f.root_dir, "a.wav", b"aaa");
    write_file(&f.root_dir, "gone.wav", b"ggg");
    write_file(&f.root_dir, "Locked/Deep/b.wav", b"bbb");
    write_file(&f.root_dir, "Locked Too/c.wav", b"ccc");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();

    fs::remove_file(f.root_dir.join("gone.wav")).unwrap();
    fs::remove_file(f.root_dir.join("Locked Too/c.wav")).unwrap();
    let Some(_locked) = Locked::new(f.root_dir.join("Locked")) else {
        return;
    };
    let mut errors = Vec::new();
    let report = engine::scan::reconcile::reconcile_root_with(&f.lib, root, &mut |e| {
        if let ScanEvent::Error { root, message } = e {
            errors.push((root, message));
        }
    })
    .unwrap();

    assert_eq!(report.missing, 2, "only the files that are really gone");
    assert_eq!(rel_paths(&f.lib, root), ["a.wav", "Locked/Deep/b.wav"]);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].0, Some(root));
    assert!(errors[0].1.contains("Locked"), "{errors:?}");
}

#[cfg(unix)]
#[test]
fn an_event_for_a_file_that_cannot_be_checked_does_not_mark_it_missing() {
    let f = fixture();
    write_file(&f.root_dir, "Locked/b.wav", b"bbb");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.reconcile_now(root).unwrap();
    let Some(_locked) = Locked::new(f.root_dir.join("Locked")) else {
        return;
    };

    let touched = notify::Event::new(notify::EventKind::Any)
        .add_path(f.root_dir.join("Locked").join("b.wav"));
    watcher.inject(Ok(vec![DebouncedEvent::new(touched, Instant::now())]));
    let error = loop {
        match events.recv_timeout(Duration::from_secs(5)).unwrap() {
            ScanEvent::Error { message, .. } => break message,
            ScanEvent::Missing { rel_path, .. } => panic!("{rel_path} marked missing"),
            _ => {}
        }
    };
    assert!(error.contains("Locked"), "{error}");
    assert_eq!(rel_paths(&f.lib, root), ["Locked/b.wav"]);
    watcher.stop();
}

#[test]
fn a_rename_that_only_changes_case_updates_the_stored_spelling() {
    let f = fixture();
    write_file(&f.root_dir, "Kick.wav", b"kick");
    write_file(&f.root_dir, "Drums/Snare.wav", b"snare");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    let kick = f.lib.sample_id_by_path(root, "Kick.wav").unwrap().unwrap();

    fs::rename(f.root_dir.join("Kick.wav"), f.root_dir.join("kick.wav")).unwrap();
    fs::rename(f.root_dir.join("Drums"), f.root_dir.join("DRUMS")).unwrap();
    let mut observed = Vec::new();
    let report = engine::scan::reconcile::reconcile_root_with(&f.lib, root, &mut |e| {
        if let ScanEvent::Observed { rel_path, .. } = e {
            observed.push(rel_path);
        }
    })
    .unwrap();

    assert_eq!(rel_paths(&f.lib, root), ["DRUMS/Snare.wav", "kick.wav"]);
    assert_eq!((report.moved, report.hashed, report.missing), (2, 0, 0));
    observed.sort();
    assert_eq!(observed, ["DRUMS/Snare.wav", "kick.wav"], "the UI is told");
    assert_eq!(f.lib.paths_for_sample(kick).unwrap().len(), 1);
    assert_eq!(reconcile_root(&f.lib, root).unwrap().moved, 0);
}

#[test]
fn a_live_rename_that_only_changes_case_keeps_the_file_listed() {
    let f = fixture();
    write_file(&f.root_dir, "Kick.wav", b"kick");
    write_file(&f.root_dir, "Drums/Snare.wav", b"snare");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.reconcile_now(root).unwrap();

    let rename = |from: &str, to: &str| {
        fs::rename(f.root_dir.join(from), f.root_dir.join(to)).unwrap();
        let kind = notify::EventKind::Modify(notify::event::ModifyKind::Name(
            notify::event::RenameMode::Both,
        ));
        let event = notify::Event::new(kind)
            .add_path(f.root_dir.join(from))
            .add_path(f.root_dir.join(to));
        watcher.inject(Ok(vec![DebouncedEvent::new(event, Instant::now())]));
    };
    rename("Kick.wav", "kick.wav");
    rename("Drums", "DRUMS");

    let expected = ["DRUMS/Snare.wav", "kick.wav"];
    assert!(
        wait_for(Duration::from_secs(5), || rel_paths(&f.lib, root)
            == expected),
        "{:?}",
        rel_paths(&f.lib, root)
    );
    assert!(
        !events
            .try_iter()
            .any(|e| matches!(e, ScanEvent::Missing { .. })),
        "never reported missing on the way"
    );
    watcher.stop();
}

// ---------------------------------------------------------------------------
// Watching without gaps
// ---------------------------------------------------------------------------

#[test]
fn a_file_added_during_the_first_scan_is_listed() {
    let f = fixture();
    for i in 0..3000 {
        write_file(&f.root_dir, &format!("{i:04}.wav"), &[7u8; 64]);
    }
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| watcher.reconcile_now(root).unwrap());
        // Files are hashed after the walk, so the walk is over by now.
        while !matches!(events.recv().unwrap(), ScanEvent::Observed { .. }) {}
        write_file(&f.root_dir, "late.wav", b"late");
    });
    assert!(
        wait_for(Duration::from_secs(10), || f
            .lib
            .sample_id_by_path(root, "late.wav")
            .unwrap()
            .is_some()),
        "the file added during the scan was never listed"
    );
    watcher.stop();
}

#[test]
fn a_root_found_again_by_a_queued_rescan_is_watched_again() {
    let f = fixture();
    write_file(&f.root_dir, "a.wav", b"aaa");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, _events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.reconcile_now(root).unwrap();
    assert_eq!(watcher.watched(), [root]);

    let parked = f.root_dir.with_file_name("parked");
    fs::rename(&f.root_dir, &parked).unwrap();
    watcher.reconcile_now(root).unwrap();
    assert_eq!(root_state(&f.lib, root), RootState::Offline);
    assert!(watcher.watched().is_empty(), "an offline root is let go");

    fs::rename(&parked, &f.root_dir).unwrap();
    watcher.rescan_all().unwrap();
    assert!(
        wait_for(Duration::from_secs(5), || watcher.watched() == [root]
            && root_state(&f.lib, root) == RootState::Available),
        "watched: {:?}",
        watcher.watched()
    );
    write_file(&f.root_dir, "b.wav", b"bbb");
    assert!(
        wait_for(Duration::from_secs(5), || rel_paths(&f.lib, root)
            == ["a.wav", "b.wav"]),
        "{:?}",
        rel_paths(&f.lib, root)
    );
    watcher.stop();
}

#[cfg(unix)]
#[test]
fn a_root_that_cannot_be_read_is_reported() {
    let f = fixture();
    write_file(&f.root_dir, "a.wav", b"aaa");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    let Some(_locked) = Locked::new(f.root_dir.clone()) else {
        return;
    };
    assert!(watcher.reconcile_now(root).is_err());
    let messages: Vec<String> = events
        .try_iter()
        .filter_map(|e| match e {
            ScanEvent::Error { root: r, message } if r == Some(root) => Some(message),
            _ => None,
        })
        .collect();
    assert!(
        messages.iter().any(|m| m.contains("Samples")),
        "{messages:?}"
    );
    watcher.stop();
}

#[test]
fn a_removed_root_is_gone_at_once_and_its_rows_soon_after() {
    let f = fixture();
    write_file(&f.root_dir, "a.wav", b"aaa");
    let old_dir = f.root_dir.with_file_name("Old");
    write_file(&old_dir, "old.wav", b"ooo");
    let old = f.lib.add_root(&old_dir).unwrap();
    reconcile_root(&f.lib, old).unwrap();
    // Left over from a session that was closed too early.
    f.lib.mark_root_removed(old).unwrap();

    let (watcher, events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    assert!(
        wait_for(Duration::from_secs(5), || f.lib.sample_count().unwrap()
            == 0),
        "the earlier removal was not finished"
    );

    let root = f.lib.add_root(&f.root_dir).unwrap();
    watcher.reconcile_now(root).unwrap();
    watcher.remove_root(root).unwrap();
    assert!(f.lib.list_roots().unwrap().is_empty());
    assert!(watcher.watched().is_empty());
    assert!(watcher.remove_root(root).is_err(), "already removed");

    let again = f.lib.add_root(&f.root_dir).unwrap();
    watcher.reconcile_now(again).unwrap();
    assert!(
        wait_for(Duration::from_secs(5), || f
            .lib
            .paths_in_scope(root, "")
            .unwrap()
            .is_empty()),
        "the rows of the removed root are still there"
    );
    assert_eq!(rel_paths(&f.lib, again), ["a.wav"]);
    assert_eq!(f.lib.sample_count().unwrap(), 1);
    let errors = |e| matches!(e, ScanEvent::Error { .. });
    assert!(!events.try_iter().any(errors));
    watcher.stop();
}

/// Only on a case-sensitive disk (Linux, or `TMPDIR` on such a volume).
#[test]
fn of_two_names_that_differ_in_case_the_listed_one_stays() {
    let f = fixture();
    write_file(&f.root_dir, "Kick.wav", b"one");
    if f.root_dir.join("kick.wav").exists() {
        return;
    }
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    write_file(&f.root_dir, "kick.wav", b"another");
    for _ in 0..2 {
        let report = reconcile_root(&f.lib, root).unwrap();
        assert_eq!((report.hashed, report.moved), (0, 0));
        assert_eq!(rel_paths(&f.lib, root), ["Kick.wav"]);
    }
    fs::remove_file(f.root_dir.join("kick.wav")).unwrap();
    reconcile_path(&f.lib, root, &RelPath::new("kick.wav"), &mut |_| {}).unwrap();
    assert_eq!(rel_paths(&f.lib, root), ["Kick.wav"]);
}

/// Whatever wrote the state while the files were compared: they were just
/// read, so the root is there.
#[test]
fn an_offline_mark_set_during_a_reconcile_does_not_outlast_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("Samples");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("a.wav"), b"a").unwrap();
    let lib = Library::open(&tmp.path().join("library.db")).unwrap();
    let root = lib.add_root(&dir).unwrap();
    let mut states = Vec::new();
    let report = reconcile_root_with(&lib, root, &mut |event| match event {
        ScanEvent::Observed { .. } => lib.set_root_state(root, RootState::Offline).unwrap(),
        ScanEvent::RootState { state, .. } => states.push(state),
        _ => {}
    })
    .unwrap();
    assert_eq!(report.state, RootState::Available);
    let stored = lib.get_root(root).unwrap().unwrap().state;
    assert_eq!(stored, RootState::Available);
    assert_eq!(states, [RootState::Available], "and it is announced");
}

/// Every ext4 drive has a `lost+found` that only root can read.
#[cfg(unix)]
#[test]
fn an_unreadable_subfolder_is_mentioned_once_and_the_rest_stays_live() {
    let f = fixture();
    for rel in [
        "lost+found/x.wav",
        "Packs/Private/p.wav",
        "Packs/Open/o.wav",
    ] {
        write_file(&f.root_dir, rel, rel.as_bytes());
    }
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (Some(_lost), Some(_private)) = (
        Locked::new(f.root_dir.join("lost+found")),
        Locked::new(f.root_dir.join("Packs/Private")),
    ) else {
        return;
    };
    let (watcher, events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    for _ in 0..3 {
        watcher.reconcile_now(root).unwrap();
    }
    let errors: Vec<String> = events
        .try_iter()
        .filter_map(|e| match e {
            ScanEvent::Error { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("Private") && !errors[0].contains("lost+found"));
    assert_eq!(watcher.watched(), [root]);

    write_file(&f.root_dir, "top.wav", b"top");
    write_file(&f.root_dir, "Packs/Open/deep.wav", b"deep");
    write_file(&f.root_dir, "Packs/New/first.wav", b"first");
    let expected = [
        "Packs/New/first.wav",
        "Packs/Open/deep.wav",
        "Packs/Open/o.wav",
        "top.wav",
    ];
    assert!(
        wait_for(Duration::from_secs(5), || rel_paths(&f.lib, root)
            == expected),
        "{:?}",
        rel_paths(&f.lib, root)
    );
    watcher.stop();
}

/// Linux names are bytes: the stored form has to follow the disk. macOS opens
/// both forms and always stores the composed one.
#[test]
fn a_rename_that_only_changes_the_unicode_form_keeps_the_file_open() {
    let f = fixture();
    let (decomposed, composed) = ("Cafe\u{0301}.wav", "Caf\u{00e9}.wav");
    write_file(&f.root_dir, decomposed, b"coffee");
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, _events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.reconcile_now(root).unwrap();

    fs::rename(f.root_dir.join(decomposed), f.root_dir.join(composed)).unwrap();
    let opens = || {
        let listed = rel_paths(&f.lib, root);
        listed.len() == 1 && listed[0] == composed && f.root_dir.join(&listed[0]).is_file()
    };
    assert!(
        wait_for(Duration::from_secs(5), opens),
        "{:?}",
        rel_paths(&f.lib, root)
    );
    watcher.stop();
}

/// A failure stored after the file was found gone left samples in this state.
#[test]
fn a_failed_sample_without_a_file_becomes_missing_at_the_next_scan() {
    let f = fixture();
    for rel in ["gone.wav", "bad.wav"] {
        write_file(&f.root_dir, rel, rel.as_bytes());
    }
    let root = f.lib.add_root(&f.root_dir).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    let [gone, bad] =
        ["gone.wav", "bad.wav"].map(|r| f.lib.sample_id_by_path(root, r).unwrap().unwrap());
    let gone_path = f.root_dir.join("gone.wav");
    let written = fs::metadata(&gone_path).unwrap().modified().unwrap();
    fs::remove_file(gone_path).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    let reason = "cannot read gone.wav: No such file or directory (os error 2)";
    for id in [gone, bad] {
        f.lib
            .set_analysis_state(id, AnalysisState::Failed, Some(reason))
            .unwrap();
    }

    reconcile_root(&f.lib, root).unwrap();
    let state = |id| f.lib.get_sample(id).unwrap().unwrap().analysis_state;
    assert_eq!(state(gone), AnalysisState::Missing);
    assert_eq!(state(bad), AnalysisState::Failed, "its file is there");

    // With its old date, or it would count as changed and be tried again.
    let back = write_file(&f.root_dir, "gone.wav", b"gone.wav");
    let back = fs::File::options().write(true).open(back).unwrap();
    back.set_modified(written).unwrap();
    reconcile_root(&f.lib, root).unwrap();
    assert_eq!(state(gone), AnalysisState::Failed, "as before it was gone");
    assert_eq!(f.lib.retry_read_failures(root, Some(gone)).unwrap(), 1);
}

// ---------------------------------------------------------------------------
// The folder the app writes to
// ---------------------------------------------------------------------------

#[test]
fn the_apps_own_folder_is_never_listed() {
    let f = fixture();
    let own = f.root_dir.join("Music").join("BeatCache Loops");
    f.lib.skip_folder(own.clone());
    let root = f.lib.add_root(&f.root_dir).unwrap();
    write_file(&f.root_dir, "Music/mine.wav", b"mine");
    write_file(&f.root_dir, "BeatCache Loops/pack.wav", b"pack");
    write_file(&f.root_dir, "Music/BeatCache/own.wav", b"own");
    write_file(&own, "loop [128 BPM].wav", b"loop");
    write_file(&own, "Moved here/loop.wav", b"another");
    let expected = [
        "BeatCache Loops/pack.wav",
        "Music/BeatCache/own.wav",
        "Music/mine.wav",
    ];

    reconcile_root(&f.lib, root).unwrap();
    assert_eq!(rel_paths(&f.lib, root), expected);
    // As events ask for them: the folder above, the folder, and files in it.
    for path in [
        "Music",
        "Music/BeatCache Loops",
        "music/beatcache loops/loop [128 BPM].wav",
        "Music/BeatCache Loops/Moved here",
    ] {
        reconcile_path(&f.lib, root, &RelPath::new(path), &mut |_| {}).unwrap();
        assert_eq!(rel_paths(&f.lib, root), expected, "{path}");
    }

    // Nor can it, or a folder in it, be added by itself.
    f.lib.remove_root(root).unwrap();
    for folder in [own.clone(), own.join("Moved here")] {
        let error = f.lib.add_root(&folder).unwrap_err().to_string();
        assert!(error.contains("keeps the loops you dragged"), "{error}");
    }
    // One from before the folder was used for this lists nothing.
    let old = fixture();
    write_file(&old.root_dir, "loop.wav", b"loop");
    let root = old.lib.add_root(&old.root_dir).unwrap();
    old.lib.skip_folder(old.root_dir.clone());
    reconcile_root(&old.lib, root).unwrap();
    assert!(rel_paths(&old.lib, root).is_empty());
}

#[cfg(unix)]
#[test]
fn the_apps_own_folder_is_recognized_through_a_link() {
    let f = fixture();
    let real = f.root_dir.join("Real");
    fs::create_dir_all(&real).unwrap();
    let link = f._tmp.path().join("Link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    // Not there yet when it is named.
    f.lib.skip_folder(link.join("BeatCache Loops"));
    let root = f.lib.add_root(&f.root_dir).unwrap();
    write_file(&real, "BeatCache Loops/loop.wav", b"loop");
    write_file(&real, "mine.wav", b"mine");
    reconcile_root(&f.lib, root).unwrap();
    assert_eq!(rel_paths(&f.lib, root), ["Real/mine.wav"]);
}

#[cfg(unix)]
#[test]
fn the_apps_own_folder_is_recognized_when_it_is_a_link() {
    let f = fixture();
    let real = f.root_dir.join("Elsewhere/Loops");
    fs::create_dir_all(&real).unwrap();
    let own = f.root_dir.join("Music/BeatCache Loops");
    fs::create_dir_all(own.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real, &own).unwrap();
    f.lib.skip_folder(own.clone());
    let root = f.lib.add_root(&f.root_dir).unwrap();
    write_file(&own, "loop.wav", b"loop");
    write_file(&f.root_dir, "Elsewhere/mine.wav", b"mine");
    reconcile_root(&f.lib, root).unwrap();
    assert_eq!(rel_paths(&f.lib, root), ["Elsewhere/mine.wav"]);
    for path in [
        "Elsewhere",
        "Elsewhere/Loops/loop.wav",
        "Music/BeatCache Loops/loop.wav",
    ] {
        reconcile_path(&f.lib, root, &RelPath::new(path), &mut |_| {}).unwrap();
        assert_eq!(rel_paths(&f.lib, root), ["Elsewhere/mine.wav"], "{path}");
    }
    f.lib.remove_root(root).unwrap();
    assert!(f.lib.add_root(&real).is_err() && f.lib.add_root(&own).is_err());
}

#[test]
fn files_written_to_the_apps_own_folder_are_not_picked_up() {
    let f = fixture();
    let own = f.root_dir.join("BeatCache Loops");
    f.lib.skip_folder(own.clone());
    let root = f.lib.add_root(&f.root_dir).unwrap();
    let (watcher, _events) = Watcher::start(Arc::clone(&f.lib)).unwrap();
    watcher.startup().unwrap();
    write_file(&own, "loop.wav", b"loop");
    write_file(&f.root_dir, "mine.wav", b"mine");
    assert!(wait_for(Duration::from_secs(10), || {
        rel_paths(&f.lib, root) == ["mine.wav"]
    }));
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(rel_paths(&f.lib, root), ["mine.wav"]);
}
