//! Guides and links on a game's page, from `packages/shared/src/index.ts` (`GameGuide`).

use serde::{Deserialize, Serialize};

/// A guide or link on a game's page. Shared ones (added by an admin) show for everyone who can
/// see the game; the rest are only the profile's own. A link opens `url`; a written guide shows
/// `body`; one can have both (a wiki page with your own notes on it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameGuide {
    pub id: i64,
    pub game_id: String,
    pub title: String,
    pub url: Option<String>,
    pub body: Option<String>,
    pub shared: bool,
    /// Whether the person asking can edit or delete it: their own, or a shared one for admins.
    pub can_edit: bool,
    pub created_at: String,
    pub updated_at: String,
}
