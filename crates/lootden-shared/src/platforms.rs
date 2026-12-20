//! Systems LootDen knows, from `packages/shared/src/platforms.ts` and `arcade.ts`.
//! PC games live at the top of the games folder; everything else in Emulation/<platform>/.

use std::sync::LazyLock;

use fancy_regex::Regex;

use crate::archives::is;

/// The PC platform: the default for anything outside Emulation/.
pub const PC_PLATFORM: &str = "pc";
/// Android games: APKs the LootDen Android app installs.
pub const ANDROID_PLATFORM: &str = "android";
/// Arcade games, played through TeknoParrot.
pub const ARCADE_PLATFORM: &str = "arcade";

/// A system's id and the other folder names that mean it, in the TS PLATFORMS order.
pub const PLATFORM_ALIASES: &[(&str, &[&str])] = &[
    ("pc", &["windows", "win"]),
    ("ps1", &["psx", "playstation", "ps"]),
    ("ps2", &["playstation2"]),
    ("ps3", &["playstation3"]),
    ("xbox", &["xbox-original", "ogxbox"]),
    ("x360", &["xbox360", "360"]),
    ("psp", &[]),
    ("nes", &["famicom", "fc"]),
    ("snes", &["sfc", "superfamicom"]),
    ("n64", &[]),
    ("gb", &["gameboy"]),
    ("gbc", &["gameboycolor"]),
    ("gba", &["gameboyadvance"]),
    ("nds", &["ds"]),
    ("gamecube", &["gc", "ngc"]),
    ("wii", &[]),
    ("genesis", &["megadrive", "md"]),
    ("saturn", &["ss"]),
    ("dreamcast", &["dc"]),
    ("switch", &["nsw", "ns", "nintendoswitch", "switch1"]),
    ("switch2", &["ns2", "nsw2", "nintendoswitch2", "switch-2"]),
    ("arcade", &["teknoparrot", "tp", "parrot", "arcadepc"]),
    ("android", &["apk", "apks"]),
];

/// The platform id for an Emulation/ folder name; unknown folders become their own id.
pub fn platform_for(folder: &str) -> String {
    let key: String = folder
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_')
        .collect();
    PLATFORM_ALIASES
        .iter()
        .find(|(id, aliases)| *id == key || aliases.contains(&key.as_str()))
        .map(|(id, _)| id.to_string())
        .unwrap_or(key)
}

/// How the UI shows a system (the display part of the TS `Platform`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformInfo {
    pub id: String,
    pub name: String,
    /// Short label for badges and tabs.
    pub short: String,
    /// Box art shape as width / height, so each system's grid looks like its shelf.
    pub cover_aspect: f64,
    /// Accent colour for the system's header and badges.
    pub color: String,
}

/// (id, name, short, cover aspect, colour), in the TS PLATFORMS order.
const PLATFORM_LOOKS: &[(&str, &str, &str, f64, &str)] = &[
    ("pc", "PC", "PC", 3.0 / 4.0, "#4aa8ff"),
    ("ps1", "PlayStation", "PS1", 1.0, "#9aa0a6"),
    ("ps2", "PlayStation 2", "PS2", 0.7, "#3b5fd9"),
    ("ps3", "PlayStation 3", "PS3", 0.86, "#d0d4da"),
    ("xbox", "Xbox", "Xbox", 0.7, "#3fbf3f"),
    ("x360", "Xbox 360", "X360", 0.7, "#5dc21e"),
    ("psp", "PlayStation Portable", "PSP", 0.58, "#6c6f75"),
    ("nes", "NES", "NES", 0.73, "#e4002b"),
    ("snes", "Super Nintendo", "SNES", 1.38, "#7b5cc4"),
    ("n64", "Nintendo 64", "N64", 1.38, "#2a9d3c"),
    ("gb", "Game Boy", "GB", 1.0, "#8bac0f"),
    ("gbc", "Game Boy Color", "GBC", 1.0, "#c4219e"),
    ("gba", "Game Boy Advance", "GBA", 1.0, "#5a3fc0"),
    ("nds", "Nintendo DS", "DS", 0.9, "#a7a9ac"),
    ("gamecube", "GameCube", "GC", 0.7, "#6a4fc9"),
    ("wii", "Wii", "Wii", 0.7, "#38b6e8"),
    ("genesis", "Sega Genesis", "Genesis", 0.7, "#1f1f1f"),
    ("saturn", "Sega Saturn", "Saturn", 0.7, "#4a6fb5"),
    ("dreamcast", "Dreamcast", "DC", 1.0, "#f26522"),
    ("switch", "Nintendo Switch", "Switch", 0.62, "#e60012"),
    ("switch2", "Nintendo Switch 2", "Switch 2", 0.62, "#ff4554"),
    ("arcade", "Arcade", "Arcade", 3.0 / 4.0, "#ff8a00"),
    ("android", "Android", "Android", 3.0 / 4.0, "#3ddc84"),
];

/// Every system LootDen knows, in the TS PLATFORMS order (for "Send to" menus).
pub fn known_platforms() -> Vec<PlatformInfo> {
    PLATFORM_LOOKS.iter().map(|p| platform_info(p.0)).collect()
}

/// The TS `platformFor` for display: a known system by id or alias, else a plain one named
/// after the folder.
pub fn platform_info(folder: &str) -> PlatformInfo {
    let id = platform_for(folder);
    match PLATFORM_LOOKS.iter().find(|p| p.0 == id) {
        Some(&(id, name, short, cover_aspect, color)) => PlatformInfo {
            id: id.into(),
            name: name.into(),
            short: short.into(),
            cover_aspect,
            color: color.into(),
        },
        None => PlatformInfo {
            id,
            name: folder.into(),
            short: folder.chars().take(8).collect(),
            cover_aspect: 3.0 / 4.0,
            color: "#888888".into(),
        },
    }
}

/// Where a platform sorts: PC first, then the TS PLATFORMS order, unknown ones last.
pub fn platform_order(id: &str) -> usize {
    PLATFORM_ALIASES
        .iter()
        .position(|(p, _)| *p == id)
        .unwrap_or(usize::MAX)
}

static ROM_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(\.[a-z0-9]{1,5})+$").unwrap());
static PARROT_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(teknoparrot|parrot)$").unwrap());
static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*[(\[][^)\]]*[)\]]").unwrap());
static DOTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_+|\.(?=\S)").unwrap());

/// "Crash Bandicoot (USA) (Rev 1) [!]" -> "Crash Bandicoot"; region and dump tags only confuse metadata search.
pub fn rom_title(name: &str, is_file: bool) -> String {
    let base = if is_file {
        ROM_EXT.replace(name, "")
    } else {
        PARROT_EXT.replace(name, "")
    };
    let base = TAGS.replace_all(&base, "");
    // Scene-style "Super.Mario.World" dots become spaces; "Dr. Mario" keeps its dot.
    let base = DOTS.replace_all(&base, " ");
    base.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A game LootDen knows the TeknoParrot profile for.
pub struct ArcadeGame {
    pub profile: &'static str,
    pub title: &'static str,
    pub pattern: &'static str,
}

pub const ARCADE_GAMES: &[ArcadeGame] = &[
    ArcadeGame {
        profile: "Daytona3NSE",
        title: "Daytona Championship USA New Season Edition",
        pattern: r"(?i)daytona.*(championship|usa|3).*(nse|new season)|daytona\s*3\s*nse",
    },
    ArcadeGame {
        profile: "Daytona3",
        title: "Daytona Championship USA",
        pattern: r"(?i)daytona.*championship|daytona\s*(usa\s*)?3\b|^daytona3$",
    },
];

static PROFILE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.(teknoparrot|parrot|game)$").unwrap());

/// The TeknoParrot profile for a game from its folder name or title, when LootDen can tell.
pub fn arcade_profile_for(folder: &str, title: &str) -> Option<String> {
    let base = folder.split(['\\', '/']).rfind(|s| !s.is_empty()).unwrap_or("");
    if is(&PROFILE_SUFFIX, base) {
        let name = PROFILE_SUFFIX.replace(base, "").into_owned();
        if !name.is_empty() {
            return Some(name);
        }
    }
    for name in [base, title] {
        if let Some(g) = ARCADE_GAMES
            .iter()
            .find(|g| Regex::new(g.pattern).map(|r| is(&r, name)).unwrap_or(false))
        {
            return Some(g.profile.to_string());
        }
    }
    None
}

pub fn arcade_game(profile: &str) -> Option<&'static ArcadeGame> {
    ARCADE_GAMES.iter().find(|g| g.profile.eq_ignore_ascii_case(profile))
}

#[cfg(test)]
mod tests {
    #[test]
    fn platform_info_knows_systems_and_aliases() {
        let p = super::platform_info("PSX");
        assert_eq!((p.id.as_str(), p.short.as_str(), p.cover_aspect), ("ps1", "PS1", 1.0));
        let odd = super::platform_info("Pinball Machines");
        assert_eq!(
            (odd.name.as_str(), odd.short.as_str(), odd.color.as_str()),
            ("Pinball Machines", "Pinball ", "#888888")
        );
    }

    use super::*;

    #[test]
    fn platforms_by_folder() {
        assert_eq!(platform_for("PSX"), "ps1");
        assert_eq!(platform_for("Mega Drive"), "genesis");
        assert_eq!(platform_for("snes"), "snes");
        assert_eq!(platform_for("Weird_System"), "weirdsystem");
    }

    #[test]
    fn rom_titles() {
        assert_eq!(
            rom_title("Crash Bandicoot (USA) (Rev 1) [!].cue", true),
            "Crash Bandicoot"
        );
        assert_eq!(rom_title("Super Mario World (USA).sfc", true), "Super Mario World");
        assert_eq!(rom_title("Super.Mario.World", false), "Super Mario World");
        assert_eq!(rom_title("Dr. Mario", false), "Dr. Mario");
        assert_eq!(rom_title("Daytona3.teknoparrot", false), "Daytona3");
    }

    #[test]
    fn arcade_profiles() {
        assert_eq!(
            arcade_profile_for("Daytona3.teknoparrot", "Daytona3").as_deref(),
            Some("Daytona3")
        );
        assert_eq!(
            arcade_profile_for("Daytona Championship USA", "x").as_deref(),
            Some("Daytona3")
        );
        assert_eq!(arcade_profile_for("Something", "Else"), None);
    }
}
