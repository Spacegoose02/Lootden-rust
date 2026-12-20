//! BIOS and firmware files an admin uploads once, so every player's desktop app can put them
//! where its emulators look: port of packages/server/src/emulation/bios.ts.

use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use lootden_shared::emulation::{ServerBiosFile, bios_requirement_for, emulator_info};
use rusqlite::{Connection, OptionalExtension, params};
use sha1::{Digest, Sha1};
use tokio::io::AsyncWriteExt;

/// Switch firmware zips are the biggest, a few hundred MB (PS3 firmware is about 200 MB).
pub const MAX_BIOS_BYTES: u64 = 1024 * 1024 * 1024;

pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("bios")
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<ServerBiosFile> {
    Ok(ServerBiosFile {
        name: r.get("name")?,
        emulator: r.get("emulator")?,
        size: r.get::<_, i64>("size")? as u64,
        sha1: r.get("sha1")?,
        uploaded_at: r.get("uploaded_at")?,
    })
}

/// Files an older LootDen put under the wrong emulator, back where they belong (PS2 dumps named
/// like scph39001.bin were taken for PS1 ones). Runs once at start, as the TS constructor does.
pub fn refile(conn: &Connection) {
    let Ok(rows) = list(conn) else { return };
    for r in rows {
        if bios_requirement_for(&r.name, Some(&r.emulator)).is_some() {
            continue;
        }
        if let Some((right, _)) = bios_requirement_for(&r.name, None) {
            let _ = conn.execute(
                "UPDATE bios_files SET emulator = ? WHERE name = ?",
                params![right.id, r.name],
            );
        }
    }
}

pub fn list(conn: &Connection) -> rusqlite::Result<Vec<ServerBiosFile>> {
    let mut st = conn.prepare("SELECT * FROM bios_files ORDER BY emulator, name")?;
    st.query_map([], row)?.collect()
}

/// The file on disk for a stored name, or None.
pub fn path(conn: &Connection, data_dir: &Path, name: &str) -> rusqlite::Result<Option<PathBuf>> {
    let found: Option<String> = conn
        .query_row("SELECT name FROM bios_files WHERE name = ?", [name], |r| r.get(0))
        .optional()?;
    Ok(found.map(|n| dir(data_dir).join(n)))
}

/// Checks an uploaded name and works out the emulator (TS `BiosStore.add`, before the copy).
pub fn check_name(name: &str, emulator: Option<&str>) -> Result<(String, String), String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let clean = base.trim().to_string();
    if clean.is_empty() || clean.starts_with('.') {
        return Err("Give the file its real name, like scph5501.bin".into());
    }
    let emulator = emulator.filter(|e| !e.is_empty());
    let known = bios_requirement_for(&clean, emulator);
    let emu = emulator.map(String::from).or_else(|| known.map(|(e, _)| e.id.clone()));
    let Some(info) = emu.as_deref().and_then(emulator_info) else {
        return Err(format!(
            "{clean} doesn't look like a BIOS file LootDen knows; pick the emulator it's for"
        ));
    };
    if known.is_none() {
        return Err(format!("{clean} isn't a file {} needs", info.name));
    }
    Ok((clean, info.id.clone()))
}

/// Writes an upload to `<data>/bios/<name>` through a temporary file; size and SHA-1 back.
pub async fn store(data_dir: &Path, name: &str, mut body: axum::body::BodyDataStream) -> Result<(u64, String), String> {
    let dir = dir(data_dir);
    tokio::fs::create_dir_all(&dir).await.map_err(|e| e.to_string())?;
    let temp = dir.join(format!(".{name}.uploading"));
    let result = async {
        let mut out = tokio::fs::File::create(&temp).await.map_err(|e| e.to_string())?;
        let mut hash = Sha1::new();
        let mut size = 0u64;
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            size += chunk.len() as u64;
            if size > MAX_BIOS_BYTES {
                return Err("That file is too big to be a BIOS".to_string());
            }
            hash.update(&chunk);
            out.write_all(&chunk).await.map_err(|e| e.to_string())?;
        }
        out.flush().await.map_err(|e| e.to_string())?;
        drop(out);
        if size == 0 {
            return Err("The file is empty".into());
        }
        tokio::fs::rename(&temp, dir.join(name))
            .await
            .map_err(|e| e.to_string())?;
        Ok((size, hex(&hash.finalize())))
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&temp).await;
    }
    result
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Records a stored file, replacing an older one of the same name.
pub fn record(conn: &Connection, f: &ServerBiosFile) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO bios_files (name, emulator, size, sha1, uploaded_at) VALUES (?, ?, ?, ?, ?) \
         ON CONFLICT(name) DO UPDATE SET emulator = excluded.emulator, size = excluded.size, \
         sha1 = excluded.sha1, uploaded_at = excluded.uploaded_at",
        params![f.name, f.emulator, f.size as i64, f.sha1, f.uploaded_at],
    )?;
    Ok(())
}

pub fn forget(conn: &Connection, name: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM bios_files WHERE name = ?", [name])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refiles_files_an_older_version_put_under_the_wrong_emulator() {
        let conn = crate::db::open_in_memory().unwrap();
        for (name, emu) in [
            ("scph39001.bin", "duckstation"),
            ("xbox_bios.bin", "pcsx2"),
            ("scph5501.bin", "duckstation"),
        ] {
            conn.execute(
                "INSERT INTO bios_files (name, emulator, size, sha1, uploaded_at) VALUES (?, ?, 1, 'x', '2026-01-01')",
                [name, emu],
            )
            .unwrap();
        }
        refile(&conn);
        let got: Vec<_> = list(&conn).unwrap().into_iter().map(|f| (f.name, f.emulator)).collect();
        assert_eq!(
            got,
            [
                ("scph5501.bin".to_string(), "duckstation".to_string()),
                ("scph39001.bin".into(), "pcsx2".into()),
                ("xbox_bios.bin".into(), "xemu".into()),
            ]
        );
    }

    #[test]
    fn checks_uploaded_names() {
        assert_eq!(
            check_name("scph5501.bin", None).unwrap(),
            ("scph5501.bin".into(), "duckstation".into())
        );
        assert!(check_name(".hidden", None).is_err());
        assert!(check_name("notes.txt", None).unwrap_err().contains("pick the emulator"));
        assert!(
            check_name("notes.txt", Some("pcsx2"))
                .unwrap_err()
                .contains("isn't a file PCSX2 needs")
        );
    }
}
