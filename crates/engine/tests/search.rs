//! Integration tests for the search API (U9): folder-scoped listing and
//! filtering (R12, R13, AE3), text search (R16), similarity (R14, AE4), the
//! folder tree (R22), missing-sample exclusion (AE8), and the 20k-row timing
//! budget (R20, KTD5).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use engine::analyze::tone::Tone;
use engine::analyze::Mono;
use engine::db::{
    AnalysisState, Descriptors, Library, Observation, ObserveOutcome, RootId, RootState, SampleId,
    VECTOR_DIM,
};
use engine::hash::content_hash_bytes;
use engine::search::{Filter, Scope, Sort, SortKey};
use tempfile::TempDir;

struct Fixture {
    _tmp: TempDir,
    lib: Library,
    roots: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("appdata").join("library.db");
    let roots = tmp.path().join("roots");
    std::fs::create_dir_all(&roots).unwrap();
    let lib = Library::open(&db_path).unwrap();
    Fixture {
        _tmp: tmp,
        lib,
        roots,
    }
}

impl Fixture {
    fn root(&self, name: &str) -> RootId {
        let dir = self.roots.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        self.lib.add_root(&dir).unwrap()
    }

    /// Observes a path whose content is `content`; returns its sample id.
    fn add(&self, root: RootId, rel_path: &str, content: &str) -> SampleId {
        match self
            .lib
            .observe(&Observation {
                root,
                rel_path,
                hash: content_hash_bytes(content.as_bytes()),
                mtime: 1,
            })
            .unwrap()
        {
            ObserveOutcome::Added { sample }
            | ObserveOutcome::Duplicate { sample }
            | ObserveOutcome::Moved { sample }
            | ObserveOutcome::Unchanged { sample } => sample,
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    /// Adds a categorized sample with a category and a few descriptors.
    fn add_cat(&self, root: RootId, rel_path: &str, category: &str, bpm: Option<f64>) -> SampleId {
        let id = self.add(root, rel_path, rel_path);
        self.lib
            .set_descriptors(
                id,
                Some(1.5),
                &Descriptors {
                    bpm,
                    key: Some("C".into()),
                    loudness_lufs: Some(-14.0),
                    is_loop: Some(bpm.is_some()),
                    ..Default::default()
                },
            )
            .unwrap();
        self.lib.set_category(id, category, 0.9).unwrap();
        self.lib
            .set_analysis_state(id, AnalysisState::Categorized, None)
            .unwrap();
        id
    }
}

fn unit(axis: usize, scale: f32) -> Vec<f32> {
    let mut v = vec![0.0f32; VECTOR_DIM];
    v[axis] = scale;
    v
}

fn paths(page: &engine::search::Page) -> Vec<&str> {
    page.rows.iter().map(|r| r.rel_path.as_str()).collect()
}

fn ids(page: &engine::search::Page) -> Vec<SampleId> {
    page.rows.iter().map(|r| r.sample_id).collect()
}

#[test]
fn listing_a_subfolder_returns_only_its_descendants() {
    let f = fixture();
    let root = f.root("Packs");
    f.add(root, "Drums/Kicks/k1.wav", "k1");
    f.add(root, "Drums/Kicks/Deep/k2.wav", "k2");
    f.add(root, "Drums/Snares/s1.wav", "s1");
    f.add(root, "Drums Extra/x.wav", "x"); // shares the "Drums" prefix but is a sibling
    f.add(root, "Synths/pad.wav", "pad");

    let page = f
        .lib
        .search(
            &Scope::folder(root, "Drums/Kicks"),
            &Filter::default(),
            Sort::default(),
            0,
            100,
        )
        .unwrap();
    assert_eq!(
        paths(&page),
        vec!["Drums/Kicks/Deep/k2.wav", "Drums/Kicks/k1.wav"]
    );
    assert_eq!(page.total, 2);

    let page = f
        .lib
        .search(
            &Scope::folder(root, "drums"),
            &Filter::default(),
            Sort::default(),
            0,
            100,
        )
        .unwrap();
    assert_eq!(
        page.total, 3,
        "folder prefix is case-insensitive and segment-bounded"
    );

    let page = f
        .lib
        .search(
            &Scope::root(root),
            &Filter::default(),
            Sort::default(),
            0,
            100,
        )
        .unwrap();
    assert_eq!(page.total, 5);
}

#[test]
fn kick_filter_follows_the_producer_to_a_sibling_folder() {
    // AE3: the filter stays applied and the results come only from the new folder.
    let f = fixture();
    let root = f.root("Packs");
    let a_kick = f.add_cat(root, "PackA/kick_a.wav", "kick", None);
    f.add_cat(root, "PackA/snare_a.wav", "snare", None);
    let b_kick = f.add_cat(root, "PackB/kick_b.wav", "kick", None);
    f.add_cat(root, "PackB/hat_b.wav", "hat", None);

    let filter = Filter {
        categories: vec!["kick".into()],
        ..Default::default()
    };
    let in_a = f
        .lib
        .search(
            &Scope::folder(root, "PackA"),
            &filter,
            Sort::default(),
            0,
            100,
        )
        .unwrap();
    assert_eq!(ids(&in_a), vec![a_kick]);

    let in_b = f
        .lib
        .search(
            &Scope::folder(root, "PackB"),
            &filter,
            Sort::default(),
            0,
            100,
        )
        .unwrap();
    assert_eq!(ids(&in_b), vec![b_kick]);
    assert_eq!(in_b.total, 1);
}

#[test]
fn descriptor_filters_and_paging_apply_within_scope() {
    let f = fixture();
    let root = f.root("Packs");
    let slow = f.add_cat(root, "Loops/slow 90 bpm.wav", "loop", Some(90.0));
    let fast = f.add_cat(root, "Loops/fast 140 bpm.wav", "loop", Some(140.0));
    let oneshot = f.add_cat(root, "Loops/hit.wav", "kick", None);
    let corrected = f.add_cat(root, "Loops/mislabeled.wav", "snare", None);
    f.lib.correct_category(corrected, Some("kick")).unwrap();

    let bpm = Filter {
        bpm: Some((100.0, 160.0)),
        ..Default::default()
    };
    let page = f
        .lib
        .search(&Scope::root(root), &bpm, Sort::default(), 0, 100)
        .unwrap();
    assert_eq!(ids(&page), vec![fast]);

    let loops = Filter {
        is_loop: Some(true),
        ..Default::default()
    };
    let page = f
        .lib
        .search(
            &Scope::root(root),
            &loops,
            Sort::new(SortKey::Bpm, true),
            0,
            100,
        )
        .unwrap();
    assert_eq!(ids(&page), vec![fast, slow], "descending bpm sort");

    // The producer's correction wins over the predicted category.
    let kicks = Filter {
        categories: vec!["kick".into()],
        ..Default::default()
    };
    let page = f
        .lib
        .search(&Scope::root(root), &kicks, Sort::default(), 0, 100)
        .unwrap();
    assert_eq!(ids(&page), vec![oneshot, corrected]);
    assert_eq!(page.rows[1].category.as_deref(), Some("kick"));

    let keys = Filter {
        keys: vec!["A".into()],
        ..Default::default()
    };
    let page = f
        .lib
        .search(&Scope::root(root), &keys, Sort::default(), 0, 100)
        .unwrap();
    assert!(page.rows.is_empty());
    assert_eq!(page.total, 0);

    let duration = Filter {
        duration: Some((1.0, 2.0)),
        loudness: Some((-20.0, -10.0)),
        ..Default::default()
    };
    let page = f
        .lib
        .search(&Scope::root(root), &duration, Sort::default(), 1, 2)
        .unwrap();
    assert_eq!(page.total, 4, "total counts every match, not the page");
    assert_eq!(page.rows.len(), 2, "limit applies");
    assert_eq!(paths(&page), vec!["Loops/hit.wav", "Loops/mislabeled.wav"]);
}

#[test]
fn text_search_ands_case_folded_tokens_over_the_path() {
    let f = fixture();
    let root = f.root("Packs");
    let hard = f.add(root, "Drums/Kick_Hard_01.wav", "hard");
    f.add(root, "Drums/Kick_Soft.wav", "soft");
    f.add(root, "Hard/Snare.wav", "snare");
    f.add(root, "Drums/Kick 100%.wav", "percent");

    let query = |text: &str| {
        let filter = Filter {
            text: Some(text.to_string()),
            ..Default::default()
        };
        f.lib
            .search(&Scope::Library, &filter, Sort::default(), 0, 100)
            .unwrap()
    };
    assert_eq!(ids(&query("kick hard")), vec![hard]);
    assert_eq!(ids(&query("HARD kick")), vec![hard]);
    assert_eq!(query("kick").total, 3, "matches file names");
    assert_eq!(query("drums").total, 3, "matches folder names");
    assert_eq!(
        paths(&query("100%")),
        vec!["Drums/Kick 100%.wav"],
        "LIKE metacharacters are literal"
    );
    assert_eq!(
        paths(&query("s_k")),
        Vec::<&str>::new(),
        "underscore is literal too"
    );
    assert_eq!(query("   ").total, 4, "blank text is no filter");
}

#[test]
fn similarity_library_wide_ranks_the_near_duplicate_first_and_skips_the_reference() {
    // AE4: results come from every root and the closest match is first.
    let f = fixture();
    let root_a = f.root("A");
    let root_b = f.root("B");
    let reference = f.add(root_a, "snare.wav", "ref");
    let near = f.add(root_b, "snare_alt.wav", "near");
    let far = f.add(root_a, "kick.wav", "far");
    let unembedded = f.add(root_b, "novec.wav", "novec");
    f.lib.store_vector(reference, &unit(0, 1.0)).unwrap();
    let mut near_v = unit(0, 0.95);
    near_v[1] = 0.05;
    f.lib.store_vector(near, &near_v).unwrap();
    f.lib.store_vector(far, &unit(1, 1.0)).unwrap();

    let result = f
        .lib
        .similar(reference, &Scope::Library, 10)
        .unwrap()
        .expect("reference has a vector");
    let order: Vec<_> = result.neighbors.iter().map(|n| n.sample_id).collect();
    assert_eq!(order, vec![near, far]);
    assert!(result.neighbors[0].distance < result.neighbors[1].distance);
    assert!(!order.contains(&reference), "the reference is excluded");
    assert!(!order.contains(&unembedded));
    assert_eq!(result.excluded_without_vector, 1);

    assert!(
        f.lib
            .similar(unembedded, &Scope::Library, 10)
            .unwrap()
            .is_none(),
        "a reference without a vector yields None"
    );
    assert!(f
        .lib
        .similar(SampleId(9999), &Scope::Library, 10)
        .unwrap()
        .is_none());
}

#[test]
fn similarity_prefers_the_same_tone_length_and_kind_among_equal_vectors() {
    let f = fixture();
    let root = f.root("Hits");
    // A buzz with many overtones, or a hiss.
    let tone = |hz: f32| {
        let mut noise = 1u32;
        let samples = (0..16_000).map(|i| {
            let t = i as f32 / 32_000.0;
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let wave = if hz > 1000.0 {
                noise as f32 / u32::MAX as f32 - 0.5
            } else {
                (t * hz).fract() - 0.5
            };
            (-t / 0.1).exp() * wave
        });
        Tone::of(&Mono {
            sample_rate: 32_000,
            duration_secs: 0.5,
            samples: samples.collect(),
        })
        .unwrap()
    };
    let add = |name: &str, hz: Option<f32>, seconds: f64, is_loop: bool| {
        let id = f.add(root, name, name);
        f.lib.store_vector(id, &unit(0, 1.0)).unwrap();
        let descriptors = Descriptors {
            is_loop: Some(is_loop),
            ..Default::default()
        };
        f.lib
            .set_descriptors(id, Some(seconds), &descriptors)
            .unwrap();
        if let Some(hz) = hz {
            f.lib.store_tones(&[(id, tone(hz))]).unwrap();
        }
        id
    };
    // The best match comes last, so that the order of adding does not decide.
    let bright = add("bright.wav", Some(5000.0), 0.5, false);
    let not_known = add("old.wav", None, 0.5, false);
    let a_loop = add("loop.wav", Some(200.0), 1.0, true);
    let long = add("long.wav", Some(200.0), 4.0, false);
    let same = add("same.wav", Some(205.0), 0.5, false);
    let reference = add("ref.wav", Some(200.0), 0.5, false);

    let found = f.lib.similar(reference, &Scope::Library, 10).unwrap();
    let neighbors = found.unwrap().neighbors;
    let order: Vec<_> = neighbors.iter().map(|n| n.sample_id).collect();
    assert_eq!(order[..3], [same, long, a_loop]);
    assert!(order[3..].contains(&bright) && order[3..].contains(&not_known));
    assert!(neighbors[0].distance < 0.05, "{:?}", neighbors[0]);

    // A tone needs a vector.
    let bare = f.add(root, "bare.wav", "bare");
    f.lib.store_tones(&[(bare, tone(200.0))]).unwrap();
    assert_eq!(f.lib.samples_without_tone(root).unwrap(), []);
}

/// 0.4.0 opens a newer library too, and stores vectors without a row in `tones`.
#[test]
fn sounds_added_by_an_older_version_are_found_and_get_their_tone() {
    let f = fixture();
    let root = f.root("Hits");
    let (a, b) = (f.add(root, "a.wav", "a"), f.add(root, "b.wav", "b"));
    for id in [a, b] {
        f.lib.store_vector(id, &unit(0, 1.0)).unwrap();
        f.lib
            .set_analysis_state(id, AnalysisState::Embedded, None)
            .unwrap();
    }
    let db = rusqlite::Connection::open(f._tmp.path().join("appdata/library.db")).unwrap();
    db.execute("DELETE FROM tones", []).unwrap();

    let found = f.lib.similar(a, &Scope::Library, 10).unwrap().unwrap();
    assert_eq!(found.neighbors.len(), 1);
    let without: Vec<_> = f.lib.samples_without_tone(root).unwrap();
    assert_eq!(without.iter().map(|s| s.0).collect::<Vec<_>>(), [a, b]);
    let silence = Mono {
        sample_rate: 32_000,
        duration_secs: 0.0,
        samples: vec![],
    };
    let tone = Tone::of(&silence).unwrap();
    f.lib.store_tones(&[(a, tone), (b, tone)]).unwrap();
    assert_eq!(f.lib.samples_without_tone(root).unwrap(), []);
}

#[test]
fn similarity_in_a_folder_scope_returns_nothing_from_other_folders() {
    let f = fixture();
    let root = f.root("Packs");
    let reference = f.add(root, "Kicks/ref.wav", "ref");
    let same_folder = f.add(root, "Kicks/Sub/near.wav", "near");
    let other_folder = f.add(root, "Snares/closest.wav", "closest");
    f.lib.store_vector(reference, &unit(0, 1.0)).unwrap();
    f.lib.store_vector(same_folder, &unit(1, 1.0)).unwrap();
    f.lib.store_vector(other_folder, &unit(0, 0.99)).unwrap();

    let result = f
        .lib
        .similar(reference, &Scope::folder(root, "Kicks"), 10)
        .unwrap()
        .unwrap();
    let order: Vec<_> = result.neighbors.iter().map(|n| n.sample_id).collect();
    assert_eq!(order, vec![same_folder]);

    // The reference may live outside the scope; the scope still applies.
    let result = f
        .lib
        .similar(reference, &Scope::folder(root, "Snares"), 10)
        .unwrap()
        .unwrap();
    let order: Vec<_> = result.neighbors.iter().map(|n| n.sample_id).collect();
    assert_eq!(order, vec![other_folder]);

    // k caps the result.
    let result = f
        .lib
        .similar(reference, &Scope::root(root), 1)
        .unwrap()
        .unwrap();
    assert_eq!(result.neighbors.len(), 1);
    assert_eq!(result.neighbors[0].sample_id, other_folder);
}

#[test]
fn missing_samples_never_appear_in_listing_or_similarity() {
    // AE8: a sample deleted on disk is hidden from results.
    let f = fixture();
    let root = f.root("Packs");
    let reference = f.add(root, "ref.wav", "ref");
    let kept = f.add(root, "kept.wav", "kept");
    let gone = f.add(root, "gone.wav", "gone");
    f.lib.store_vector(reference, &unit(0, 1.0)).unwrap();
    f.lib.store_vector(kept, &unit(1, 1.0)).unwrap();
    f.lib.store_vector(gone, &unit(0, 0.99)).unwrap();
    f.lib.mark_path_missing(root, "gone.wav").unwrap();

    let page = f
        .lib
        .search(
            &Scope::root(root),
            &Filter::default(),
            Sort::default(),
            0,
            100,
        )
        .unwrap();
    assert_eq!(ids(&page), vec![kept, reference]);

    let text = Filter {
        text: Some("gone".into()),
        ..Default::default()
    };
    let page = f
        .lib
        .search(&Scope::Library, &text, Sort::default(), 0, 100)
        .unwrap();
    assert_eq!(page.total, 0);

    let result = f
        .lib
        .similar(reference, &Scope::Library, 10)
        .unwrap()
        .unwrap();
    let order: Vec<_> = result.neighbors.iter().map(|n| n.sample_id).collect();
    assert_eq!(order, vec![kept]);
    assert_eq!(result.excluded_without_vector, 0);

    // Asking for missing samples explicitly shows them.
    let missing = Filter {
        analysis_states: vec![AnalysisState::Missing],
        ..Default::default()
    };
    let page = f
        .lib
        .search(&Scope::root(root), &missing, Sort::default(), 0, 100)
        .unwrap();
    assert_eq!(ids(&page), vec![gone]);
    assert_eq!(page.rows[0].analysis_state, AnalysisState::Missing);
}

#[test]
fn identical_files_collapse_into_one_similarity_result() {
    let f = fixture();
    let root = f.root("Packs");
    let reference = f.add(root, "ref.wav", "ref");
    let dup = f.add(root, "A/clap.wav", "same bytes");
    let dup_again = f.add(root, "B/clap copy.wav", "same bytes");
    assert_eq!(dup, dup_again, "same content shares one sample row");
    f.lib.store_vector(reference, &unit(0, 1.0)).unwrap();
    f.lib.store_vector(dup, &unit(0, 0.9)).unwrap();

    let result = f
        .lib
        .similar(reference, &Scope::Library, 10)
        .unwrap()
        .unwrap();
    assert_eq!(result.neighbors.len(), 1);
    assert_eq!(result.neighbors[0].sample_id, dup);
    assert_eq!(result.excluded_without_vector, 0);

    // Listing still shows both files.
    let page = f
        .lib
        .search(
            &Scope::root(root),
            &Filter::default(),
            Sort::default(),
            0,
            100,
        )
        .unwrap();
    assert_eq!(page.total, 3);
}

#[test]
fn samples_by_ids_returns_known_ids_ascending_and_nothing_for_empty_input() {
    let f = fixture();
    let root = f.root("lib");
    let a = f.add(root, "a.wav", "a");
    let b = f.add(root, "b.wav", "b");
    let c = f.add(root, "c.wav", "c");
    f.add(root, "c-copy.wav", "c"); // duplicate content: a second path on `c`

    assert!(f.lib.samples_by_ids(&[]).unwrap().is_empty());
    assert!(f.lib.paths_for_samples(&[]).unwrap().is_empty());

    let unknown = SampleId(c.0 + 1000);
    let got = f.lib.samples_by_ids(&[c, a, c, unknown]).unwrap();
    assert_eq!(got.iter().map(|s| s.id).collect::<Vec<_>>(), vec![a, c]);
    assert!(!got.iter().any(|s| s.id == b));

    let paths = f.lib.paths_for_samples(&[c, a]).unwrap();
    let mut expected = f.lib.paths_for_sample(a).unwrap();
    expected.extend(f.lib.paths_for_sample(c).unwrap());
    assert_eq!(paths, expected);
    assert_eq!(paths.iter().filter(|p| p.sample_id == c).count(), 2);
}

#[test]
fn folder_tree_reports_children_with_sample_and_state_counts() {
    let f = fixture();
    let root = f.root("Packs");
    let k1 = f.add(root, "Drums/Kicks/k1.wav", "k1");
    f.add(root, "Drums/Kicks/Deep/k2.wav", "k2");
    f.add(root, "Drums/Snares/s1.wav", "s1");
    f.add(root, "Drums/loose.wav", "loose");
    f.add(root, "Synths/pad.wav", "pad");
    f.add(root, "top.wav", "top");
    f.lib
        .set_analysis_state(k1, AnalysisState::Categorized, None)
        .unwrap();
    f.lib
        .mark_path_missing(root, "Drums/Snares/s1.wav")
        .unwrap();

    let top = f.lib.folder_tree(root, None).unwrap();
    let names: Vec<_> = top.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["Drums", "Synths"],
        "files at the level are not folders"
    );
    let drums = &top[0];
    assert_eq!(drums.path, "Drums");
    assert_eq!(drums.sample_count, 4, "descendants, missing included");
    assert_eq!(drums.state_count(AnalysisState::Categorized), 1);
    assert_eq!(drums.state_count(AnalysisState::Listed), 2);
    assert_eq!(drums.state_count(AnalysisState::Missing), 1);
    assert_eq!(top[1].sample_count, 1);

    let under_drums = f.lib.folder_tree(root, Some("drums")).unwrap();
    let names: Vec<_> = under_drums.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(names, vec!["Kicks", "Snares"]);
    assert_eq!(under_drums[0].path, "Drums/Kicks");
    assert_eq!(under_drums[0].sample_count, 2);
    assert_eq!(under_drums[1].state_count(AnalysisState::Missing), 1);

    assert!(f.lib.folder_tree(root, Some("Synths")).unwrap().is_empty());
    assert!(f.lib.folder_tree(root, Some("Nope")).unwrap().is_empty());
}

/// The BPM of a listing is the one the player shows, never the detected one.
#[test]
fn bpm_sort_and_filter_use_the_tempo_of_each_path() {
    let f = fixture();
    let root = f.root("Packs");
    let add = |path: &str, content: &str, duration: Option<f64>, is_loop: Option<bool>| {
        let id = f.add(root, path, content);
        let descriptors = Descriptors {
            bpm: Some(111.0),
            is_loop,
            ..Default::default()
        };
        f.lib.set_descriptors(id, duration, &descriptors).unwrap();
        id
    };
    // One sample under three paths, each with a tempo of its own.
    let copied = add("a 90 bpm.wav", "copied", Some(4.0), Some(true));
    add("b.wav", "copied", Some(4.0), Some(true));
    add("Loops 174 BPM/c.wav", "copied", Some(4.0), Some(true));
    // 130.0043 BPM from the length, shown as 130 like the name of the next.
    add("z.wav", "z", Some(480.0 / 130.0043), Some(true));
    add("d 130bpm.wav", "d", None, Some(true));
    let one_shot = add("e 130 bpm one-shot.wav", "e", Some(4.0), Some(false));
    add("f 130 bpm unknown.wav", "f", Some(4.0), None);
    let long = add("g.wav", "g", Some(3600.0), Some(true));

    let list = |bpm: Option<(f64, f64)>, sort: Sort| -> Vec<String> {
        let filter = Filter {
            bpm,
            ..Default::default()
        };
        let search = |offset, limit| {
            f.lib
                .search(&Scope::Library, &filter, sort, offset, limit)
                .unwrap()
        };
        let all = search(0, 100);
        assert_eq!(all.total, all.rows.len());
        for (i, row) in all.rows.iter().enumerate() {
            let page = search(i, 1);
            assert_eq!((&page.rows[0], page.total), (row, all.total));
        }
        let everything = f
            .lib
            .search(&Scope::Library, &Filter::default(), sort, 0, 100)
            .unwrap();
        let key = |r: &engine::search::SampleRow| (r.root_id, r.rel_path.clone());
        let asked: Vec<_> = everything.rows.iter().map(key).collect();
        let listed = engine::search::listed(&f.lib, &Scope::Library, &filter, &asked).unwrap();
        assert_eq!(listed, all.rows.iter().map(key).collect());
        all.rows.into_iter().map(|r| r.rel_path).collect()
    };
    let by_bpm = |descending| Sort::new(SortKey::Bpm, descending);
    let without = ["e 130 bpm one-shot.wav", "f 130 bpm unknown.wav", "g.wav"];
    let (a, b, c) = ("a 90 bpm.wav", "b.wav", "Loops 174 BPM/c.wav");
    let (d, z) = ("d 130bpm.wav", "z.wav");

    // Equal as shown, so by path; without a tempo last, both ways.
    let (up, down) = ([a, b, d, z, c], [c, d, z, b, a]);
    assert_eq!(list(None, by_bpm(false)), [&up[..], &without].concat());
    assert_eq!(list(None, by_bpm(true)), [&down[..], &without].concat());

    let sort = Sort::default();
    assert_eq!(list(Some((130.0, 130.0)), sort), [d, z]);
    assert_eq!(list(Some((120.0, 130.0)), by_bpm(true)), [d, z, b]);
    assert_eq!(list(Some((0.0, 10_000.0)), sort), [a, b, d, c, z]);
    assert!(list(Some((111.0, 111.0)), sort).is_empty(), "the detected");
    assert!(list(Some((130.01, 131.0)), sort).is_empty());

    // The owner's choice counts for every copy, also without another tempo.
    f.lib.correct_bpm(copied, Some(65.0)).unwrap();
    f.lib.correct_bpm(long, Some(46.25)).unwrap();
    assert_eq!(list(Some((65.0, 65.0)), sort), [a, b, c]);
    assert_eq!(list(Some((46.3, 46.3)), sort), ["g.wav"]);
    assert_eq!(list(None, by_bpm(false))[..5], ["g.wav", a, b, c, d]);
    f.lib.correct_bpm(copied, None).unwrap();
    assert_eq!(list(Some((65.0, 180.0)), sort), [a, b, d, c, z]);
    // So does the choice for a one-shot.
    f.lib.correct_bpm(one_shot, Some(70.0)).unwrap();
    assert_eq!(list(Some((70.0, 70.0)), sort), ["e 130 bpm one-shot.wav"]);
}

/// R20 / KTD5: on a generated 20k-row library, listing, filtering, text
/// search, and similarity each answer in under 50 ms. The threshold is only
/// asserted in release builds (or with `SEARCH_BENCH_ASSERT=1`); debug builds
/// print the timings.
#[test]
fn twenty_thousand_rows_answer_under_fifty_milliseconds() {
    const N: usize = 20_000;
    let f = fixture();
    let root_a = f.root("A");
    let root_b = f.root("B");
    let categories = ["kick", "snare", "hat", "clap", "bass", "pad", "lead", "fx"];
    let folders = ["Drums", "Bass", "Synths", "FX", "Vocals"];
    let keys = ["C", "D", "E", "F", "G", "A", "B"];
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut rng = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };

    // Bulk-load through a second connection so 20k samples and vectors land in
    // one transaction; sqlite-vec is an auto extension once a Library opened.
    let started = Instant::now();
    {
        let mut conn = rusqlite::Connection::open(f.lib.path()).unwrap();
        let tx = conn.transaction().unwrap();
        {
            let mut sample = tx
                .prepare(
                    "INSERT INTO samples (content_hash, size, duration, analysis_state, bpm, key, \
                     loudness_lufs, is_loop, category, category_confidence) \
                     VALUES (?1, ?2, ?3, 'categorized', ?4, ?5, ?6, ?7, ?8, 0.8)",
                )
                .unwrap();
            let mut path = tx
                .prepare(
                    "INSERT INTO paths (sample_id, root_id, rel_path, rel_path_key, mtime, present) \
                     VALUES (?1, ?2, ?3, ?4, 1, 1)",
                )
                .unwrap();
            let mut vec = tx
                .prepare("INSERT INTO vec_samples (rowid, embedding) VALUES (?1, ?2)")
                .unwrap();
            let mut tone = tx
                .prepare("INSERT INTO tones (sample_id, common, tone) VALUES (?1, ?2, ?3)")
                .unwrap();
            for i in 0..N {
                let r = rng();
                let category = categories[(r % 8) as usize];
                let folder = folders[((r >> 8) % 5) as usize];
                let sub = (r >> 16) % 40;
                let bpm = 60.0 + ((r >> 24) % 140) as f64;
                let key = keys[((r >> 32) % 7) as usize];
                let rel = format!("{folder}/Pack{sub:02}/{category}_{i:05}.wav");
                sample
                    .execute(rusqlite::params![
                        format!("{i}:{i:064x}"),
                        1000 + i as i64,
                        0.5 + (i % 50) as f64 / 10.0,
                        bpm,
                        key,
                        -30.0 + (i % 25) as f64,
                        (i % 3 == 0) as i64,
                        category,
                    ])
                    .unwrap();
                let id = tx.last_insert_rowid();
                let root = if i % 2 == 0 { root_a } else { root_b };
                path.execute(rusqlite::params![
                    id,
                    root.0,
                    &rel,
                    engine::path::fold_key(&rel)
                ])
                .unwrap();
                let bytes: Vec<u8> = (0..VECTOR_DIM)
                    .flat_map(|_| {
                        let v = ((rng() % 2001) as f32 / 1000.0) - 1.0;
                        v.to_ne_bytes()
                    })
                    .collect();
                vec.execute(rusqlite::params![id, bytes]).unwrap();
                let bytes: Vec<u8> = (0..32).flat_map(|_| rng().to_le_bytes()).collect();
                tone.execute(rusqlite::params![i as i64 + 1, 0.1, bytes])
                    .unwrap();
            }
        }
        tx.commit().unwrap();
    }
    eprintln!("bulk load of {N} rows: {:?}", started.elapsed());
    assert_eq!(f.lib.sample_count().unwrap(), N as u64);

    let time = |name: &str, run: &dyn Fn()| -> Duration {
        run(); // warm the page cache and statement
        let mut best = Duration::MAX;
        for _ in 0..5 {
            let t = Instant::now();
            run();
            best = best.min(t.elapsed());
        }
        eprintln!("{name}: {best:?}");
        best
    };

    let listing = time("listing", &|| {
        let page = f
            .lib
            .search(
                &Scope::folder(root_a, "Drums"),
                &Filter::default(),
                Sort::default(),
                200,
                100,
            )
            .unwrap();
        assert_eq!(page.rows.len(), 100);
        assert!(page.total > 1000);
    });
    let filtering = time("filtering", &|| {
        let filter = Filter {
            categories: vec!["kick".into(), "snare".into()],
            bpm: Some((100.0, 130.0)),
            is_loop: Some(true),
            keys: vec!["C".into(), "G".into()],
            ..Default::default()
        };
        let page = f
            .lib
            .search(
                &Scope::root(root_b),
                &filter,
                Sort::new(SortKey::Bpm, false),
                0,
                100,
            )
            .unwrap();
        assert!(!page.rows.is_empty());
    });
    let text = time("text search", &|| {
        let filter = Filter {
            text: Some("pack07 kick".into()),
            ..Default::default()
        };
        let page = f
            .lib
            .search(&Scope::Library, &filter, Sort::default(), 0, 100)
            .unwrap();
        assert!(!page.rows.is_empty());
    });
    let similarity = time("similarity (library)", &|| {
        let result = f
            .lib
            .similar(SampleId(1), &Scope::Library, 20)
            .unwrap()
            .unwrap();
        assert_eq!(result.neighbors.len(), 20);
        assert_eq!(result.excluded_without_vector, 0);
    });
    let scoped = time("similarity (folder)", &|| {
        let result = f
            .lib
            .similar(SampleId(1), &Scope::folder(root_b, "Synths"), 20)
            .unwrap()
            .unwrap();
        assert_eq!(result.neighbors.len(), 20);
    });
    let tree = time("folder tree", &|| {
        let nodes = f.lib.folder_tree(root_a, Some("Drums")).unwrap();
        assert_eq!(nodes.len(), 40);
    });

    let assert_budget =
        !cfg!(debug_assertions) || std::env::var_os("SEARCH_BENCH_ASSERT").is_some();
    if assert_budget {
        let budget = Duration::from_millis(50);
        for (name, took) in [
            ("listing", listing),
            ("filtering", filtering),
            ("text search", text),
            ("similarity (library)", similarity),
            ("similarity (folder)", scoped),
            ("folder tree", tree),
        ] {
            assert!(took < budget, "{name} took {took:?}, budget is {budget:?}");
        }
    } else {
        eprintln!("debug build: timing budget not asserted");
    }
}

#[test]
fn offline_roots_are_hidden_until_they_return_and_the_other_copy_is_used() {
    let f = fixture();
    let usb = f.root("Usb");
    let disk = f.root("Disk");
    let only_usb = f.add_cat(usb, "Drums/only usb.wav", "kick", None);
    let both = f.add_cat(usb, "Drums/both.wav", "kick", None);
    assert_eq!(f.add(disk, "Copies/both.wav", "Drums/both.wav"), both);
    let reference = f.add_cat(disk, "reference.wav", "kick", None);
    for (id, axis) in [(only_usb, 0), (both, 1), (reference, 0)] {
        f.lib.store_vector(id, &unit(axis, 1.0)).unwrap();
    }
    f.lib.correct_category(only_usb, Some("snare")).unwrap();

    let list = |scope: &Scope, filter: &Filter| {
        let page = f.lib.search(scope, filter, Sort::default(), 0, 10).unwrap();
        assert_eq!(page.total, page.rows.len());
        ids(&page)
    };
    let everything = Filter {
        analysis_states: vec![AnalysisState::Categorized, AnalysisState::Missing],
        ..Default::default()
    };
    let similar = || -> Vec<SampleId> {
        let found = f.lib.similar(reference, &Scope::Library, 10).unwrap();
        let hits = found.unwrap().neighbors;
        hits.iter().map(|h| h.sample_id).collect()
    };
    let done = |root: RootId| {
        let progress = f.lib.analysis_progress().unwrap();
        progress.iter().find(|p| p.root == root).unwrap().done
    };
    let before = list(&Scope::Library, &Filter::default());
    assert_eq!(before, [both, both, only_usb, reference]);
    assert_eq!(similar(), [only_usb, both]);
    assert_eq!(done(usb), 2);

    f.lib.set_root_state(usb, RootState::Offline).unwrap();
    for filter in [&Filter::default(), &everything] {
        assert_eq!(list(&Scope::Library, filter), [both, reference]);
        assert!(list(&Scope::root(usb), filter).is_empty());
    }
    assert!(f.lib.folder_tree(usb, None).unwrap().is_empty());
    assert_eq!(similar(), [both]);
    assert_eq!((done(usb), done(disk)), (0, 2));
    // Preview, drag and analysis use the first present path.
    assert_eq!(f.lib.paths_for_sample(both).unwrap()[0].root_id, disk);
    assert_eq!(f.lib.paths_for_samples(&[both]).unwrap()[0].root_id, disk);
    let hidden = f.lib.get_sample(only_usb).unwrap().unwrap();
    assert_eq!(hidden.analysis_state, AnalysisState::Categorized);
    assert_eq!(hidden.corrected_category.as_deref(), Some("snare"));
    assert!(f.lib.get_vector(only_usb).unwrap().is_some());

    f.lib.set_root_state(usb, RootState::Available).unwrap();
    assert_eq!(list(&Scope::Library, &Filter::default()), before);
    assert_eq!(similar(), [only_usb, both]);
}

/// v0.1.0 could store the vector of a damaged file as NaN.
#[test]
fn a_nan_vector_neither_breaks_nor_distorts_similarity() {
    let f = fixture();
    let root = f.root("Packs");
    // The lowest id: sqlite-vec would rank it first and keep it there.
    let bad = f.add(root, "bad.wav", "bad");
    f.lib.store_vector(bad, &[f32::NAN; VECTOR_DIM]).unwrap();
    let good: Vec<SampleId> = (0..20)
        .map(|i| {
            let id = f.add(root, &format!("{i:02}.wav"), &i.to_string());
            f.lib.store_vector(id, &unit(0, 1.0 + i as f32)).unwrap();
            id
        })
        .collect();

    let k = 50;
    let hits = f.lib.similar(good[0], &Scope::Library, k).unwrap().unwrap();
    assert_eq!(hits.neighbors.len(), 19, "at worst it is skipped");
    let of_bad = f.lib.similar(bad, &Scope::Library, 5).unwrap();
    assert!(of_bad.is_none(), "as if it had no vector");

    // Opening a library of v0.1.0 (schema 5) removes it before any search.
    rusqlite::Connection::open(f.lib.path())
        .unwrap()
        .execute_batch(
            "UPDATE schema_version SET version = 5;
             ALTER TABLE samples DROP COLUMN corrected_bpm;",
        )
        .unwrap();
    let lib = Library::open(f.lib.path()).unwrap();
    assert!(lib.get_vector(bad).unwrap().is_none());
    for k in [3, 10, 50] {
        let result = lib.similar(good[0], &Scope::Library, k).unwrap().unwrap();
        let found: Vec<_> = result.neighbors.iter().map(|n| n.sample_id).collect();
        assert_eq!(found, good[1..=k.min(19)], "k = {k}");
    }
}
