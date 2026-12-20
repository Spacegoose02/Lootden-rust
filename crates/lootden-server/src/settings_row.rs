//! A JSON value in the `settings` table under its key, the way the TS stores read and write
//! them (`json(row?.value, fallback)` and an upsert).

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// The stored value, or `{}` when it's missing or not JSON.
pub fn load(conn: &Connection, key: &str) -> Value {
    conn.query_row("SELECT value FROM settings WHERE key = ?", [key], |r| {
        r.get::<_, String>(0)
    })
    .optional()
    .ok()
    .flatten()
    .and_then(|v| serde_json::from_str(&v).ok())
    .unwrap_or_else(|| Value::Object(Default::default()))
}

/// Like [`load`], for values that are lists (`[]` when missing).
pub fn load_list(conn: &Connection, key: &str) -> Vec<Value> {
    match load(conn, key) {
        Value::Array(a) => a,
        _ => Vec::new(),
    }
}

pub fn save(conn: &Connection, key: &str, value: &Value) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value.to_string()],
    )?;
    Ok(())
}
