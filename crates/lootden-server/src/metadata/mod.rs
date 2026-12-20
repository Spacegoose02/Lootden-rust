//! Game metadata from IGDB, RAWG, the Steam store, PCGamingWiki, SteamGridDB, ScreenScraper,
//! TheGamesDB and LaunchBox: port of packages/server/src/metadata/service.ts and its sources.
//! Matches are stored in the `metadata` table the TS server uses, and images are cached under
//! `<data>/covers`, `<data>/backgrounds` and `<data>/screenshots` with the TS file names.

pub mod details;
pub mod http;
pub mod launchbox;
pub mod retro;
pub mod routes;
pub mod sources;
pub mod types;

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use lootden_shared::PackageKind;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::scanner::{ScannedGame, iso_time, now};
use crate::settings::Effective;
use crate::titles::{clean_title, title_similarity};
use crate::{AppError, AppState};
use http::{Fetch, Req, SharedFetch};
use launchbox::LaunchBox;
use retro::{ScreenScraper, SsCreds, TheGamesDb};
use sources::{ArtworkOption, Igdb, Rawg, Steam, SteamGridDb, pcgw_controller_support};
use types::{Candidate, ProviderResult, RomHints, System};

/// How long one source gets to answer a search before it is left out of the results.
pub const SEARCH_BUDGET: Duration = Duration::from_secs(12);
/// Below this score a match is left for an admin to pick by hand.
pub const AUTO_MATCH_THRESHOLD: f64 = 0.6;
const RETRY_UNMATCHED_DAYS: u64 = 7;

/// A search query and year, as `cleanTitle` gives them.
#[derive(Debug, Clone)]
pub struct CleanTitle {
    pub query: String,
    pub year: Option<i32>,
}

pub fn match_score(clean: &CleanTitle, name: &str, year: Option<i32>) -> f64 {
    let mut score = title_similarity(&clean.query, name);
    if let (Some(a), Some(b)) = (clean.year, year) {
        score += if a == b { 0.1 } else { -0.1 };
    }
    score.clamp(0.0, 1.0)
}

/// The sources, made from the current keys.
pub struct Sources {
    pub igdb: Igdb,
    pub rawg: Rawg,
    pub steamgriddb: SteamGridDb,
    pub screenscraper: ScreenScraper,
    pub thegamesdb: TheGamesDb,
    pub launchbox: Arc<LaunchBox>,
    pub steam: Steam,
}

impl Sources {
    fn new(live: &Effective, data_dir: &Path) -> Self {
        let k = &live.keys;
        Self {
            igdb: Igdb::new(&k.igdb_client_id, &k.igdb_client_secret),
            rawg: Rawg::new(&k.rawg_api_key),
            steamgriddb: SteamGridDb::new(&k.steamgriddb_api_key),
            screenscraper: ScreenScraper::new(SsCreds {
                dev_id: k.screenscraper_dev_id.clone(),
                dev_password: k.screenscraper_dev_password.clone(),
                username: k.screenscraper_username.clone(),
                password: k.screenscraper_password.clone(),
            }),
            thegamesdb: TheGamesDb::new(&k.thegamesdb_api_key),
            launchbox: Arc::new(LaunchBox::new(k.launchbox, data_dir.join("launchbox"))),
            steam: Steam,
        }
    }

    /// Every source that is set up, in the TS order (whatever the admin's order says).
    pub fn enabled(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.igdb.enabled() {
            out.push("igdb");
        }
        if self.screenscraper.enabled() {
            out.push("screenscraper");
        }
        if self.launchbox.enabled {
            out.push("launchbox");
        }
        if self.thegamesdb.enabled() {
            out.push("thegamesdb");
        }
        if self.rawg.enabled() {
            out.push("rawg");
        }
        out.push("steam");
        out
    }
}

/// Status for the admin page.
#[derive(Debug, Clone, Serialize)]
pub struct MetadataStatus {
    pub providers: Vec<&'static str>,
    pub queued: usize,
    pub running: bool,
    pub matched: i64,
    pub unmatched: i64,
}

/// The lookup queue and the live sources.
pub struct MetadataService {
    pub fetch: SharedFetch,
    data_dir: PathBuf,
    sources: RwLock<Arc<Sources>>,
    queue: Mutex<VecDeque<String>>,
    /// Queued games to look up again even though they have metadata (Refresh).
    refreshing: Mutex<HashSet<String>>,
    running: AtomicBool,
}

impl MetadataService {
    pub fn new(fetch: SharedFetch, live: &Effective, data_dir: &Path) -> Self {
        Self {
            fetch,
            data_dir: data_dir.into(),
            sources: RwLock::new(Arc::new(Sources::new(live, data_dir))),
            queue: Mutex::new(VecDeque::new()),
            refreshing: Mutex::new(HashSet::new()),
            running: AtomicBool::new(false),
        }
    }

    /// Makes the keyed sources again from the current settings (after keys change in the UI).
    pub fn configure(&self, live: &Effective) {
        *self.sources.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(Sources::new(live, &self.data_dir));
    }

    pub fn sources(&self) -> Arc<Sources> {
        self.sources.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn queued(&self) -> usize {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }
}

/// One source's search, by name.
pub(crate) async fn source_search(
    s: &Arc<Sources>,
    f: &SharedFetch,
    name: &str,
    q: &str,
    system: Option<System>,
    rom: Option<&RomHints>,
) -> Result<Vec<Candidate>, String> {
    let fr: &dyn Fetch = f.as_ref();
    let r = match name {
        "igdb" => s.igdb.search(fr, q, system).await,
        "rawg" => s.rawg.search(fr, q, system).await,
        "steam" => s.steam.search(fr, q, system).await,
        "screenscraper" => s.screenscraper.search(fr, q, system, rom).await,
        "thegamesdb" => s.thegamesdb.search(fr, q, system).await,
        "launchbox" => return Ok(s.launchbox.search(f, q, system)),
        _ => return Ok(Vec::new()),
    };
    r.map_err(|e| e.message)
}

/// One source's game in full, by name.
async fn source_fetch(
    s: &Arc<Sources>,
    f: &SharedFetch,
    name: &str,
    id: &str,
) -> Result<Option<ProviderResult>, String> {
    let fr: &dyn Fetch = f.as_ref();
    let r = match name {
        "igdb" => s.igdb.fetch(fr, id).await,
        "rawg" => s.rawg.fetch(fr, id).await,
        "steam" => s.steam.fetch(fr, id).await,
        "screenscraper" => s.screenscraper.fetch(fr, id).await,
        "thegamesdb" => s.thegamesdb.fetch(fr, id).await,
        "launchbox" => return Ok(s.launchbox.fetch(f, id)),
        _ => return Ok(None),
    };
    r.map_err(|e| e.message)
}

/// The sources to try for PC or emulated games, in the admin's order, skipping ones turned
/// off or not set up.
pub fn ordered(live: &Effective, s: &Sources, emulated: bool) -> Vec<&'static str> {
    let order = if emulated {
        &live.metadata_order_emulated
    } else {
        &live.metadata_order_pc
    };
    let all = s.enabled();
    order
        .iter()
        .filter_map(|id| all.iter().find(|n| **n == id.as_str()).copied())
        .collect()
}

/// A search result with its score.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Scored {
    pub provider: String,
    pub provider_id: String,
    pub name: String,
    pub year: Option<i32>,
    pub cover_url: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub exact: bool,
    pub score: f64,
}

/// Sources whose "cover" is a wide banner or screenshot, so SteamGridDB's portrait art replaces it.
const WIDE_COVERS: [&str; 2] = ["rawg", "steam"];

impl AppState {
    pub(crate) fn live(&self) -> Effective {
        self.settings.get()
    }

    pub async fn metadata_status(&self) -> Result<MetadataStatus, AppError> {
        let providers = self.metadata.sources().enabled();
        let scanned = self.library.all_scanned().len() as i64;
        let matched: i64 = self
            .with_db(|c, _| Ok(c.query_row("SELECT COUNT(*) FROM metadata", [], |r| r.get(0))?))
            .await?;
        Ok(MetadataStatus {
            providers,
            queued: self.metadata.queued(),
            running: self.metadata.running(),
            matched,
            unmatched: (scanned - matched).max(0),
        })
    }

    /// Queues games that have no metadata and were not tried recently (or `force`d).
    pub async fn queue_missing(&self, games: Vec<ScannedGame>, force: bool) -> Result<usize, AppError> {
        let cutoff = iso_time(SystemTime::now() - Duration::from_secs(RETRY_UNMATCHED_DAYS * 86_400));
        let (have, tried) = self
            .with_db(move |c, _| {
                let have: HashSet<String> = c
                    .prepare("SELECT game_id FROM metadata")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let tried: HashSet<String> = c
                    .prepare("SELECT game_id FROM metadata_attempts WHERE attempted_at > ?")?
                    .query_map([cutoff], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                Ok((have, tried))
            })
            .await?;
        // Updates and DLC show their game's details, so only full games are looked up.
        let ids = games
            .into_iter()
            .filter(|g| g.kind == PackageKind::Game && !have.contains(&g.id) && (force || !tried.contains(&g.id)))
            .map(|g| g.id)
            .collect();
        Ok(self.enqueue(ids))
    }

    /// Queues games to look up again from the current sources and their order.
    pub fn queue_refresh(&self, ids: Vec<String>) -> usize {
        self.metadata
            .refreshing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(ids.iter().cloned());
        self.enqueue(ids)
    }

    fn enqueue(&self, ids: Vec<String>) -> usize {
        let fresh = {
            let mut q = self.metadata.queue.lock().unwrap_or_else(|e| e.into_inner());
            let mut n = 0;
            for id in ids {
                if !q.contains(&id) {
                    q.push_back(id);
                    n += 1;
                }
            }
            n
        };
        if !self.metadata.running.swap(true, Ordering::SeqCst) {
            let me = self.clone();
            tokio::spawn(async move { me.drain().await });
        }
        fresh
    }

    async fn drain(&self) {
        loop {
            let next = self
                .metadata
                .queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front();
            let Some(id) = next else { break };
            let refresh = self
                .metadata
                .refreshing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            let r = if refresh {
                self.refresh_metadata(&id).await
            } else {
                self.auto_match(&id).await
            };
            if let Err(e) = r {
                let msg = format!("{e:?}");
                tracing::warn!("Metadata lookup failed for {id}: {msg}");
                let _ = self.record_attempt(&id, Some(msg)).await;
            }
        }
        self.metadata.running.store(false, Ordering::SeqCst);
        // Something queued between the last pop and the flag: run again.
        if self.metadata.queued() > 0 && !self.metadata.running.swap(true, Ordering::SeqCst) {
            Box::pin(self.drain()).await;
        }
    }

    /// Waits for the queue to empty (tests, CLI).
    pub async fn metadata_idle(&self) {
        while self.metadata.running() || self.metadata.queued() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn record_attempt(&self, game_id: &str, error: Option<String>) -> Result<(), AppError> {
        let id = game_id.to_string();
        self.with_db(move |c, _| {
            c.execute(
                "INSERT INTO metadata_attempts (game_id, attempted_at, error) VALUES (?, ?, ?) ON CONFLICT(game_id) DO UPDATE SET attempted_at = excluded.attempted_at, error = excluded.error",
                params![id, now(), error],
            )?;
            Ok(())
        })
        .await
    }

    /// Searches every enabled source for a game, best matches first; each source gets
    /// [`SEARCH_BUDGET`] to answer.
    pub async fn metadata_search(&self, q: &str, year: Option<i32>, platform: Option<&str>) -> Vec<Scored> {
        self.metadata_search_all(q, year, platform, SEARCH_BUDGET).await.0
    }

    /// [`Self::metadata_search`], with the sources that failed or didn't answer within
    /// `budget` and why (TS `searchAll`).
    pub async fn metadata_search_all(
        &self,
        q: &str,
        year: Option<i32>,
        platform: Option<&str>,
        budget: Duration,
    ) -> (Vec<Scored>, Vec<(String, String)>) {
        let clean = CleanTitle { query: q.into(), year };
        let system = platform.filter(|p| *p != "pc").map(types::system);
        let live = self.live();
        let s = self.metadata.sources();
        let f = self.metadata.fetch.clone();
        let names = ordered(&live, &s, system.is_some());
        let tasks = names.into_iter().map(|name| {
            let (s, f, q) = (s.clone(), f.clone(), q.to_string());
            async move {
                match tokio::time::timeout(budget, source_search(&s, &f, name, &q, system, None)).await {
                    Ok(Ok(c)) => (c, None),
                    Ok(Err(e)) => {
                        tracing::warn!("Metadata search failed at {name}: {e}");
                        (Vec::new(), Some((name.to_string(), e.to_string())))
                    }
                    Err(_) => (
                        Vec::new(),
                        Some((
                            name.to_string(),
                            format!("no answer within {}s", budget.as_secs_f64().round() as u64),
                        )),
                    ),
                }
            }
        });
        let mut failed = Vec::new();
        let mut found = Vec::new();
        for (c, f) in futures_join(tasks.collect()).await {
            found.extend(c);
            failed.extend(f);
        }
        let mut all: Vec<Scored> = found
            .into_iter()
            .map(|c| Scored {
                score: match_score(&clean, &c.name, c.year),
                provider: c.provider,
                provider_id: c.provider_id,
                name: c.name,
                year: c.year,
                cover_url: c.cover_url,
                exact: c.exact,
            })
            .collect();
        all.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
        (all, failed)
    }

    /// The best confident match from the sources in order; stores it. None when nothing matched
    /// (or the match is hand-picked and locked).
    pub async fn auto_match(&self, game_id: &str) -> Result<Option<()>, AppError> {
        let Some(game) = self.library.scanned(game_id) else {
            return Ok(None);
        };
        let id = game_id.to_string();
        let locked: bool = self
            .with_db(move |c, _| {
                Ok(c.query_row("SELECT locked FROM metadata WHERE game_id = ?", [id], |r| {
                    r.get::<_, i64>(0)
                })
                .optional()?
                .is_some_and(|l| l != 0))
            })
            .await?;
        if locked {
            return Ok(None);
        }
        // Emulated games are matched on their tidied ROM name, on their own system only.
        let emulated = game.platform != "pc";
        let (query, year) = clean_title(if emulated { &game.title } else { &game.source });
        let clean = CleanTitle { query, year };
        let system = emulated.then(|| types::system(&game.platform));
        let rom = (emulated && game.layout != lootden_shared::Layout::Folder).then(|| {
            let path = self.library.games_dir().join(&game.source);
            RomHints {
                file_name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                size: game.size_bytes,
                path,
            }
        });
        let live = self.live();
        let s = self.metadata.sources();
        let sources = ordered(&live, &s, emulated);
        for (i, name) in sources.iter().enumerate() {
            if let Some(result) = self.best_match(&s, name, &clean, system, rom.as_ref()).await? {
                tracing::info!("Metadata matched {game_id} at {name}: {}", result.name);
                let filled = self.fill_gaps(&s, result, &clean, system, &sources[i + 1..]).await;
                let enriched = self.enrich(&s, filled).await;
                self.store_metadata(game_id, enriched, false).await?;
                return Ok(Some(()));
            }
        }
        self.record_attempt(game_id, Some(format!("No confident match for \"{}\"", clean.query)))
            .await?;
        Ok(None)
    }

    /// The source's confident match for a title (or the ROM's checksum), fetched in full.
    async fn best_match(
        &self,
        s: &Arc<Sources>,
        name: &str,
        clean: &CleanTitle,
        system: Option<System>,
        rom: Option<&RomHints>,
    ) -> Result<Option<ProviderResult>, AppError> {
        let f = &self.metadata.fetch;
        let candidates = source_search(s, f, name, &clean.query, system, rom)
            .await
            .map_err(|e| AppError::status(502, e))?;
        let best = candidates
            .into_iter()
            .map(|c| {
                let score = if c.exact {
                    1.0
                } else {
                    match_score(clean, &c.name, c.year)
                };
                (score, c)
            })
            // The first of equal scores, as a stable sort keeps it.
            .fold(None::<(f64, Candidate)>, |best, (sc, c)| match best {
                Some((b, bc)) if b >= sc => Some((b, bc)),
                _ => Some((sc, c)),
            });
        match best {
            Some((score, c)) if score >= AUTO_MATCH_THRESHOLD => source_fetch(s, f, name, &c.provider_id)
                .await
                .map_err(|e| AppError::status(502, e)),
            _ => Ok(None),
        }
    }

    /// When the first source to match lacks a cover, description, screenshots or genres, the
    /// next sources in the admin's order fill the gaps (the matched source's own values win).
    async fn fill_gaps(
        &self,
        s: &Arc<Sources>,
        mut r: ProviderResult,
        clean: &CleanTitle,
        system: Option<System>,
        rest: &[&'static str],
    ) -> ProviderResult {
        let missing = |r: &ProviderResult| {
            r.cover_url.is_none() || r.summary.is_none() || r.screenshots.is_empty() || r.genres.is_empty()
        };
        for name in rest {
            if !missing(&r) {
                break;
            }
            // enrich() already uses the Steam app.
            if *name == "steam" && r.steam_app_id.is_some() {
                continue;
            }
            let year = clean.year.or_else(|| {
                r.release_date
                    .as_deref()
                    .and_then(|d| d.get(..4))
                    .and_then(|y| y.parse().ok())
            });
            let q = CleanTitle {
                query: r.name.clone(),
                year,
            };
            match self.best_match(s, name, &q, system, None).await {
                Ok(Some(extra)) => {
                    r.cover_url = r.cover_url.or(extra.cover_url);
                    r.summary = r.summary.or(extra.summary);
                    if r.screenshots.is_empty() {
                        r.screenshots = extra.screenshots;
                    }
                    if r.genres.is_empty() {
                        r.genres = extra.genres;
                    }
                    r.release_date = r.release_date.or(extra.release_date);
                    r.rating = r.rating.or(extra.rating);
                    if r.age_ratings.is_empty() {
                        r.age_ratings = extra.age_ratings;
                    }
                    r.steam_app_id = r.steam_app_id.or(extra.steam_app_id);
                }
                Ok(None) => {}
                Err(e) => tracing::warn!("Metadata gap fill failed at {name}: {e:?}"),
            }
        }
        r
    }

    /// Controller support (Steam tags, then PCGamingWiki), Steam age data and genres the main
    /// source lacked, and a SteamGridDB portrait cover for sources with wide art.
    async fn enrich(&self, s: &Arc<Sources>, mut r: ProviderResult) -> ProviderResult {
        let f: &dyn Fetch = self.metadata.fetch.as_ref();
        match r.steam_app_id.clone() {
            Some(app) if r.provider != "steam" => {
                match s.steam.fetch(f, &app).await {
                    Ok(Some(steam)) => {
                        r.controller_support = r.controller_support.or(steam.controller_support);
                        if r.age_ratings.is_empty() {
                            r.age_ratings = steam.age_ratings;
                        }
                        if r.genres.is_empty() {
                            r.genres = steam.genres;
                        }
                    }
                    Ok(None) => {}
                    Err(e) => tracing::warn!("Steam enrichment failed: {}", e.message),
                }
                if r.controller_support.is_none() {
                    r.controller_support = pcgw_controller_support(f, &app).await.ok().flatten();
                }
            }
            Some(app) if r.controller_support.is_none() => {
                r.controller_support = pcgw_controller_support(f, &app).await.ok().flatten();
            }
            _ => {}
        }
        // RAWG and Steam only have wide images; SteamGridDB has proper portrait covers.
        if s.steamgriddb.enabled() && (r.cover_url.is_none() || WIDE_COVERS.contains(&r.provider.as_str())) {
            let best = async {
                let id = s.steamgriddb.game_id(f, &r.name, r.steam_app_id.as_deref()).await?;
                match id {
                    Some(id) => Ok(s.steamgriddb.covers(f, id).await?.into_iter().next()),
                    None => Ok::<_, http::HttpError>(None),
                }
            }
            .await;
            match best {
                Ok(Some(b)) => r.cover_url = Some(b.url),
                Ok(None) => {}
                Err(e) => tracing::warn!("SteamGridDB cover lookup failed: {}", e.message),
            }
        }
        r
    }

    async fn store_metadata(&self, game_id: &str, r: ProviderResult, locked: bool) -> Result<(), AppError> {
        let id = game_id.to_string();
        self.with_db(move |c, _| {
            store(c, &id, &r, locked)?;
            Ok(())
        })
        .await?;
        self.tell_pages("library", false);
        Ok(())
    }

    /// Looks one game up again now: a hand-picked match is fetched again from its source; any
    /// other game is matched afresh, keeping what it had if nothing matches this time.
    pub async fn refresh_metadata(&self, game_id: &str) -> Result<Option<()>, AppError> {
        let id = game_id.to_string();
        let row: Option<(String, String, i64)> = self
            .with_db(move |c, _| {
                Ok(c.query_row(
                    "SELECT provider, provider_id, locked FROM metadata WHERE game_id = ?",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?)
            })
            .await?;
        if let Some((provider, provider_id, 1)) = row {
            self.apply_metadata(game_id, &provider, &provider_id).await?;
            return Ok(Some(()));
        }
        let id = game_id.to_string();
        self.with_db(move |c, _| {
            c.execute("DELETE FROM metadata_attempts WHERE game_id = ?", [id])?;
            Ok(())
        })
        .await?;
        self.auto_match(game_id).await
    }

    /// Manual match by an admin; locks the result so automatic refreshes keep it.
    pub async fn apply_metadata(&self, game_id: &str, provider: &str, provider_id: &str) -> Result<(), AppError> {
        let s = self.metadata.sources();
        if !s.enabled().contains(&provider) {
            return Err(AppError::BadRequest(format!(
                "Metadata provider \"{provider}\" is not enabled"
            )));
        }
        let result = source_fetch(&s, &self.metadata.fetch, provider, provider_id)
            .await
            .map_err(|e| AppError::status(502, e))?
            .ok_or_else(|| AppError::BadRequest(format!("{provider} has no game {provider_id}")))?;
        let enriched = self.enrich(&s, result).await;
        self.store_metadata(game_id, enriched, true).await
    }

    pub async fn clear_metadata(&self, game_id: &str) -> Result<(), AppError> {
        let id = game_id.to_string();
        self.with_db(move |c, _| {
            c.execute("DELETE FROM metadata WHERE game_id = ?", [&id])?;
            c.execute("DELETE FROM metadata_attempts WHERE game_id = ?", [&id])?;
            Ok(())
        })
        .await
    }

    /// Checks a source answers, for the Settings Test buttons.
    pub async fn test_source(&self, name: &str) -> Result<String, String> {
        let s = self.metadata.sources();
        let f = self.metadata.fetch.clone();
        let fr: &dyn Fetch = f.as_ref();
        let count = |r: Result<Vec<Candidate>, http::HttpError>| r.map(|v| v.len()).map_err(|e| e.message);
        match name {
            "igdb" => Ok(format!(
                "IGDB found {} results for \"Portal\"",
                count(s.igdb.search(fr, "Portal", None).await)?
            )),
            "rawg" => Ok(format!(
                "RAWG found {} results for \"Portal\"",
                count(s.rawg.search(fr, "Portal", None).await)?
            )),
            "steamgriddb" => {
                let n = s.steamgriddb.search(fr, "Portal").await.map_err(|e| e.message)?.len();
                Ok(format!("SteamGridDB found {n} results for \"Portal\""))
            }
            "screenscraper" => {
                let n = count(
                    s.screenscraper
                        .search(fr, "Sonic the Hedgehog", Some(types::system("genesis")), None)
                        .await,
                )?;
                Ok(format!(
                    "ScreenScraper found {n} results for \"Sonic the Hedgehog\" on Genesis"
                ))
            }
            "thegamesdb" => {
                let n = count(
                    s.thegamesdb
                        .search(fr, "Super Mario Bros", Some(types::system("nes")))
                        .await,
                )?;
                Ok(format!("TheGamesDB found {n} results for \"Super Mario Bros\" on NES"))
            }
            "launchbox" => {
                if s.launchbox.downloading() {
                    return Ok(
                        "LaunchBox's database is still downloading (about 100 MB); try again in a few minutes".into(),
                    );
                }
                match s.launchbox.count() {
                    Some(n) => Ok(format!("LaunchBox's database is ready with {} games", thousands(n))),
                    None => {
                        let last = s.launchbox.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        let lb = s.launchbox.clone();
                        tokio::spawn(async move {
                            let _ = lb.refresh(f.as_ref()).await;
                        });
                        Ok(format!(
                            "Downloading LaunchBox's database (about 100 MB) in the background{}. Test again in a few minutes",
                            last.map(|e| format!("; the last try failed: {e}")).unwrap_or_default()
                        ))
                    }
                }
            }
            other => Err(format!("Unknown service {other}")),
        }
    }

    // ---- Images --------------------------------------------------------------------------

    /// Downloads the first address that answers with an image into `file`.
    pub async fn download_image(&self, urls: &[String], file: &Path) -> Option<(PathBuf, String)> {
        let s = self.metadata.sources();
        for url in urls {
            let req = Req::get(s.screenscraper.authorize(url));
            let Ok(res) = self.metadata.fetch.fetch(req).await else {
                continue;
            };
            if !res.ok() || res.body.is_empty() {
                continue;
            }
            let ct = res.header("content-type").unwrap_or("image/jpeg").to_string();
            if !ct.starts_with("image/") {
                continue;
            }
            let (file, body, ct2) = (file.to_path_buf(), res.body, ct.clone());
            let saved = tokio::task::spawn_blocking(move || -> std::io::Result<PathBuf> {
                if let Some(dir) = file.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let tmp = PathBuf::from(format!("{}.tmp", file.display()));
                std::fs::write(&tmp, &body)?;
                std::fs::rename(&tmp, &file)?;
                std::fs::write(format!("{}.type", file.display()), ct2)?;
                Ok(file)
            })
            .await;
            if let Ok(Ok(f)) = saved {
                return Some((f, ct));
            }
        }
        None
    }

    /// Replacement artwork to pick from: SteamGridDB when a key is set, plus the metadata's own.
    pub async fn artwork_options(
        &self,
        game_id: &str,
        kind: &str,
        q: Option<String>,
    ) -> Result<Vec<ArtworkOption>, AppError> {
        let id = game_id.to_string();
        let game = self
            .with_db(move |c, lib| Ok(lib.get(c, &id)?))
            .await?
            .ok_or_else(|| AppError::NotFound("Game not found".into()))?;
        let s = self.metadata.sources();
        let f: &dyn Fetch = self.metadata.fetch.as_ref();
        let mut out: Vec<ArtworkOption> = Vec::new();
        let m = game.metadata.clone();
        if s.steamgriddb.enabled() {
            let gid = match &q {
                Some(q) => s
                    .steamgriddb
                    .search(f, q)
                    .await
                    .map_err(|e| AppError::status(502, e.message))?
                    .first()
                    .map(|(i, _)| *i),
                None => s
                    .steamgriddb
                    .game_id(
                        f,
                        &game.summary.title,
                        m.as_ref().and_then(|m| m.steam_app_id.as_deref()),
                    )
                    .await
                    .map_err(|e| AppError::status(502, e.message))?,
            };
            if let Some(gid) = gid {
                let more = if kind == "cover" {
                    s.steamgriddb.covers(f, gid).await
                } else {
                    s.steamgriddb.backgrounds(f, gid).await
                };
                out.extend(more.map_err(|e| AppError::status(502, e.message))?);
            }
        }
        if let Some(m) = m {
            let own: Vec<Option<String>> = if kind == "cover" {
                vec![
                    m.cover_url.clone(),
                    m.steam_app_id.as_deref().map(crate::images::steam_cover),
                ]
            } else {
                m.screenshots
                    .iter()
                    .cloned()
                    .map(Some)
                    .chain([m.steam_app_id.as_deref().map(crate::images::steam_header)])
                    .collect()
            };
            for url in own.into_iter().flatten() {
                if url.starts_with("http") && !out.iter().any(|o| o.url == url) {
                    out.push(ArtworkOption {
                        thumb: url.clone(),
                        url,
                        width: 0,
                        height: 0,
                        source: m.provider.clone(),
                    });
                }
            }
        }
        out.truncate(60);
        Ok(out)
    }
}

/// `n.toLocaleString("en")`: 12345 -> "12,345".
fn thousands(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// Runs the futures together, as `Promise.all` does.
async fn futures_join<T, F: std::future::Future<Output = T>>(futs: Vec<F>) -> Vec<T> {
    let mut futs: Vec<_> = futs.into_iter().map(Box::pin).collect();
    let mut out: Vec<Option<T>> = futs.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        for (f, slot) in futs.iter_mut().zip(out.iter_mut()) {
            if slot.is_none()
                && let std::task::Poll::Ready(v) = f.as_mut().poll(cx)
            {
                *slot = Some(v);
            }
        }
        if out.iter().all(Option::is_some) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    out.into_iter().map(|o| o.expect("all ready")).collect()
}

/// Writes a match into `metadata` (the TS server's columns and JSON), clearing the attempt.
pub fn store(c: &Connection, game_id: &str, r: &ProviderResult, locked: bool) -> rusqlite::Result<()> {
    let js = |v: &Vec<String>| serde_json::to_string(v).unwrap_or_else(|_| "[]".into());
    c.execute(
        "INSERT INTO metadata (game_id, provider, provider_id, name, summary, cover_url, screenshots, genres, themes, game_modes,
           release_date, rating, age_ratings, controller_support, steam_app_id, locked, fetched_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(game_id) DO UPDATE SET provider = excluded.provider, provider_id = excluded.provider_id, name = excluded.name,
           summary = excluded.summary, cover_url = excluded.cover_url, screenshots = excluded.screenshots, genres = excluded.genres,
           themes = excluded.themes, game_modes = excluded.game_modes, release_date = excluded.release_date, rating = excluded.rating,
           age_ratings = excluded.age_ratings, controller_support = excluded.controller_support, steam_app_id = excluded.steam_app_id,
           locked = excluded.locked, fetched_at = excluded.fetched_at",
        params![
            game_id,
            r.provider,
            r.provider_id,
            r.name,
            r.summary,
            r.cover_url,
            js(&r.screenshots),
            js(&r.genres),
            js(&r.themes),
            js(&r.game_modes),
            r.release_date,
            r.rating,
            serde_json::to_string(&r.age_ratings).unwrap_or_else(|_| "[]".into()),
            r.controller_support.map(|c| c.as_str()),
            r.steam_app_id,
            locked as i64,
            now()
        ],
    )?;
    c.execute("DELETE FROM metadata_attempts WHERE game_id = ?", [game_id])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_years_and_formats_counts() {
        let c = CleanTitle {
            query: "The Sims 4".into(),
            year: Some(2014),
        };
        assert_eq!(match_score(&c, "The Sims 4", Some(2014)), 1.0);
        assert!(match_score(&c, "The Sims 4", Some(2010)) < 1.0);
        assert!(match_score(&c, "The Sims 3", None) < AUTO_MATCH_THRESHOLD + 0.2);
        assert_eq!(thousands(123_456), "123,456");
        assert_eq!(thousands(999), "999");
    }
}
