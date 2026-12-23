//! The LootDen server: the TypeScript server's HTTP API over the same SQLite database
//! and games folder.

pub mod achievements;
pub mod addons;
pub mod alerts;
pub mod auth;
mod auth_routes;
pub mod avatars;
pub mod backups;
pub mod bandit;
pub mod chat;
pub mod clients;
pub mod config;
pub mod db;
pub mod demo;
pub mod denduty;
pub mod direct;
pub mod discover;
pub mod disk;
pub mod downloads;
pub mod emulation;
pub mod extras;
pub mod family;
pub mod family_gate;
pub mod files;
pub mod gamenight;
pub mod guides;
pub mod home;
pub mod housewatch;
pub mod http;
pub mod images;
pub mod integrations;
pub mod library;
pub mod live;
pub mod manage;
pub mod marks;
pub mod mcp;
pub mod media;
pub mod metadata;
pub mod mfa;
pub mod news;
pub mod newsfeeds;
pub mod nexus;
pub mod oidc;
pub mod peek;
pub mod presence;
pub mod profiles;
pub mod push;
pub mod pwa;
pub mod requests;
pub mod roblox;
pub mod saves;
pub mod scanner;
pub mod scans;
pub mod screenshots;
pub mod settings;
pub mod settings_row;
pub mod shelves;
pub mod sources;
pub mod stardewmods;
pub mod titles;
pub mod truckmods;
pub mod upload;
mod user_routes;
pub mod users;
pub mod versions;
pub mod webauthn;
pub mod wishlist;
pub mod workshop;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::header,
    middleware,
    response::{IntoResponse, Response},
    routing::{any, get, post, put},
};
use lootden_shared::{ControllerSupport, GameDetail, GameSummary, Health, LibraryStats, PackageKind, SetupOverride};
use rusqlite::Connection;
use serde_json::Value;
use tower_http::services::{ServeDir, ServeFile};

pub use auth::Principal;
pub use config::Config;
pub use http::AppError;
pub use library::Library;

use http::Admin;
use library::{GameQuery, GenreCount, OverridesUpdate, PackageUpdate, PlatformCount};

/// Shared by every request. One connection behind a mutex; database work runs on a blocking thread.
#[derive(Clone)]
pub struct AppState {
    db: Arc<Mutex<Connection>>,
    pub library: Arc<Library>,
    pub data_dir: Arc<std::path::PathBuf>,
    pub config: Arc<Config>,
    /// Bandit, the AI helper: the environment's key and the AI he asks.
    pub bandit: Arc<bandit::Bandit>,
    /// Encrypts TOTP secrets (and later store keys) in the database.
    pub vault: Arc<mfa::Vault>,
    /// Failed sign-ins and codes per address, in memory as in the TS server.
    pub failures: Arc<auth::FailureLimiter>,
    /// Two-step sign-in tickets between the password and the code.
    pub tickets: Arc<mfa::Tickets>,
    /// Open passkey challenges.
    pub challenges: Arc<mfa::Challenges>,
    /// OIDC discovery, logins in progress and desktop handoff codes.
    pub oidc: Arc<oidc::OidcService>,
    pub pairing: Arc<auth::PairingCodes>,
    /// Settings, Integrations as in force now (UI values over the environment).
    pub settings: Arc<settings::Live>,
    /// The web UI page's Content-Security-Policy (set by [`app`] from the built index.html).
    pub web_csp: Arc<std::sync::RwLock<String>>,
    /// Metadata sources, the lookup queue and outgoing HTTP.
    pub metadata: Arc<metadata::MetadataService>,
    /// Imports in flight from the download clients and the downloads folder.
    pub downloads: Arc<downloads::DownloadManager>,
    /// Alerts: who hears about them besides the bell and Apprise.
    pub alerts: Arc<alerts::Notifier>,
    /// Wishlist syncs and wanted-list passes in flight, and cover lookups that found nothing.
    pub wishlist: Arc<wishlist::WishlistState>,
    /// Now Playing and the commands waiting for each PC's next heartbeat.
    pub presence: Arc<presence::Presence>,
    /// The Den Duty link's sync state (its last answer lives in a TEMP table, see `denduty`).
    pub denduty: Arc<denduty::DenDuty>,
    /// The Dendrop chat link: its gateway connection and open invites.
    pub chat: Arc<chat::ChatLink>,
    /// Web Push: the VAPID keys.
    pub push: Arc<push::Push>,
    /// News feeds' last downloads.
    pub news_feeds: Arc<newsfeeds::News>,
    /// Emulation: recomp downloads, ROM check progress, arcade races.
    pub emulation: Arc<emulation::Emulation>,
    /// Ludusavi's list of where PC games keep their saves.
    pub ludusavi: Arc<saves::ludusavi::LudusaviManifest>,
    /// The release calendar's caches and the time-to-beat clients.
    pub discover: Arc<discover::Discover>,
    /// The Download Manager's running download and live counts.
    pub direct: Arc<direct::DirectDownloads>,
    /// Library refreshes and DLC shares that PCs were asked to upload.
    pub pc_uploads: Arc<manage::jobs::PcUploads>,
    pub previews: Arc<media::Previews>,
    pub compat: Arc<integrations::compat::Compat>,
    /// Library add-ons in use, syncs in flight, Steam sign-ins and store game matches.
    pub addons: Arc<addons::accounts::Addons>,
    /// Roblox posters, made once per game.
    pub roblox: Arc<roblox::poster::Posters>,
    /// Steam news, cached per game.
    pub news: Arc<news::GameUpdates>,
    /// NexusMods' game list and trending mods, cached.
    pub nexus: Arc<nexus::Nexus>,
    /// The app downloads hosted for players, and the GitHub release fetch.
    pub clients: Arc<clients::ClientDownloads>,
    /// Out-of-time alerts already given today (the house watch).
    pub house: Arc<housewatch::HouseWatch>,
    /// Server-sent events telling open pages what changed.
    pub live: Arc<live::Live>,
    /// Release sources' clients and last runs.
    pub sources: Arc<sources::Sources>,
    /// The Discord webhook's last failure.
    pub discord: Arc<integrations::discord::Discord>,
    /// The Home Assistant (MQTT) link.
    pub home_assistant: Arc<integrations::homeassistant::HomeAssistant>,
    /// Each PC's latest smart-plug reading.
    pub power: Arc<integrations::power::PowerMeter>,
    /// One update-check pass at a time.
    pub version_run: Arc<tokio::sync::Mutex<()>>,
    /// One scan at a time; callers that arrive during a scan wait for the next one.
    scan_lock: Arc<tokio::sync::Mutex<()>>,
    /// The look inside packed games' archives after the last scan (see `peek`).
    peeking: Arc<Mutex<Option<Peeking>>>,
}

type Peeking = futures_util::future::Shared<futures_util::future::BoxFuture<'static, ()>>;

impl AppState {
    /// Fails only when the secret key file can't be read or made in the data folder.
    pub fn new(conn: Connection, config: &Config) -> anyhow::Result<Self> {
        Self::with_fetch(conn, config, Arc::new(metadata::http::Network::default()))
    }

    /// Like [`Self::new`], with outgoing HTTP answered by `fetch` (tests use a fake).
    pub fn with_fetch(conn: Connection, config: &Config, fetch: metadata::http::SharedFetch) -> anyhow::Result<Self> {
        let live = settings::Live::load(&conn, config)?;
        let meta = metadata::MetadataService::new(fetch.clone(), &live.get(), &config.data_dir);
        emulation::bios::refile(&conn);
        let vault = Arc::new(mfa::Vault::open(&config.data_dir, &config.secret_key)?);
        // Store accounts saved before their settings were encrypted get encrypted once.
        addons::accounts::encrypt_stored(&conn, &vault)?;
        let state = Self {
            ludusavi: Arc::new(saves::ludusavi::LudusaviManifest::new(&config.data_dir, fetch.clone())),
            previews: Default::default(),
            compat: Default::default(),
            addons: Default::default(),
            roblox: Default::default(),
            news: Default::default(),
            nexus: Default::default(),
            clients: Arc::new(clients::ClientDownloads::new(&config.data_dir, fetch.clone())),
            house: Default::default(),
            live: Default::default(),
            sources: Default::default(),
            discord: Default::default(),
            home_assistant: Default::default(),
            power: Default::default(),
            version_run: Default::default(),
            emulation: Arc::new(emulation::Emulation::new(config, fetch)),
            metadata: Arc::new(meta),
            downloads: Default::default(),
            settings: Arc::new(live),
            web_csp: Arc::new(std::sync::RwLock::new(http::web_ui_csp(None))),
            db: Arc::new(Mutex::new(conn)),
            library: Arc::new(Library::new(config.games_dir.clone())),
            data_dir: Arc::new(config.data_dir.clone()),
            vault,
            config: Arc::new(config.clone()),
            bandit: Arc::new(bandit::Bandit::new(config.anthropic_api_key.clone())),
            failures: Default::default(),
            tickets: Default::default(),
            challenges: Default::default(),
            oidc: Default::default(),
            pairing: Default::default(),
            alerts: Default::default(),
            wishlist: Default::default(),
            presence: Default::default(),
            denduty: Default::default(),
            chat: Default::default(),
            push: Default::default(),
            news_feeds: Default::default(),
            pc_uploads: Default::default(),
            discover: Default::default(),
            direct: Default::default(),
            scan_lock: Arc::new(tokio::sync::Mutex::new(())),
            peeking: Default::default(),
        };
        state.alerts.listen(|st, a| st.push_on_alert(a));
        state.alerts.listen(|st, a| st.chat_on_alert(a));
        state.chat.set_helper(Arc::new(|st, as_user, kid_safe, question| {
            Box::pin(async move { st.bandit_in_chat(as_user, kid_safe, question).await })
        }));
        state.alerts.listen(|st, _| st.tell_pages("alerts", true));
        Ok(state)
    }

    /// Runs CPU-heavy work (password hashing) on a blocking thread, without the database.
    pub async fn cpu<T: Send + 'static>(&self, f: impl FnOnce() -> T + Send + 'static) -> Result<T, AppError> {
        tokio::task::spawn_blocking(f)
            .await
            .map_err(|e| AppError::Internal(e.into()))
    }

    /// Makes an account the way `UserRepo.create` does: checks, then hashes the password off the
    /// database lock. `only_first` refuses when an account already exists (first-run setup).
    pub async fn create_user(
        &self,
        mut new: users::NewUser,
        password: Option<String>,
        only_first: bool,
    ) -> Result<users::UserRecord, AppError> {
        let (name, pw) = (new.username.clone(), password.clone());
        self.with_db(move |c, _| users::check_new(c, &name, pw.as_deref()).map_err(AppError::BadRequest))
            .await?;
        if let Some(p) = password.filter(|p| !p.is_empty()) {
            new.password_hash = Some(self.cpu(move || auth::hash_password(&p)).await?);
        }
        self.with_db(move |c, _| {
            if only_first && users::count(c)? > 0 {
                return Err(AppError::status(409, "Setup is already done"));
            }
            users::create(c, &new).map_err(AppError::BadRequest)
        })
        .await
    }

    /// Runs `f` with the database on a blocking thread.
    pub async fn with_db<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection, &Library) -> Result<T, AppError> + Send + 'static,
    ) -> Result<T, AppError> {
        let db = self.db.clone();
        let library = self.library.clone();
        tokio::task::spawn_blocking(move || {
            let conn = db
                .lock()
                .map_err(|_| AppError::Internal(anyhow::anyhow!("database lock poisoned")))?;
            f(&conn, &library)
        })
        .await
        .map_err(|e| AppError::Internal(e.into()))?
    }

    /// Scans the games folder (without holding the database) and records the result.
    /// A call made while a scan runs waits and scans again, so it sees what changed meanwhile.
    pub async fn rescan(&self) -> Result<(), AppError> {
        let _guard = self.scan_lock.lock().await;
        let library = self.library.clone();
        let (games, ms) = tokio::task::spawn_blocking(move || library.read_folder())
            .await
            .map_err(|e| AppError::Internal(e.into()))?
            .map_err(|e| AppError::Internal(e.into()))?;
        self.with_db(move |c, lib| Ok(lib.apply(c, games, ms)?)).await?;
        self.tell_pages("library", false);
        integrations::discord::scanned(self);
        self.peek_archives();
        if self.config.metadata_auto {
            self.queue_missing(self.library.all_scanned(), false).await?;
        }
        self.chat_scanned().await;
        Ok(())
    }
}

/// The API, plus the web UI when `web_dir` is given.
pub fn app(state: AppState, web_dir: Option<&std::path::Path>) -> Router {
    *state.web_csp.write().unwrap_or_else(|e| e.into_inner()) = http::web_ui_csp(web_dir);
    let api = Router::new()
        .route("/api/health", get(health))
        .merge(auth_routes::routes())
        .merge(user_routes::routes())
        .merge(files::routes())
        .merge(settings::routes())
        .merge(oidc::routes())
        .merge(metadata::routes::routes())
        .merge(backups::routes())
        .merge(downloads::routes())
        .merge(family::routes())
        .merge(shelves::routes())
        .merge(requests::routes())
        .merge(wishlist::routes())
        .merge(presence::routes())
        .merge(push::routes())
        .merge(newsfeeds::routes())
        .merge(screenshots::routes())
        .merge(denduty::routes())
        .merge(gamenight::routes())
        .merge(guides::routes())
        .merge(mcp::routes())
        .merge(achievements::routes())
        .merge(chat::routes())
        .merge(emulation::routes())
        .merge(saves::routes())
        .merge(workshop::routes())
        .merge(stardewmods::routes())
        .merge(media::routes())
        .merge(integrations::routes())
        .merge(addons::routes::routes())
        .merge(roblox::routes())
        .merge(versions::routes())
        .merge(nexus::routes())
        .merge(extras::routes())
        .merge(truckmods::routes())
        .merge(manage::routes())
        .merge(discover::routes())
        .merge(direct::routes())
        .merge(scans::routes())
        .merge(clients::routes())
        .merge(marks::routes())
        .merge(bandit::routes())
        .merge(profiles::routes())
        .merge(live::routes())
        .merge(sources::routes())
        .merge(pwa::routes())
        .route("/api/games", get(list_games))
        .route("/api/home", get(home::home))
        .route(
            "/api/games/{id}",
            get(get_game).patch(patch_game).delete(manage::delete_game),
        )
        .route("/api/games/{id}/package", put(put_package))
        .route("/api/games/{id}/cover", get(|s, w, p| image(s, w, p, "cover")))
        .route(
            "/api/games/{id}/background",
            get(|s, w, p| image(s, w, p, "background")),
        )
        .route("/api/genres", get(genres))
        .route("/api/platforms", get(platforms))
        .route("/api/library/stats", get(stats))
        .route("/api/library/rescan", post(rescan))
        .route("/api/{*rest}", any(|| async { AppError::NotFound("Not found".into()) }))
        .with_state(state.clone());
    let api = match emulation::ps2_site(&state) {
        Some(site) => api.merge(site),
        None => api,
    };
    let api = match web_dir {
        // Precompressed .br/.gz copies next to a file are sent to browsers that take them (the
        // TS build writes them; dx can too). Unknown non-API paths get the app shell, so the
        // web UI's own addresses (/library, /games/...) load on refresh.
        Some(dir) => api.fallback_service(
            ServeDir::new(dir)
                .precompressed_br()
                .precompressed_gzip()
                .fallback(ServeFile::new(dir.join("index.html"))),
        ),
        None => api,
    };
    api.layer(middleware::from_fn_with_state(
        state.clone(),
        emulation::play_page_isolation,
    ))
    .layer(middleware::from_fn_with_state(state, http::authenticate))
}

async fn health(State(state): State<AppState>) -> Result<Json<Health>, AppError> {
    let schema_version = state.with_db(|c, _| Ok(db::schema_version(c)?)).await?;
    Ok(Json(Health {
        status: "ok".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        api_version: lootden_shared::API_VERSION,
        schema_version,
    }))
}

fn flag(q: &HashMap<String, String>, name: &str) -> bool {
    matches!(q.get(name).map(String::as_str), Some("true" | "1"))
}

fn nonempty(q: &HashMap<String, String>, name: &str) -> Option<String> {
    q.get(name).filter(|v| !v.is_empty()).cloned()
}

async fn list_games(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<GameSummary>>, AppError> {
    let query = GameQuery {
        search: q.get("search").cloned(),
        genre: nonempty(&q, "genre"),
        controller: nonempty(&q, "controller"),
        // Kid profiles only ever see games known to be kid-safe.
        kid_safe: p.kid_mode || flag(&q, "kidSafe"),
        missing_metadata: q.get("missingMetadata").is_some_and(|v| v == "true"),
        platform: nonempty(&q, "platform"),
        kind: q
            .get("kind")
            .filter(|k| ["game", "update", "dlc", "addon", "all"].contains(&k.as_str()))
            .cloned(),
        sort: nonempty(&q, "sort"),
        desc: q.get("order").is_some_and(|o| o == "desc"),
        limit: q.get("limit").and_then(|l| l.parse().ok()),
    };
    Ok(Json(state.with_db(move |c, lib| Ok(lib.list(c, &query)?)).await?))
}

async fn get_game(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<GameDetail>, AppError> {
    state.visible_game(&p, id).await.map(Json)
}

impl AppState {
    /// A game the asker may see: kid profiles cannot see or download games that are not known
    /// to be kid-safe (TS `visibleGame`).
    pub async fn visible_game(&self, p: &Principal, id: String) -> Result<GameDetail, AppError> {
        let kid = p.kid_mode;
        self.with_db(move |c, lib| {
            lib.get(c, &id)?
                .filter(|g| !kid || g.summary.kid_safe == Some(true))
                .ok_or_else(game_not_found)
        })
        .await
    }
}

pub(crate) fn game_not_found() -> AppError {
    AppError::NotFound("Game not found".into())
}

/// A JSON field that may be missing (leave alone), null (clear) or a value.
fn field<T>(
    body: &serde_json::Map<String, Value>,
    name: &str,
    parse: impl Fn(&Value) -> Option<T>,
    problem: &str,
) -> Result<Option<Option<T>>, AppError> {
    match body.get(name) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(v) => parse(v)
            .map(|x| Some(Some(x)))
            .ok_or_else(|| AppError::BadRequest(problem.into())),
    }
}

/// `PATCH /api/games/{id}`: an admin's title, kid-safety, controller, play-together and version overrides.
async fn patch_game(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<GameDetail>, AppError> {
    let empty = serde_json::Map::new();
    let b = body.as_object().unwrap_or(&empty);
    let controller = field(
        b,
        "controllerSupport",
        |v| v.as_str().and_then(ControllerSupport::parse),
        "controllerSupport is full, partial, none or null",
    )?;
    let together = field(
        b,
        "together",
        |v| {
            v.as_array().map(|a| {
                a.iter()
                    .map(|t| t.as_str().map(String::from).unwrap_or_else(|| t.to_string()))
                    .collect::<Vec<_>>()
            })
        },
        "together is a list of tags or null",
    )?;
    // "v1.2" and "1.2" mean the same; blank goes back to reading it from the names.
    let version = field(
        b,
        "version",
        |v| v.as_str().map(String::from),
        "version is text or null",
    )?
    .map(|v| {
        v.and_then(|v| {
            let t = v.trim();
            let t = match t.as_bytes() {
                [b'v' | b'V', d, ..] if d.is_ascii_digit() => &t[1..],
                _ => t,
            };
            let t: String = t.chars().take(40).collect();
            (!t.is_empty()).then_some(t)
        })
    });
    let update = OverridesUpdate {
        title: field(b, "title", |v| v.as_str().map(String::from), "title is text or null")?,
        kid_safe: field(b, "kidSafe", Value::as_bool, "kidSafe is true, false or null")?,
        controller,
        together,
        version,
    };
    state
        .with_db(move |c, lib| {
            lib.get(c, &id)?.ok_or_else(game_not_found)?;
            lib.set_overrides(c, &id, &update)?;
            lib.get(c, &id)?.ok_or_else(game_not_found)
        })
        .await
        .map(Json)
}

/// `PUT /api/games/{id}/package`: what an entry is, which game it belongs to, whether it needs setting up.
async fn put_package(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Json<GameDetail>, AppError> {
    let empty = serde_json::Map::new();
    let b = body.as_object().unwrap_or(&empty);
    let update = PackageUpdate {
        kind: field(
            b,
            "kind",
            |v| v.as_str().and_then(PackageKind::parse),
            "kind is game, update, dlc or null",
        )?,
        setup: field(
            b,
            "setup",
            |v| v.as_str().and_then(SetupOverride::parse),
            "setup is disc, installer, none or null",
        )?,
        base_game_id: field(
            b,
            "baseGameId",
            |v| v.as_str().map(String::from),
            "baseGameId is a game id, \"none\" or null",
        )?,
    };
    state
        .with_db(move |c, lib| {
            lib.get(c, &id)?.ok_or_else(game_not_found)?;
            lib.set_package(c, &id, &update).map_err(AppError::BadRequest)?;
            lib.get(c, &id)?.ok_or_else(game_not_found)
        })
        .await
        .map(Json)
}

/// A game's cover or background.
async fn image(
    State(state): State<AppState>,
    who: Principal,
    Path(id): Path<String>,
    kind: &'static str,
) -> Result<Response, AppError> {
    state.visible_game(&who, id.clone()).await?;
    let data_dir = state.data_dir.clone();
    let found = state
        .with_db(move |c, _| Ok(images::find(c, &data_dir, &id, kind)?))
        .await?;
    match found {
        Some(images::Image::File(file, content_type)) => {
            let bytes = tokio::fs::read(&file).await.map_err(|e| AppError::Internal(e.into()))?;
            // URLs carry ?v=<hash of the source>, so a long cache is safe.
            Ok((
                [
                    (header::CONTENT_TYPE, content_type),
                    (header::CACHE_CONTROL, "private, max-age=604800".to_string()),
                ],
                bytes,
            )
                .into_response())
        }
        Some(images::Image::Fetch(urls, file)) => match state.download_image(&urls, &file).await {
            Some((file, ct)) => {
                let bytes = tokio::fs::read(&file).await.map_err(|e| AppError::Internal(e.into()))?;
                Ok((
                    [
                        (header::CONTENT_TYPE, ct),
                        (header::CACHE_CONTROL, "private, max-age=604800".to_string()),
                    ],
                    bytes,
                )
                    .into_response())
            }
            None => {
                tracing::warn!("No {kind} could be downloaded for this game from {urls:?}");
                Err(AppError::NotFound(format!("No {kind}")))
            }
        },
        None => Err(AppError::NotFound(format!("No {kind}"))),
    }
}

async fn genres(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<GenreCount>>, AppError> {
    let platform = nonempty(&q, "platform");
    Ok(Json(
        state
            .with_db(move |c, lib| Ok(lib.genres(c, p.kid_mode, platform)?))
            .await?,
    ))
}

async fn platforms(State(state): State<AppState>, p: Principal) -> Result<Json<Vec<PlatformCount>>, AppError> {
    Ok(Json(
        state.with_db(move |c, lib| Ok(lib.platforms(c, p.kid_mode)?)).await?,
    ))
}

async fn stats(State(state): State<AppState>) -> Json<LibraryStats> {
    Json(state.library.stats())
}

async fn rescan(State(state): State<AppState>, _: Admin) -> Result<Json<LibraryStats>, AppError> {
    state.rescan().await?;
    Ok(Json(state.library.stats()))
}
