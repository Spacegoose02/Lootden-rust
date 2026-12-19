//! What the metadata sources answer: port of packages/server/src/metadata/types.ts, plus each
//! platform's ids at IGDB and RAWG (packages/shared/src/platforms.ts).

use lootden_shared::{AgeRating, ControllerSupport};

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub provider: String,
    pub provider_id: String,
    pub name: String,
    pub year: Option<i32>,
    pub cover_url: Option<String>,
    /// Found by the ROM's checksum rather than its name, so it is trusted whatever the title says.
    pub exact: bool,
}

/// A game in full from one source.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProviderResult {
    pub provider: String,
    pub provider_id: String,
    pub name: String,
    pub summary: Option<String>,
    pub cover_url: Option<String>,
    pub screenshots: Vec<String>,
    pub genres: Vec<String>,
    pub themes: Vec<String>,
    pub game_modes: Vec<String>,
    pub release_date: Option<String>,
    pub rating: Option<f64>,
    pub age_ratings: Vec<AgeRating>,
    pub controller_support: Option<ControllerSupport>,
    pub steam_app_id: Option<String>,
}

/// What is known about an emulated game's file, for sources that match ROMs by checksum.
#[derive(Debug, Clone)]
pub struct RomHints {
    pub file_name: String,
    pub size: u64,
    pub path: std::path::PathBuf,
}

/// A system as the sources know it: LootDen's id, name, and IGDB / RAWG platform ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct System {
    pub id: &'static str,
    pub name: &'static str,
    pub igdb: Option<u32>,
    pub rawg: Option<u32>,
}

const SYSTEMS: &[System] = &[
    System {
        id: "pc",
        name: "PC",
        igdb: Some(6),
        rawg: Some(4),
    },
    System {
        id: "ps1",
        name: "PlayStation",
        igdb: Some(7),
        rawg: Some(27),
    },
    System {
        id: "ps2",
        name: "PlayStation 2",
        igdb: Some(8),
        rawg: Some(15),
    },
    System {
        id: "ps3",
        name: "PlayStation 3",
        igdb: Some(9),
        rawg: Some(16),
    },
    System {
        id: "xbox",
        name: "Xbox",
        igdb: Some(11),
        rawg: Some(80),
    },
    System {
        id: "x360",
        name: "Xbox 360",
        igdb: Some(12),
        rawg: Some(14),
    },
    System {
        id: "psp",
        name: "PlayStation Portable",
        igdb: Some(38),
        rawg: Some(17),
    },
    System {
        id: "nes",
        name: "NES",
        igdb: Some(18),
        rawg: Some(49),
    },
    System {
        id: "snes",
        name: "Super Nintendo",
        igdb: Some(19),
        rawg: Some(79),
    },
    System {
        id: "n64",
        name: "Nintendo 64",
        igdb: Some(4),
        rawg: Some(83),
    },
    System {
        id: "gb",
        name: "Game Boy",
        igdb: Some(33),
        rawg: Some(26),
    },
    System {
        id: "gbc",
        name: "Game Boy Color",
        igdb: Some(22),
        rawg: Some(43),
    },
    System {
        id: "gba",
        name: "Game Boy Advance",
        igdb: Some(24),
        rawg: Some(24),
    },
    System {
        id: "nds",
        name: "Nintendo DS",
        igdb: Some(20),
        rawg: Some(9),
    },
    System {
        id: "gamecube",
        name: "GameCube",
        igdb: Some(21),
        rawg: Some(105),
    },
    System {
        id: "wii",
        name: "Wii",
        igdb: Some(5),
        rawg: Some(11),
    },
    System {
        id: "genesis",
        name: "Sega Genesis",
        igdb: Some(29),
        rawg: Some(167),
    },
    System {
        id: "saturn",
        name: "Sega Saturn",
        igdb: Some(32),
        rawg: Some(107),
    },
    System {
        id: "dreamcast",
        name: "Dreamcast",
        igdb: Some(23),
        rawg: Some(106),
    },
    System {
        id: "switch",
        name: "Nintendo Switch",
        igdb: Some(130),
        rawg: Some(7),
    },
    System {
        id: "switch2",
        name: "Nintendo Switch 2",
        igdb: Some(508),
        rawg: None,
    },
    System {
        id: "arcade",
        name: "Arcade",
        igdb: Some(52),
        rawg: None,
    },
    System {
        id: "android",
        name: "Android",
        igdb: Some(34),
        rawg: Some(21),
    },
];

/// The system for a platform id (`platformFor`); unknown ones have no service ids.
pub fn system(id: &str) -> System {
    let id = lootden_shared::platforms::platform_for(id);
    SYSTEMS.iter().copied().find(|s| s.id == id).unwrap_or(System {
        id: "unknown",
        name: "Unknown",
        igdb: None,
        rawg: None,
    })
}
