//! Checks that hot statements use their indexes on a database without planner
//! statistics, which is what the app has: it never runs `ANALYZE`.

use super::{queries, Library};

/// The `EXPLAIN QUERY PLAN` lines of `sql`, which takes a root id and a key.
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
