//! Types shared by the LootDen server, client and apps.
//!
//! Field names are camelCase on the wire to match the TypeScript server
//! (`packages/shared/src/index.ts`), so the existing web UI and the Rust apps can
//! read either server during the rewrite.

use serde::{Deserialize, Serialize};

/// The HTTP API version the TS server reports (`API_VERSION` in packages/shared).
pub const API_VERSION: u32 = 1;

/// `GET /api/health`: the TS `HealthResponse`, plus the schema version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// Always "ok".
    pub status: String,
    pub version: String,
    pub api_version: u32,
    /// The database's `user_version`: how many schema migrations have run.
    pub schema_version: u32,
}

/// Controller support, as metadata or an admin states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ControllerSupport {
    Full,
    Partial,
    None,
}

impl ControllerSupport {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "full" => Some(Self::Full),
            "partial" => Some(Self::Partial),
            "none" => Some(Self::None),
            _ => None,
        }
    }
}

/// A rating board's verdict, e.g. ESRB E10+.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgeRating {
    pub organization: String,
    pub rating: String,
}

/// One library game, as `GET /api/games` lists it.
///
/// Phase 0 serves the part of the TypeScript `GameSummary` that lives in the
/// database. Fields the TS server works out by scanning the games folder (size,
/// file count, layout, packages, versions) arrive with the scanner in a later phase.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSummary {
    /// Stable id derived from the game's path in the library.
    pub id: String,
    pub title: String,
    /// Folder or file name relative to the games folder.
    pub source: String,
    /// "pc", or the emulated system from `Emulation/<platform>/`.
    pub platform: String,
    /// When the server first saw this game.
    pub added_at: String,
    pub cover_url: Option<String>,
    pub genres: Vec<String>,
    pub release_year: Option<i32>,
    /// 0-100 critic/user rating when known.
    pub rating: Option<f64>,
    pub controller_support: Option<ControllerSupport>,
    /// The admin's override; null when unknown.
    pub kid_safe: Option<bool>,
}

/// One game with its details, as `GET /api/games/{id}` returns it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDetail {
    #[serde(flatten)]
    pub summary: GameSummary,
    pub description: Option<String>,
    pub background_url: Option<String>,
    pub screenshots: Vec<String>,
    pub themes: Vec<String>,
    pub game_modes: Vec<String>,
    pub release_date: Option<String>,
    pub age_ratings: Vec<AgeRating>,
    pub steam_app_id: Option<String>,
}

/// An error body: `{ "error": "..." }`, as the TS server sends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_uses_camel_case() {
        let g = GameSummary {
            id: "abc".into(),
            title: "Celeste".into(),
            source: "Celeste".into(),
            platform: "pc".into(),
            added_at: "2026-01-01T00:00:00.000Z".into(),
            cover_url: None,
            genres: vec!["Platform".into()],
            release_year: Some(2018),
            rating: None,
            controller_support: Some(ControllerSupport::Full),
            kid_safe: Some(true),
        };
        let v = serde_json::to_value(&g).unwrap();
        assert_eq!(v["releaseYear"], 2018);
        assert_eq!(v["controllerSupport"], "full");
        assert_eq!(v["kidSafe"], true);
        assert!(v.get("release_year").is_none());
    }
}
