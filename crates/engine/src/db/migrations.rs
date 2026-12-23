//! Minimal forward-only migrations. Each entry in `MIGRATIONS` is a SQL batch;
//! its 1-based index is the schema version it brings the database to. The
//! current version is kept in `schema_version` (a single-row table).

use rusqlite::{Connection, OptionalExtension};

use super::Result;

/// Ordered SQL batches; `MIGRATIONS[n - 1]` upgrades the schema to version `n`.
const MIGRATIONS: &[&str] = &[
    include_str!("schema.sql"),
    include_str!("schema_v2_category_head.sql"), // category head
    include_str!("schema_v3_retry_decode_failures.sql"), // re-list fixed decode failures
    include_str!("schema_v4_paths_by_key.sql"),  // index for the path-sorted listing
    include_str!("schema_v5_head_coverage.sql"), // when to retrain the category head
];

/// The schema version this build of the engine expects.
pub const CURRENT_VERSION: i64 = MIGRATIONS.len() as i64;

/// Applies every migration newer than the database's recorded version.
pub fn migrate(conn: &mut Connection) -> Result<()> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);")?;
    let current = current_version(conn)?;
    for (index, sql) in MIGRATIONS.iter().enumerate() {
        let target = index as i64 + 1;
        if target <= current {
            continue;
        }
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute("DELETE FROM schema_version", [])?;
        tx.execute("INSERT INTO schema_version (version) VALUES (?1)", [target])?;
        tx.commit()?;
    }
    Ok(())
}

/// The schema version recorded in the database; 0 for a fresh file.
pub fn current_version(conn: &Connection) -> Result<i64> {
    let version: Option<i64> = conn
        .query_row("SELECT version FROM schema_version LIMIT 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(version.unwrap_or(0))
}
