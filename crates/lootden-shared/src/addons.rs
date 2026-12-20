//! Library add-ons: games people own on other stores (Steam, GOG, Epic, Xbox...), shown next to
//! the LootDen library. Port of the TS `shared/src/addons.ts`.

use serde::{Deserialize, Serialize};

use crate::gameinfo::GameInfo;

/// A link shown under a field, such as a store's sign-in page that shows a code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldLink {
    pub url: String,
    pub label: String,
}

/// One setting an add-on asks for when someone connects their account.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonField {
    pub key: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    /// Never sent back to the browser once saved (API keys, tokens).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<FieldLink>,
    /// Saved once used (a sign-in code): the field stays empty afterwards.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub one_time: bool,
    /// An admin can fill it in once for everyone; a person's own value wins.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignIn {
    pub label: String,
    pub start: String,
}

/// This person's account, once connected. Secret values come back masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonAccount {
    pub config: std::collections::BTreeMap<String, String>,
    pub connected_at: String,
    pub last_sync_at: Option<String>,
    pub error: Option<String>,
    pub games: i64,
}

/// An add-on as a person sees it on their profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddonView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub homepage: Option<String>,
    pub fields: Vec<AddonField>,
    pub enabled: bool,
    pub shared_set: Vec<String>,
    pub sign_in: Option<SignIn>,
    pub account: Option<AddonAccount>,
}

/// A game someone owns on another store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreGame {
    pub addon: String,
    /// The add-on's name, for badges ("Steam").
    pub store: String,
    pub external_id: String,
    pub title: String,
    pub cover_url: Option<String>,
    pub store_url: Option<String>,
    pub launch_url: Option<String>,
    pub playtime_seconds: Option<i64>,
    pub last_played_at: Option<String>,
    pub library_game_id: Option<String>,
    /// The server's own cover for it: the card falls back to it when coverUrl is missing or broken.
    #[serde(default)]
    pub art_url: Option<String>,
}

/// A different metadata entry than the one picked by title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreMatch {
    pub provider: String,
    pub provider_id: String,
}

/// What a person changed on one of their store games. None keeps what the store and metadata say.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StoreGameCustom {
    pub title: Option<String>,
    /// An image URL, or "upload:<time>" for an uploaded image.
    pub cover: Option<String>,
    pub background: Option<String>,
    #[serde(rename = "match")]
    pub matched: Option<StoreMatch>,
}

/// A store game's page: the game, and its details from IGDB, RAWG or the Steam store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreGameDetail {
    pub game: Option<StoreGame>,
    pub info: Option<GameInfo>,
    pub cover_url: Option<String>,
    pub background_url: Option<String>,
    pub custom: StoreGameCustom,
}

/// Link schemes store launchers register. Only these open from a store game's Play button.
pub const STORE_LAUNCH_SCHEMES: [&str; 13] = [
    "steam:",
    "com.epicgames.launcher:",
    "goggalaxy:",
    "heroic:",
    "itch:",
    "uplay:",
    "origin2:",
    "battlenet:",
    "xbox:",
    "msxbox:",
    "roblox:",
    "amazon-games:",
    "lootden-launcher:",
];

pub fn is_store_launch_url(url: &str) -> bool {
    let lower = url.to_lowercase();
    STORE_LAUNCH_SCHEMES.iter().any(|s| lower.starts_with(s))
}

/// Xbox's own remote play page: signs in, lists your consoles and starts the stream.
pub const XBOX_REMOTE_PLAY_URL: &str = "https://www.xbox.com/play/consoles";

/// The add-on id of games installed on an Xbox console (Play remotely instead of Play).
pub const XBOX_CONSOLE_ADDON: &str = "xbox-console";

/// An Xbox console's id as Xbox Live and xbox.com/play know it ("F4001A2B3C4D5E6F").
pub fn is_xbox_console_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The stream page for one console, or the console list without one.
pub fn xbox_remote_play_url(console_id: Option<&str>) -> String {
    match console_id {
        Some(id) if is_xbox_console_id(id) => {
            format!("https://www.xbox.com/play/consoles/launch/{}", id.to_ascii_uppercase())
        }
        _ => XBOX_REMOTE_PLAY_URL.into(),
    }
}
