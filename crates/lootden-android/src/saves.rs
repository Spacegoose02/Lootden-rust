//! RetroArch battery saves follow the player between this handheld, the desktop app and the
//! browser player (a port of the TS Android app's `Saves.kt`): the backup holds
//! `saves/<rom name>.srm`, the layout the desktop app and the web player use (sharedSavePath in
//! packages/shared). Standalone emulators keep their saves in their own app folders, which
//! Android doesn't let other apps read, so those stay on the handheld.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lootden_client::Client;
use lootden_client::engine::saves::{SaveBackup, download_save, list_saves, upload_save};

fn stem(rom: &Path) -> String {
    rom.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Where RetroArch may keep the game's save: beside the game (its default) or in its saves
/// folder, sorted into subfolders or not.
pub fn candidates(rom: &Path, sdcard: &Path) -> Vec<PathBuf> {
    let name = format!("{}.srm", stem(rom));
    let mut out = vec![rom.with_file_name(&name)];
    let roots = [
        sdcard.join("RetroArch/saves"),
        sdcard.join("Android/data/com.retroarch/files/saves"),
        sdcard.join("Android/data/com.retroarch.aarch64/files/saves"),
    ];
    for r in roots {
        out.push(r.join(&name));
        if let Ok(rd) = std::fs::read_dir(&r) {
            let mut subs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
            subs.sort();
            out.extend(subs.into_iter().map(|d| d.join(&name)));
        }
    }
    out
}

fn modified(p: &Path) -> Option<u128> {
    std::fs::metadata(p)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis())
}

/// The saves there are now, with when each last changed, to tell after playing which changed.
pub fn snapshot(rom: &Path, sdcard: &Path) -> BTreeMap<PathBuf, u128> {
    candidates(rom, sdcard)
        .into_iter()
        .filter(|p| p.is_file())
        .filter_map(|p| modified(&p).map(|m| (p, m)))
        .collect()
}

fn parse_iso_ms(s: &str) -> Option<u128> {
    let ts: jiff::Timestamp = s.parse().ok()?;
    u128::try_from(ts.as_millisecond()).ok()
}

/// Before playing: the newest backup from another device, unless this device's save is newer.
/// `restored` is the backup last brought here, so each is restored once. Answers the backup
/// restored, if any.
pub async fn restore(
    client: &Client,
    game_id: &str,
    rom: &Path,
    sdcard: &Path,
    device: &str,
    restored: Option<i64>,
) -> Result<Option<i64>, String> {
    let list = list_saves(client, game_id).await.map_err(|e| e.to_string())?;
    let Some(latest) = list
        .into_iter()
        .find(|b: &SaveBackup| b.runner.as_deref().unwrap_or("").is_empty())
    else {
        return Ok(None);
    };
    if restored == Some(latest.id) || latest.device.as_deref() == Some(device) {
        return Ok(None);
    }
    let zip = download_save(client, game_id, latest.id)
        .await
        .map_err(|e| e.to_string())?;
    let wanted = format!("saves/{}.srm", stem(rom));
    let Some(data) = srm_in(&zip, &wanted)? else {
        return Ok(None);
    };
    let made = parse_iso_ms(&latest.created_at);
    let existing: Vec<PathBuf> = candidates(rom, sdcard).into_iter().filter(|p| p.is_file()).collect();
    let targets = if existing.is_empty() {
        vec![rom.with_file_name(format!("{}.srm", stem(rom)))]
    } else {
        existing
    };
    for t in targets {
        if let (Some(m), Some(made)) = (modified(&t), made)
            && m >= made
        {
            continue;
        }
        if let Some(d) = t.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        std::fs::write(&t, &data).map_err(|e| format!("Couldn't write {}: {e}", t.display()))?;
        if let Some(made) = made
            && let Ok(f) = std::fs::File::options().write(true).open(&t)
        {
            let _ = f.set_modified(UNIX_EPOCH + Duration::from_millis(made as u64));
        }
    }
    Ok(Some(latest.id))
}

fn srm_in(zip: &[u8], wanted: &str) -> Result<Option<Vec<u8>>, String> {
    let mut z =
        zip::ZipArchive::new(std::io::Cursor::new(zip)).map_err(|e| format!("The save backup isn't a zip: {e}"))?;
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| e.to_string())?;
        if e.name().replace('\\', "/") == wanted {
            let mut out = Vec::new();
            e.read_to_end(&mut out).map_err(|e| e.to_string())?;
            return Ok(Some(out));
        }
    }
    Ok(None)
}

/// A zip with one save at `saves/<name>`, dated like the file.
pub fn zip_save(file: &Path) -> Result<Vec<u8>, String> {
    let data = std::fs::read(file).map_err(|e| format!("Couldn't read {}: {e}", file.display()))?;
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = std::io::Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut out);
        let mut opts = zip::write::SimpleFileOptions::default();
        if let Some(t) = std::fs::metadata(file)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(zip_time)
        {
            opts = opts.last_modified_time(t);
        }
        z.start_file(format!("saves/{name}"), opts).map_err(|e| e.to_string())?;
        z.write_all(&data).map_err(|e| e.to_string())?;
        z.finish().map_err(|e| e.to_string())?;
    }
    Ok(out.into_inner())
}

fn zip_time(t: SystemTime) -> Option<zip::DateTime> {
    let ts = jiff::Timestamp::try_from(t).ok()?;
    let dt = ts.to_zoned(jiff::tz::TimeZone::UTC).datetime();
    zip::DateTime::from_date_and_time(
        dt.year() as u16,
        dt.month() as u8,
        dt.day() as u8,
        dt.hour() as u8,
        dt.minute() as u8,
        dt.second() as u8,
    )
    .ok()
}

/// After playing: uploads the save if it changed, as this player's backup.
pub async fn backup(
    client: &Client,
    game_id: &str,
    rom: &Path,
    sdcard: &Path,
    device: &str,
    before: &BTreeMap<PathBuf, u128>,
) -> Result<Option<SaveBackup>, String> {
    let changed = snapshot(rom, sdcard)
        .into_iter()
        .filter(|(p, m)| before.get(p) != Some(m))
        .max_by_key(|(_, m)| *m);
    let Some((file, _)) = changed else {
        return Ok(None);
    };
    let zip = zip_save(&file)?;
    upload_save(client, game_id, zip, device, None)
        .await
        .map(Some)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_are_looked_for_beside_the_game_and_in_retroarchs_folders() {
        let t = tempfile::tempdir().unwrap();
        let sd = t.path();
        std::fs::create_dir_all(sd.join("RetroArch/saves/Snes9x")).unwrap();
        let rom = sd.join("ROMs/snes/Mario/Mario World.sfc");
        let c = candidates(&rom, sd);
        assert_eq!(c[0], sd.join("ROMs/snes/Mario/Mario World.srm"));
        assert!(c.contains(&sd.join("RetroArch/saves/Mario World.srm")));
        assert!(c.contains(&sd.join("RetroArch/saves/Snes9x/Mario World.srm")));
        assert!(snapshot(&rom, sd).is_empty());
        std::fs::create_dir_all(rom.parent().unwrap()).unwrap();
        std::fs::write(rom.with_extension("srm"), b"save").unwrap();
        assert_eq!(snapshot(&rom, sd).len(), 1);
    }

    #[test]
    fn a_save_zips_under_saves() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("Zelda.srm");
        std::fs::write(&f, b"link").unwrap();
        let zip = zip_save(&f).unwrap();
        assert_eq!(srm_in(&zip, "saves/Zelda.srm").unwrap().as_deref(), Some(&b"link"[..]));
        assert_eq!(srm_in(&zip, "saves/Other.srm").unwrap(), None);
    }

    #[test]
    fn server_times_read_as_milliseconds() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:01.500Z"), Some(1500));
        assert_eq!(parse_iso_ms("not a time"), None);
    }
}
