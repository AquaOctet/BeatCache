//! Checks that hot statements use their indexes on a database without planner
//! statistics, which is what the app has: it never runs `ANALYZE`.

use super::{queries, Library};
use crate::search::{Filter, Scope, Sort};

/// The `EXPLAIN QUERY PLAN` lines of `sql`, which takes two values.
fn plan(lib: &Library, sql: &str) -> Vec<String> {
    lib.read(|c| {
        let mut stmt = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
        let rows = stmt.query_map(rusqlite::params![1, "drums/kick.wav"], |r| r.get(3))?;
        Ok(rows.collect::<Result<_, _>>()?)
    })
    .unwrap()
}

#[test]
fn a_changed_file_is_looked_up_by_root_and_key() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = Library::open(&tmp.path().join("library.db")).unwrap();
    let sql = queries::paths_in_scope_sql("drums/kick.wav");
    let check = || {
        let plan = plan(&lib, &sql);
        let paths: Vec<_> = plan
            .iter()
            .filter(|step| step.starts_with("SEARCH p ") || step.starts_with("SCAN p"))
            .collect();
        assert_eq!(paths.len(), 2, "the path itself, then the range: {plan:?}");
        assert!(
            paths[0].ends_with("(root_id=? AND rel_path_key=?)"),
            "{plan:?}"
        );
        assert!(
            paths[1].ends_with("(root_id=? AND rel_path_key>? AND rel_path_key<?)"),
            "{plan:?}"
        );
    };
    check();
    // Statistics, should a later version gather them, must not change it.
    lib.with(|c| Ok(c.execute_batch("ANALYZE")?)).unwrap();
    check();
}

/// The tempo of every path in the library is a cost only those pay who ask.
#[test]
fn only_a_listing_by_bpm_works_out_tempos() {
    use crate::search::SortKey;
    let sql = |filter: &Filter, key| {
        let w = queries::listing_conditions(&Scope::Library, filter);
        queries::listing_sql(&w, Sort::new(key, false))
    };
    let others = Filter {
        categories: vec!["loop".into()],
        is_loop: Some(true),
        keys: vec!["C".into()],
        duration: Some((0.0, 1.0)),
        loudness: Some((-20.0, 0.0)),
        text: Some("bpm".into()),
        ..Default::default()
    };
    for key in [
        SortKey::Path,
        SortKey::Name,
        SortKey::Duration,
        SortKey::Loudness,
        SortKey::Category,
        SortKey::AnalysisState,
    ] {
        assert!(!sql(&others, key).contains("shown_bpm"), "{key:?}");
    }
    assert!(sql(&others, SortKey::Bpm).contains("shown_bpm"));
    let by_bpm = Filter {
        bpm: Some((100.0, 130.0)),
        ..Default::default()
    };
    assert!(sql(&by_bpm, SortKey::Path).contains("shown_bpm"));
}

#[test]
fn the_default_listing_walks_the_path_index_without_sorting() {
    let tmp = tempfile::tempdir().unwrap();
    let lib = Library::open(&tmp.path().join("library.db")).unwrap();
    let everything = queries::listing_conditions(&Scope::Library, &Filter::default());
    let sql = queries::listing_sql(&everything, Sort::default());
    let plan = plan(&lib, &sql);
    assert!(
        plan.iter().any(|s| s == "SCAN p USING INDEX paths_by_key"),
        "{plan:?}"
    );
    assert!(!plan.iter().any(|s| s.contains("TEMP B-TREE")), "{plan:?}");
}
