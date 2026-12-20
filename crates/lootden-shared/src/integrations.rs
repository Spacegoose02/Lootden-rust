//! ProtonDB and Steam Deck ratings. Port of the compat part of the TS `shared/src/integrations.ts`.

use serde::{Deserialize, Serialize};

pub const PROTON_TIERS: [&str; 5] = ["platinum", "gold", "silver", "bronze", "borked"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProtonDb {
    /// One of [`PROTON_TIERS`] or "pending".
    pub tier: String,
    pub trending: Option<String>,
    pub reports: i64,
    pub confidence: Option<String>,
}

/// How a Steam game runs on Linux (ProtonDB) and the Steam Deck (Valve's rating).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameCompat {
    pub steam_app_id: String,
    pub protondb: Option<ProtonDb>,
    /// "verified", "playable", "unsupported" or "unknown".
    pub deck: Option<String>,
    pub fetched_at: String,
}

/// Valve's Deck category number as its rating.
pub fn deck_rating(category: f64) -> Option<&'static str> {
    Some(match category {
        3.0 => "verified",
        2.0 => "playable",
        1.0 => "unsupported",
        0.0 => "unknown",
        _ => return None,
    })
}

/// A ProtonDB tier as it names it, or None.
pub fn proton_tier(v: Option<&str>) -> Option<String> {
    let s = v.unwrap_or("").to_lowercase();
    (PROTON_TIERS.contains(&s.as_str()) || s == "pending").then_some(s)
}
