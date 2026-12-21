//! The systems LootDen plays on Android, and which file of a game an emulator opens. A port of
//! the TS Android app's `Emulators.kt` (PLATFORMS, pickRom, isSwitchAddon): the same ids and
//! file types as packages/shared/src/platforms.ts. Xbox, Xbox 360 and Switch 2 aren't here:
//! nothing plays them on an Android handheld yet.

use std::sync::LazyLock;

use fancy_regex::Regex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub id: &'static str,
    pub name: &'static str,
    /// File types the emulators open, best first.
    pub extensions: &'static [&'static str],
}

pub const PLATFORMS: &[Platform] = &[
    Platform {
        id: "ps1",
        name: "PlayStation",
        extensions: &["m3u", "cue", "chd", "pbp", "iso", "bin", "img", "ecm"],
    },
    Platform {
        id: "ps2",
        name: "PlayStation 2",
        extensions: &["chd", "iso", "cso", "zso", "cue", "bin", "gz"],
    },
    Platform {
        id: "ps3",
        name: "PlayStation 3",
        extensions: &["bin", "iso", "pkg"],
    },
    Platform {
        id: "psp",
        name: "PlayStation Portable",
        extensions: &["chd", "cso", "iso", "pbp"],
    },
    Platform {
        id: "nes",
        name: "NES",
        extensions: &["nes", "fds", "unf", "zip", "7z"],
    },
    Platform {
        id: "snes",
        name: "Super Nintendo",
        extensions: &["sfc", "smc", "zip", "7z"],
    },
    Platform {
        id: "n64",
        name: "Nintendo 64",
        extensions: &["z64", "n64", "v64", "zip", "7z"],
    },
    Platform {
        id: "gb",
        name: "Game Boy",
        extensions: &["gb", "zip", "7z"],
    },
    Platform {
        id: "gbc",
        name: "Game Boy Color",
        extensions: &["gbc", "gb", "zip", "7z"],
    },
    Platform {
        id: "gba",
        name: "Game Boy Advance",
        extensions: &["gba", "zip", "7z"],
    },
    Platform {
        id: "nds",
        name: "Nintendo DS",
        extensions: &["nds", "zip", "7z"],
    },
    Platform {
        id: "gamecube",
        name: "GameCube",
        extensions: &["rvz", "iso", "gcm", "ciso"],
    },
    Platform {
        id: "wii",
        name: "Wii",
        extensions: &["rvz", "wbfs", "iso"],
    },
    Platform {
        id: "genesis",
        name: "Sega Genesis",
        extensions: &["md", "gen", "smd", "bin", "zip", "7z"],
    },
    Platform {
        id: "saturn",
        name: "Sega Saturn",
        extensions: &["m3u", "cue", "chd"],
    },
    Platform {
        id: "dreamcast",
        name: "Dreamcast",
        extensions: &["m3u", "gdi", "chd", "cdi"],
    },
    Platform {
        id: "switch",
        name: "Nintendo Switch",
        extensions: &["xci", "nsp", "xcz", "nsz"],
    },
];

pub fn platform_by_id(id: &str) -> Option<&'static Platform> {
    PLATFORMS.iter().find(|p| p.id == id)
}

fn has_ext(file: &str, ext: &str) -> bool {
    let f = file.to_ascii_lowercase();
    f.len() > ext.len() + 1 && f.ends_with(ext) && f.as_bytes()[f.len() - ext.len() - 1] == b'.'
}

fn depth(f: &str) -> usize {
    f.matches('/').count()
}

/// A PS3 folder game's start file.
static PS3_EBOOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|/)ps3_game/usrdir/eboot\.bin$").unwrap());

/// The file an emulator should open: playlists and cue sheets before their tracks, then the
/// platform's types in order, the shallowest first. PS3 folder games open through their
/// EBOOT.BIN; a Switch game's own file comes before its updates and DLC.
pub fn pick_rom(files: &[String], platform: &Platform) -> Option<String> {
    if platform.id == "ps3"
        && let Some(f) = files
            .iter()
            .find(|f| PS3_EBOOT.is_match(&f.to_lowercase()).unwrap_or(false))
    {
        return Some(f.clone());
    }
    if platform.id == "switch" {
        let ext_rank = |f: &str| {
            platform
                .extensions
                .iter()
                .position(|e| has_ext(f, e))
                .unwrap_or(usize::MAX)
        };
        let mut games: Vec<&String> = files.iter().filter(|f| ext_rank(f) != usize::MAX).collect();
        games.sort_by(|a, b| {
            (is_switch_addon(a), ext_rank(a), depth(a), a.as_str()).cmp(&(
                is_switch_addon(b),
                ext_rank(b),
                depth(b),
                b.as_str(),
            ))
        });
        return games.first().map(|s| s.to_string());
    }
    for ext in platform.extensions {
        let mut hits: Vec<&String> = files.iter().filter(|f| has_ext(f, ext)).collect();
        if !hits.is_empty() {
            hits.sort_by(|a, b| (depth(a), a.as_str()).cmp(&(depth(b), b.as_str())));
            return Some(hits[0].clone());
        }
    }
    None
}

static ADDON_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)[\[(]\s*(upd|update|dlc|patch)\b[^\])]*[\])]|\b(update|dlc)\b").unwrap());
static VERSION_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[\[(]v(?!0[\])])\d+[\])]").unwrap());
static TITLE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(0100[0-9a-fA-F]{12})").unwrap());
static BASE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[02468aceACE]000$").unwrap());

/// An update or DLC NSP rather than the game itself: tagged [UPD] or [DLC], a version above
/// v0, or a title id that isn't a base game's (packages/shared isSwitchAddon).
pub fn is_switch_addon(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    if ADDON_TAG.is_match(name).unwrap_or(false) || VERSION_TAG.is_match(name).unwrap_or(false) {
        return true;
    }
    let Ok(Some(c)) = TITLE_ID.captures(name) else {
        return false;
    };
    let id = c.get(1).map_or("", |m| m.as_str());
    !BASE_ID.is_match(id).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(files: &[&str]) -> Vec<String> {
        files.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn playlists_and_cue_sheets_come_before_their_tracks() {
        let ps1 = platform_by_id("ps1").unwrap();
        let files = v(&["Game (Track 1).bin", "Game (Track 2).bin", "Game.cue"]);
        assert_eq!(pick_rom(&files, ps1).as_deref(), Some("Game.cue"));
        let files = v(&["Disc 1/Game.cue", "Game.m3u", "Disc 1/Game.bin"]);
        assert_eq!(pick_rom(&files, ps1).as_deref(), Some("Game.m3u"));
        assert_eq!(pick_rom(&v(&["readme.txt"]), ps1), None);
    }

    #[test]
    fn the_shallowest_file_wins() {
        let snes = platform_by_id("snes").unwrap();
        let files = v(&["extras/B.sfc", "A.sfc"]);
        assert_eq!(pick_rom(&files, snes).as_deref(), Some("A.sfc"));
        // The extension must be a real one, not the end of a longer name.
        assert_eq!(pick_rom(&v(&["notes.xsfc"]), snes), None);
    }

    #[test]
    fn ps3_folder_games_start_from_eboot() {
        let ps3 = platform_by_id("ps3").unwrap();
        let files = v(&[
            "Game/PS3_GAME/USRDIR/EBOOT.BIN",
            "Game/PS3_GAME/ICON0.PNG",
            "Game/other.bin",
        ]);
        assert_eq!(pick_rom(&files, ps3).as_deref(), Some("Game/PS3_GAME/USRDIR/EBOOT.BIN"));
    }

    #[test]
    fn switch_games_come_before_their_updates_and_dlc() {
        let sw = platform_by_id("switch").unwrap();
        let files = v(&[
            "Zelda [01006BB00C6F0800][v131072].nsp",
            "Zelda [01006BB00C6F0000][v0].nsp",
            "Zelda [DLC].nsp",
        ]);
        assert_eq!(
            pick_rom(&files, sw).as_deref(),
            Some("Zelda [01006BB00C6F0000][v0].nsp")
        );
        assert!(is_switch_addon("Game (Update 1.2).nsp"));
        assert!(is_switch_addon("Game [v65536].nsp"));
        assert!(!is_switch_addon("Game [v0].nsp"));
        assert!(!is_switch_addon("Game.xci"));
        assert!(is_switch_addon("Game [0100ABCD12340801].nsp"));
        assert!(!is_switch_addon("Game [0100ABCD12340000].nsp"));
    }

    #[test]
    fn platform_ids_are_the_servers() {
        let known: Vec<String> = lootden_shared::known_platforms().into_iter().map(|p| p.id).collect();
        for p in PLATFORMS {
            assert!(known.iter().any(|k| k == p.id), "{} isn't a server platform", p.id);
        }
    }
}
