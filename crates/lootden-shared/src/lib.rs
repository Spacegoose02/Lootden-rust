//! Types and helpers shared by the LootDen server, client and apps.
//!
//! Field names are camelCase on the wire to match the TypeScript server
//! (`packages/shared/src/index.ts`), so the existing apps can read either server.
//! The helpers ([`archives`], [`packages`], [`platforms`]) are ports of the TS shared
//! package's pure functions; keep them in step with it.

pub mod addons;
pub mod archives;
pub mod browser;
pub mod collate;
pub mod dlc;
pub mod emulation;
pub mod family;
pub mod gameinfo;
pub mod guides;
pub mod helper;
pub mod integrations;
pub mod launch;
pub mod licences;
pub mod links;
pub mod organize;
pub mod packages;
pub mod platforms;
pub mod presence;
pub mod raccoon;
pub mod recomps;
pub mod roblox;
pub mod romcheck;
pub mod stardewmods;
pub mod truckmods;

use serde::{Deserialize, Serialize};

pub use archives::{
    ArchiveKind, ArchiveSet, SetupKind, archive_kind_of, group_archive_sets, missing_archive_volumes, safe_folder_name,
    setup_kind_of,
};
pub use packages::{
    KindReason, PackageInfo, PackageKind, compare_version, package_info, version_from_files, version_from_name,
    version_label,
};
pub use platforms::{PlatformInfo, known_platforms, platform_info};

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
            Self::None => "none",
        }
    }
}

/// A rating board's verdict, e.g. ESRB E10+.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgeRating {
    pub organization: String,
    pub rating: String,
}

/// One file of a game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameFile {
    /// Position in the game's file list; download URLs use it so no paths travel over the wire.
    pub index: usize,
    /// Path relative to the game's root, with forward slashes.
    pub path: String,
    pub size: u64,
    /// Last modified time, ISO 8601.
    pub modified_at: String,
    /// Set when the file is an archive (or a volume of one) the client should unpack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<ArchiveKind>,
}

/// "folder": a directory of files; "archive": one archive file; "file": one ROM or disc image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    Folder,
    Archive,
    File,
}

/// The store's side of a game's version, from the daily update check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreVersion {
    pub latest: Option<String>,
    /// "gog", "steam" or "itch".
    pub source: String,
    pub behind: bool,
}

/// One library entry, as `GET /api/games` lists it: the TS `GameSummary`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameSummary {
    /// Stable id derived from the game's path in the library.
    pub id: String,
    pub title: String,
    /// Folder or file name relative to the games folder.
    pub source: String,
    pub layout: Layout,
    /// "pc", or the emulated system from `Emulation/<platform>/`.
    pub platform: String,
    pub size_bytes: u64,
    pub file_count: usize,
    /// True when at least one file needs unpacking after download.
    pub packed: bool,
    pub needs_setup: Option<SetupKind>,
    pub modified_at: String,
    /// When the game arrived (its folder's Date modified).
    pub added_at: String,
    pub cover_url: Option<String>,
    pub genres: Vec<String>,
    pub release_year: Option<i32>,
    #[serde(default)]
    pub release_date: Option<String>,
    /// 0-100 critic/user rating, rounded.
    pub rating: Option<i64>,
    pub controller_support: Option<ControllerSupport>,
    pub kid_safe: Option<bool>,
    pub kind: PackageKind,
    pub version: Option<String>,
    pub from_version: Option<String>,
    /// For updates and DLC: the game's name without the update wording (the scanner's guess).
    #[serde(default)]
    pub base_title: String,
    pub base_game_id: Option<String>,
    pub kind_reason: Option<KindReason>,
    pub latest_version: Option<String>,
    #[serde(default)]
    pub store_version: Option<StoreVersion>,
    /// Ways to play together ("couch", "split", "coop", "online", "party").
    #[serde(default)]
    pub together: Vec<String>,
}

/// What a metadata provider knows about a game.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameMetadata {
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
    pub locked: bool,
    pub fetched_at: String,
}

/// Admin overrides; null means "use metadata" (or the file names).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameOverrides {
    pub title: Option<String>,
    pub kid_safe: Option<bool>,
    pub controller_support: Option<ControllerSupport>,
    pub cover: Option<String>,
    pub background: Option<String>,
    pub together: Option<Vec<String>>,
    pub version: Option<String>,
}

/// An admin's word on whether a PC game needs setting up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SetupOverride {
    Disc,
    Installer,
    None,
}

impl SetupOverride {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "disc" => Some(Self::Disc),
            "installer" => Some(Self::Installer),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disc => "disc",
            Self::Installer => "installer",
            Self::None => "none",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageOverrides {
    pub kind: Option<PackageKind>,
    pub base_game_id: Option<String>,
    #[serde(default)]
    pub setup: Option<SetupOverride>,
}

/// The game an update or DLC belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseGameRef {
    pub id: String,
    pub title: String,
    pub cover_url: Option<String>,
    pub version: Option<String>,
}

/// One game with its files and details, as `GET /api/games/{id}` returns it: the TS `GameDetail`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameDetail {
    #[serde(flatten)]
    pub summary: GameSummary,
    pub files: Vec<GameFile>,
    pub metadata: Option<GameMetadata>,
    pub background_url: Option<String>,
    pub overrides: GameOverrides,
    /// Where the game keeps saves on a player's PC, for save sync.
    pub save_path: Option<String>,
    /// Updates and DLC on the server for this game, newest version first.
    pub addons: Vec<GameSummary>,
    /// For an update or DLC: the game it belongs to.
    pub base_game: Option<BaseGameRef>,
    pub package_overrides: PackageOverrides,
}

/// A game on the home page with its art and a short blurb (the TS `HomeData.featured`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeaturedGame {
    #[serde(flatten)]
    pub summary: GameSummary,
    pub background_url: Option<String>,
    pub blurb: Option<String>,
}

/// A game in one of the home page's rows; Continue playing's also say when they were last played.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeGame {
    #[serde(flatten)]
    pub summary: GameSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_played_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HomeSection {
    pub id: String,
    pub title: String,
    pub games: Vec<HomeGame>,
}

/// The PC game a person played last, to pick up where they left off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResumeGame {
    #[serde(flatten)]
    pub game: FeaturedGame,
    pub playtime_seconds: i64,
    pub last_played_at: String,
}

/// `GET /api/home`: the TS `HomeData`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HomeData {
    pub featured: Vec<FeaturedGame>,
    pub sections: Vec<HomeSection>,
    #[serde(default)]
    pub resume: Option<ResumeGame>,
}

/// `GET /api/genres`: a genre and how many games have it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenreCount {
    pub name: String,
    pub count: usize,
}

/// `GET /api/platforms`: a system and how many games it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCount {
    pub id: String,
    pub count: usize,
}

/// `GET /api/library/stats`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryStats {
    pub game_count: usize,
    pub total_bytes: u64,
    pub last_scan_at: Option<String>,
    pub last_scan_ms: Option<u64>,
    pub disk: Option<DiskSpace>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskSpace {
    pub free_bytes: u64,
    pub total_bytes: u64,
}

/// Play-together tags, in the TS TOGETHER_TAGS order.
pub const TOGETHER_TAGS: &[&str] = &["couch", "split", "coop", "online", "party"];

/// The label people see for a play-together tag (TS `togetherLabel`).
pub fn together_label(tag: &str) -> &str {
    match tag {
        "couch" => "Couch co-op",
        "split" => "Split screen",
        "coop" => "Co-op",
        "online" => "Online",
        "party" => "Party",
        other => other,
    }
}

/// Known tags only, each once, in the order given.
pub fn clean_together<S: AsRef<str>>(tags: &[S]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = t.as_ref();
        if TOGETHER_TAGS.contains(&t) && !out.iter().any(|o| o == t) {
            out.push(t.to_string());
        }
    }
    out
}

/// Tags from the metadata's game modes ("Co-operative", "Split screen"...) and genres.
pub fn together_from_metadata(modes: &[String], genres: &[String]) -> Vec<String> {
    let lower: Vec<String> = modes.iter().chain(genres).map(|s| s.to_lowercase()).collect();
    let has = |f: &dyn Fn(&str) -> bool| lower.iter().any(|s| f(s));
    let mut tags = Vec::new();
    if has(&|s| s.contains("splitscreen") || s.contains("split screen") || s.contains("split-screen")) {
        tags.extend(["couch", "split"]);
    }
    if has(&|s| s.contains("coop") || s.contains("co-op")) {
        tags.push("coop");
    }
    if has(&|s| {
        ["multiplayer", "massively", "online", "battle royale"]
            .iter()
            .any(|w| s.contains(w))
    }) {
        tags.push("online");
    }
    if genres.iter().any(|g| {
        let g = g.to_lowercase();
        g.contains("party") || g.contains("fighting")
    }) {
        tags.push("party");
    }
    clean_together(&tags)
}

/// An account's role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    User,
}

impl Role {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "admin" => Some(Self::Admin),
            "user" => Some(Self::User),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::User => "user",
        }
    }
}

/// A person's account as the API sends it (the TS `User`): no password hash or sign-in subject.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub role: Role,
    /// Seed for the generated raccoon avatar: `GET /api/avatars/<seed>.svg`.
    pub avatar: String,
    /// Kid profiles only see games known to be kid-safe.
    pub kid_mode: bool,
    pub has_password: bool,
    pub created_at: String,
    /// The TinyAuth link (missing on older servers).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sso: Option<SsoInfo>,
}

/// `User.sso`: the forward-auth username, and whether an OIDC sign-in is linked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SsoInfo {
    pub username: Option<String>,
    pub oidc: bool,
}

/// `GET /api/me/sso` and the TinyAuth link routes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SsoLinkStatus {
    pub username: Option<String>,
    pub oidc: bool,
    pub oidc_enabled: bool,
    pub oidc_name: String,
    pub header_enabled: bool,
    /// The TinyAuth username the proxy sent with this request, when it's from a trusted proxy.
    pub seen: Option<String>,
    /// Another account already holds the seen username.
    pub seen_taken: bool,
}

/// One of a person's API tokens (never the token itself).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiTokenInfo {
    pub id: i64,
    pub name: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

/// `GET /api/auth/providers`: how people can sign in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthProviders {
    pub local: bool,
    pub oidc: OidcProvider,
    /// Reverse-proxy login such as TinyAuth forward auth.
    pub header: bool,
    /// True until the first admin account exists.
    pub setup_required: bool,
    /// A code from another signed-in device works here (missing on older servers).
    #[serde(default)]
    pub pairing: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OidcProvider {
    pub enabled: bool,
    pub name: String,
    /// The desktop app can sign in through the system browser.
    #[serde(default)]
    pub app_handoff: Option<bool>,
}

/// Installs, uninstalls and play time of one game on one device (`GET /api/me/games`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserGameState {
    pub game_id: String,
    pub device: String,
    pub installed_at: Option<String>,
    pub uninstalled_at: Option<String>,
    pub install_path: Option<String>,
    pub playtime_seconds: i64,
    pub last_played_at: Option<String>,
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
    fn files_leave_out_a_missing_archive_kind() {
        let f = GameFile {
            index: 0,
            path: "a.exe".into(),
            size: 1,
            modified_at: "t".into(),
            archive: None,
        };
        let v = serde_json::to_value(&f).unwrap();
        assert!(v.get("archive").is_none());
        assert_eq!(v["modifiedAt"], "t");
        let z = GameFile {
            archive: Some(ArchiveKind::SevenZ),
            ..f
        };
        assert_eq!(serde_json::to_value(&z).unwrap()["archive"], "7z");
    }

    #[test]
    fn together_tags_from_metadata() {
        let modes = vec!["Split screen".to_string(), "Co-operative".to_string()];
        assert_eq!(
            together_from_metadata(&modes, &["Fighting".into()]),
            vec!["couch", "split", "coop", "party"]
        );
        assert_eq!(clean_together(&["coop", "nope", "coop"]), vec!["coop"]);
    }
}
