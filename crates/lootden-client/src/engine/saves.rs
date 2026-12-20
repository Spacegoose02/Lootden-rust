//! Save backups to the server and restores from it (TS `saves.ts`), and save slots for people
//! sharing one Windows account (TS `saveslots.ts`).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::UNIX_EPOCH;

use lootden_shared::ArchiveKind;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use super::extractor::{SevenZip, command, extract_archive};
use super::{Error, Result, now_iso};
use crate::{Client, encode_component};

/// One save backup on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveBackup {
    pub id: i64,
    pub game_id: String,
    pub created_at: String,
    pub size: u64,
    /// The computer it came from, as the client named it.
    pub device: Option<String>,
    /// What made it when not the game or its emulator: "recomp:<id>".
    #[serde(default)]
    pub runner: Option<String>,
}

/// A library game's saves, or another store's game's (`store:<addon>:<id>`).
pub fn saves_path(game_id: &str) -> String {
    if let Some(rest) = game_id.strip_prefix("store:")
        && let Some((addon, id)) = rest.split_once(':')
        && !addon.is_empty()
        && !id.is_empty()
    {
        return format!(
            "/api/store-games/{}/{}/saves",
            encode_component(addon),
            encode_component(id)
        );
    }
    format!("/api/games/{}/saves", encode_component(game_id))
}

async fn failed(res: reqwest::Response, what: &str) -> Error {
    let status = res.status().as_u16();
    let body = res.text().await.unwrap_or_default();
    Error::Client(crate::Error::Api {
        status,
        message: format!("{what} failed with {status}: {body}"),
    })
}

/// `GET <saves>`: this person's backups, newest first.
pub async fn list_saves(client: &Client, game_id: &str) -> Result<Vec<SaveBackup>> {
    let res = client.get_url(&client.join(&saves_path(game_id))).send().await?;
    if !res.status().is_success() {
        return Err(failed(res, "Listing saves").await);
    }
    Ok(res.json().await?)
}

/// Uploads a zip of saves. `runner` marks saves a recomp made ("recomp:<id>").
pub async fn upload_save(
    client: &Client,
    game_id: &str,
    zip: Vec<u8>,
    device: &str,
    runner: Option<&str>,
) -> Result<SaveBackup> {
    let mut path = format!("{}?device={}", saves_path(game_id), encode_component(device));
    if let Some(r) = runner {
        path.push_str(&format!("&runner={}", encode_component(r)));
    }
    let mut req = client
        .http
        .post(client.join(&path))
        .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
        .body(zip);
    if let Some(t) = client.token() {
        req = req.bearer_auth(t);
    }
    let res = req.send().await?;
    if !res.status().is_success() {
        return Err(failed(res, "Uploading saves").await);
    }
    Ok(res.json().await?)
}

pub async fn download_save(client: &Client, game_id: &str, save_id: i64) -> Result<Vec<u8>> {
    let res = client
        .get_url(&client.join(&format!("{}/{save_id}", saves_path(game_id))))
        .send()
        .await?;
    if !res.status().is_success() {
        return Err(Error::Client(crate::Error::Api {
            status: res.status().as_u16(),
            message: format!("Downloading saves failed with {}", res.status().as_u16()),
        }));
    }
    Ok(res.bytes().await?.to_vec())
}

/// Tells the server a save backup failed, so admins get an alert. Never fails.
pub async fn report_save_failure(client: &Client, game_id: &str, device: &str, error: &str) {
    let mut req = client
        .http
        .post(client.join(&format!("/api/games/{}/saves/failed", encode_component(game_id))))
        .json(&serde_json::json!({ "device": device, "error": error.chars().take(300).collect::<String>() }));
    if let Some(t) = client.token() {
        req = req.bearer_auth(t);
    }
    let _ = req.send().await;
}

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Environment-style placeholders the server's save paths use, with fallbacks off Windows.
pub fn placeholder(name: &str) -> Option<String> {
    let env = |k: &str| std::env::var(k).ok();
    let home = || home().to_string_lossy().into_owned();
    let join = |a: String, parts: &[&str]| {
        let mut p = PathBuf::from(a);
        p.extend(parts);
        p.to_string_lossy().into_owned()
    };
    match name.to_uppercase().as_str() {
        "USERPROFILE" => Some(env("USERPROFILE").unwrap_or_else(home)),
        "APPDATA" => Some(env("APPDATA").unwrap_or_else(|| join(home(), &["AppData", "Roaming"]))),
        "LOCALAPPDATA" => Some(env("LOCALAPPDATA").unwrap_or_else(|| join(home(), &["AppData", "Local"]))),
        "DOCUMENTS" => Some(join(env("USERPROFILE").unwrap_or_else(home), &["Documents"])),
        "PROGRAMDATA" => env("PROGRAMDATA").or_else(|| env("ALLUSERSPROFILE")),
        _ => env(name).or_else(|| env(&name.to_uppercase())),
    }
}

/// `{game}` (any case) replaced.
fn fill_game(p: &str, install_dir: &str) -> String {
    let mut out = String::new();
    let mut rest = p;
    while let Some(i) = rest.to_ascii_lowercase().find("{game}") {
        out.push_str(&rest[..i]);
        out.push_str(install_dir);
        rest = &rest[i + 6..];
    }
    out.push_str(rest);
    out
}

/// Turns a save path template into a real folder: expands %VARS%, {game} and ~, and resolves
/// "*" segments (like a Steam user id) to the most recently changed match.
pub fn expand_save_path(template: &str, install_dir: &Path) -> Result<PathBuf> {
    let mut p = fill_game(template.trim(), &install_dir.to_string_lossy());
    // %NAME%
    let mut out = String::new();
    let mut rest = p.as_str();
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        let name_len = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        let name = &after[..name_len];
        if name_len > 0
            && after[name_len..].starts_with('%')
            && name.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
        {
            out.push_str(&rest[..start]);
            let v = placeholder(name).ok_or_else(|| Error::failed(format!("%{name}% isn't set on this computer")))?;
            out.push_str(&v);
            rest = &after[name_len + 1..];
        } else {
            out.push_str(&rest[..=start]);
            rest = after;
        }
    }
    out.push_str(rest);
    p = out;
    if let Some(r) = p.strip_prefix('~') {
        p = format!("{}{r}", home().to_string_lossy());
    }
    let parts: Vec<&str> = p.split(['\\', '/']).collect();
    let first = parts[0];
    let mut current = if first.is_empty() {
        PathBuf::from(std::path::MAIN_SEPARATOR_STR)
    } else if first.len() == 2 && first.ends_with(':') {
        PathBuf::from(format!("{first}{}", std::path::MAIN_SEPARATOR))
    } else {
        PathBuf::from(first)
    };
    for part in &parts[1..] {
        if part.is_empty() {
            continue;
        }
        if *part != "*" {
            current.push(part);
            continue;
        }
        let mut best: Option<(PathBuf, std::time::SystemTime)> = None;
        for e in std::fs::read_dir(&current).into_iter().flatten().flatten() {
            if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let t = e.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
            if best.as_ref().is_none_or(|b| t > b.1) {
                best = Some((e.path(), t));
            }
        }
        let Some((b, _)) = best else {
            return Err(Error::failed(format!("No folder matches * in {}", current.display())));
        };
        current = b;
    }
    Ok(current)
}

/// Runs 7-Zip in a folder.
pub async fn run_7z(seven: &SevenZip, args: &[&std::ffi::OsStr], cwd: &Path) -> Result<()> {
    let mut child = command(&seven.path)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err).await;
    }
    let status = child.wait().await?;
    if status.success() {
        return Ok(());
    }
    let code = status.code().map(|c| c.to_string()).unwrap_or_else(|| "null".into());
    let details = if err.trim().is_empty() {
        "no details".to_string()
    } else {
        err.trim().to_string()
    };
    Err(Error::failed(format!("7-Zip exited with code {code}: {details}")))
}

/// Zips the save folder and uploads it as a new backup for this player.
pub async fn backup_saves(
    client: &Client,
    seven: &SevenZip,
    game_id: &str,
    save_dir: &Path,
    device: &str,
) -> Result<SaveBackup> {
    if !save_dir.is_dir() {
        return Err(Error::failed(format!("No saves found at {}", save_dir.display())));
    }
    if std::fs::read_dir(save_dir)?.next().is_none() {
        return Err(Error::failed(format!(
            "The save folder {} is empty",
            save_dir.display()
        )));
    }
    let tmp = tempdir("gm-save-")?;
    let zip = tmp.join("save.zip");
    let result = async {
        run_7z(
            seven,
            &[
                "a".as_ref(),
                "-tzip".as_ref(),
                "-bd".as_ref(),
                "-y".as_ref(),
                zip.as_os_str(),
                "*".as_ref(),
            ],
            save_dir,
        )
        .await?;
        upload_save(client, game_id, std::fs::read(&zip)?, device, None).await
    }
    .await;
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// A fresh folder in the system's temp folder.
fn tempdir(prefix: &str) -> std::io::Result<PathBuf> {
    let base = std::env::temp_dir();
    for n in 0..1000u32 {
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = base.join(format!("{prefix}{}-{stamp}-{n}", std::process::id()));
        match std::fs::create_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free temp folder name"))
}

/// Restores a backup over the save folder. The current folder is kept next to it as
/// "<folder>.gm-backup-<time>" so nothing is lost if the wrong backup was picked. Answers that
/// folder, when there was one.
pub async fn restore_saves(
    client: &Client,
    seven: &SevenZip,
    game_id: &str,
    save_id: i64,
    save_dir: &Path,
) -> Result<Option<PathBuf>> {
    let data = download_save(client, game_id, save_id).await?;
    let tmp = tempdir("gm-save-")?;
    let result = async {
        let zip = tmp.join("save.zip");
        std::fs::write(&zip, data)?;
        let mut previous = None;
        if save_dir.exists() {
            let mut name = save_dir.as_os_str().to_owned();
            name.push(format!(".gm-backup-{}", now_iso().replace([':', '.'], "-")));
            let prev = PathBuf::from(name);
            std::fs::rename(save_dir, &prev)?;
            previous = Some(prev);
        }
        std::fs::create_dir_all(save_dir)?;
        if let Err(e) = extract_archive(seven, ArchiveKind::Zip, &zip, save_dir, None).await {
            // Put the old saves back rather than leave a half-restored folder.
            let _ = std::fs::remove_dir_all(save_dir);
            if let Some(p) = &previous {
                std::fs::rename(p, save_dir)?;
            }
            return Err(e);
        }
        Ok(previous)
    }
    .await;
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// Moves a folder, copying when it's on another drive.
fn move_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to)?;
    std::fs::remove_dir_all(from)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

/// What [`switch_save_slot`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotSwitch {
    Same,
    Swapped,
    Restored,
    Fresh,
}

/// Kids sharing one Windows account share every game's save folder. Before a game starts, the
/// saves of whoever played last are put aside in their slot (`<slots>/<game>/<person>`), and
/// this person's are put back (from their slot, else `restore_from_server`), so nobody plays on
/// top of someone else's progress. Nothing is deleted: a slot that gets replaced is kept as ".old".
pub async fn switch_save_slot<F, Fut>(
    save_dir: &Path,
    slots_dir: &Path,
    game_id: &str,
    user_id: i64,
    owner: Option<i64>,
    restore_from_server: Option<F>,
) -> Result<SlotSwitch>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<bool>>,
{
    let Some(owner) = owner.filter(|o| *o != user_id) else {
        return Ok(SlotSwitch::Same);
    };
    let slot = |id: i64| slots_dir.join(game_id).join(id.to_string());
    let theirs = slot(owner);
    if save_dir.exists() {
        if theirs.exists() {
            let mut old = theirs.as_os_str().to_owned();
            old.push(".old");
            let old = PathBuf::from(old);
            let _ = std::fs::remove_dir_all(&old);
            std::fs::rename(&theirs, &old)?;
        }
        move_dir(save_dir, &theirs)?;
    }
    let mine = slot(user_id);
    if mine.exists() {
        move_dir(&mine, save_dir)?;
        return Ok(SlotSwitch::Swapped);
    }
    if let Some(f) = restore_from_server
        && f().await.unwrap_or(false)
    {
        return Ok(SlotSwitch::Restored);
    }
    Ok(SlotSwitch::Fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_placeholders_and_picks_the_newest_folder_for_a_star() {
        let work = tempfile::tempdir().unwrap();
        let install = work.path().join("install").join("Hades");
        assert_eq!(
            expand_save_path("{game}/Saves", &install).unwrap(),
            install.join("Saves")
        );
        let users = work.path().join("userdata");
        std::fs::create_dir_all(users.join("111")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        std::fs::create_dir_all(users.join("222")).unwrap();
        assert_eq!(
            expand_save_path(&format!("{}/*/remote", users.display()), &install).unwrap(),
            users.join("222").join("remote")
        );
        let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = std::env::var(var).unwrap();
        assert_eq!(
            expand_save_path(&format!("%{var}%/x"), &install).unwrap(),
            PathBuf::from(&home).join("x")
        );
        let err = expand_save_path("%GM_NOT_SET_ANYWHERE%/x", &install).unwrap_err();
        assert!(err.to_string().contains("isn't set"), "{err}");
        assert_eq!(saves_path("store:steam:271590"), "/api/store-games/steam/271590/saves");
        assert_eq!(saves_path("abc"), "/api/games/abc/saves");
    }

    async fn no_server() -> Result<bool> {
        Ok(false)
    }

    #[tokio::test]
    async fn swaps_save_folders_between_people_sharing_an_account() {
        let work = tempfile::tempdir().unwrap();
        let save = work.path().join("Saves");
        let slots = work.path().join("slots");
        std::fs::create_dir_all(&save).unwrap();
        std::fs::write(save.join("a.sav"), "Ally's").unwrap();
        let none: Option<fn() -> std::future::Ready<Result<bool>>> = None;
        assert_eq!(
            switch_save_slot(&save, &slots, "g", 1, Some(1), none).await.unwrap(),
            SlotSwitch::Same
        );
        // Ben plays after Ally: Ally's saves go to her slot, Ben starts fresh.
        assert_eq!(
            switch_save_slot(&save, &slots, "g", 2, Some(1), Some(no_server))
                .await
                .unwrap(),
            SlotSwitch::Fresh
        );
        assert_eq!(std::fs::read_to_string(slots.join("g/1/a.sav")).unwrap(), "Ally's");
        std::fs::create_dir_all(&save).unwrap();
        std::fs::write(save.join("a.sav"), "Ben's").unwrap();
        // Ally again: Ben's go aside, hers come back.
        assert_eq!(
            switch_save_slot(&save, &slots, "g", 1, Some(2), Some(no_server))
                .await
                .unwrap(),
            SlotSwitch::Swapped
        );
        assert_eq!(std::fs::read_to_string(save.join("a.sav")).unwrap(), "Ally's");
        assert_eq!(std::fs::read_to_string(slots.join("g/2/a.sav")).unwrap(), "Ben's");
        // Someone new, with a backup on the server.
        let restored = switch_save_slot(&save, &slots, "g", 3, Some(1), Some(|| async { Ok(true) }))
            .await
            .unwrap();
        assert_eq!(restored, SlotSwitch::Restored);
    }
}
