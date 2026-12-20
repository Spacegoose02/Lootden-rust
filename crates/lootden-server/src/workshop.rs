//! Steam Workshop items for a game: its settings, browsing (with a Steam Web API key) and items
//! by link. Port of packages/server/src/routes/workshop.ts and src/workshop/steam.ts.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::get,
};
use fancy_regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;

use crate::http::{Admin, Body as JsonBody};
use crate::metadata::http::{Fetch, Req, form_encode, query};
use crate::{AppError, AppState, Principal};

const API: &str = "https://api.steampowered.com";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopItem {
    pub id: String,
    pub app_id: String,
    pub title: String,
    pub preview_url: Option<String>,
    pub size_bytes: u64,
    pub updated_at: Option<String>,
    pub subscriptions: u64,
    pub summary: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopSettings {
    pub app_id: Option<String>,
    pub mods_path: String,
    pub can_browse: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Items {
    pub items: Vec<WorkshopItem>,
    pub total: u64,
}

/// A Workshop link ("…/filedetails/?id=123") or a bare id, as the id.
pub fn workshop_id(input: &str) -> Option<String> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[?&]id=(\d{4,20})").unwrap());
    static BARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4,20})$").unwrap());
    let s = input.trim();
    LINK.captures(s)
        .ok()
        .flatten()
        .or_else(|| BARE.captures(s).ok().flatten())
        .map(|c| c[1].to_string())
}

/// A Workshop mods folder inside a game's install ("Mods", "Content/Workshop"): relative, no
/// "..", no drive letters; "" when unset (TS `workshopModsPath`).
pub fn workshop_mods_path(input: &str) -> Result<String, String> {
    let mut p = input.trim().replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_string();
    }
    let p = p.trim_end_matches('/').to_string();
    if p.is_empty() {
        return Ok(p);
    }
    let drive = p.len() >= 2 && p.as_bytes()[0].is_ascii_alphabetic() && p.as_bytes()[1] == b':';
    if p.starts_with('/') || drive || p.split('/').any(|s| s == ".." || s == "." || s.is_empty()) {
        return Err("The mods folder is a folder inside the game's install, like Mods or Content/Workshop".into());
    }
    Ok(p.chars().take(200).collect())
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s
            .trim()
            .parse()
            .ok()
            .or(if s.trim().is_empty() { Some(0.0) } else { None }),
        _ => None,
    }
}

fn item(d: &Value) -> Option<WorkshopItem> {
    let id = d["publishedfileid"].as_str().filter(|s| !s.is_empty())?;
    if !d["result"].is_null() && d["result"].as_i64() != Some(1) {
        return None;
    }
    let title = d["title"].as_str().filter(|s| !s.is_empty())?;
    static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[[^\]]+\]").unwrap());
    let raw = d["short_description"]
        .as_str()
        .or(d["description"].as_str())
        .unwrap_or("");
    let text = TAGS.replace_all(raw, "");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let summary = if text.encode_utf16().count() > 200 {
        format!("{}…", text.chars().take(197).collect::<String>())
    } else {
        text
    };
    let app = ["consumer_app_id", "consumer_appid", "creator_app_id"]
        .iter()
        .find(|k| !d[**k].is_null())
        .map(|k| match &d[*k] {
            Value::String(s) => s.clone(),
            v => v.to_string(),
        })
        .unwrap_or_default();
    let subs = ["lifetime_subscriptions", "subscriptions"]
        .iter()
        .find_map(|k| d[*k].as_u64())
        .unwrap_or(0);
    Some(WorkshopItem {
        id: id.to_string(),
        app_id: app,
        title: title.to_string(),
        preview_url: d["preview_url"].as_str().filter(|s| !s.is_empty()).map(String::from),
        size_bytes: number(&d["file_size"]).unwrap_or(0.0).max(0.0) as u64,
        updated_at: d["time_updated"]
            .as_u64()
            .filter(|t| *t > 0)
            .map(|t| crate::scanner::iso_time(std::time::UNIX_EPOCH + Duration::from_secs(t))),
        subscriptions: subs,
        summary,
        url: format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}"),
    })
}

/// Details by id need no key.
pub async fn details(f: &dyn Fetch, ids: &[String]) -> Result<Vec<WorkshopItem>, String> {
    let mut clean: Vec<&String> = Vec::new();
    for id in ids {
        if (4..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) && !clean.contains(&id) {
            clean.push(id);
        }
    }
    clean.truncate(50);
    if clean.is_empty() {
        return Ok(vec![]);
    }
    let mut body = format!("itemcount={}", clean.len());
    for (i, id) in clean.iter().enumerate() {
        body.push_str(&format!("&{}={id}", form_encode(&format!("publishedfileids[{i}]"))));
    }
    let res = f
        .fetch(
            Req::post(format!("{API}/ISteamRemoteStorage/GetPublishedFileDetails/v1/"), body)
                .header("Content-Type", "application/x-www-form-urlencoded")
                .timeout(Duration::from_secs(15)),
        )
        .await
        .map_err(network)?;
    if !res.ok() {
        return Err(format!("Steam answered {}", res.status));
    }
    let data: Value = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
    Ok(data["response"]["publishedfiledetails"]
        .as_array()
        .map(|a| a.iter().filter_map(item).collect())
        .unwrap_or_default())
}

/// The game's most popular items, or the ones matching a search; needs a Steam Web API key.
pub async fn browse(f: &dyn Fetch, app_id: &str, key: &str, q: &str, page: i64) -> Result<Items, String> {
    if app_id.is_empty() || !app_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("This game has no Steam app id".into());
    }
    if key.is_empty() {
        return Err("Browsing the Workshop needs a Steam Web API key".into());
    }
    let page = page.clamp(1, 50).to_string();
    let search: String = q.chars().take(100).collect();
    let mut params = vec![
        ("key", key),
        ("appid", app_id),
        // 12: ranked by text search; 3: most subscribed of all time.
        ("query_type", if q.is_empty() { "3" } else { "12" }),
        ("numperpage", "24"),
        ("page", &page),
        ("return_details", "true"),
        ("return_short_description", "true"),
        ("filetype", "0"),
    ];
    if !q.is_empty() {
        params.push(("search_text", &search));
    }
    let res = f
        .fetch(
            Req::get(format!("{API}/IPublishedFileService/QueryFiles/v1/?{}", query(&params)))
                .timeout(Duration::from_secs(15)),
        )
        .await
        .map_err(network)?;
    if res.status == 401 || res.status == 403 {
        return Err("Steam refused the Web API key".into());
    }
    if !res.ok() {
        return Err(format!("Steam answered {}", res.status));
    }
    let data: Value = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
    Ok(Items {
        items: data["response"]["publishedfiledetails"]
            .as_array()
            .map(|a| a.iter().filter_map(item).collect())
            .unwrap_or_default(),
        total: data["response"]["total"].as_u64().unwrap_or(0),
    })
}

/// A request that never got an answer.
fn network(_: String) -> String {
    "Couldn't reach Steam right now; try again in a moment".into()
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/games/{id}/workshop", get(get_settings).put(put_settings))
        .route("/api/games/{id}/workshop/items", get(game_items))
        .route("/api/store-games/steam/{app_id}/workshop", get(steam_settings))
        .route("/api/store-games/steam/{app_id}/workshop/items", get(steam_items))
}

fn no_kids(p: &Principal) -> Result<(), AppError> {
    if p.user.as_ref().is_some_and(|u| u.kid_mode) {
        return Err(AppError::status(403, "Not available on kid profiles"));
    }
    Ok(())
}

async fn settings(state: &AppState, p: &Principal, id: String) -> Result<WorkshopSettings, AppError> {
    no_kids(p)?;
    let user = p.user.as_ref().map(|u| u.id);
    let vault = state.vault.clone();
    state
        .with_db(move |c, lib| {
            let g = lib.get(c, &id)?.ok_or_else(crate::game_not_found)?;
            let row: Option<(Option<String>, String)> = c
                .query_row(
                    "SELECT app_id, mods_path FROM workshop_settings WHERE game_id = ?",
                    [&g.summary.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let steam = g.metadata.as_ref().and_then(|m| m.steam_app_id.clone());
            let (app, mods) = row.unwrap_or((None, String::new()));
            Ok(WorkshopSettings {
                app_id: app.filter(|a| !a.is_empty()).or(steam.filter(|s| !s.is_empty())),
                mods_path: mods,
                can_browse: !crate::addons::registry::steam_key(c, &vault, user)?.is_empty(),
            })
        })
        .await
}

async fn get_settings(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
) -> Result<Json<WorkshopSettings>, AppError> {
    settings(&state, &p, id).await.map(Json)
}

async fn put_settings(
    State(state): State<AppState>,
    Admin(p): Admin,
    Path(id): Path<String>,
    JsonBody(body): JsonBody,
) -> Result<Json<WorkshopSettings>, AppError> {
    no_kids(&p)?;
    let b = JsonBody(body);
    let app_id = b.text("appId").trim().to_string();
    if !app_id.is_empty() && !(app_id.len() <= 10 && app_id.bytes().all(|c| c.is_ascii_digit())) {
        return Err(AppError::BadRequest("A Steam app id is a number, like 620".into()));
    }
    let mods = workshop_mods_path(&b.text("modsPath")).map_err(AppError::BadRequest)?;
    let gid = id.clone();
    state
        .with_db(move |c, lib| {
            lib.get(c, &gid)?.ok_or_else(crate::game_not_found)?;
            c.execute(
                "INSERT INTO workshop_settings (game_id, app_id, mods_path) VALUES (?, ?, ?) \
                 ON CONFLICT(game_id) DO UPDATE SET app_id = excluded.app_id, mods_path = excluded.mods_path",
                params![gid, (!app_id.is_empty()).then_some(app_id), mods],
            )?;
            Ok(())
        })
        .await?;
    settings(&state, &p, id).await.map(Json)
}

/// Popular items, a search, or (with "ids") items from pasted links or ids.
async fn items(
    state: &AppState,
    s: &WorkshopSettings,
    user: Option<i64>,
    q: &HashMap<String, String>,
) -> Result<Items, AppError> {
    let bad = |e: String| AppError::status(502, e);
    let fetch = state.metadata.fetch.clone();
    if let Some(ids) = q.get("ids") {
        let ids: Vec<String> = ids
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter_map(workshop_id)
            .collect();
        if ids.is_empty() {
            return Err(AppError::BadRequest(
                "Paste a Workshop link, like steamcommunity.com/sharedfiles/filedetails/?id=123".into(),
            ));
        }
        let found = details(fetch.as_ref(), &ids).await.map_err(bad)?;
        // Items made for another game wouldn't download for this one.
        let items: Vec<WorkshopItem> = match &s.app_id {
            Some(app) => found
                .iter()
                .filter(|i| i.app_id.is_empty() || i.app_id == *app)
                .cloned()
                .collect(),
            None => found.clone(),
        };
        if !found.is_empty() && items.is_empty() {
            return Err(AppError::BadRequest(
                "Those items are from a different game's Workshop".into(),
            ));
        }
        let total = items.len() as u64;
        return Ok(Items { items, total });
    }
    let app = s
        .app_id
        .clone()
        .ok_or_else(|| AppError::BadRequest("Set this game's Steam app id first".into()))?;
    let vault = state.vault.clone();
    let key = state
        .with_db(move |c, _| Ok(crate::addons::registry::steam_key(c, &vault, user)?))
        .await?;
    let page = q
        .get("page")
        .and_then(|p| p.trim().parse::<f64>().ok())
        .filter(|p| *p != 0.0 && p.is_finite())
        .map(|p| p as i64)
        .unwrap_or(1);
    let search = q.get("q").map(|s| s.trim().to_string()).unwrap_or_default();
    browse(fetch.as_ref(), &app, &key, &search, page).await.map_err(bad)
}

async fn game_items(
    State(state): State<AppState>,
    p: Principal,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Items>, AppError> {
    let s = settings(&state, &p, id).await?;
    items(&state, &s, p.user.as_ref().map(|u| u.id), &q).await.map(Json)
}

/// Games bought on Steam: Steam itself downloads the items a person subscribes to, so there's
/// no mods folder, just browsing here and subscribing on Steam.
async fn steam_game(state: &AppState, p: &Principal, app_id: &str) -> Result<WorkshopSettings, AppError> {
    no_kids(p)?;
    if app_id.is_empty() || app_id.len() > 10 || !app_id.bytes().all(|b| b.is_ascii_digit()) {
        return Err(AppError::NotFound("No such Steam game".into()));
    }
    let (vault, user) = (state.vault.clone(), p.user.as_ref().map(|u| u.id));
    let key = state
        .with_db(move |c, _| Ok(crate::addons::registry::steam_key(c, &vault, user)?))
        .await?;
    Ok(WorkshopSettings {
        app_id: Some(app_id.to_string()),
        mods_path: String::new(),
        can_browse: !key.is_empty(),
    })
}

async fn steam_settings(
    State(state): State<AppState>,
    p: Principal,
    Path(app_id): Path<String>,
) -> Result<Json<WorkshopSettings>, AppError> {
    steam_game(&state, &p, &app_id).await.map(Json)
}

async fn steam_items(
    State(state): State<AppState>,
    p: Principal,
    Path(app_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Items>, AppError> {
    let s = steam_game(&state, &p, &app_id).await?;
    items(&state, &s, p.user.as_ref().map(|u| u.id), &q).await.map(Json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_workshop_links_and_ids() {
        assert_eq!(
            workshop_id("https://steamcommunity.com/sharedfiles/filedetails/?id=1234567&searchtext=x").as_deref(),
            Some("1234567")
        );
        assert_eq!(workshop_id(" 1234567 ").as_deref(), Some("1234567"));
        assert_eq!(workshop_id("https://example.com/"), None);
        assert_eq!(workshop_mods_path("Content\\Workshop\\").unwrap(), "Content/Workshop");
        assert_eq!(workshop_mods_path("./Mods").unwrap(), "Mods");
        for bad in ["../Windows", "C:/Games", "/etc", "Mods/../.."] {
            assert!(workshop_mods_path(bad).is_err(), "{bad}");
        }
    }
}
