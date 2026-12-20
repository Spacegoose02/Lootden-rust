//! Covers and details for games from other stores. Each game is matched once by title (a Steam
//! game straight by its app id) against IGDB, RAWG or the Steam store, and the match is shared by
//! everyone who owns it. Each person can rename a game, pick another match, or set their own
//! cover and background; those changes are theirs alone. Port of the TS `addons/details.ts`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use fancy_regex::Regex;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, Shared};
use lootden_shared::addons::{StoreGame, StoreGameCustom, StoreGameDetail, StoreMatch};
use lootden_shared::gameinfo::GameInfo;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::accounts::{custom_art_url, message};
use crate::downloads::manager::parse_iso_ms;
use crate::metadata::sources::ArtworkOption;
use crate::metadata::{AUTO_MATCH_THRESHOLD, CleanTitle, match_score, ordered, source_search};
use crate::scanner::now;
use crate::{AppError, AppState};

const RETRY_UNMATCHED_MS: u64 = 7 * 86_400_000;
const REFRESH_INFO_MS: u64 = 30 * 86_400_000;
const PROVIDERS: [&str; 3] = ["igdb", "rawg", "steam"];

type PendingMatch = Shared<BoxFuture<'static, Result<MatchRow, String>>>;

/// Matches run one at a time, so a page of covers doesn't fire hundreds of searches at once.
#[derive(Default)]
pub struct Matching {
    queue: tokio::sync::Mutex<()>,
    pending: Mutex<HashMap<String, PendingMatch>>,
}

fn re(src: &str) -> Regex {
    Regex::new(src).expect("valid regex")
}

fn is_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn now_ms() -> u64 {
    parse_iso_ms(&now()).unwrap_or(0)
}

/// A store's title as a search: trademark signs dropped, and folder-style names split up
/// ("FarCry6" -> "Far Cry 6"), as Ubisoft Connect's install folders are all the PC knows some
/// games by.
pub fn store_query(title: &str) -> String {
    static LOWER_UPPER: LazyLock<Regex> = LazyLock::new(|| re(r"([a-z])([A-Z0-9])"));
    static DIGIT_LETTER: LazyLock<Regex> = LazyLock::new(|| re(r"([0-9])([A-Za-z])"));
    let mut s = title.replace(['™', '®', '©'], " ").replace('_', " ");
    if !s.trim().chars().any(char::is_whitespace) {
        s = LOWER_UPPER.replace_all(&s, "$1 $2").into_owned();
        s = DIGIT_LETTER.replace_all(&s, "$1 $2").into_owned();
    }
    let out = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.is_empty() { title.to_string() } else { out }
}

#[derive(Debug, Clone)]
pub struct MatchRow {
    provider: Option<String>,
    provider_id: Option<String>,
    cover_url: Option<String>,
    matched_at: String,
}

#[derive(Debug, Clone)]
pub struct Found {
    pub provider: String,
    pub provider_id: String,
    pub cover_url: Option<String>,
}

fn match_row(conn: &Connection, addon: &str, ext: &str) -> rusqlite::Result<Option<MatchRow>> {
    conn.query_row(
        "SELECT provider, provider_id, cover_url, matched_at FROM store_game_match WHERE addon = ? AND external_id = ?",
        params![addon, ext],
        |r| {
            Ok(MatchRow {
                provider: r.get(0)?,
                provider_id: r.get(1)?,
                cover_url: r.get(2)?,
                matched_at: r.get(3)?,
            })
        },
    )
    .optional()
}

fn write_match(conn: &Connection, addon: &str, ext: &str, row: &MatchRow) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO store_game_match (addon, external_id, provider, provider_id, cover_url, matched_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT(addon, external_id) DO UPDATE SET provider = excluded.provider, provider_id = excluded.provider_id, cover_url = excluded.cover_url, matched_at = excluded.matched_at",
        params![addon, ext, row.provider, row.provider_id, row.cover_url, row.matched_at],
    )?;
    Ok(())
}

fn found_of(row: Option<MatchRow>) -> Option<Found> {
    let row = row?;
    match (row.provider, row.provider_id) {
        (Some(provider), Some(provider_id)) if !provider.is_empty() && !provider_id.is_empty() => Some(Found {
            provider,
            provider_id,
            cover_url: row.cover_url,
        }),
        _ => None,
    }
}

/// The metadata entry for a store game, looked up the first time it's asked for.
pub async fn find_match(state: &AppState, addon: &str, ext: &str, title: &str) -> Result<Option<Found>, AppError> {
    let (a, e) = (addon.to_string(), ext.to_string());
    let mut row = state.with_db(move |c, _| Ok(match_row(c, &a, &e)?)).await?;
    let stale = row.as_ref().is_some_and(|r| {
        r.provider.is_none() && now_ms().saturating_sub(parse_iso_ms(&r.matched_at).unwrap_or(0)) > RETRY_UNMATCHED_MS
    });
    if (row.is_none() || stale) && !title.is_empty() {
        let key = format!("{addon}:{ext}");
        let job = {
            let mut map = state.addons.matching.pending.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(key.clone())
                .or_insert_with(|| {
                    queued_lookup(state.clone(), addon.into(), ext.into(), title.into())
                        .boxed()
                        .shared()
                })
                .clone()
        };
        let out = job.await;
        state
            .addons
            .matching
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        row = Some(out.map_err(AppError::BadRequest)?);
    }
    Ok(found_of(row))
}

async fn queued_lookup(state: AppState, addon: String, ext: String, title: String) -> Result<MatchRow, String> {
    let _turn = state.addons.matching.queue.lock().await;
    lookup(&state, &addon, &ext, &title).await
}

/// What a title search picked: provider, id, name, Steam app id and cover.
type Picked = (String, String, String, Option<String>, Option<String>);

/// A person's changes as stored: title, cover, background, provider and provider id.
type CustomCols = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

async fn lookup(state: &AppState, addon: &str, ext: &str, title: &str) -> Result<MatchRow, String> {
    let s = state.metadata.sources();
    let f = state.metadata.fetch.clone();
    let mut found: Option<Picked> = None;
    if addon == "steam" && is_digits(ext) {
        found = Some(("steam".into(), ext.into(), title.into(), Some(ext.into()), None));
    } else {
        let clean = CleanTitle {
            query: store_query(title),
            year: None,
        };
        for name in ordered(&state.live(), &s, false) {
            match source_search(&s, &f, name, &clean.query, None, None).await {
                Ok(candidates) => {
                    let best = candidates
                        .into_iter()
                        .map(|c| (match_score(&clean, &c.name, c.year), c))
                        .fold(None::<(f64, _)>, |best, (score, c)| match best {
                            Some((b, _)) if b >= score => best,
                            _ => Some((score, c)),
                        });
                    if let Some((score, c)) = best
                        && score >= AUTO_MATCH_THRESHOLD
                    {
                        let steam = (name == "steam").then(|| c.provider_id.clone());
                        found = Some((name.to_string(), c.provider_id, c.name, steam, c.cover_url));
                        break;
                    }
                }
                Err(e) => tracing::warn!("Store game lookup failed at {name} for {title}: {e}"),
            }
        }
    }
    let mut cover = found.as_ref().filter(|f| f.0 == "igdb").and_then(|f| f.4.clone());
    // SteamGridDB has proper portrait covers where RAWG and Steam only have wide images.
    if let Some((_, _, name, steam, _)) = &found
        && cover.is_none()
        && s.steamgriddb.enabled()
    {
        match s.steamgriddb.game_id(f.as_ref(), name, steam.as_deref()).await {
            Ok(Some(id)) => match s.steamgriddb.covers(f.as_ref(), id).await {
                Ok(c) => cover = c.into_iter().next().map(|o| o.url).filter(|u| !u.is_empty()),
                Err(e) => tracing::warn!("SteamGridDB cover lookup failed for {title}: {}", e.message),
            },
            Ok(None) => {}
            Err(e) => tracing::warn!("SteamGridDB cover lookup failed for {title}: {}", e.message),
        }
    }
    let cover = cover.or_else(|| found.as_ref().and_then(|f| f.4.clone()));
    let row = MatchRow {
        provider: found.as_ref().map(|f| f.0.clone()),
        provider_id: found.as_ref().map(|f| f.1.clone()),
        cover_url: cover,
        matched_at: now(),
    };
    let (a, e, r) = (addon.to_string(), ext.to_string(), row.clone());
    state
        .with_db(move |c, _| Ok(write_match(c, &a, &e, &r)?))
        .await
        .map_err(message)?;
    Ok(row)
}

/// Looks a store game up again now: its match by title (skipped for a Steam game, matched by
/// its app id) and the details of whichever match this person sees.
pub async fn refresh(state: &AppState, user: i64, addon: &str, ext: &str, title: &str) -> Result<(), AppError> {
    let (a, e) = (addon.to_string(), ext.to_string());
    let old = state.with_db(move |c, _| Ok(match_row(c, &a, &e)?)).await?;
    if !title.is_empty() {
        let found = queued_lookup(state.clone(), addon.into(), ext.into(), title.into())
            .await
            .map_err(AppError::BadRequest)?;
        // Nothing found this time (or the services are down): keep the match it had.
        if found.provider.is_none()
            && let Some(old) = old.filter(|o| o.provider.is_some())
        {
            let (a, e) = (addon.to_string(), ext.to_string());
            state.with_db(move |c, _| Ok(write_match(c, &a, &e, &old)?)).await?;
        }
    }
    if let Some(m) = effective_match(state, user, addon, ext, title).await? {
        info(state, &m.provider, &m.provider_id, true).await?;
    }
    Ok(())
}

/// Full details for a metadata entry, kept for a month (fresh fetches it now). An old copy is
/// used if the service is down.
pub async fn info(
    state: &AppState,
    provider: &str,
    provider_id: &str,
    fresh: bool,
) -> Result<Option<GameInfo>, AppError> {
    if !PROVIDERS.contains(&provider) {
        return Ok(None);
    }
    let (p, id) = (provider.to_string(), provider_id.to_string());
    let row: Option<(String, String)> = state
        .with_db(move |c, _| {
            Ok(c.query_row(
                "SELECT info, fetched_at FROM store_game_info WHERE provider = ? AND provider_id = ?",
                params![p, id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
        })
        .await?;
    let cached = row.as_ref().and_then(|(i, _)| serde_json::from_str::<GameInfo>(i).ok());
    if let (Some(c), Some((_, at))) = (&cached, &row)
        && !fresh
        && now_ms().saturating_sub(parse_iso_ms(at).unwrap_or(0)) < REFRESH_INFO_MS
    {
        return Ok(Some(c.clone()));
    }
    let s = state.metadata.sources();
    match crate::metadata::details::game_info(&s, state.metadata.fetch.as_ref(), provider, provider_id).await {
        Ok(found) => {
            if let Some(i) = &found {
                let (p, id, text) = (
                    provider.to_string(),
                    provider_id.to_string(),
                    serde_json::to_string(i).unwrap_or_default(),
                );
                state
                    .with_db(move |c, _| {
                        c.execute(
                            "INSERT INTO store_game_info (provider, provider_id, info, fetched_at) VALUES (?, ?, ?, ?) \
                             ON CONFLICT(provider, provider_id) DO UPDATE SET info = excluded.info, fetched_at = excluded.fetched_at",
                            params![p, id, text, now()],
                        )?;
                        Ok(())
                    })
                    .await?;
            }
            Ok(found)
        }
        Err(e) => {
            tracing::warn!("Store game details failed for {provider} {provider_id}: {e}");
            Ok(cached)
        }
    }
}

// ---- A person's changes ----------------------------------------------------------------------

pub fn custom(conn: &Connection, user: i64, addon: &str, ext: &str) -> rusqlite::Result<StoreGameCustom> {
    let row: Option<CustomCols> = conn
        .query_row(
            "SELECT title, cover, background, provider, provider_id FROM store_game_custom WHERE user_id = ? AND addon = ? AND external_id = ?",
            params![user, addon, ext],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()?;
    let Some((title, cover, background, provider, provider_id)) = row else {
        return Ok(StoreGameCustom::default());
    };
    let matched = match (provider, provider_id) {
        (Some(provider), Some(provider_id)) if !provider.is_empty() && !provider_id.is_empty() => {
            Some(StoreMatch { provider, provider_id })
        }
        _ => None,
    };
    Ok(StoreGameCustom {
        title,
        cover,
        background,
        matched,
    })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEntry {
    pub addon: String,
    pub external_id: String,
    pub title: Option<String>,
    pub cover_url: Option<String>,
}

/// Every game this person renamed or gave a cover, for the lists.
pub fn all_custom(conn: &Connection, user: i64) -> rusqlite::Result<Vec<CustomEntry>> {
    conn.prepare("SELECT addon, external_id, title, cover FROM store_game_custom WHERE user_id = ?")?
        .query_map([user], |r| {
            let (addon, ext, cover): (String, String, Option<String>) = (r.get(0)?, r.get(1)?, r.get(3)?);
            Ok(CustomEntry {
                cover_url: cover
                    .filter(|c| !c.is_empty())
                    .map(|c| custom_art_url(&addon, &ext, &c, "cover")),
                title: r.get(2)?,
                addon,
                external_id: ext,
            })
        })?
        .collect()
}

fn write_custom(conn: &Connection, user: i64, addon: &str, ext: &str, c: &StoreGameCustom) -> rusqlite::Result<()> {
    if c.title.is_none() && c.cover.is_none() && c.background.is_none() && c.matched.is_none() {
        conn.execute(
            "DELETE FROM store_game_custom WHERE user_id = ? AND addon = ? AND external_id = ?",
            params![user, addon, ext],
        )?;
        return Ok(());
    }
    conn.execute(
        "INSERT INTO store_game_custom (user_id, addon, external_id, title, cover, background, provider, provider_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(user_id, addon, external_id) DO UPDATE SET title = excluded.title, cover = excluded.cover, background = excluded.background,
           provider = excluded.provider, provider_id = excluded.provider_id",
        params![
            user,
            addon,
            ext,
            c.title,
            c.cover,
            c.background,
            c.matched.as_ref().map(|m| &m.provider),
            c.matched.as_ref().map(|m| &m.provider_id)
        ],
    )?;
    Ok(())
}

/// A title or match change. Outer None leaves it as it is; Some(None) puts back what the store
/// and the title search give.
pub fn update(
    conn: &Connection,
    user: i64,
    addon: &str,
    ext: &str,
    title: Option<Option<String>>,
    matched: Option<Option<StoreMatch>>,
) -> Result<(), AppError> {
    let mut cur = custom(conn, user, addon, ext)?;
    if let Some(t) = title {
        cur.title = t
            .map(|t| t.trim().chars().take(200).collect::<String>())
            .filter(|t| !t.is_empty());
    }
    if let Some(m) = matched {
        if let Some(m) = &m
            && (!PROVIDERS.contains(&m.provider.as_str()) || !is_digits(&m.provider_id))
        {
            return Err(AppError::BadRequest("Pick a game from the search results".into()));
        }
        cur.matched = m;
    }
    write_custom(conn, user, addon, ext, &cur)?;
    Ok(())
}

/// Uploaded images are named by a hash, so store ids never become paths.
pub fn upload_path(data_dir: &std::path::Path, user: i64, addon: &str, ext: &str, kind: &str) -> PathBuf {
    let hash: String = Sha256::digest(format!("{user}\0{addon}\0{ext}").as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    data_dir
        .join("artwork")
        .join("store")
        .join(format!("{}-{kind}.img", &hash[..32]))
}

pub fn set_artwork(
    conn: &Connection,
    data_dir: &std::path::Path,
    user: i64,
    addon: &str,
    ext: &str,
    kind: &str,
    value: Option<String>,
) -> Result<(), AppError> {
    static URL: LazyLock<Regex> = LazyLock::new(|| re(r"^https?://[^\s]+$"));
    if let Some(v) = &value
        && !v.starts_with("upload:")
        && !URL.is_match(v).unwrap_or(false)
    {
        return Err(AppError::BadRequest("Use an http(s) image URL".into()));
    }
    let mut cur = custom(conn, user, addon, ext)?;
    let slot = if kind == "cover" {
        &mut cur.cover
    } else {
        &mut cur.background
    };
    if value.is_none() && slot.as_deref().is_some_and(|s| s.starts_with("upload:")) {
        let _ = std::fs::remove_file(upload_path(data_dir, user, addon, ext, kind));
    }
    *slot = value;
    write_custom(conn, user, addon, ext, &cur)?;
    Ok(())
}

pub async fn save_upload(
    state: &AppState,
    user: i64,
    addon: &str,
    ext: &str,
    kind: &str,
    data: Vec<u8>,
    content_type: &str,
) -> Result<(), AppError> {
    static TYPE: LazyLock<Regex> = LazyLock::new(|| re(r"^image/(png|jpeg|webp|gif|avif)$"));
    if !TYPE.is_match(content_type).unwrap_or(false) {
        return Err(AppError::BadRequest(
            "Upload a PNG, JPEG, WebP, GIF or AVIF image".into(),
        ));
    }
    if data.len() > 15 * 1024 * 1024 {
        return Err(AppError::BadRequest("Images can be at most 15 MB".into()));
    }
    let file = upload_path(&state.data_dir, user, addon, ext, kind);
    let write = |file: &PathBuf| -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("img.tmp");
        std::fs::write(&tmp, &data)?;
        std::fs::rename(&tmp, file)?;
        std::fs::write(file.with_extension("img.type"), content_type)
    };
    write(&file).map_err(|e| AppError::Internal(e.into()))?;
    let (a, e, k, dir) = (
        addon.to_string(),
        ext.to_string(),
        kind.to_string(),
        state.data_dir.clone(),
    );
    let value = format!("upload:{}", now_ms());
    state
        .with_db(move |c, _| set_artwork(c, &dir, user, &a, &e, &k, Some(value)))
        .await
}

// ---- What the pages show ---------------------------------------------------------------------

/// The match this person sees: their own pick, else the one found by title.
async fn effective_match(
    state: &AppState,
    user: i64,
    addon: &str,
    ext: &str,
    title: &str,
) -> Result<Option<Found>, AppError> {
    let (a, e) = (addon.to_string(), ext.to_string());
    let own = state.with_db(move |c, _| Ok(custom(c, user, &a, &e)?.matched)).await?;
    match own {
        Some(m) => Ok(Some(Found {
            provider: m.provider,
            provider_id: m.provider_id,
            cover_url: None,
        })),
        None => find_match(state, addon, ext, title).await,
    }
}

/// A cover or background to show: an uploaded file, or an address for the browser to load.
pub enum Image {
    File { path: PathBuf, content_type: String },
    Url(String),
}

pub async fn image(
    state: &AppState,
    user: i64,
    addon: &str,
    ext: &str,
    title: &str,
    kind: &str,
) -> Result<Option<Image>, AppError> {
    let (a, e) = (addon.to_string(), ext.to_string());
    let c = state.with_db(move |c, _| Ok(custom(c, user, &a, &e)?)).await?;
    let own = if kind == "cover" { c.cover } else { c.background };
    if let Some(own) = own.filter(|o| !o.is_empty()) {
        if own.starts_with("upload:") {
            let path = upload_path(&state.data_dir, user, addon, ext, kind);
            let content_type = std::fs::read_to_string(path.with_extension("img.type"))
                .map(|t| t.trim().to_string())
                .unwrap_or_else(|_| "image/jpeg".into());
            return Ok(path.is_file().then_some(Image::File { path, content_type }));
        }
        return Ok(Some(Image::Url(own)));
    }
    let m = effective_match(state, user, addon, ext, title).await?;
    let info = match &m {
        Some(m) => info(state, &m.provider, &m.provider_id, false).await?,
        None => None,
    };
    let steam = (addon == "steam" && is_digits(ext)).then(|| crate::images::steam_header(ext));
    let url = if kind == "cover" {
        m.and_then(|m| m.cover_url)
            .or_else(|| info.as_ref().and_then(|i| i.listing.cover_url.clone()))
            .or_else(|| info.as_ref().and_then(|i| i.listing.image_url.clone()))
            .or(steam)
    } else {
        info.as_ref()
            .and_then(|i| i.listing.image_url.clone().or_else(|| i.screenshots.first().cloned()))
            .or(steam)
    };
    Ok(url.map(Image::Url))
}

pub async fn detail(
    state: &AppState,
    user: i64,
    addon: &str,
    ext: &str,
    game: Option<StoreGame>,
    title: &str,
) -> Result<StoreGameDetail, AppError> {
    let (a, e) = (addon.to_string(), ext.to_string());
    let own = state.with_db(move |c, _| Ok(custom(c, user, &a, &e)?)).await?;
    let name = game.as_ref().map_or(title.to_string(), |g| g.title.clone());
    let m = effective_match(state, user, addon, ext, &name).await?;
    let info = match &m {
        Some(m) => info(state, &m.provider, &m.provider_id, false).await?,
        None => None,
    };
    let cover = image(state, user, addon, ext, &name, "cover").await?;
    let background = image(state, user, addon, ext, &name, "background").await?;
    // Uploaded images are served by the server; addresses are loaded by the browser directly.
    let shown = |img: Option<Image>, kind: &str, value: &Option<String>| match img {
        None => None,
        Some(Image::Url(u)) => Some(u),
        Some(Image::File { .. }) => Some(custom_art_url(addon, ext, value.as_deref().unwrap_or(""), kind)),
    };
    // The person's own cover, then the store's, then the matched one.
    let cover_url = if own.cover.as_deref().is_some_and(|c| !c.is_empty()) {
        shown(cover, "cover", &own.cover)
    } else {
        game.as_ref()
            .and_then(|g| g.cover_url.clone())
            .or_else(|| shown(cover, "cover", &own.cover))
    };
    let background_url = shown(background, "background", &own.background);
    let game = match (game, &own.title) {
        (Some(mut g), Some(t)) if !t.is_empty() => {
            g.title = t.clone();
            Some(g)
        }
        (g, _) => g,
    };
    Ok(StoreGameDetail {
        game,
        info,
        cover_url,
        background_url,
        custom: own,
    })
}

/// Images to pick from for a cover or background: SteamGridDB when it has a key, plus the
/// matched entry's own.
pub async fn artwork_options(
    state: &AppState,
    user: i64,
    addon: &str,
    ext: &str,
    title: &str,
    kind: &str,
    q: Option<&str>,
) -> Result<Vec<ArtworkOption>, AppError> {
    let mut out: Vec<ArtworkOption> = Vec::new();
    let m = effective_match(state, user, addon, ext, title).await?;
    let info = match &m {
        Some(m) => info(state, &m.provider, &m.provider_id, false).await?,
        None => None,
    };
    let s = state.metadata.sources();
    let f = state.metadata.fetch.as_ref();
    let bad = |e: crate::metadata::http::HttpError| AppError::BadRequest(e.message);
    if s.steamgriddb.enabled() {
        let steam_app = match &m {
            Some(m) if m.provider == "steam" => Some(m.provider_id.clone()),
            _ if addon == "steam" && is_digits(ext) => Some(ext.to_string()),
            _ => None,
        };
        let id = match q {
            Some(q) => s.steamgriddb.search(f, q).await.map_err(bad)?.first().map(|(i, _)| *i),
            None => s
                .steamgriddb
                .game_id(f, &store_query(title), steam_app.as_deref())
                .await
                .map_err(bad)?,
        };
        if let Some(id) = id {
            let more = if kind == "cover" {
                s.steamgriddb.covers(f, id).await
            } else {
                s.steamgriddb.backgrounds(f, id).await
            };
            out.extend(more.map_err(bad)?);
        }
    }
    let own: Vec<Option<String>> = if kind == "cover" {
        vec![
            m.as_ref().and_then(|m| m.cover_url.clone()),
            info.as_ref().and_then(|i| i.listing.cover_url.clone()),
        ]
    } else {
        let mut v = vec![info.as_ref().and_then(|i| i.listing.image_url.clone())];
        v.extend(info.iter().flat_map(|i| i.screenshots.iter().cloned().map(Some)));
        v
    };
    let source = m.as_ref().map_or("metadata".to_string(), |m| m.provider.clone());
    for url in own.into_iter().flatten() {
        if !url.is_empty() && !out.iter().any(|o| o.url == url) {
            out.push(ArtworkOption {
                thumb: url.clone(),
                url,
                width: 0,
                height: 0,
                source: source.clone(),
            });
        }
    }
    out.truncate(60);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turns_install_folder_names_into_searches() {
        assert_eq!(store_query("FarCry6"), "Far Cry 6");
        assert_eq!(store_query("RidersRepublic"), "Riders Republic");
        assert_eq!(
            store_query("Tom Clancy's Rainbow Six® Extraction"),
            "Tom Clancy's Rainbow Six Extraction"
        );
        assert_eq!(store_query("Steep"), "Steep");
    }
}
