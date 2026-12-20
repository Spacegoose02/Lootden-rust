//! Systems, emulators and BIOS files: `packages/shared/src/platforms.ts` (the full `PLATFORMS`
//! table and the browser-play helpers) and `emulators.ts`.
//!
//! The tables are the TS app's own, exported to `data/*.json` by `scripts/export-shared-data.mjs`,
//! so `GET /api/emulation` sends exactly what the TS server sends. Re-run that script when the TS
//! tables change.

use std::sync::LazyLock;

use fancy_regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::archives::is;

/// `PLATFORMS` as the TS app sends it.
pub static PLATFORMS_JSON: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("../data/platforms.json")).expect("platforms.json"));
/// `EMULATORS` as the TS app sends it.
pub static EMULATORS_JSON: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("../data/emulators.json")).expect("emulators.json"));

/// A system LootDen knows (TS `Platform`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformInfo {
    pub id: String,
    pub name: String,
    pub short: String,
    pub aliases: Vec<String>,
    pub cover_aspect: f64,
    pub color: String,
    pub emulator: Option<String>,
    pub extensions: Vec<String>,
    pub igdb: Option<u32>,
    pub rawg: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_core: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_player: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
}

pub static PLATFORMS: LazyLock<Vec<PlatformInfo>> =
    LazyLock::new(|| serde_json::from_value(PLATFORMS_JSON.clone()).expect("platforms.json shape"));

/// A platform by id or folder alias; unknown folders become their own basic platform (TS `platformFor`).
pub fn platform_info(folder: &str) -> PlatformInfo {
    let key: String = folder
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_')
        .collect();
    if let Some(p) = PLATFORMS
        .iter()
        .find(|p| p.id == key || p.aliases.contains(&key))
    {
        return p.clone();
    }
    PlatformInfo {
        id: key,
        name: folder.to_string(),
        short: folder.chars().take(8).collect(),
        aliases: vec![],
        cover_aspect: 0.75,
        color: "#888888".into(),
        emulator: None,
        extensions: vec![],
        igdb: None,
        rawg: None,
        browser_core: None,
        browser_player: None,
        note: None,
        runner: None,
    }
}

/// Disc images TabStationToo reads, best first.
pub const TABSTATIONTOO_DISCS: &[&str] = &["chd", "iso", "cso", "zso", "bin", "img", "gz"];

/// A file of a game, by its index in the game's file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFile {
    pub path: String,
    pub index: usize,
}

/// The file to stream to the in-browser emulator, or None when the game can't play there
/// (TS `browserRomFile`): the browser loads one file, so multi-file games don't work.
pub fn browser_rom_file(files: &[IndexedFile], platform: &PlatformInfo) -> Option<IndexedFile> {
    if platform.browser_core.is_none() && platform.browser_player.is_none() {
        return None;
    }
    let tab = platform.browser_player.as_deref() == Some("tabstationtoo");
    let exts: Vec<&str> = if tab {
        TABSTATIONTOO_DISCS.to_vec()
    } else {
        platform.extensions.iter().map(String::as_str).collect()
    };
    let singles: Vec<&str> = exts
        .into_iter()
        .filter(|e| !["m3u", "cue", "gdi"].contains(e))
        .collect();
    let ends = |f: &IndexedFile, e: &str| f.path.to_lowercase().ends_with(&format!(".{e}"));
    if files.len() == 1 {
        let f = &files[0];
        return (platform.browser_player.is_none() || singles.iter().any(|e| ends(f, e))).then(|| f.clone());
    }
    for ext in singles {
        let hits: Vec<_> = files.iter().filter(|f| ends(f, ext)).collect();
        if hits.len() == 1 {
            return Some(hits[0].clone());
        }
    }
    None
}

/// The in-game save inside a save backup, at the path the desktop emulator uses (TS `sharedSavePath`).
pub fn shared_save_path(platform: &PlatformInfo, rom_file: &str) -> Option<String> {
    let name = rom_file.rsplit('/').next().unwrap_or(rom_file);
    let base = match name.rfind('.') {
        Some(i) => &name[..i],
        None => name,
    };
    if platform.id == "ps1" {
        return Some(format!("memcards/{base}_1.mcd"));
    }
    (platform.emulator.as_deref() == Some("retroarch")).then(|| format!("saves/{base}.srm"))
}

/// A BIOS or firmware file an emulator needs (TS `BiosRequirement`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BiosRequirement {
    pub id: String,
    pub label: String,
    /// Case-insensitive pattern for file names that satisfy it.
    #[serde(rename = "match")]
    pub pattern: String,
    pub examples: Vec<String>,
    pub required: bool,
    pub folder: String,
    #[serde(default)]
    pub platform: Option<String>,
}

impl BiosRequirement {
    pub fn matches(&self, name: &str) -> bool {
        Regex::new(&format!("(?i){}", self.pattern))
            .map(|r| is(&r, name))
            .unwrap_or(false)
    }
}

/// An emulator the desktop app can set up (TS `EmulatorInfo`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmulatorInfo {
    pub id: String,
    pub name: String,
    pub platforms: Vec<String>,
    pub bios: Vec<BiosRequirement>,
    pub save_sync: bool,
}

pub static EMULATORS: LazyLock<Vec<EmulatorInfo>> =
    LazyLock::new(|| serde_json::from_value(EMULATORS_JSON.clone()).expect("emulators.json shape"));

pub fn emulator_info(id: &str) -> Option<&'static EmulatorInfo> {
    EMULATORS.iter().find(|e| e.id == id)
}

/// Which BIOS requirement a file name satisfies, if any (TS `biosRequirementFor`).
pub fn bios_requirement_for(
    file_name: &str,
    emulator: Option<&str>,
) -> Option<(&'static EmulatorInfo, &'static BiosRequirement)> {
    EMULATORS
        .iter()
        .filter(|e| emulator.is_none_or(|id| e.id == id))
        .find_map(|e| e.bios.iter().find(|r| r.matches(file_name)).map(|r| (e, r)))
}

/// A BIOS file an admin uploaded to the server for every player's emulators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerBiosFile {
    pub name: String,
    pub emulator: String,
    pub size: u64,
    pub sha1: String,
    pub uploaded_at: String,
}

/// Most cabinets an arcade game links, from the TS `ARCADE_GAMES` table (8 when it doesn't say).
pub fn arcade_max_cabinets(profile: Option<&str>) -> u32 {
    static GAMES: LazyLock<Value> =
        LazyLock::new(|| serde_json::from_str(include_str!("../data/arcade-games.json")).expect("arcade-games.json"));
    profile
        .and_then(|p| {
            GAMES
                .as_array()?
                .iter()
                .find(|g| g["profile"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(p)))
        })
        .and_then(|g| g["link"]["maxCabinets"].as_u64())
        .filter(|n| *n > 0)
        .map(|n| n as u32)
        .unwrap_or(8)
}

/// A linked race forming on the server (TS `ArcadeLobby`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArcadeLobby {
    pub game_id: String,
    pub profile: Option<String>,
    pub members: Vec<ArcadeMember>,
    pub max_cabinets: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArcadeMember {
    pub device: String,
    pub name: String,
    pub address: Option<String>,
    pub cabinet: u32,
    pub joined_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<IndexedFile> {
        paths
            .iter()
            .enumerate()
            .map(|(index, p)| IndexedFile {
                path: p.to_string(),
                index,
            })
            .collect()
    }

    #[test]
    fn tells_ps1_ps2_and_xbox_bios_names_apart() {
        let emu = |n: &str| bios_requirement_for(n, None).map(|(e, _)| e.id.as_str());
        for n in [
            "scph5501.bin",
            "SCPH1001.BIN",
            "scph-7502.bin",
            "scph101.bin",
            "psxonpsp660.bin",
        ] {
            assert_eq!(emu(n), Some("duckstation"), "{n}");
        }
        for n in [
            "scph39001.bin",
            "SCPH-70012.bin",
            "SCPH-30004R.bin",
            "scph10000.bin",
            "SCPH-70012_BIOS_V12_USA_200.BIN",
            "ps2-0230a-20080220.bin",
        ] {
            assert_eq!(emu(n), Some("pcsx2"), "{n}");
        }
        for n in ["xbox_bios.bin", "Complex_4627.bin", "mcpx_1.0.bin"] {
            assert_eq!(emu(n), Some("xemu"), "{n}");
        }
        assert_eq!(emu("PS3UPDAT.PUP"), Some("rpcs3"));
    }

    #[test]
    fn picks_a_disc_tabstationtoo_can_read() {
        let ps2 = platform_info("ps2");
        let pick = |p: &[&str]| browser_rom_file(&files(p), &ps2).map(|f| f.path);
        assert_eq!(pick(&["Okami.iso"]).as_deref(), Some("Okami.iso"));
        assert_eq!(pick(&["a.cue", "a.bin"]).as_deref(), Some("a.bin"));
        assert_eq!(pick(&["a.cue", "a (Track 1).bin", "a (Track 2).bin"]), None);
        assert_eq!(pick(&["Okami.7z"]), None, "archives need the desktop app");
        assert_eq!(browser_rom_file(&files(&["x.exe"]), &platform_info("pc")), None);
        assert_eq!(
            browser_rom_file(&files(&["Mario.zip"]), &platform_info("snes"))
                .map(|f| f.path)
                .as_deref(),
            Some("Mario.zip")
        );
    }

    #[test]
    fn save_paths_and_tables() {
        assert_eq!(
            shared_save_path(&platform_info("ps1"), "Crash/Crash (USA).cue").as_deref(),
            Some("memcards/Crash (USA)_1.mcd")
        );
        assert_eq!(
            shared_save_path(&platform_info("snes"), "Mario.sfc").as_deref(),
            Some("saves/Mario.srm")
        );
        assert_eq!(shared_save_path(&platform_info("ps2"), "a.iso"), None);
        assert_eq!(platform_info("PSX").id, "ps1");
        assert_eq!(platform_info("Weird Thing").name, "Weird Thing");
        assert_eq!(arcade_max_cabinets(Some("daytona3")), 8);
        // The JSON keeps whole numbers whole, as JS writes them.
        assert_eq!(PLATFORMS_JSON[1]["coverAspect"].to_string(), "1");
    }
}
