//! Per-player save backups: zips the clients upload, kept in `<data>/saves/<user>/<game>/`.
//! Only the player who uploaded a backup can list, download or delete it.
//! Port of packages/server/src/saves/store.ts.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use fancy_regex::Regex;
use futures_util::StreamExt;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use tokio::io::AsyncWriteExt;

/// How many backups each player keeps per game; older ones are deleted on upload.
pub const KEEP_SAVES: i64 = 10;
/// Saves are small; anything bigger is almost certainly the wrong folder.
pub const MAX_SAVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// A save backup a player uploaded for one game (TS `SaveBackup`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveBackup {
    pub id: i64,
    pub game_id: String,
    pub created_at: String,
    pub size: i64,
    pub device: Option<String>,
    pub runner: Option<String>,
}

struct Row {
    backup: SaveBackup,
    file: String,
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    Ok(Row {
        backup: SaveBackup {
            id: r.get("id")?,
            game_id: r.get("game_id")?,
            created_at: r.get("created_at")?,
            size: r.get("size")?,
            device: r.get("device")?,
            runner: r.get("runner")?,
        },
        file: r.get("file")?,
    })
}

pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("saves")
}

pub fn list(conn: &Connection, user_id: i64, game_id: &str) -> rusqlite::Result<Vec<SaveBackup>> {
    let mut st =
        conn.prepare("SELECT * FROM saves WHERE user_id = ? AND game_id = ? ORDER BY created_at DESC, id DESC")?;
    st.query_map(params![user_id, game_id], row)?
        .map(|r| r.map(|r| r.backup))
        .collect()
}

/// Every game this player has backups for, newest first (save states don't count).
pub fn latest_per_game(conn: &Connection, user_id: i64) -> rusqlite::Result<Vec<SaveBackup>> {
    let mut st = conn.prepare(
        "SELECT * FROM saves WHERE id IN (SELECT MAX(id) FROM saves WHERE user_id = ? AND (runner IS NULL OR runner NOT LIKE 'state:%') GROUP BY game_id) ORDER BY created_at DESC",
    )?;
    st.query_map([user_id], row)?.map(|r| r.map(|r| r.backup)).collect()
}

fn one(conn: &Connection, user_id: i64, save_id: i64) -> rusqlite::Result<Option<Row>> {
    conn.query_row(
        "SELECT * FROM saves WHERE id = ? AND user_id = ?",
        params![save_id, user_id],
        row,
    )
    .optional()
}

/// A backup's zip on disk and its row, or None when it isn't this player's.
pub fn file(
    conn: &Connection,
    data_dir: &Path,
    user_id: i64,
    save_id: i64,
) -> rusqlite::Result<Option<(PathBuf, SaveBackup)>> {
    Ok(one(conn, user_id, save_id)?.map(|r| (dir(data_dir).join(&r.file), r.backup)))
}

/// Game ids are path-like ("store:steam:413150"); flatten them into one folder name.
pub fn safe_segment(id: &str) -> String {
    static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w.-]+").unwrap());
    static DOTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\.+").unwrap());
    let s = NOT_WORD.replace_all(id, "_");
    let s = DOTS.replace(&s, "_");
    let s: String = s.chars().take(120).collect();
    if s.is_empty() { "_".into() } else { s }
}

/// What an upload left on disk, before it is recorded.
pub struct Stored {
    pub created: String,
    pub rel: String,
    pub size: u64,
}

/// Writes an upload to its place under `<data>/saves`, through a `.part` file.
pub async fn write(
    data_dir: &Path,
    user_id: i64,
    game_id: &str,
    mut body: axum::body::BodyDataStream,
) -> Result<Stored, String> {
    let created = crate::scanner::now();
    let stamp: String = created
        .chars()
        .map(|c| if c == ':' || c == '.' { '-' } else { c })
        .collect();
    let rand = crate::auth::random_bytes::<3>();
    let name = format!("{stamp}-{}.zip", crate::emulation::bios::hex(&rand));
    let rel = format!("{user_id}/{}/{name}", safe_segment(game_id));
    let target = dir(data_dir).join(&rel);
    tokio::fs::create_dir_all(target.parent().unwrap_or(data_dir))
        .await
        .map_err(|e| e.to_string())?;
    let part = PathBuf::from(format!("{}.part", target.display()));
    let result = async {
        let mut out = tokio::fs::File::create(&part).await.map_err(|e| e.to_string())?;
        let mut size = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            size += chunk.len() as u64;
            if size > MAX_SAVE_BYTES {
                return Err("Save backups are limited to 2 GB; check the save folder".to_string());
            }
            out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        out.flush().await.map_err(|e| e.to_string())?;
        if size == 0 {
            return Err("The upload was empty".into());
        }
        Ok(size)
    }
    .await;
    let size = match result {
        Ok(s) => s,
        Err(e) => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(e);
        }
    };
    tokio::fs::rename(&part, &target).await.map_err(|e| e.to_string())?;
    Ok(Stored { created, rel, size })
}

/// Records a written upload and prunes old backups of the same game and runner.
pub fn record(
    conn: &Connection,
    data_dir: &Path,
    user_id: i64,
    game_id: &str,
    stored: &Stored,
    device: Option<&str>,
    runner: Option<&str>,
) -> rusqlite::Result<SaveBackup> {
    let device = device
        .map(|d| d.trim().chars().take(80).collect::<String>())
        .filter(|d| !d.is_empty());
    conn.execute(
        "INSERT INTO saves (user_id, game_id, created_at, size, device, runner, file) VALUES (?, ?, ?, ?, ?, ?, ?)",
        params![
            user_id,
            game_id,
            stored.created,
            stored.size as i64,
            device,
            runner,
            stored.rel
        ],
    )?;
    let id = conn.last_insert_rowid();
    prune(conn, data_dir, user_id, game_id, runner)?;
    one(conn, user_id, id)?
        .map(|r| r.backup)
        .ok_or(rusqlite::Error::QueryReturnedNoRows)
}

pub fn remove(conn: &Connection, data_dir: &Path, user_id: i64, save_id: i64) -> rusqlite::Result<bool> {
    let Some(r) = one(conn, user_id, save_id)? else {
        return Ok(false);
    };
    conn.execute("DELETE FROM saves WHERE id = ?", [save_id])?;
    let _ = std::fs::remove_file(dir(data_dir).join(&r.file));
    Ok(true)
}

/// Keeps the newest backups per game, counted separately for the emulator and each recomp.
fn prune(
    conn: &Connection,
    data_dir: &Path,
    user_id: i64,
    game_id: &str,
    runner: Option<&str>,
) -> rusqlite::Result<()> {
    let old: Vec<i64> = {
        let mut st = conn.prepare(
            "SELECT id FROM saves WHERE user_id = ? AND game_id = ? AND runner IS ? ORDER BY created_at DESC, id DESC LIMIT -1 OFFSET ?",
        )?;
        st.query_map(params![user_id, game_id, runner, KEEP_SAVES], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    for id in old {
        remove(conn, data_dir, user_id, id)?;
    }
    Ok(())
}

/// Converts PCGamingWiki's {{p|...}} path templates to the placeholders clients expand; None for
/// paths a client can't reach (registry, Steam cloud, other platforms).
pub fn pcgw_path_to_template(raw: &str) -> Option<String> {
    static P: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\{\{p\|([^}]+)\}\}").unwrap());
    static REFS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<ref>.*?</ref>|<ref[^>]*/>").unwrap());
    static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap());
    static BAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(HKEY_|\{\{)").unwrap());
    static GOOD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\{game\}|%)").unwrap());
    let map = |k: &str| -> Option<&'static str> {
        Some(match k {
            "game" => "{game}",
            "userprofile" => "%USERPROFILE%",
            "userprofile\\documents" => "%DOCUMENTS%",
            "userprofile\\appdata\\locallow" => "%USERPROFILE%/AppData/LocalLow",
            "appdata" => "%APPDATA%",
            "localappdata" => "%LOCALAPPDATA%",
            "public" => "%PUBLIC%",
            "allusersprofile" | "programdata" => "%PROGRAMDATA%",
            _ => return None,
        })
    };
    let mut unknown = false;
    let s = P.replace_all(raw, |c: &fancy_regex::Captures| {
        let key = c[1].trim().to_lowercase();
        if key == "uid" || key == "username" {
            return "*".to_string();
        }
        match map(&key) {
            Some(v) => v.to_string(),
            None => {
                unknown = true;
                String::new()
            }
        }
    });
    let s = REFS.replace_all(&s, "");
    let s = TAGS.replace_all(&s, "").trim().to_string();
    let is = |re: &Regex, t: &str| re.is_match(t).unwrap_or(false);
    if unknown || s.is_empty() || is(&BAD, &s) || !is(&GOOD, &s) {
        return None;
    }
    Some(s.replace('\\', "/").trim_end_matches('/').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_pcgamingwiki_save_paths_into_client_templates() {
        let t = |s: &str| pcgw_path_to_template(s);
        assert_eq!(
            t("{{p|appdata}}\\Studio\\Game\\").as_deref(),
            Some("%APPDATA%/Studio/Game")
        );
        assert_eq!(t("{{p|game}}\\saves").as_deref(), Some("{game}/saves"));
        assert_eq!(
            t("{{p|userprofile\\Documents}}\\My Games\\X").as_deref(),
            Some("%DOCUMENTS%/My Games/X")
        );
        assert_eq!(t("{{p|steam}}\\userdata\\{{p|uid}}\\123"), None);
        assert_eq!(t("HKEY_CURRENT_USER\\Software\\X"), None);
    }

    #[test]
    fn flattens_game_ids() {
        assert_eq!(safe_segment("store:steam:413150"), "store_steam_413150");
        assert_eq!(safe_segment("..x"), "_x");
        assert_eq!(safe_segment(""), "_");
    }
}
