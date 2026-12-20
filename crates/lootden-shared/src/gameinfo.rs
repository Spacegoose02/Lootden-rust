//! A game's page from a metadata service (Discover, store games, Roblox) and its manuals. Port
//! of `GameListing`, `GameInfo` and `GameManual` in the TS `shared/src/index.ts`.

use serde::{Deserialize, Serialize};

use crate::AgeRating;

/// A game as a service lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameListing {
    pub provider: String,
    pub provider_id: String,
    pub name: String,
    /// YYYY-MM-DD when the day is known.
    pub release_date: Option<String>,
    /// The date as the service words it when the day isn't known ("Q1 2027", "Coming soon").
    pub date_text: Option<String>,
    /// Portrait cover, when the service has one.
    pub cover_url: Option<String>,
    /// Wide image for cards.
    pub image_url: Option<String>,
    pub platforms: Vec<String>,
    pub genres: Vec<String>,
    /// The game's page on the service.
    pub url: Option<String>,
    /// The library game with the same title, when there is one.
    pub library_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wishlisted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_delete: Option<bool>,
}

/// A YouTube video id, or a direct video file from the store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Trailer {
    #[serde(rename_all = "camelCase")]
    Youtube {
        youtube_id: String,
    },
    File {
        url: String,
        poster: Option<String>,
    },
}

/// Full details for one game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameInfo {
    #[serde(flatten)]
    pub listing: GameListing,
    pub summary: Option<String>,
    pub screenshots: Vec<String>,
    pub trailer: Option<Trailer>,
    /// 0-100 critic/user rating when known.
    pub rating: Option<i64>,
    pub developers: Vec<String>,
    pub age_ratings: Vec<AgeRating>,
}

/// A manual for a library game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameManual {
    pub name: String,
    /// Server-relative URL that opens the PDF in the browser.
    pub url: String,
    pub uploaded: bool,
}
