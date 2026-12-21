//! Stardew Valley's Mods folder on this PC, made to match the household's shared mod set (TS
//! `stardewmods.ts`). LootDen keeps a list of the folders it put there (`.lootden-stardew.json`);
//! a mod is switched off by putting a dot in front of its folder's name, which SMAPI skips, so
//! nothing a person put there is ever deleted.

use std::future::Future;
use std::path::{Path, PathBuf};

use lootden_shared::stardewmods::{StardewMod, is_smapi_bundled, parse_smapi_manifest};
use serde::{Deserialize, Serialize};

use super::{Error, Result};

pub const STARDEW_TRACKING_FILE: &str = ".lootden-stardew.json";
const INCOMING: &str = ".lootden-incoming-";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tracked {
    shared_id: i64,
    /// The folder in Mods, without the dot it gets when switched off.
    folder: String,
    /// The shared mod's updatedAt when it was installed; a newer one is an update.
    updated_at: String,
    unique_ids: Vec<String>,
}

/// A SMAPI mod in the Mods folder (TS `LocalStardewMod`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalStardewMod {
    pub unique_id: String,
    pub name: String,
    pub version: String,
    /// Its folder under Mods, "/" between folders.
    pub path: String,
    pub enabled: bool,
    /// The shared mod LootDen installed it from.
    pub shared_id: Option<i64>,
}

/// What a sync did (TS `StardewSyncResult`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StardewSyncResult {
    pub folder: String,
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub switched_on: Vec<String>,
    pub switched_off: Vec<String>,
    pub extras_off: Vec<String>,
    pub failed: Vec<(String, String)>,
}

/// Files in the game's folder that only Stardew Valley has.
const MARKERS: [&str; 7] = [
    "Stardew Valley.dll",
    "Stardew Valley.exe",
    "StardewValley.exe",
    "StardewModdingAPI.exe",
    "StardewModdingAPI",
    "StardewValley",
    "Stardew Valley.deps.json",
];

/// The game's folder: `home`, or a folder up to two down from it, with Stardew Valley's files.
pub fn find_stardew_dir(home: &Path) -> Option<PathBuf> {
    let has = |d: &Path| MARKERS.iter().any(|m| d.join(m).exists());
    if has(home) {
        return Some(home.to_path_buf());
    }
    let mut level = vec![home.to_path_buf()];
    for _ in 0..2 {
        let mut next = Vec::new();
        for dir in &level {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !e.path().is_dir() || name.starts_with('.') {
                    continue;
                }
                if has(&e.path()) {
                    return Some(e.path());
                }
                next.push(e.path());
            }
        }
        next.truncate(200);
        level = next;
    }
    None
}

/// Where Steam and GOG put the game when nobody moved it.
pub fn stardew_default_dirs() -> Vec<PathBuf> {
    if cfg!(windows) {
        [
            r"C:\Program Files (x86)\Steam\steamapps\common\Stardew Valley",
            r"C:\Program Files\Steam\steamapps\common\Stardew Valley",
            r"C:\Program Files (x86)\GOG Galaxy\Games\Stardew Valley",
            r"C:\GOG Games\Stardew Valley",
        ]
        .iter()
        .map(PathBuf::from)
        .collect()
    } else {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        [
            ".local/share/Steam/steamapps/common/Stardew Valley",
            ".steam/steam/steamapps/common/Stardew Valley",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps/common/Stardew Valley",
            "GOG Games/Stardew Valley/game",
        ]
        .iter()
        .map(|p| home.join(p))
        .collect()
    }
}

fn read_tracked(mods: &Path) -> Vec<Tracked> {
    #[derive(Deserialize)]
    struct F {
        mods: Option<Vec<Tracked>>,
    }
    std::fs::read_to_string(mods.join(STARDEW_TRACKING_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<F>(&t).ok())
        .and_then(|f| f.mods)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| !t.folder.is_empty() && !t.folder.contains(['/', '\\']) && !t.folder.starts_with('.'))
        .collect()
}

fn write_tracked(mods: &Path, list: &[Tracked]) -> Result<()> {
    let file = mods.join(STARDEW_TRACKING_FILE);
    let tmp = mods.join(format!("{STARDEW_TRACKING_FILE}.tmp"));
    std::fs::write(
        &tmp,
        serde_json::to_string_pretty(&serde_json::json!({ "mods": list })).unwrap_or_default(),
    )?;
    std::fs::rename(tmp, file)?;
    Ok(())
}

/// The manifests under a folder, stopping at the first one down each path (as SMAPI does).
fn manifests_in(dir: &Path, rel: &str, depth: usize, out: &mut Vec<(String, String)>) {
    if depth > 5 {
        return;
    }
    let mut entries: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    if let Some(m) = entries
        .iter()
        .find(|e| e.path().is_file() && e.file_name().to_string_lossy().eq_ignore_ascii_case("manifest.json"))
    {
        if let Ok(t) = std::fs::read_to_string(m.path())
            && !t.is_empty()
        {
            out.push((rel.to_string(), t));
        }
        return;
    }
    for e in entries.iter().filter(|e| e.path().is_dir()) {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        manifests_in(&e.path(), &r, depth + 1, out);
    }
}

/// Every SMAPI mod in the Mods folder, switched on or off, and which shared mod it came from.
pub fn scan_stardew_mods(mods: &Path) -> Vec<LocalStardewMod> {
    let tracked = read_tracked(mods);
    let mut found = Vec::new();
    let mut tops: Vec<_> = std::fs::read_dir(mods)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .collect();
    tops.sort_by_key(|e| e.file_name());
    for e in tops {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with(INCOMING) {
            continue;
        }
        manifests_in(&e.path(), &name, 1, &mut found);
    }
    let mut out: Vec<LocalStardewMod> = found
        .into_iter()
        .filter_map(|(rel, text)| {
            let m = parse_smapi_manifest(&text, &rel)?;
            let top = rel.split('/').next().unwrap_or_default();
            let bare = top.trim_start_matches('.').to_lowercase();
            Some(LocalStardewMod {
                unique_id: m.unique_id,
                name: m.name,
                version: m.version,
                enabled: !rel.split('/').any(|s| s.starts_with('.')),
                shared_id: tracked
                    .iter()
                    .find(|t| t.folder.to_lowercase() == bare)
                    .map(|t| t.shared_id),
                path: rel,
            })
        })
        .collect();
    out.sort_by_key(|m| m.name.to_lowercase());
    out
}

/// A free ".<name>" (or ".<name> (2)") to switch a folder off as.
fn off_name(mods: &Path, name: &str) -> String {
    let mut candidate = format!(".{name}");
    let mut i = 2;
    while mods.join(&candidate).exists() {
        candidate = format!(".{name} ({i})");
        i += 1;
    }
    candidate
}

/// Every config.json under a folder (relative paths): settings people changed, kept through updates.
fn configs_in(dir: &Path, rel: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 5 {
        return;
    }
    for e in std::fs::read_dir(dir.join(rel)).into_iter().flatten().flatten() {
        let r = rel.join(e.file_name());
        if e.path().is_dir() {
            configs_in(dir, &r, depth + 1, out);
        } else if e.file_name().to_string_lossy().eq_ignore_ascii_case("config.json") {
            out.push(r);
        }
    }
}

/// The folder in an unpacked zip that goes into Mods: its only folder, else the whole thing.
fn unpacked_root(dir: &Path) -> PathBuf {
    let _ = std::fs::remove_dir_all(dir.join("__MACOSX"));
    let entries: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    if entries.len() == 1 && entries[0].path().is_dir() {
        entries[0].path()
    } else {
        dir.to_path_buf()
    }
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let dest = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else {
            std::fs::copy(e.path(), dest)?;
        }
    }
    Ok(())
}

/// Makes the Mods folder match the shared set (TS `syncStardewMods`): mods switched on there are
/// added or updated (keeping their config.json), mods switched off or deleted there are switched
/// off here, and with `strict`, other mods on here are switched off too. Copies of a shared mod
/// put there by hand are switched off so SMAPI doesn't find two of one mod. SMAPI's own mods are
/// left alone. `fetch` puts a shared mod's files, unpacked, in the folder it's given.
pub async fn sync_stardew_mods<F, Fut>(
    mods: &Path,
    set: &[StardewMod],
    strict: bool,
    fetch: F,
) -> Result<StardewSyncResult>
where
    F: Fn(StardewMod, PathBuf) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    std::fs::create_dir_all(mods)?;
    let mut result = StardewSyncResult {
        folder: mods.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut tracked = read_tracked(mods);
    let at = |n: &str| mods.join(n);
    let switch_off = |n: &str| std::fs::rename(at(n), at(&off_name(mods, n)));
    // Leftovers from a sync that stopped half way.
    for e in std::fs::read_dir(mods).into_iter().flatten().flatten() {
        if e.file_name().to_string_lossy().starts_with(INCOMING) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }

    for m in set {
        let t = tracked.iter().find(|x| x.shared_id == m.id).cloned();
        let ids: Vec<String> = m.mods.iter().map(|x| x.unique_id.to_lowercase()).collect();
        if !m.enabled {
            if let Some(t) = &t
                && at(&t.folder).is_dir()
            {
                switch_off(&t.folder)?;
                result.switched_off.push(m.title.clone());
            }
            continue;
        }
        let current = t.as_ref().and_then(|t| {
            if at(&t.folder).is_dir() {
                Some(t.folder.clone())
            } else if at(&format!(".{}", t.folder)).is_dir() {
                Some(format!(".{}", t.folder))
            } else {
                None
            }
        });
        if let (Some(t), Some(cur)) = (&t, &current)
            && t.updated_at == m.updated_at
            && t.folder == m.folder
        {
            if cur.starts_with('.') {
                if at(&m.folder).is_dir() {
                    switch_off(&m.folder)?;
                }
                std::fs::rename(at(cur), at(&m.folder))?;
                result.switched_on.push(m.title.clone());
            }
            continue;
        }
        let incoming = at(&format!("{INCOMING}{}", m.id));
        let work = std::env::temp_dir().join(format!("lootden-stardew-{}-{}", std::process::id(), m.id));
        let attempt: Result<()> = async {
            let _ = std::fs::remove_dir_all(&work);
            std::fs::create_dir_all(&work)?;
            fetch(m.clone(), work.clone()).await?;
            let src = unpacked_root(&work);
            // Into a folder beside the others first, so a failure leaves the old version as it was.
            copy_dir(&src, &incoming)?;
            if let Some(cur) = &current {
                let mut configs = Vec::new();
                configs_in(&at(cur), Path::new(""), 0, &mut configs);
                for c in configs {
                    if incoming.join(&c).exists() {
                        continue;
                    }
                    if let Some(parent) = incoming.join(&c).parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::copy(at(cur).join(&c), incoming.join(&c))?;
                }
                std::fs::remove_dir_all(at(cur))?;
            }
            // The same mods put there by hand (or a folder already using the name) are switched off.
            for local in scan_stardew_mods(mods) {
                let top = local.path.split('/').next().unwrap_or_default().to_string();
                if local.enabled
                    && local.shared_id.is_none()
                    && ids.contains(&local.unique_id.to_lowercase())
                    && at(&top).is_dir()
                {
                    switch_off(&top)?;
                    result.switched_off.push(format!(
                        "{} (put there by hand; the shared copy replaces it)",
                        local.name
                    ));
                }
            }
            if at(&m.folder).is_dir() {
                switch_off(&m.folder)?;
            }
            std::fs::rename(&incoming, at(&m.folder))?;
            Ok(())
        }
        .await;
        let _ = std::fs::remove_dir_all(&work);
        match attempt {
            Ok(()) => {
                if t.is_some() {
                    result.updated.push(m.title.clone());
                } else {
                    result.added.push(m.title.clone());
                }
                tracked.retain(|x| x.shared_id != m.id);
                tracked.push(Tracked {
                    shared_id: m.id,
                    folder: m.folder.clone(),
                    updated_at: m.updated_at.clone(),
                    unique_ids: m.mods.iter().map(|x| x.unique_id.clone()).collect(),
                });
                write_tracked(mods, &tracked)?;
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&incoming);
                result.failed.push((m.title.clone(), e.to_string()));
            }
        }
    }

    // Mods deleted from the set: switched off here, and no longer LootDen's.
    let in_set: Vec<i64> = set.iter().map(|m| m.id).collect();
    for t in tracked.iter().filter(|x| !in_set.contains(&x.shared_id)) {
        if at(&t.folder).is_dir() {
            switch_off(&t.folder)?;
            result.switched_off.push(t.folder.clone());
        }
    }
    tracked.retain(|x| in_set.contains(&x.shared_id));
    write_tracked(mods, &tracked)?;

    if strict {
        let want: Vec<String> = set
            .iter()
            .filter(|m| m.enabled)
            .flat_map(|m| m.mods.iter().map(|x| x.unique_id.to_lowercase()))
            .collect();
        let mut by_top: Vec<(String, Vec<LocalStardewMod>)> = Vec::new();
        for m in scan_stardew_mods(mods) {
            if !m.enabled || m.shared_id.is_some() {
                continue;
            }
            let top = m.path.split('/').next().unwrap_or_default().to_string();
            match by_top.iter_mut().find(|(t, _)| *t == top) {
                Some((_, v)) => v.push(m),
                None => by_top.push((top, vec![m])),
            }
        }
        for (top, list) in by_top {
            if list
                .iter()
                .any(|m| is_smapi_bundled(&m.unique_id) || want.contains(&m.unique_id.to_lowercase()))
            {
                continue;
            }
            switch_off(&top)?;
            result
                .extras_off
                .push(list.iter().map(|m| m.name.clone()).collect::<Vec<_>>().join(", "));
        }
    }
    Ok(result)
}

/// Downloads a shared mod's zip and unpacks it with 7-Zip into `into`.
pub async fn fetch_shared_mod(
    client: &crate::Client,
    seven: &super::extractor::SevenZip,
    m: &StardewMod,
    into: &Path,
) -> Result<()> {
    let url = client.url(&format!("/api/stardew-mods/{}/file", m.id));
    let mut req = reqwest::Client::new().get(url);
    if let Some(t) = client.token() {
        req = req.bearer_auth(t);
    }
    let res = req.send().await?;
    if !res.status().is_success() {
        return Err(Error::failed(format!(
            "The server answered {} for {}",
            res.status(),
            m.title
        )));
    }
    let zip = into.join("mod.zip");
    tokio::fs::write(&zip, res.bytes().await?).await?;
    let out = into.join("unpacked");
    tokio::fs::create_dir_all(&out).await?;
    super::extractor::extract_archive(seven, lootden_shared::archives::ArchiveKind::Zip, &zip, &out, None).await?;
    let _ = tokio::fs::remove_file(&zip).await;
    // What fetch leaves is the unpacked folder alone.
    for e in std::fs::read_dir(&out)?.flatten() {
        std::fs::rename(e.path(), into.join(e.file_name()))?;
    }
    std::fs::remove_dir(&out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use lootden_shared::stardewmods::SmapiManifest;

    fn manifest(id: &str, name: &str, version: &str) -> String {
        format!(r#"{{"Name":"{name}","Author":"A","Version":"{version}","UniqueID":"{id}","EntryDll":"x.dll"}}"#)
    }

    fn shared(id: i64, folder: &str, unique: &str, updated: &str, enabled: bool) -> StardewMod {
        StardewMod {
            id,
            title: folder.into(),
            file_name: format!("{folder}.zip"),
            size_bytes: 1,
            folder: folder.into(),
            enabled,
            mods: vec![SmapiManifest {
                unique_id: unique.into(),
                name: folder.into(),
                author: None,
                version: "1.0.0".into(),
                description: None,
                content_pack_for: None,
                dependencies: vec![],
                update_keys: vec![],
                folder: String::new(),
            }],
            source_url: None,
            added_by: None,
            added_at: "2026-01-01".into(),
            updated_at: updated.into(),
            can_manage: true,
        }
    }

    #[tokio::test]
    async fn syncs_the_set_keeping_configs_and_switching_off_extras() {
        let root = std::env::temp_dir().join(format!("lootden-stardew-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mods = root.join("Mods");
        // A mod put there by hand, not in the set.
        std::fs::create_dir_all(mods.join("Handmade")).unwrap();
        std::fs::write(
            mods.join("Handmade/manifest.json"),
            manifest("me.hand", "Handmade", "1.0"),
        )
        .unwrap();
        let fetch = |m: StardewMod, into: PathBuf| async move {
            let dir = into.join(&m.folder);
            std::fs::create_dir_all(&dir)?;
            std::fs::write(
                dir.join("manifest.json"),
                manifest(&m.mods[0].unique_id, &m.title, "1.0.0"),
            )?;
            Ok(())
        };
        let set = vec![shared(1, "Lookup Anything", "pathoschild.lookup", "v1", true)];
        let r = sync_stardew_mods(&mods, &set, false, fetch).await.unwrap();
        assert_eq!(r.added, ["Lookup Anything"]);
        assert!(mods.join("Lookup Anything/manifest.json").is_file());
        // A config the player changed survives an update.
        std::fs::write(mods.join("Lookup Anything/config.json"), "{\"x\":1}").unwrap();
        let set = vec![shared(1, "Lookup Anything", "pathoschild.lookup", "v2", true)];
        let r = sync_stardew_mods(&mods, &set, true, fetch).await.unwrap();
        assert_eq!(r.updated, ["Lookup Anything"]);
        assert_eq!(
            std::fs::read_to_string(mods.join("Lookup Anything/config.json")).unwrap(),
            "{\"x\":1}"
        );
        // Strict: the hand-made mod is switched off, not deleted.
        assert_eq!(r.extras_off, ["Handmade"]);
        assert!(mods.join(".Handmade/manifest.json").is_file());
        // Switched off in the set: switched off here.
        let set = vec![shared(1, "Lookup Anything", "pathoschild.lookup", "v2", false)];
        let r = sync_stardew_mods(&mods, &set, false, fetch).await.unwrap();
        assert_eq!(r.switched_off, ["Lookup Anything"]);
        let local = scan_stardew_mods(&mods);
        assert!(local.iter().all(|m| !m.enabled));
        assert_eq!(
            local
                .iter()
                .find(|m| m.unique_id == "pathoschild.lookup")
                .unwrap()
                .shared_id,
            Some(1)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn finds_the_game_folder() {
        let root = std::env::temp_dir().join(format!("lootden-stardew-find-{}", std::process::id()));
        std::fs::create_dir_all(root.join("game")).unwrap();
        std::fs::write(root.join("game/Stardew Valley.dll"), b"x").unwrap();
        assert_eq!(find_stardew_dir(&root), Some(root.join("game")));
        let _ = std::fs::remove_dir_all(&root);
    }
}
