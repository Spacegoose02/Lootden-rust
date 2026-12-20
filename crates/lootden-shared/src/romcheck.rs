//! ROM checks against No-Intro and Redump DATs: the types of `packages/shared/src/romcheck.ts`.

use serde::{Deserialize, Serialize};

/// A No-Intro or Redump DAT file an admin uploaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RomDat {
    pub id: i64,
    pub name: String,
    pub version: Option<String>,
    pub games: i64,
    pub roms: i64,
    pub uploaded_at: String,
}

/// verified, partial, unknown or unchecked (see the TS `RomStatus`).
pub type RomStatus = String;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RomFileCheck {
    pub path: String,
    #[serde(rename = "match")]
    pub matched: Option<String>,
    pub sha1: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RomCheck {
    pub game_id: String,
    pub status: RomStatus,
    pub matched: Option<String>,
    pub dat: Option<String>,
    pub files: Vec<RomFileCheck>,
    pub checked_at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RomCheckProgress {
    pub running: bool,
    pub done: u64,
    pub total: u64,
    pub current: Option<String>,
}
