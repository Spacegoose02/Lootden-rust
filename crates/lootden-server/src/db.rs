//! The LootDen SQLite database: the same file and schema as the TypeScript server.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;

include!(concat!(env!("OUT_DIR"), "/migrations.rs"));

/// Opens (creating if needed) the database at `file` and brings its schema up to date.
pub fn open(file: &Path) -> Result<Connection> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut conn = Connection::open(file).with_context(|| format!("opening {}", file.display()))?;
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    prepare(&mut conn)?;
    Ok(conn)
}

/// An empty database in memory, migrated: for tests and demos.
pub fn open_in_memory() -> Result<Connection> {
    let mut conn = Connection::open_in_memory()?;
    prepare(&mut conn)?;
    Ok(conn)
}

fn prepare(conn: &mut Connection) -> Result<()> {
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    migrate(conn)?;
    count_library_changes(conn)?;
    Ok(())
}

/// The tables the library's views are built from.
const LIBRARY_TABLES: [&str; 3] = ["games", "metadata", "game_updates"];

/// Counts writes to the library's tables in `temp.library_changes`, so the cached views are
/// rebuilt only when those change and not on every signed-in request (which touches its
/// session). TEMP objects live in this connection only: the database file and its schema stay
/// exactly as the TS server expects.
fn count_library_changes(conn: &Connection) -> Result<()> {
    let mut sql = String::from(
        "CREATE TEMP TABLE IF NOT EXISTS library_changes (n INTEGER NOT NULL);
         INSERT INTO temp.library_changes SELECT 0 WHERE NOT EXISTS (SELECT 1 FROM temp.library_changes);",
    );
    for table in LIBRARY_TABLES {
        for op in ["INSERT", "UPDATE", "DELETE"] {
            sql.push_str(&format!(
                "CREATE TEMP TRIGGER IF NOT EXISTS library_changes_{table}_{op} AFTER {op} ON main.{table}
                 BEGIN UPDATE temp.library_changes SET n = n + 1; END;"
            ));
        }
    }
    conn.execute_batch(&sql)?;
    Ok(())
}

/// How many times the library's tables have changed on this connection; falls back to every
/// change on a connection that wasn't opened through [`open`] / [`open_in_memory`].
pub fn library_changes(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT n FROM temp.library_changes", [], |r| r.get(0))
        .or_else(|_| conn.query_row("SELECT total_changes()", [], |r| r.get(0)))
}

/// The schema version: how many migrations have run.
pub fn schema_version(conn: &Connection) -> Result<u32> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get(0))?)
}

/// Runs the migrations this database hasn't had yet, each in its own transaction.
pub fn migrate(conn: &mut Connection) -> Result<u32> {
    let from = schema_version(conn)? as usize;
    if from > MIGRATIONS.len() {
        tracing::warn!(
            "the database is at schema {from}, newer than this server knows ({}); reading it anyway",
            MIGRATIONS.len()
        );
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(from) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql).with_context(|| format!("migration {}", i + 1))?;
        tx.pragma_update(None, "user_version", (i + 1) as u32)?;
        tx.commit()?;
    }
    schema_version(conn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_library_writes_count_as_library_changes() {
        let conn = open_in_memory().unwrap();
        let start = library_changes(&conn).unwrap();
        // A signed-in request touches its session: that must not rebuild the library's views.
        conn.execute(
            "INSERT INTO settings (key, value) VALUES ('x', '1') ON CONFLICT(key) DO UPDATE SET value = '2'",
            [],
        )
        .unwrap();
        assert_eq!(library_changes(&conn).unwrap(), start);
        conn.execute(
            "INSERT INTO games (id, source, added_at) VALUES ('g', 'G.zip', '2026-01-01T00:00:00.000Z')",
            [],
        )
        .unwrap();
        conn.execute("UPDATE games SET title_override = 'T' WHERE id = 'g'", [])
            .unwrap();
        assert_eq!(library_changes(&conn).unwrap(), start + 2);
        // The database file gets no new objects: they are all TEMP.
        let main: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM main.sqlite_master WHERE name LIKE 'library_changes%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(main, 0);
    }
}
