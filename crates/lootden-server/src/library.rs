//! The catalog: file lists from scanning the games folder (the source of truth), plus
//! first-seen dates, admin overrides and metadata from the database. A port of
//! `packages/server/src/catalog/library.ts`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use lootden_shared::collate::locale_compare;
use lootden_shared::packages::{ContentSays, FULL_GAME_SIZE_RATIO, content_hint};
use lootden_shared::platforms::{PC_PLATFORM, platform_order};
use lootden_shared::{
    AgeRating, BaseGameRef, ControllerSupport, GameDetail, GameMetadata, GameOverrides, GameSummary, KindReason,
    LibraryStats, PackageKind, PackageOverrides, SetupKind, SetupOverride, StoreVersion, clean_together,
    compare_version, setup_kind_of, together_from_metadata, version_label,
};
use rusqlite::{Connection, params};
use serde::de::DeserializeOwned;

use crate::scanner::{ScannedGame, hex_sha1, now, scan_library};
use crate::titles::{clean_title, kid_safe_from_ratings, title_similarity};

/// Filters and order for `GET /api/games`.
#[derive(Debug, Clone, Default)]
pub struct GameQuery {
    pub search: Option<String>,
    pub genre: Option<String>,
    /// "full", "partial" or "any".
    pub controller: Option<String>,
    pub kid_safe: bool,
    /// Only games no metadata provider has matched yet.
    pub missing_metadata: bool,
    /// "pc", "emulated" (every other system) or one platform id.
    pub platform: Option<String>,
    /// "game" (default), "update", "dlc", "addon" (updates and DLC) or "all".
    pub kind: Option<String>,
    /// "title" (default), "added", "release", "rating" or "size".
    pub sort: Option<String>,
    pub desc: bool,
    pub limit: Option<usize>,
}

/// What one entry turned out to be.
#[derive(Debug, Clone)]
struct Verdict {
    kind: PackageKind,
    base_game_id: Option<String>,
    /// A full game that was named as an update: the library game it's a copy of.
    lookalike: Option<String>,
    reason: Option<KindReason>,
}

/// A row of the `games` table.
#[derive(Debug, Clone, Default)]
struct GameRow {
    added_at: Option<String>,
    title_override: Option<String>,
    kid_safe_override: Option<i64>,
    controller_override: Option<String>,
    cover_override: Option<String>,
    background_override: Option<String>,
    save_path: Option<String>,
    kind_override: Option<String>,
    base_game_override: Option<String>,
    together_override: Option<String>,
    version_override: Option<String>,
    setup_override: Option<String>,
}

const GAME_COLUMNS: &str = "id, added_at, title_override, kid_safe_override, controller_override, cover_override, \
     background_override, save_path, kind_override, base_game_override, together_override, version_override, setup_override";

fn game_row(r: &rusqlite::Row) -> rusqlite::Result<(String, GameRow)> {
    Ok((
        r.get(0)?,
        GameRow {
            added_at: r.get(1)?,
            title_override: r.get(2)?,
            kid_safe_override: r.get(3)?,
            controller_override: r.get(4)?,
            cover_override: r.get(5)?,
            background_override: r.get(6)?,
            save_path: r.get(7)?,
            kind_override: r.get(8)?,
            base_game_override: r.get(9)?,
            together_override: r.get(10)?,
            version_override: r.get(11)?,
            setup_override: r.get(12)?,
        },
    ))
}

fn json<T: DeserializeOwned + Default>(text: Option<String>) -> T {
    text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn metadata_row(r: &rusqlite::Row) -> rusqlite::Result<(String, GameMetadata)> {
    Ok((
        r.get("game_id")?,
        GameMetadata {
            provider: r.get("provider")?,
            provider_id: r.get("provider_id")?,
            name: r.get("name")?,
            summary: r.get("summary")?,
            cover_url: r.get("cover_url")?,
            screenshots: json(r.get("screenshots")?),
            genres: json(r.get("genres")?),
            themes: json(r.get("themes")?),
            game_modes: json(r.get("game_modes")?),
            release_date: r.get("release_date")?,
            rating: r.get("rating")?,
            age_ratings: json::<Vec<AgeRating>>(r.get("age_ratings")?),
            controller_support: r
                .get::<_, Option<String>>("controller_support")?
                .and_then(|s| ControllerSupport::parse(&s)),
            steam_app_id: r.get("steam_app_id")?,
            locked: r.get::<_, Option<i64>>("locked")?.unwrap_or(0) == 1,
            fetched_at: r.get("fetched_at")?,
        },
    ))
}

/// One scan's result.
#[derive(Default, Clone)]
struct Scan {
    games: Vec<ScannedGame>,
    by_id: HashMap<String, usize>,
    at: Option<String>,
    ms: Option<u64>,
    generation: u64,
}

impl Scan {
    fn get(&self, id: &str) -> Option<&ScannedGame> {
        self.by_id.get(id).map(|&i| &self.games[i])
    }
}

/// Every entry's view, built once per scan and database change.
struct Views {
    key: (u64, i64),
    details: Vec<GameDetail>,
    by_id: HashMap<String, usize>,
    has_meta: HashSet<String>,
    /// Full games named as updates: the library game each is a copy of, in scan order.
    lookalikes: Vec<(String, String)>,
}

/// A title matcher and the views key it was built for.
type CachedMatcher = ((u64, i64), Arc<crate::titles::LibraryMatcher>);

pub struct Library {
    games_dir: PathBuf,
    scan: RwLock<Arc<Scan>>,
    views: Mutex<Option<Arc<Views>>>,
    /// Title matching for the wishlist and requests, kept with the views it was built from:
    /// building it cleans every title in the library, too slow to do on each request on a
    /// large library (and the wanted pass holds the database while it runs).
    matcher: Mutex<Option<CachedMatcher>>,
}

impl Library {
    pub fn new(games_dir: impl Into<PathBuf>) -> Self {
        Self {
            games_dir: games_dir.into(),
            scan: RwLock::new(Arc::new(Scan::default())),
            views: Mutex::new(None),
            matcher: Mutex::new(None),
        }
    }

    pub fn games_dir(&self) -> &Path {
        &self.games_dir
    }

    fn current(&self) -> Arc<Scan> {
        self.scan.read().expect("scan lock").clone()
    }

    /// Reads the games folder. Slow on big libraries: run it off the database lock, then [`Self::apply`].
    pub fn read_folder(&self) -> std::io::Result<(Vec<ScannedGame>, u64)> {
        let started = std::time::Instant::now();
        let games = match scan_library(&self.games_dir) {
            Ok(g) => g,
            // A missing games folder is an empty library, not a crash.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::warn!("games folder {} not found", self.games_dir.display());
                Vec::new()
            }
            Err(e) => return Err(e),
        };
        Ok((games, started.elapsed().as_millis() as u64))
    }

    /// Records a scan: new games get a first-seen date, missing ones are marked removed.
    pub fn apply(&self, conn: &Connection, mut games: Vec<ScannedGame>, ms: u64) -> rusqlite::Result<()> {
        crate::peek::apply_peeks(conn, &self.games_dir, &mut games)?;
        let ts = now();
        let tx = conn.unchecked_transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT INTO games (id, source, added_at) VALUES (?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET removed_at = NULL",
            )?;
            for g in &games {
                insert.execute(params![g.id, g.source, ts])?;
            }
            let present: HashSet<&str> = games.iter().map(|g| g.id.as_str()).collect();
            let known: Vec<String> = tx
                .prepare("SELECT id FROM games WHERE removed_at IS NULL")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            let mut remove = tx.prepare_cached("UPDATE games SET removed_at = ?1 WHERE id = ?2")?;
            for id in known.iter().filter(|id| !present.contains(id.as_str())) {
                remove.execute(params![ts, id])?;
            }
        }
        tx.commit()?;
        let generation = self.current().generation + 1;
        let by_id = games.iter().enumerate().map(|(i, g)| (g.id.clone(), i)).collect();
        *self.scan.write().expect("scan lock") = Arc::new(Scan {
            games,
            by_id,
            at: Some(ts),
            ms: Some(ms),
            generation,
        });
        Ok(())
    }

    /// Scans and records in one go (tests, the CLI).
    pub fn rescan(&self, conn: &Connection) -> anyhow::Result<()> {
        let (games, ms) = self.read_folder()?;
        self.apply(conn, games, ms)?;
        Ok(())
    }

    /// Marks a packed game as needing setting up, from what 7-Zip found inside it. Marks
    /// whichever scan is current, since a new one may have replaced the one that was looked at.
    pub fn mark_setup(&self, id: &str, kind: SetupKind) {
        let mut lock = self.scan.write().expect("scan lock");
        let Some(&i) = lock.by_id.get(id) else { return };
        if lock.games[i].needs_setup == Some(kind) {
            return;
        }
        let mut next = (**lock).clone();
        next.games[i].needs_setup = Some(kind);
        next.generation += 1;
        *lock = Arc::new(next);
    }

    /// What refreshing a game from a PC at `version` makes unnecessary: its updates up to that
    /// version (unversioned ones and DLC stay, since there's no telling what they hold) and other
    /// full copies of the same game at that version or older. None for anything that isn't a PC
    /// game in the library.
    pub fn refresh_plan(&self, conn: &Connection, id: &str, version: &str) -> rusqlite::Result<Option<RefreshPlan>> {
        let Some(game) = self.get(conn, id)? else {
            return Ok(None);
        };
        if game.summary.kind != PackageKind::Game || game.summary.platform != PC_PLATFORM {
            return Ok(None);
        }
        let up_to = |v: &Option<String>| {
            v.as_deref()
                .is_some_and(|v| !v.is_empty() && compare_version(v, version) != std::cmp::Ordering::Greater)
        };
        let mut updates = Vec::new();
        for a in game
            .addons
            .iter()
            .filter(|a| a.kind == PackageKind::Update && up_to(&a.version))
        {
            if let Some(d) = self.get(conn, &a.id)? {
                updates.push(d);
            }
        }
        // Full copies tied to this one: named as its update but as big as it, or the one it was matched to.
        let views = self.views(conn)?;
        let mut family: Vec<String> = vec![id.to_string()];
        if let Some((_, own)) = views.lookalikes.iter().find(|(g, _)| g == id) {
            family.push(own.clone());
        }
        for (g, like) in &views.lookalikes {
            let is_game = views
                .by_id
                .get(g)
                .is_some_and(|&i| views.details[i].summary.kind == PackageKind::Game);
            if is_game && family.contains(like) && !family.contains(g) {
                family.push(g.clone());
            }
        }
        let mut old_copies = Vec::new();
        for x in family.iter().filter(|x| *x != id) {
            if let Some(d) = self.get(conn, x)?
                && d.summary.kind == PackageKind::Game
                && up_to(&d.summary.version)
            {
                old_copies.push(d);
            }
        }
        // The new file's name: the game's name without the old copy's version ("Game v1.5").
        static VERSION_TAIL: std::sync::LazyLock<fancy_regex::Regex> =
            std::sync::LazyLock::new(|| fancy_regex::Regex::new(r"(?i)[\s._-]+v\d[\d\s._]*$").expect("valid pattern"));
        let stripped = VERSION_TAIL.replace(&game.summary.title, "").into_owned();
        let name = game
            .overrides
            .title
            .clone()
            .filter(|t| !t.is_empty())
            .or_else(|| game.metadata.as_ref().map(|m| m.name.clone()).filter(|n| !n.is_empty()))
            .or_else(|| (!stripped.is_empty()).then_some(stripped))
            .unwrap_or_else(|| game.summary.title.clone());
        Ok(Some(RefreshPlan {
            game,
            name,
            updates,
            old_copies,
        }))
    }

    /// Every scanned entry, as the TS `allScanned()`.
    pub fn all_scanned(&self) -> Vec<ScannedGame> {
        self.current().games.clone()
    }

    /// The scanned entry, for file downloads.
    pub fn scanned(&self, id: &str) -> Option<ScannedGame> {
        self.current().get(id).cloned()
    }

    fn views(&self, conn: &Connection) -> rusqlite::Result<Arc<Views>> {
        let scan = self.current();
        let changes = crate::db::library_changes(conn)?;
        let key = (scan.generation, changes);
        let mut cache = self.views.lock().expect("views lock");
        if let Some(v) = cache.as_ref().filter(|v| v.key == key) {
            return Ok(v.clone());
        }
        let built = Arc::new(build_views(conn, &scan, key)?);
        *cache = Some(built.clone());
        Ok(built)
    }

    /// Matches titles to library games (every entry, as `GET /api/games` with no filter lists
    /// them), rebuilt only when the library changes.
    pub fn matcher(&self, conn: &Connection) -> rusqlite::Result<Arc<crate::titles::LibraryMatcher>> {
        let views = self.views(conn)?;
        if let Some((key, m)) = self.matcher.lock().expect("matcher lock").as_ref()
            && *key == views.key
        {
            return Ok(m.clone());
        }
        let built = Arc::new(crate::titles::LibraryMatcher::new(&filter(
            &views,
            &GameQuery::default(),
        )));
        *self.matcher.lock().expect("matcher lock") = Some((views.key, built.clone()));
        Ok(built)
    }

    /// Library entries matching `q`, as `GET /api/games` lists them.
    pub fn list(&self, conn: &Connection, q: &GameQuery) -> rusqlite::Result<Vec<GameSummary>> {
        let views = self.views(conn)?;
        Ok(filter(&views, q))
    }

    /// One game with its files; with `related`, its updates and DLC or the game it belongs to.
    pub fn get(&self, conn: &Connection, id: &str) -> rusqlite::Result<Option<GameDetail>> {
        let views = self.views(conn)?;
        let Some(&i) = views.by_id.get(id) else { return Ok(None) };
        let mut game = views.details[i].clone();
        if game.summary.kind == PackageKind::Game {
            let mut addons = filter(
                &views,
                &GameQuery {
                    kind: Some("addon".into()),
                    ..Default::default()
                },
            );
            addons.retain(|a| a.base_game_id.as_deref() == Some(id));
            addons.sort_by(|a, b| {
                if a.kind == b.kind {
                    match (&b.version, &a.version) {
                        (Some(bv), Some(av)) => compare_version(bv, av),
                        _ => std::cmp::Ordering::Equal,
                    }
                } else if a.kind == PackageKind::Update {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Greater
                }
            });
            game.addons = addons;
        } else if let Some(base) = game.summary.base_game_id.as_ref().and_then(|b| views.by_id.get(b)) {
            let b = &views.details[*base].summary;
            game.base_game = Some(BaseGameRef {
                id: b.id.clone(),
                title: b.title.clone(),
                cover_url: b.cover_url.clone(),
                version: b.version.clone(),
            });
        }
        Ok(Some(game))
    }

    /// Systems in the library with game counts, PC first.
    pub fn platforms(&self, conn: &Connection, kid_safe_only: bool) -> rusqlite::Result<Vec<PlatformCount>> {
        let mut counts: Vec<PlatformCount> = Vec::new();
        for g in self.list(
            conn,
            &GameQuery {
                kid_safe: kid_safe_only,
                ..Default::default()
            },
        )? {
            match counts.iter_mut().find(|c| c.id == g.platform) {
                Some(c) => {
                    c.count += 1;
                    c.size_bytes += g.size_bytes;
                }
                None => counts.push(PlatformCount {
                    id: g.platform.clone(),
                    count: 1,
                    size_bytes: g.size_bytes,
                }),
            }
        }
        counts.sort_by(|a, b| platform_order(&a.id).cmp(&platform_order(&b.id)).then(a.id.cmp(&b.id)));
        Ok(counts)
    }

    /// Distinct genres with counts, most first.
    pub fn genres(
        &self,
        conn: &Connection,
        kid_safe_only: bool,
        platform: Option<String>,
    ) -> rusqlite::Result<Vec<GenreCount>> {
        let mut counts: HashMap<String, usize> = HashMap::new();
        for g in self.list(
            conn,
            &GameQuery {
                kid_safe: kid_safe_only,
                platform,
                ..Default::default()
            },
        )? {
            for name in g.genres {
                *counts.entry(name).or_default() += 1;
            }
        }
        let mut out: Vec<GenreCount> = counts
            .into_iter()
            .map(|(name, count)| GenreCount { name, count })
            .collect();
        out.sort_by(|a, b| b.count.cmp(&a.count).then(a.name.cmp(&b.name)));
        Ok(out)
    }

    /// Admin overrides. `None` leaves a field alone; `Some(None)` clears it.
    pub fn set_overrides(&self, conn: &Connection, id: &str, o: &OverridesUpdate) -> rusqlite::Result<()> {
        if let Some(v) = &o.version {
            conn.execute("UPDATE games SET version_override = ?1 WHERE id = ?2", params![v, id])?;
        }
        if let Some(t) = &o.together {
            let value = t
                .as_ref()
                .map(|t| serde_json::to_string(&clean_together(t)).unwrap_or_else(|_| "[]".into()));
            conn.execute(
                "UPDATE games SET together_override = ?1 WHERE id = ?2",
                params![value, id],
            )?;
        }
        if let Some(t) = &o.title {
            let t = t.as_deref().filter(|t| !t.is_empty());
            conn.execute("UPDATE games SET title_override = ?1 WHERE id = ?2", params![t, id])?;
        }
        if let Some(k) = &o.kid_safe {
            conn.execute(
                "UPDATE games SET kid_safe_override = ?1 WHERE id = ?2",
                params![k.map(i64::from), id],
            )?;
        }
        if let Some(c) = &o.controller {
            conn.execute(
                "UPDATE games SET controller_override = ?1 WHERE id = ?2",
                params![c.map(|c| c.as_str()), id],
            )?;
        }
        Ok(())
    }

    /// Admin: what an entry is and which game it belongs to (None = work it out, "none" = no game).
    pub fn set_package(&self, conn: &Connection, id: &str, p: &PackageUpdate) -> Result<(), String> {
        let db = |e: rusqlite::Error| e.to_string();
        if let Some(k) = &p.kind {
            conn.execute(
                "UPDATE games SET kind_override = ?1 WHERE id = ?2",
                params![k.map(|k| k.as_str()), id],
            )
            .map_err(db)?;
        }
        if let Some(s) = &p.setup {
            conn.execute(
                "UPDATE games SET setup_override = ?1 WHERE id = ?2",
                params![s.map(|s| s.as_str()), id],
            )
            .map_err(db)?;
        }
        if let Some(b) = &p.base_game_id {
            if let Some(b) = b.as_deref() {
                if b != "none" && self.current().get(b).is_none() {
                    return Err("Unknown game".into());
                }
                if b == id {
                    return Err("An update can't belong to itself".into());
                }
            }
            conn.execute("UPDATE games SET base_game_override = ?1 WHERE id = ?2", params![b, id])
                .map_err(db)?;
        }
        Ok(())
    }

    pub fn stats(&self) -> LibraryStats {
        let scan = self.current();
        LibraryStats {
            game_count: scan.games.len(),
            total_bytes: scan.games.iter().map(|g| g.size_bytes).sum(),
            last_scan_at: scan.at.clone(),
            last_scan_ms: scan.ms,
            disk: crate::disk::space(&self.games_dir),
        }
    }

    /// A cheap fingerprint of the games folder's top level (names and dates), to notice changes
    /// between full scans without walking every game.
    pub fn fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let visit = |dir: &Path, depth: u8, h: &mut std::collections::hash_map::DefaultHasher| {
            let Ok(rd) = std::fs::read_dir(dir) else {
                return Vec::new();
            };
            let mut names: Vec<(String, Option<std::time::SystemTime>, bool)> = rd
                .filter_map(Result::ok)
                .map(|e| {
                    let meta = e.metadata().ok();
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        meta.as_ref().and_then(|m| m.modified().ok()),
                        meta.is_some_and(|m| m.is_dir()),
                    )
                })
                .collect();
            names.sort();
            names.hash(h);
            if depth == 0 {
                names.into_iter().filter(|n| n.2).map(|n| n.0).collect()
            } else {
                Vec::new()
            }
        };
        // The top level, and one level into each folder (Updates/, Emulation/<system>/ ...).
        for sub in visit(&self.games_dir, 0, &mut h) {
            visit(&self.games_dir.join(&sub), 1, &mut h);
        }
        h.finish()
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCount {
    pub id: String,
    pub count: usize,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct GenreCount {
    pub name: String,
    pub count: usize,
}

/// What a refresh from a PC replaces (see [`Library::refresh_plan`]).
#[derive(Debug, Clone)]
pub struct RefreshPlan {
    pub game: GameDetail,
    /// The new file's name, without the old copy's version.
    pub name: String,
    pub updates: Vec<GameDetail>,
    pub old_copies: Vec<GameDetail>,
}

/// `PATCH /api/games/{id}`. Outer None: leave alone; inner None: clear.
#[derive(Debug, Default)]
pub struct OverridesUpdate {
    pub title: Option<Option<String>>,
    pub kid_safe: Option<Option<bool>>,
    pub controller: Option<Option<ControllerSupport>>,
    pub together: Option<Option<Vec<String>>>,
    pub version: Option<Option<String>>,
}

/// `PUT /api/games/{id}/package`.
#[derive(Debug, Default)]
pub struct PackageUpdate {
    pub kind: Option<Option<PackageKind>>,
    pub base_game_id: Option<Option<String>>,
    pub setup: Option<Option<SetupOverride>>,
}

fn format_size(bytes: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut n = bytes as f64;
    let mut i = 0;
    while n >= 1024.0 && i < units.len() - 1 {
        n /= 1024.0;
        i += 1;
    }
    if n >= 10.0 || i == 0 {
        format!("{} {}", n.round() as u64, units[i])
    } else {
        format!("{n:.1} {}", units[i])
    }
}

/// Server URL of a game image; the version changes whenever the source does, so browsers refetch.
fn image_url(id: &str, kind: &str, source: Option<&str>) -> Option<String> {
    let source = source?;
    Some(format!("/api/games/{id}/{kind}?v={}", &hex_sha1(source)[..8]))
}

/// ScreenScraper images only load with credentials, so the browser gets them through the server.
fn through_server(id: &str, mut m: GameMetadata) -> GameMetadata {
    let ss = |u: &str| {
        u.strip_prefix("https://")
            .or_else(|| u.strip_prefix("http://"))
            .is_some_and(|rest| {
                let host = rest.split('/').next().unwrap_or("");
                host == "screenscraper.fr" || host.ends_with(".screenscraper.fr")
            })
    };
    if !m.cover_url.as_deref().is_some_and(ss) && !m.screenshots.iter().any(|u| ss(u)) {
        return m;
    }
    if m.cover_url.as_deref().is_some_and(ss) {
        m.cover_url = Some(format!("/api/games/{id}/cover"));
    }
    m.screenshots = m
        .screenshots
        .iter()
        .enumerate()
        .map(|(i, u)| {
            if ss(u) {
                format!("/api/games/{id}/screenshots/{i}")
            } else {
                u.clone()
            }
        })
        .collect();
    m
}

/// Decides what every entry is and matches each update and DLC to its game.
fn verdicts(
    scan: &Scan,
    rows: &HashMap<String, GameRow>,
    meta: &HashMap<String, GameMetadata>,
) -> HashMap<String, Verdict> {
    let admin_kind = |id: &str| {
        rows.get(id)
            .and_then(|r| r.kind_override.as_deref())
            .and_then(PackageKind::parse)
    };
    let games: Vec<&ScannedGame> = scan
        .games
        .iter()
        .filter(|g| admin_kind(&g.id).unwrap_or(g.kind) == PackageKind::Game)
        .collect();
    let names: HashMap<&str, Vec<String>> = games
        .iter()
        .map(|g| {
            let row = rows.get(&g.id);
            let mut shown: Vec<String> = [
                row.and_then(|r| r.title_override.clone()),
                meta.get(&g.id).map(|m| m.name.clone()),
                Some(g.title.clone()),
            ]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
            shown.push(clean_title(g.source.rsplit('/').next().unwrap_or(&g.source)).0);
            (g.id.as_str(), shown)
        })
        .collect();
    let find = |p: &ScannedGame| -> Option<&ScannedGame> {
        let want = clean_title(&p.base_title).0;
        let mut best: Option<(&ScannedGame, f64)> = None;
        for g in &games {
            if g.platform != p.platform || g.id == p.id {
                continue;
            }
            let score = names[g.id.as_str()]
                .iter()
                .map(|n| title_similarity(&want, n))
                .fold(f64::MIN, f64::max);
            if score >= 0.8 && best.is_none_or(|(_, s)| score > s) {
                best = Some((g, score));
            }
        }
        best.map(|(g, _)| g)
    };
    let title_of = |g: &ScannedGame| {
        rows.get(&g.id)
            .and_then(|r| r.title_override.clone())
            .filter(|t| !t.is_empty())
            .or_else(|| meta.get(&g.id).map(|m| m.name.clone()))
            .unwrap_or_else(|| g.title.clone())
    };
    let reason = |by: &str, confidence: &str, note: String| {
        Some(KindReason {
            by: by.into(),
            confidence: confidence.into(),
            note,
        })
    };

    let mut map = HashMap::new();
    for p in &scan.games {
        let row = rows.get(&p.id);
        let chosen = row.and_then(|r| r.base_game_override.clone());
        if let Some(admin) = admin_kind(&p.id) {
            let base = if admin == PackageKind::Game {
                None
            } else {
                match &chosen {
                    Some(c) => (c != "none" && scan.get(c).is_some()).then(|| c.clone()),
                    None => find(p).map(|g| g.id.clone()),
                }
            };
            let r = if p.kind == admin && admin == PackageKind::Game {
                None
            } else {
                reason("admin", "high", "Set by an admin".into())
            };
            map.insert(
                p.id.clone(),
                Verdict {
                    kind: admin,
                    base_game_id: base,
                    lookalike: None,
                    reason: r,
                },
            );
            continue;
        }
        if p.kind == PackageKind::Game {
            map.insert(
                p.id.clone(),
                Verdict {
                    kind: PackageKind::Game,
                    base_game_id: None,
                    lookalike: None,
                    reason: None,
                },
            );
            continue;
        }
        let base = match &chosen {
            Some(c) if c != "none" => scan.get(c),
            Some(_) => None,
            None => find(p),
        };
        let paths: Vec<&str> = p.files.iter().map(|f| f.path.as_str()).collect();
        let hint = content_hint(&paths);
        let says = hint.map(|h| h.0);
        let ratio = base
            .filter(|b| b.size_bytes > 0)
            .map(|b| p.size_bytes as f64 / b.size_bytes as f64);
        let share = match (ratio, base) {
            (Some(r), Some(b)) => {
                let pct = if r < 0.01 {
                    "under 1%".to_string()
                } else {
                    format!("{}%", (r * 100.0).round() as i64)
                };
                format!("{}, {pct} of {}", format_size(p.size_bytes), title_of(b))
            }
            _ => format_size(p.size_bytes),
        };
        // "v1.5 to v1.6" is a patch's name; it takes a near-identical size to say otherwise.
        let threshold = if p.from_version.is_some() {
            0.9
        } else {
            FULL_GAME_SIZE_RATIO
        };
        if let (Some(r), Some(b)) = (ratio, base)
            && r >= threshold
            && says != Some(ContentSays::Patch)
        {
            let confidence = if says == Some(ContentSays::Full) || r >= 0.9 {
                "high"
            } else {
                "medium"
            };
            map.insert(
                p.id.clone(),
                Verdict {
                    kind: PackageKind::Game,
                    base_game_id: None,
                    lookalike: Some(b.id.clone()),
                    reason: reason("size", confidence, format!("Full game: {share}")),
                },
            );
            continue;
        }
        if says == Some(ContentSays::Full) && p.kind == PackageKind::Update {
            map.insert(
                p.id.clone(),
                Verdict {
                    kind: PackageKind::Game,
                    base_game_id: None,
                    lookalike: base.map(|b| b.id.clone()),
                    reason: reason("content", "medium", format!("Full game: {}", hint.unwrap().1)),
                },
            );
            continue;
        }
        let lower = p.source.to_lowercase();
        let in_folder = ["updates/", "patches/", "dlc/", "dlcs/"]
            .iter()
            .any(|f| lower.starts_with(f));
        let label = if p.kind == PackageKind::Dlc { "DLC" } else { "Update" };
        let confidence = if says == Some(ContentSays::Patch) || ratio.is_some_and(|r| r < 0.3) {
            "high"
        } else if ratio.is_none() {
            "low"
        } else {
            "medium"
        };
        let folder = p.source.split('/').next().unwrap_or("");
        let why = if says == Some(ContentSays::Patch) {
            hint.unwrap().1.to_string()
        } else if in_folder {
            format!("in the {folder} folder")
        } else {
            "named as one".to_string()
        };
        let by = if says == Some(ContentSays::Patch) {
            "content"
        } else if in_folder {
            "folder"
        } else {
            "name"
        };
        map.insert(
            p.id.clone(),
            Verdict {
                kind: p.kind,
                base_game_id: base.map(|b| b.id.clone()),
                lookalike: None,
                reason: reason(by, confidence, format!("{label}: {why} · {share}")),
            },
        );
    }
    map
}

fn build_views(conn: &Connection, scan: &Scan, key: (u64, i64)) -> rusqlite::Result<Views> {
    let rows: HashMap<String, GameRow> = conn
        .prepare(&format!("SELECT {GAME_COLUMNS} FROM games"))?
        .query_map([], game_row)?
        .collect::<rusqlite::Result<_>>()?;
    let meta: HashMap<String, GameMetadata> = conn
        .prepare("SELECT * FROM metadata")?
        .query_map([], metadata_row)?
        .collect::<rusqlite::Result<_>>()?;
    let stores: HashMap<String, StoreVersion> = conn
        .prepare("SELECT game_id, latest, source, behind FROM game_updates WHERE source IS NOT NULL")?
        .query_map([], |r| {
            Ok((
                r.get(0)?,
                StoreVersion {
                    latest: r.get(1)?,
                    source: r.get(2)?,
                    behind: r.get::<_, i64>(3)? == 1,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let verdicts = verdicts(scan, &rows, &meta);
    let version_of = |g: &ScannedGame| {
        rows.get(&g.id)
            .and_then(|r| r.version_override.clone())
            .or_else(|| g.version.clone())
    };
    let verdict_of = |g: &ScannedGame| {
        verdicts.get(&g.id).cloned().unwrap_or(Verdict {
            kind: g.kind,
            base_game_id: None,
            lookalike: None,
            reason: None,
        })
    };

    // Newest version on the server per game: its own name's, or the highest of its updates'.
    let mut latest: HashMap<String, String> = HashMap::new();
    for g in &scan.games {
        let v = verdict_of(g);
        let owner = match v.kind {
            PackageKind::Update => v.base_game_id.clone(),
            PackageKind::Game => Some(g.id.clone()),
            PackageKind::Dlc => None,
        };
        let (Some(owner), Some(version)) = (owner, version_of(g)) else {
            continue;
        };
        if latest
            .get(&owner)
            .is_none_or(|best| compare_version(&version, best) == std::cmp::Ordering::Greater)
        {
            latest.insert(owner, version);
        }
    }

    // First pass: each entry's own view. Second pass: updates, DLC and look-alikes borrow their game's art and kid-safety.
    let mut details: Vec<GameDetail> = Vec::with_capacity(scan.games.len());
    let mut own: Vec<(Option<String>, Option<bool>)> = Vec::with_capacity(scan.games.len());
    for g in &scan.games {
        let row = rows.get(&g.id).cloned().unwrap_or_default();
        let metadata = meta.get(&g.id).cloned();
        let v = verdict_of(g);
        let m = metadata.as_ref();
        let cover_source = row
            .cover_override
            .clone()
            .or_else(|| m.and_then(|m| m.cover_url.clone()))
            .or_else(|| m.and_then(|m| m.steam_app_id.as_ref()).map(|_| "steam".to_string()))
            .or_else(|| m.and_then(|m| m.screenshots.first().cloned()));
        let own_cover = image_url(&g.id, "cover", cover_source.as_deref());
        let own_kid_safe = match row.kid_safe_override {
            Some(k) => Some(k == 1),
            None => m.and_then(|m| kid_safe_from_ratings(&m.age_ratings)),
        };
        own.push((own_cover.clone(), own_kid_safe));
        let background_source = row
            .background_override
            .clone()
            .or_else(|| m.and_then(|m| m.screenshots.first().cloned()))
            .or_else(|| m.and_then(|m| m.steam_app_id.as_ref()).map(|_| "steam".to_string()));
        let setup_override = row.setup_override.as_deref().and_then(SetupOverride::parse);
        let needs_setup = if v.kind != PackageKind::Game {
            None
        } else {
            match setup_override {
                Some(SetupOverride::None) => None,
                Some(SetupOverride::Disc) => Some(SetupKind::Disc),
                Some(SetupOverride::Installer) => Some(SetupKind::Installer),
                None => g.needs_setup.or_else(|| {
                    // A full game named as an update was skipped by the scanner's setup check.
                    if g.kind != PackageKind::Game && g.platform == PC_PLATFORM {
                        let paths: Vec<&str> = g.files.iter().map(|f| f.path.as_str()).collect();
                        setup_kind_of(&paths)
                    } else {
                        None
                    }
                }),
            }
        };
        let together_override: Option<Vec<String>> = row
            .together_override
            .as_ref()
            .map(|t| clean_together(&json::<Vec<String>>(Some(t.clone()))));
        let title = row
            .title_override
            .clone()
            .filter(|t| !t.is_empty())
            .or_else(|| m.map(|m| m.name.clone()).filter(|n| !n.is_empty()))
            .unwrap_or_else(|| {
                if v.lookalike.is_some() {
                    format!(
                        "{}{}",
                        g.base_title,
                        g.version
                            .as_ref()
                            .map(|v| format!(" {}", version_label(v)))
                            .unwrap_or_default()
                    )
                } else {
                    g.title.clone()
                }
            });
        let release_date = m.and_then(|m| m.release_date.as_deref()).and_then(iso_date_part);
        let summary = GameSummary {
            id: g.id.clone(),
            title,
            source: g.source.clone(),
            layout: g.layout,
            platform: g.platform.clone(),
            size_bytes: g.size_bytes,
            file_count: g.file_count,
            packed: g.packed,
            needs_setup,
            modified_at: g.modified_at.clone(),
            // "Recently added" follows the folder's Date modified, like sorting the folder in Explorer.
            added_at: if g.entry_modified_at.is_empty() {
                row.added_at
                    .clone()
                    .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into())
            } else {
                g.entry_modified_at.clone()
            },
            cover_url: own_cover,
            genres: m.map(|m| m.genres.clone()).unwrap_or_default(),
            release_year: m
                .and_then(|m| m.release_date.as_ref())
                .and_then(|d| d.get(..4)?.parse().ok()),
            release_date,
            rating: m.and_then(|m| m.rating).map(|r| r.round() as i64),
            controller_support: row
                .controller_override
                .as_deref()
                .and_then(ControllerSupport::parse)
                .or_else(|| m.and_then(|m| m.controller_support)),
            kid_safe: own_kid_safe,
            kind: v.kind,
            version: version_of(g),
            from_version: if v.kind == PackageKind::Update {
                g.from_version.clone()
            } else {
                None
            },
            base_title: g.base_title.clone(),
            base_game_id: v.base_game_id.clone(),
            kind_reason: v.reason.clone(),
            latest_version: if v.kind == PackageKind::Game {
                latest.get(&g.id).cloned()
            } else {
                None
            },
            store_version: if v.kind == PackageKind::Game {
                stores.get(&g.id).cloned()
            } else {
                None
            },
            together: together_override.clone().unwrap_or_else(|| {
                m.map(|m| together_from_metadata(&m.game_modes, &m.genres))
                    .unwrap_or_default()
            }),
        };
        details.push(GameDetail {
            summary,
            files: g.files.clone(),
            metadata: metadata.map(|m| through_server(&g.id, m)),
            background_url: image_url(&g.id, "background", background_source.as_deref()),
            overrides: GameOverrides {
                title: row.title_override.clone(),
                kid_safe: row.kid_safe_override.map(|k| k == 1),
                controller_support: row.controller_override.as_deref().and_then(ControllerSupport::parse),
                cover: row.cover_override.clone(),
                background: row.background_override.clone(),
                together: together_override,
                version: row.version_override.clone(),
            },
            save_path: row.save_path.clone(),
            addons: Vec::new(),
            base_game: None,
            package_overrides: PackageOverrides {
                kind: row.kind_override.as_deref().and_then(PackageKind::parse),
                base_game_id: row.base_game_override.clone(),
                setup: setup_override,
            },
        });
    }
    for (i, g) in scan.games.iter().enumerate() {
        let v = verdict_of(g);
        let Some(base) = v
            .base_game_id
            .as_ref()
            .or(v.lookalike.as_ref())
            .and_then(|b| scan.by_id.get(b))
        else {
            continue;
        };
        let (base_cover, base_kid) = own[*base].clone();
        let s = &mut details[i].summary;
        if s.cover_url.is_none() {
            s.cover_url = base_cover;
        }
        if s.kid_safe.is_none() {
            s.kid_safe = base_kid;
        }
    }
    let by_id = details
        .iter()
        .enumerate()
        .map(|(i, d)| (d.summary.id.clone(), i))
        .collect();
    let has_meta = meta.keys().cloned().collect();
    let lookalikes = scan
        .games
        .iter()
        .filter_map(|g| {
            let v = verdicts.get(&g.id)?;
            Some((g.id.clone(), v.lookalike.clone()?))
        })
        .collect();
    Ok(Views {
        key,
        details,
        by_id,
        has_meta,
        lookalikes,
    })
}

/// "2020-09-17T00:00:00Z" -> "2020-09-17"; dates of any precision then sort as text.
fn iso_date_part(date: &str) -> Option<String> {
    let b = date.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r.clone()).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    if !digits(0..4) {
        return None;
    }
    let mut end = 4;
    if b.get(4) == Some(&b'-') && digits(5..7) {
        end = 7;
        if b.get(7) == Some(&b'-') && digits(8..10) {
            end = 10;
        }
    }
    Some(date[..end].to_string())
}

fn filter(views: &Views, q: &GameQuery) -> Vec<GameSummary> {
    let search = q
        .search
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let genre = q.genre.as_deref().map(str::to_lowercase);
    let want = q.kind.as_deref().unwrap_or("game");
    let mut out: Vec<GameSummary> = views
        .details
        .iter()
        .map(|d| &d.summary)
        .filter(|s| match want {
            "all" => true,
            "addon" => s.kind != PackageKind::Game,
            k => s.kind.as_str() == k,
        })
        .filter(|s| {
            search
                .as_ref()
                .is_none_or(|q| s.title.to_lowercase().contains(q) || s.source.to_lowercase().contains(q))
        })
        .filter(|s| match q.platform.as_deref() {
            Some("emulated") => s.platform != PC_PLATFORM,
            Some(p) if !p.is_empty() => s.platform == p,
            _ => true,
        })
        .filter(|s| {
            genre
                .as_ref()
                .is_none_or(|g| s.genres.iter().any(|x| x.to_lowercase() == *g))
        })
        .filter(|s| !q.kid_safe || s.kid_safe == Some(true))
        .filter(|s| !q.missing_metadata || !views.has_meta.contains(&s.id))
        .filter(|s| match q.controller.as_deref() {
            Some("full") => s.controller_support == Some(ControllerSupport::Full),
            Some("partial") => s.controller_support == Some(ControllerSupport::Partial),
            Some("any") => matches!(
                s.controller_support,
                Some(ControllerSupport::Full | ControllerSupport::Partial)
            ),
            _ => true,
        })
        .cloned()
        .collect();
    let by = q.sort.as_deref().unwrap_or("title");
    out.sort_by(|a, b| {
        let c = match by {
            "added" => a.added_at.cmp(&b.added_at),
            "release" => release_key(a).cmp(&release_key(b)),
            "rating" => a.rating.unwrap_or(-1).cmp(&b.rating.unwrap_or(-1)),
            "size" => a.size_bytes.cmp(&b.size_bytes),
            // TS compares `title.toLowerCase()`, then the titles as they are.
            _ => locale_compare(&a.title.to_lowercase(), &b.title.to_lowercase()),
        };
        let c = if q.desc { c.reverse() } else { c };
        c.then_with(|| locale_compare(&a.title, &b.title))
    });
    if let Some(n) = q.limit.filter(|n| *n > 0) {
        out.truncate(n);
    }
    out
}

fn release_key(g: &GameSummary) -> String {
    g.release_date
        .clone()
        .filter(|d| !d.is_empty())
        .or_else(|| g.release_year.map(|y| y.to_string()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_like_the_ts_server() {
        assert_eq!(format_size(500), "500 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(64 * 1024 * 1024 * 1024), "64 GB");
    }

    #[test]
    fn release_dates_keep_their_precision() {
        assert_eq!(iso_date_part("2020-09-17T00:00:00Z").as_deref(), Some("2020-09-17"));
        assert_eq!(iso_date_part("2020-09").as_deref(), Some("2020-09"));
        assert_eq!(iso_date_part("2020").as_deref(), Some("2020"));
        assert_eq!(iso_date_part("soon"), None);
    }

    #[test]
    fn images_go_through_the_server_with_a_version() {
        assert_eq!(image_url("g", "cover", None), None);
        let u = image_url("g", "cover", Some("https://x/y.jpg")).unwrap();
        assert!(u.starts_with("/api/games/g/cover?v=") && u.len() == "/api/games/g/cover?v=".len() + 8);
    }
}
