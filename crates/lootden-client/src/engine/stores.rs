//! Games other stores' launchers installed on this PC (TS `stores/`: index, vdf, steam, epic,
//! gog, folders, windows): Steam's library folders, the Epic Games Launcher's manifests, GOG
//! Galaxy's registry entries, Heroic's lists on Linux, and folders someone picked. The desktop app
//! lists them beside LootDen's own games and starts them through the store's launcher link.
//! Not ported yet: EA, Ubisoft, Xbox, Amazon, Battle.net, Rockstar and Riot.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// A store game on this PC (TS `LocalStoreGame`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalStoreGame {
    pub addon: String,
    pub external_id: String,
    pub title: String,
    pub install_dir: String,
    /// How to start it (the store launcher's link).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<String>,
}

/// Link schemes store launchers register (TS `STORE_LAUNCH_SCHEMES`). Only these are opened, so
/// a game can't hand the app an arbitrary program to run.
pub const STORE_LAUNCH_SCHEMES: [&str; 13] = [
    "steam:",
    "com.epicgames.launcher:",
    "goggalaxy:",
    "heroic:",
    "itch:",
    "uplay:",
    "origin2:",
    "battlenet:",
    "xbox:",
    "msxbox:",
    "roblox:",
    "amazon-games:",
    "lootden-launcher:",
];

pub fn is_store_launch_url(url: &str) -> bool {
    let u = url.to_lowercase();
    STORE_LAUNCH_SCHEMES.iter().any(|s| u.starts_with(s))
}

// ---- Valve KeyValues (libraryfolders.vdf, appmanifest_*.acf) -------------------------------

/// A KeyValues value: text or a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Vdf {
    Text(String),
    Block(BTreeMap<String, Vdf>),
}

impl Vdf {
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Block(m) => m.get(key),
            Vdf::Text(_) => None,
        }
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(Vdf::Text(t)) => Some(t),
            _ => None,
        }
    }
}

/// Parses Valve's KeyValues text format (TS `parseVdf`).
pub fn parse_vdf(text: &str) -> Vdf {
    #[derive(PartialEq)]
    enum Tok {
        Str(String),
        Open,
        Close,
    }
    let mut toks = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(&c) = chars.peek() {
        match c {
            '"' => {
                chars.next();
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            if let Some(n) = chars.next() {
                                s.push(n);
                            }
                        }
                        '"' => break,
                        _ => s.push(c),
                    }
                }
                toks.push(Tok::Str(s));
            }
            '{' => {
                chars.next();
                toks.push(Tok::Open);
            }
            '}' => {
                chars.next();
                toks.push(Tok::Close);
            }
            '/' => {
                chars.next();
                if chars.peek() == Some(&'/') {
                    for c in chars.by_ref() {
                        if c == '\n' {
                            break;
                        }
                    }
                } else {
                    let mut s = String::from("/");
                    while let Some(&c) = chars.peek() {
                        if c.is_whitespace() || c == '{' || c == '}' || c == '"' {
                            break;
                        }
                        s.push(c);
                        chars.next();
                    }
                    toks.push(Tok::Str(s));
                }
            }
            c if c.is_whitespace() => {
                chars.next();
            }
            _ => {
                let mut s = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || c == '{' || c == '}' || c == '"' {
                        break;
                    }
                    s.push(c);
                    chars.next();
                }
                toks.push(Tok::Str(s));
            }
        }
    }
    fn block(toks: &[Tok], i: &mut usize) -> BTreeMap<String, Vdf> {
        let mut out = BTreeMap::new();
        while *i < toks.len() {
            let t = &toks[*i];
            *i += 1;
            match t {
                Tok::Close => break,
                Tok::Open => continue,
                Tok::Str(key) => match toks.get(*i) {
                    Some(Tok::Open) => {
                        *i += 1;
                        out.insert(key.clone(), Vdf::Block(block(toks, i)));
                    }
                    Some(Tok::Str(v)) => {
                        *i += 1;
                        out.insert(key.clone(), Vdf::Text(v.clone()));
                    }
                    _ => break,
                },
            }
        }
        out
    }
    let mut i = 0;
    Vdf::Block(block(&toks, &mut i))
}

// ---- Steam --------------------------------------------------------------------------------

/// Where Steam usually lives.
pub fn steam_roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        let reg = reg_query(r"HKCU\Software\Valve\Steam", false)
            .into_values()
            .next()
            .and_then(|v| v.get("SteamPath").cloned());
        reg.into_iter()
            .chain([
                r"C:\Program Files (x86)\Steam".to_string(),
                r"C:\Program Files\Steam".to_string(),
            ])
            .map(|p| PathBuf::from(p.replace('/', "\\")))
            .collect()
    } else {
        let home = home();
        vec![
            home.join(".steam/steam"),
            home.join(".local/share/Steam"),
            home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        ]
    }
}

/// Every Steam library folder: the main one plus those in libraryfolders.vdf.
pub fn steam_libraries(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    let doc = std::fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf"))
        .map(|t| parse_vdf(&t))
        .unwrap_or(Vdf::Block(BTreeMap::new()));
    let folders = doc.get("libraryfolders").or_else(|| doc.get("LibraryFolders"));
    if let Some(Vdf::Block(m)) = folders {
        for v in m.values() {
            // Newer files: { "path" "D:\\SteamLibrary" ... }; older ones: "1" "D:\\SteamLibrary".
            let p = match v {
                Vdf::Text(t) => Some(t.as_str()),
                Vdf::Block(_) => v.text("path"),
            };
            if let Some(p) = p.filter(|p| !p.chars().all(|c| c.is_ascii_digit())) {
                let p = PathBuf::from(p);
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    out
}

/// Games fully installed in one library folder, from its appmanifest_*.acf files.
pub fn steam_installed(library: &Path) -> Vec<LocalStoreGame> {
    let apps = library.join("steamapps");
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(&apps) else { return out };
    let mut names: Vec<String> = rd
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for f in names {
        let ok = f
            .strip_prefix("appmanifest_")
            .and_then(|r| r.strip_suffix(".acf"))
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()));
        if !ok {
            continue;
        }
        let doc = parse_vdf(&std::fs::read_to_string(apps.join(&f)).unwrap_or_default());
        let Some(state) = doc.get("AppState") else { continue };
        let (Some(appid), Some(name)) = (state.text("appid"), state.text("name")) else {
            continue;
        };
        // StateFlags 4 is "fully installed"; others are downloading, updating or uninstalled.
        if let Some(flags) = state.text("StateFlags")
            && flags.parse::<u64>().unwrap_or(0) & 4 == 0
        {
            continue;
        }
        // Proton, the Steam runtimes and redistributables are tools, not games.
        if ["Proton", "Steam Linux Runtime", "Steamworks Common Redistributables"]
            .iter()
            .any(|t| name.starts_with(t))
        {
            continue;
        }
        out.push(LocalStoreGame {
            addon: "steam".into(),
            store: Some("Steam".into()),
            external_id: appid.into(),
            title: name.into(),
            launch_url: Some(format!("steam://rungameid/{appid}")),
            install_dir: apps
                .join("common")
                .join(state.text("installdir").unwrap_or(""))
                .to_string_lossy()
                .into_owned(),
        });
    }
    out
}

fn steam_scan() -> Vec<LocalStoreGame> {
    let mut seen: BTreeMap<String, LocalStoreGame> = BTreeMap::new();
    for root in steam_roots() {
        for lib in steam_libraries(&root) {
            for g in steam_installed(&lib) {
                seen.insert(g.external_id.clone(), g);
            }
        }
    }
    seen.into_values().collect()
}

// ---- Epic -----------------------------------------------------------------------------------

fn epic_launch(ns: Option<&str>, item: Option<&str>, app: &str) -> Option<String> {
    let (ns, item) = (ns?, item?);
    Some(format!(
        "com.epicgames.launcher://apps/{}?action=launch&silent=true",
        crate::encode_component(&format!("{ns}:{item}:{app}"))
    ))
}

fn base_name(p: &str) -> String {
    p.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(p)
        .to_string()
}

/// One of the Epic Games Launcher's install manifests (.item files, JSON).
pub fn epic_from_manifest(text: &str) -> Option<LocalStoreGame> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct M {
        app_name: Option<String>,
        display_name: Option<String>,
        install_location: Option<String>,
        #[serde(rename = "bIsIncompleteInstall")]
        incomplete: Option<bool>,
        #[serde(rename = "bIsApplication")]
        application: Option<bool>,
        main_game_app_name: Option<String>,
        catalog_namespace: Option<String>,
        catalog_item_id: Option<String>,
    }
    let m: M = serde_json::from_str(text).ok()?;
    let app = m.app_name?;
    let dir = m.install_location?;
    if m.incomplete == Some(true) || m.application == Some(false) {
        return None;
    }
    // DLC installs carry their main game's AppName; the game itself is listed once.
    if m.main_game_app_name.as_deref().is_some_and(|g| g != app) {
        return None;
    }
    Some(LocalStoreGame {
        addon: "epic".into(),
        store: Some("Epic Games".into()),
        title: m
            .display_name
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| base_name(&dir)),
        launch_url: epic_launch(m.catalog_namespace.as_deref(), m.catalog_item_id.as_deref(), &app),
        external_id: app,
        install_dir: dir,
    })
}

/// Games Heroic installed from Epic (through Legendary).
pub fn epic_from_heroic(text: &str) -> Vec<LocalStoreGame> {
    #[derive(Deserialize)]
    struct G {
        app_name: Option<String>,
        title: Option<String>,
        install_path: Option<String>,
        is_dlc: Option<bool>,
    }
    let Ok(all) = serde_json::from_str::<BTreeMap<String, G>>(text) else {
        return Vec::new();
    };
    all.into_values()
        .filter(|g| g.is_dlc != Some(true))
        .filter_map(|g| {
            let (app, dir) = (g.app_name?, g.install_path?);
            Some(LocalStoreGame {
                addon: "epic".into(),
                store: Some("Epic Games".into()),
                title: g.title.filter(|t| !t.is_empty()).unwrap_or_else(|| base_name(&dir)),
                launch_url: Some(format!(
                    "heroic://launch?appName={}&runner=legendary",
                    crate::encode_component(&app)
                )),
                external_id: app,
                install_dir: dir,
            })
        })
        .collect()
}

fn config_home() -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join("AppData").join("Roaming"))
    } else {
        home().join(".config")
    }
}

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_default()
}

fn epic_scan() -> Vec<LocalStoreGame> {
    let mut found: BTreeMap<String, LocalStoreGame> = BTreeMap::new();
    for file in [
        config_home().join("heroic/legendaryConfig/legendary/installed.json"),
        home().join(".var/app/com.heroicgameslauncher.hgl/config/heroic/legendaryConfig/legendary/installed.json"),
    ] {
        if let Ok(t) = std::fs::read_to_string(file) {
            for g in epic_from_heroic(&t) {
                found.insert(g.external_id.clone(), g);
            }
        }
    }
    if cfg!(windows) {
        let data = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        let dir = data.join(r"Epic\EpicGamesLauncher\Data\Manifests");
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().ends_with(".item")
                && let Some(g) = std::fs::read_to_string(e.path())
                    .ok()
                    .and_then(|t| epic_from_manifest(&t))
            {
                found.insert(g.external_id.clone(), g);
            }
        }
    }
    found.into_values().collect()
}

// ---- GOG ------------------------------------------------------------------------------------

/// Games GOG Galaxy (or a GOG offline installer) put on Windows, from the registry.
pub fn gog_from_registry(keys: &BTreeMap<String, BTreeMap<String, String>>) -> Vec<LocalStoreGame> {
    keys.values()
        .filter_map(|v| {
            let id = v.get("gameID")?;
            let dir = v.get("path")?;
            Some(LocalStoreGame {
                addon: "gog".into(),
                store: Some("GOG".into()),
                external_id: id.clone(),
                title: v
                    .get("gameName")
                    .filter(|n| !n.is_empty())
                    .cloned()
                    .unwrap_or_else(|| base_name(dir)),
                install_dir: dir.clone(),
                launch_url: Some(format!("goggalaxy://openGameView/{id}")),
            })
        })
        .collect()
}

/// Games Heroic installed from GOG.
pub fn gog_from_heroic(text: &str) -> Vec<LocalStoreGame> {
    #[derive(Deserialize)]
    struct G {
        #[serde(rename = "appName")]
        app_name: Option<String>,
        install_path: Option<String>,
        title: Option<String>,
    }
    #[derive(Deserialize)]
    struct F {
        installed: Option<Vec<G>>,
    }
    let Ok(f) = serde_json::from_str::<F>(text) else {
        return Vec::new();
    };
    f.installed
        .unwrap_or_default()
        .into_iter()
        .filter_map(|g| {
            let (app, dir) = (g.app_name?, g.install_path?);
            Some(LocalStoreGame {
                addon: "gog".into(),
                store: Some("GOG".into()),
                title: g.title.filter(|t| !t.is_empty()).unwrap_or_else(|| base_name(&dir)),
                launch_url: Some(format!(
                    "heroic://launch?appName={}&runner=gog",
                    crate::encode_component(&app)
                )),
                external_id: app,
                install_dir: dir,
            })
        })
        .collect()
}

fn gog_scan() -> Vec<LocalStoreGame> {
    let mut found: BTreeMap<String, LocalStoreGame> = BTreeMap::new();
    for file in [
        config_home().join("heroic/gog_store/installed.json"),
        home().join(".var/app/com.heroicgameslauncher.hgl/config/heroic/gog_store/installed.json"),
    ] {
        if let Ok(t) = std::fs::read_to_string(file) {
            for g in gog_from_heroic(&t) {
                found.insert(g.external_id.clone(), g);
            }
        }
    }
    // Galaxy's own installs win: its link opens Galaxy rather than Heroic.
    if cfg!(windows) {
        for g in gog_from_registry(&reg_query(r"HKLM\SOFTWARE\WOW6432Node\GOG.com\Games", true)) {
            found.insert(g.external_id.clone(), g);
        }
    }
    found.into_values().collect()
}

// ---- Windows registry (reg query) ------------------------------------------------------------

/// Keys and their string values, from `reg query <key> /s` output (TS `parseRegQuery`).
pub fn parse_reg_query(out: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut keys: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current: Option<String> = None;
    for line in out.lines() {
        if line.starts_with("HKEY_") {
            let k = line.trim().to_string();
            keys.entry(k.clone()).or_default();
            current = Some(k);
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            continue;
        }
        let t = line.trim();
        for ty in ["REG_EXPAND_SZ", "REG_DWORD", "REG_SZ"] {
            let marker = format!("    {ty}");
            if let Some(i) = t.find(&marker)
                && let Some(k) = &current
            {
                let name = t[..i].trim().to_string();
                let value = t[i + marker.len()..].trim().to_string();
                keys.entry(k.clone()).or_default().insert(name, value);
                break;
            }
        }
    }
    keys
}

/// Runs `reg query` (Windows only); empty when the key doesn't exist.
pub fn reg_query(key: &str, recursive: bool) -> BTreeMap<String, BTreeMap<String, String>> {
    if !cfg!(windows) {
        return BTreeMap::new();
    }
    let mut cmd = std::process::Command::new("reg");
    cmd.arg("query").arg(key);
    if recursive {
        cmd.arg("/s");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    match cmd.output() {
        Ok(o) if o.status.success() => parse_reg_query(&String::from_utf8_lossy(&o.stdout)),
        _ => BTreeMap::new(),
    }
}

// ---- Picked folders --------------------------------------------------------------------------

fn gog_game(dir: &Path) -> Option<LocalStoreGame> {
    let info = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|f| {
            f.strip_prefix("goggame-")
                .and_then(|r| r.strip_suffix(".info"))
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
        })?;
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join(info)).ok()?).ok()?;
    let id = v["gameId"].as_str()?.to_string();
    // DLC folders carry their own info file pointing at the main game.
    if v["rootGameId"].as_str().is_some_and(|r| r != id) {
        return None;
    }
    Some(LocalStoreGame {
        addon: "gog".into(),
        store: Some("GOG".into()),
        title: v["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(String::from)
            .unwrap_or_else(|| base_name(&dir.to_string_lossy())),
        install_dir: dir.to_string_lossy().into_owned(),
        launch_url: Some(format!("goggalaxy://openGameView/{id}")),
        external_id: id,
    })
}

fn epic_game(dir: &Path) -> Option<LocalStoreGame> {
    let store = dir.join(".egstore");
    let file = std::fs::read_dir(&store)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().ends_with(".mancpn"))?;
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file.path()).ok()?).ok()?;
    let app = v["AppName"].as_str()?.to_string();
    Some(LocalStoreGame {
        addon: "epic".into(),
        store: Some("Epic Games".into()),
        title: base_name(&dir.to_string_lossy()),
        install_dir: dir.to_string_lossy().into_owned(),
        launch_url: epic_launch(v["CatalogNamespace"].as_str(), v["CatalogItemId"].as_str(), &app),
        external_id: app,
    })
}

/// Store games in a folder someone picked: a Steam library, and GOG and Epic game folders,
/// recognised by the files each store leaves in them (the folder and the folders inside it).
pub fn scan_folder(dir: &Path) -> Vec<LocalStoreGame> {
    let mut out = Vec::new();
    let is_steamapps = |p: &Path| {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("steamapps"))
    };
    let steam_lib = if is_steamapps(dir) {
        dir.parent().map(Path::to_path_buf)
    } else if dir.join("steamapps").is_dir() {
        Some(dir.to_path_buf())
    } else {
        None
    };
    if let Some(lib) = steam_lib {
        out.extend(steam_installed(&lib));
    }
    let children = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir());
    for d in std::iter::once(dir.to_path_buf()).chain(children) {
        if is_steamapps(&d) {
            continue;
        }
        if let Some(g) = gog_game(&d).or_else(|| epic_game(&d)) {
            out.push(g);
        }
    }
    out
}

/// Every store game on this PC from the ported launchers and the picked folders, each once
/// (a launcher's entry wins over a picked folder's).
pub fn scan_store_games(folders: &[PathBuf], disabled: &[String]) -> Vec<LocalStoreGame> {
    let off = |a: &str| disabled.iter().any(|d| d == a);
    let mut all = Vec::new();
    if !off("steam") {
        all.extend(steam_scan());
    }
    if !off("gog") {
        all.extend(gog_scan());
    }
    if !off("epic") {
        all.extend(epic_scan());
    }
    for f in folders {
        all.extend(scan_folder(f));
    }
    let mut seen = std::collections::HashSet::new();
    all.into_iter()
        .filter(|g| !off(&g.addon) && seen.insert(format!("{}:{}", g.addon, g.external_id)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vdf() {
        let doc = parse_vdf(
            r#"
"libraryfolders"
{
    "0" { "path" "C:\\Program Files (x86)\\Steam" "apps" { "620" "123" } }
    // a comment
    "1" "D:\\SteamLibrary"
}"#,
        );
        let f = doc.get("libraryfolders").unwrap();
        assert_eq!(f.get("0").unwrap().text("path"), Some(r"C:\Program Files (x86)\Steam"));
        assert_eq!(f.text("1"), Some(r"D:\SteamLibrary"));
    }

    #[test]
    fn finds_steam_games_and_skips_tools_and_half_installs() {
        let lib = std::env::temp_dir().join(format!("lootden-steam-{}", std::process::id()));
        let apps = lib.join("steamapps");
        std::fs::create_dir_all(&apps).unwrap();
        let acf = |id: &str, name: &str, flags: &str| {
            format!(
                "\"AppState\" {{ \"appid\" \"{id}\" \"name\" \"{name}\" \"StateFlags\" \"{flags}\" \"installdir\" \"{name}\" }}"
            )
        };
        std::fs::write(apps.join("appmanifest_620.acf"), acf("620", "Portal 2", "4")).unwrap();
        std::fs::write(apps.join("appmanifest_1.acf"), acf("1", "Proton 9.0", "4")).unwrap();
        std::fs::write(apps.join("appmanifest_2.acf"), acf("2", "Half Downloaded", "1026")).unwrap();
        std::fs::write(apps.join("notes.txt"), "x").unwrap();
        let games = steam_installed(&lib);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "Portal 2");
        assert_eq!(games[0].launch_url.as_deref(), Some("steam://rungameid/620"));
        assert_eq!(
            scan_folder(&apps).len(),
            1,
            "a picked steamapps folder is a Steam library"
        );
        let _ = std::fs::remove_dir_all(&lib);
    }

    #[test]
    fn reads_epic_manifests_and_heroic() {
        let g = epic_from_manifest(
            r#"{"AppName":"Fortnite","DisplayName":"Fortnite","InstallLocation":"C:\\Games\\Fortnite","CatalogNamespace":"fn","CatalogItemId":"abc"}"#,
        )
        .unwrap();
        assert_eq!(g.external_id, "Fortnite");
        assert!(
            g.launch_url
                .unwrap()
                .starts_with("com.epicgames.launcher://apps/fn%3Aabc%3AFortnite")
        );
        assert!(epic_from_manifest(r#"{"AppName":"DLC1","MainGameAppName":"Game","InstallLocation":"x"}"#).is_none());
        assert!(epic_from_manifest(r#"{"AppName":"A","InstallLocation":"x","bIsIncompleteInstall":true}"#).is_none());
        let h = epic_from_heroic(
            r#"{"a":{"app_name":"Hades","title":"Hades","install_path":"/g/Hades"},"b":{"app_name":"D","install_path":"/g/D","is_dlc":true}}"#,
        );
        assert_eq!(h.len(), 1);
        assert_eq!(
            h[0].launch_url.as_deref(),
            Some("heroic://launch?appName=Hades&runner=legendary")
        );
    }

    #[test]
    fn reads_gog_registry_and_heroic() {
        let keys = parse_reg_query(
            "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\WOW6432Node\\GOG.com\\Games\\1207658924\r\n    gameID    REG_SZ    1207658924\r\n    gameName    REG_SZ    Unreal Gold\r\n    path    REG_SZ    C:\\GOG Games\\Unreal Gold\r\n",
        );
        let g = gog_from_registry(&keys);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].title, "Unreal Gold");
        assert_eq!(g[0].install_dir, r"C:\GOG Games\Unreal Gold");
        assert_eq!(g[0].launch_url.as_deref(), Some("goggalaxy://openGameView/1207658924"));
        let h = gog_from_heroic(r#"{"installed":[{"appName":"1","install_path":"/g/Witcher","title":"The Witcher"}]}"#);
        assert_eq!(h[0].title, "The Witcher");
    }

    #[test]
    fn only_store_links_are_launchable() {
        assert!(is_store_launch_url("steam://rungameid/620"));
        assert!(is_store_launch_url("HEROIC://launch?x"));
        assert!(!is_store_launch_url("file:///C:/evil.exe"));
        assert!(!is_store_launch_url("https://example.com"));
    }
}
