//! ProtonDB and Steam Deck ratings, and wishlist prices. Port of the TS `shared/src/integrations.ts`.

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

/// An IsThereAnyDeal price for a wishlist game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WishPrice {
    pub wish_id: i64,
    /// The lowest current price and where.
    pub price: Option<f64>,
    pub regular: Option<f64>,
    pub cut: i64,
    pub shop: Option<String>,
    pub url: Option<String>,
    pub currency: Option<String>,
    /// The lowest price it has ever been.
    pub low: Option<f64>,
    /// Alert when it drops to this or less.
    pub target: Option<f64>,
    pub itad_url: Option<String>,
    pub checked_at: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PriceSettings {
    pub api_key: String,
    /// Two-letter country, for the shops and currency (US, GB, DE...).
    pub country: String,
    /// Alert when a game is at least this much off (0 for off).
    pub min_cut: i64,
    /// Alert when a game matches its lowest price ever.
    pub at_low: bool,
}

impl Default for PriceSettings {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            country: "US".into(),
            min_cut: 0,
            at_low: true,
        }
    }
}
