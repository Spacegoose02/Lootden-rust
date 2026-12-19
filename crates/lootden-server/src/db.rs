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
    Ok(())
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
