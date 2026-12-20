//! Update checks: notices games that are behind their store. Port of the TS
//! `news/version-check.ts` and the update-check routes in `routes/extras.ts`.

use std::cmp::Ordering;
use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::routing;
use axum::{Json, Router};
use fancy_regex::Regex;
use lootden_shared::PackageKind;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::alerts::AlertMeta;
use crate::auth::Principal;
use crate::downloads::tidy::release_version;
use crate::family::{iso, now_ms, parse_ms};
use crate::http::Admin;
use crate::library::{GameQuery, Library};
use crate::metadata::http::{Fetch, Req};
use crate::titles::{clean_title, title_key};
use crate::{AppError, AppState};

const UA: &str = "Mozilla/5.0 (LootDen)";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionCheck {
    pub game_id: String,
    /// The newest version the library has: the game's file or folder name ("Title v1.2.zip"),
    /// or an update for it in the library ("Title 1.2 to 1.3") when that's newer.
    pub current: Option<String>,
    pub latest: Option<String>,
    /// "gog", "steam" or "itch".
    pub source: Option<String>,
    /// A sentence on what was compared.
    pub detail: Option<String>,
    pub url: Option<String>,
    pub behind: bool,
    pub checked_at: String,
}

/// What a store said.
struct Found {
    source: &'static str,
    latest: Option<String>,
    behind: bool,
    url: Option<String>,
    detail: String,
}

/// Compares dotted numbers ("1.10.2" > "1.9"); builds compare as numbers.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    static BUILD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^build\s*").expect("valid pattern"));
    let parts = |v: &str| -> Vec<i64> { BUILD.replace(v, "").split(['.', '_', '-']).map(js_parse_int).collect() };
    let (x, y) = (parts(a), parts(b));
    for i in 0..x.len().max(y.len()) {
        let d = x.get(i).copied().unwrap_or(0) - y.get(i).copied().unwrap_or(0);
        if d != 0 {
            return d.cmp(&0);
        }
    }
    Ordering::Equal
}

/// `parseInt(x, 10) || 0`: leading digits after optional spaces and sign.
fn js_parse_int(s: &str) -> i64 {
    let t = s.trim_start();
    let (neg, rest) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).take(18).collect();
    let n = digits.parse::<i64>().unwrap_or(0);
    if neg { -n } else { n }
}

/// The first version number in a patch-notes title: "Patch 1.2.3 is live" -> "1.2.3".
pub fn version_in(text: &str) -> Option<String> {
    static V: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?<![\d.])v?(\d+\.\d+(?:\.\d+){0,2})(?![\d.])").expect("valid pattern"));
    V.captures(text).ok().flatten().map(|c| c[1].to_string())
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<VersionCheck> {
    Ok(VersionCheck {
        game_id: r.get("game_id")?,
        current: r.get("current")?,
        latest: r.get("latest")?,
        source: r.get("source")?,
        detail: r.get("detail")?,
        url: r.get("url")?,
        behind: r.get::<_, Option<i64>>("behind")? == Some(1),
        checked_at: r.get("checked_at")?,
    })
}

pub fn get(c: &Connection, game_id: &str) -> rusqlite::Result<Option<VersionCheck>> {
    c.query_row("SELECT * FROM game_updates WHERE game_id = ?", [game_id], row)
        .optional()
}

/// Games in the library that are behind their store.
pub fn behind(c: &Connection, lib: &Library) -> rusqlite::Result<Vec<VersionCheck>> {
    let mut st = c.prepare("SELECT * FROM game_updates WHERE behind = 1")?;
    let rows = st.query_map([], row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows.into_iter().filter(|r| lib.scanned(&r.game_id).is_some()).collect())
}

fn store(c: &Connection, v: &VersionCheck) -> rusqlite::Result<()> {
    c.execute(
        "INSERT INTO game_updates (game_id, current, latest, source, detail, url, behind, checked_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT(game_id) DO UPDATE SET current = excluded.current, latest = excluded.latest, source = excluded.source, detail = excluded.detail, url = excluded.url, behind = excluded.behind, checked_at = excluded.checked_at",
        params![v.game_id, v.current, v.latest, v.source, v.detail, v.url, v.behind as i64, v.checked_at],
    )?;
    Ok(())
}

/// What the library has of a game: its newest version (its own name's, or an update's) and
/// when the newest of those arrived. An update in the library counts, as every PC can apply it.
struct Have {
    current: Option<String>,
    since: String,
}

/// Everything a check needs from the database, read in one go.
struct Subject {
    title: String,
    source: String,
    entry_modified_at: String,
    name: Option<String>,
    steam_app_id: Option<String>,
    have: Have,
}

fn have(c: &Connection, lib: &Library, game_id: &str) -> rusqlite::Result<Option<Subject>> {
    let (Some(scanned), Some(game)) = (lib.scanned(game_id), lib.get(c, game_id)?) else {
        return Ok(None);
    };
    let base = scanned.source.rsplit('/').next().unwrap_or(&scanned.source);
    let mut current = release_version(base);
    let mut since = scanned.entry_modified_at.clone();
    for u in game.addons.iter().filter(|u| u.kind == PackageKind::Update) {
        if let Some(at) = lib.scanned(&u.id).map(|s| s.entry_modified_at)
            && parse_ms(&at).unwrap_or(0) > parse_ms(&since).unwrap_or(0)
        {
            since = at;
        }
        if let Some(v) = &u.version
            && current
                .as_deref()
                .is_none_or(|cur| lootden_shared::compare_version(v, cur) == Ordering::Greater)
        {
            current = Some(v.clone());
        }
    }
    Ok(Some(Subject {
        title: game.summary.title.clone(),
        name: game.metadata.as_ref().map(|m| m.name.clone()),
        steam_app_id: game.metadata.as_ref().and_then(|m| m.steam_app_id.clone()),
        source: scanned.source,
        entry_modified_at: scanned.entry_modified_at,
        have: Have { current, since },
    }))
}

/// The stored answer predates a newer update arriving in the library, so it needs checking again.
fn stale(c: &Connection, lib: &Library, check: &VersionCheck) -> rusqlite::Result<bool> {
    Ok(have(c, lib, &check.game_id)?.is_some_and(|s| s.have.current != check.current))
}

fn json(res: &crate::metadata::http::Resp) -> Value {
    serde_json::from_slice(&res.body).unwrap_or(Value::Null)
}

/// Games added from itch.io keep a note of the upload; a newer upload means an update.
async fn itch(fetch: &dyn Fetch, lib: &Library, key: &str, source: &str, entry_modified_at: &str) -> Option<Found> {
    let note: Value = tokio::fs::read(lib.games_dir().join(source).join(".itch.json"))
        .await
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())?;
    if key.is_empty() {
        return None;
    }
    let url = format!("https://api.itch.io/games/{}/uploads", note["gameId"]);
    let res = fetch
        .fetch(
            Req::get(url)
                .header("User-Agent", UA)
                .header("Authorization", format!("Bearer {key}")),
        )
        .await
        .ok()?;
    if !res.ok() {
        return None;
    }
    let body = json(&res);
    let up = body["uploads"]
        .as_array()?
        .iter()
        .find(|u| u["id"] == note["uploadId"])?
        .clone();
    let updated = up["updated_at"].as_str();
    let latest = up["build"]["user_version"]
        .as_str()
        .map(String::from)
        .or_else(|| up["build"]["version"].as_i64().map(|v| format!("Build {v}")))
        .or_else(|| updated.map(|u| u.chars().take(10).collect()));
    let since = note["updatedAt"].as_str().unwrap_or(entry_modified_at);
    let newer = updated.is_some_and(|u| parse_ms(u).unwrap_or(0) > parse_ms(since).unwrap_or(i64::MAX));
    Some(Found {
        source: "itch",
        detail: if newer {
            format!("itch.io has a newer upload ({})", latest.as_deref().unwrap_or("null"))
        } else {
            "Same upload as itch.io".into()
        },
        latest,
        behind: newer,
        url: note["url"].as_str().map(String::from),
    })
}

/// GOG lists the current installer version for each game.
async fn gog(fetch: &dyn Fetch, title: &str, current: Option<&str>) -> Option<Found> {
    let current = current?;
    let q: String = url::form_urlencoded::byte_serialize(title.as_bytes()).collect();
    let search = fetch
        .fetch(
            Req::get(format!(
                "https://embed.gog.com/games/ajax/filtered?mediaType=game&search={q}"
            ))
            .header("User-Agent", UA),
        )
        .await
        .ok()
        .filter(|r| r.ok())?;
    let products = json(&search);
    let key = title_key(title);
    let found = products["products"]
        .as_array()?
        .iter()
        .find(|p| title_key(p["title"].as_str().unwrap_or_default()) == key)?
        .clone();
    let res = fetch
        .fetch(
            Req::get(format!("https://api.gog.com/products/{}?expand=downloads", found["id"])).header("User-Agent", UA),
        )
        .await
        .ok()
        .filter(|r| r.ok())?;
    let body = json(&res);
    let installers = body["downloads"]["installers"].as_array()?;
    let version = |i: &&Value| i["version"].as_str().filter(|v| !v.is_empty()).map(String::from);
    let latest = installers
        .iter()
        .filter(|i| i["os"] == "windows")
        .find_map(|i| version(&i))
        .or_else(|| installers.iter().find_map(|i| version(&i)))?;
    let behind = compare_versions(&latest, current) == Ordering::Greater;
    Some(Found {
        source: "gog",
        url: found["url"].as_str().map(|u| format!("https://www.gog.com{u}")),
        detail: if behind {
            format!("GOG has v{latest}; this copy is v{current}")
        } else {
            format!("Up to date with GOG (v{latest})")
        },
        latest: Some(latest),
        behind,
    })
}

/// Steam has no version field; patch notes newer than this copy (or with a higher number) count.
async fn steam(state: &AppState, app_id: &str, current: Option<&str>, since: &str) -> Option<Found> {
    let notes: Vec<_> = state
        .news
        .for_steam_app(state.metadata.fetch.as_ref(), app_id)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n.patch_notes)
        .collect();
    let newest = notes.first()?;
    let latest = notes.iter().find_map(|n| version_in(&n.title));
    let behind = match (current, &latest) {
        (Some(c), Some(l)) => compare_versions(l, c) == Ordering::Greater,
        _ => parse_ms(&newest.date).unwrap_or(0) > parse_ms(since).map_or(i64::MAX, |s| s + 86_400_000),
    };
    Some(Found {
        source: "steam",
        latest,
        behind,
        url: Some(newest.url.clone()),
        detail: if behind {
            format!("Steam posted \"{}\" after this copy", newest.title)
        } else {
            "No Steam patch notes newer than this copy".into()
        },
    })
}

/// Checks one game and stores the answer; alerts when it newly falls behind.
pub async fn check(state: &AppState, game_id: &str) -> Result<VersionCheck, AppError> {
    let id = game_id.to_string();
    let (subject, itch_key) = state
        .with_db(move |c, lib| {
            let s = have(c, lib, &id)?;
            let key = crate::downloads::settings::load(c)?.itch["apiKey"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            Ok((s, key))
        })
        .await?;
    let s = subject.ok_or_else(|| AppError::BadRequest("No such game".into()))?;
    let fetch = state.metadata.fetch.as_ref();
    let current = s.have.current.clone();
    let mut found = itch(fetch, &state.library, &itch_key, &s.source, &s.entry_modified_at).await;
    if found.is_none() {
        let base = s.source.rsplit('/').next().unwrap_or(&s.source);
        let title = s.name.clone().unwrap_or_else(|| clean_title(base).0);
        found = gog(fetch, &title, current.as_deref()).await;
    }
    if found.is_none()
        && let Some(app) = &s.steam_app_id
    {
        found = steam(state, app, current.as_deref(), &s.have.since).await;
    }
    let check = VersionCheck {
        game_id: game_id.to_string(),
        detail: Some(found.as_ref().map(|f| f.detail.clone()).unwrap_or_else(|| {
            if current.is_some() {
                "No store to compare with".into()
            } else {
                "No version in the file name and no store to compare with".into()
            }
        })),
        current,
        latest: found.as_ref().and_then(|f| f.latest.clone()),
        source: found.as_ref().map(|f| f.source.to_string()),
        url: found.as_ref().and_then(|f| f.url.clone()),
        behind: found.as_ref().is_some_and(|f| f.behind),
        checked_at: iso(now_ms()),
    };
    let (id, saved) = (game_id.to_string(), check.clone());
    let before = state
        .with_db(move |c, _| {
            let before = get(c, &id)?;
            store(c, &saved)?;
            Ok(before)
        })
        .await?;
    let newly = before.is_none_or(|b| !b.behind || b.latest != check.latest);
    if check.behind && newly {
        state
            .notify(
                "updates",
                &format!("{} has an update", s.title),
                check.detail.as_deref(),
                Some(&format!("/games/{game_id}")),
                AlertMeta::default(),
            )
            .await;
    }
    Ok(check)
}

/// The daily pass over PC games, one at a time; a pass already running is waited for.
pub async fn run(state: &AppState, max_age_hours: i64) {
    let Ok(_running) = state.version_run.try_lock() else {
        let _ = state.version_run.lock().await;
        return;
    };
    let cutoff = now_ms() - max_age_hours * 3_600_000;
    let due = state
        .with_db(move |c, lib| {
            let q = GameQuery {
                platform: Some(lootden_shared::platforms::PC_PLATFORM.into()),
                ..Default::default()
            };
            let mut due = Vec::new();
            for g in lib.list(c, &q)? {
                let last = get(c, &g.id)?;
                if !last.is_some_and(|l| parse_ms(&l.checked_at).unwrap_or(0) > cutoff) {
                    due.push(g.id);
                }
            }
            Ok(due)
        })
        .await
        .unwrap_or_default();
    let delay = std::env::var("GM_WANTED_DELAY_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1500);
    for id in due {
        let _ = check(state, &id).await;
        if state.metadata.fetch.rate_limited() {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
    }
}

// ---- Routes ----------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/updates", routing::get(updates))
        .route("/api/games/{id}/version", routing::get(version_get).post(version_post))
}

async fn updates(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let list = state
        .with_db(|c, lib| {
            let mut out = Vec::new();
            for v in behind(c, lib)? {
                let title = lib.get(c, &v.game_id)?.map_or(v.game_id.clone(), |g| g.summary.title);
                let mut j = serde_json::to_value(&v).unwrap_or_default();
                j["title"] = json!(title);
                out.push(j);
            }
            Ok(out)
        })
        .await?;
    Ok(Json(Value::Array(list)))
}

async fn version_get(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<Option<VersionCheck>>, AppError> {
    let (key, kid) = (id.clone(), p.kid_mode);
    let (stored, is_stale) = state
        .with_db(move |c, lib| {
            crate::extras::visible(c, lib, kid, &key)?;
            let stored = get(c, &key)?;
            let is_stale = match &stored {
                Some(s) => stale(c, lib, s)?,
                None => false,
            };
            Ok((stored, is_stale))
        })
        .await?;
    // An update was added to the library since the last check (so "this copy is" would be
    // wrong): check again now, falling back to the old answer if the store can't be reached.
    if is_stale {
        return Ok(Json(check(&state, &id).await.ok().or(stored)));
    }
    Ok(Json(stored))
}

async fn version_post(
    State(state): State<AppState>,
    _: Admin,
    Path(id): Path<String>,
) -> Result<Json<VersionCheck>, AppError> {
    check(&state, &id).await.map(Json)
}
