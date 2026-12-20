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
