//! The household's truck mod list (ATS, ETS2) and the load orders kept for every PC. Port of the
//! TS `routes/truckmodlist.ts` and `truckmods/list.ts`. The desktop app does the page checks (in a
//! real browser) and reads the PCs' folders; the server keeps the results and asks Steam about
//! Workshop items. Anyone signed in (but kid profiles) can read and change both.

use std::collections::HashMap;

use axum::{
    Json, Router,
    extract::{Path as UrlPath, Query, State},
    routing::{delete, get, patch, post},
};
use lootden_shared::stardewmods::{cut, squash_spaces};
use lootden_shared::truckmods::{
    ActiveTruckMod, MOD_LINK_STATUSES, ModLinkCheck, TrackedTruckMod, TruckGame, TruckLoadOrder, clean_mod_url,
    mod_file_key, mod_key, workshop_id_from_url, workshop_url,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use super::game_of;
use crate::http::Body as JsonBody;
use crate::stardewmods::{js_string, truthy, viewer};
use crate::workshop::WorkshopItem;
use crate::{AppError, AppState, Principal};

/// The key two names for one mod share ("Coast to Coast" and "Coast_to_Coast_v2.22.58.0.scs").
pub fn track_key(name: &str) -> String {
    mod_key(&mod_file_key(name))
}

/// `text(v, max)`: `String(v ?? "")` with white space squashed, cut to max; None when empty.
fn text(v: Option<&Value>, max: usize) -> Option<String> {
    let s = squash_spaces(&js_string(v.unwrap_or(&Value::Null)));
    (!s.is_empty()).then(|| cut(&s, max))
}

fn url_of(v: Option<&Value>) -> Option<String> {
    clean_mod_url(&js_string(v.unwrap_or(&Value::Null)))
}

fn file_list(v: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(a)) = v else { return vec![] };
    let mut out: Vec<String> = Vec::new();
    for f in a {
        let f = js_string(f).trim().to_string();
        if !f.is_empty() && f.encode_utf16().count() <= 255 && !f.contains(['\\', '/']) && !out.contains(&f) {
            out.push(f);
        }
    }
    out.truncate(50);
    out
}

fn extra_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().take(20).map(|c| cut(&js_string(c), 200)).collect(),
        _ => vec![],
    }
}

fn workshop(v: Option<&Value>) -> Option<String> {
    let s = js_string(v.unwrap_or(&Value::Null));
    ((4..=20).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())).then_some(s)
}

/// `Date.parse(s)` for the ISO times the app sends, as `toISOString()` writes them.
fn iso_of(s: &str) -> Option<String> {
    let full = if s.len() == 10 {
        format!("{s}T00:00:00Z")
    } else {
        s.to_string()
    };
    let ms = crate::downloads::manager::parse_iso_ms(&full)?;
    Some(crate::scanner::iso_time(
        std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms),
    ))
}

/// A check as sent by the desktop app, cut down to what's kept.
pub fn clean_check(input: &Value) -> Option<ModLinkCheck> {
    let c = input.as_object()?;
    let status = c
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| MOD_LINK_STATUSES.contains(s))?;
    Some(ModLinkCheck {
        status: status.into(),
        checked_at: iso_of(&js_string(c.get("checkedAt").unwrap_or(&Value::Null))).unwrap_or_else(crate::scanner::now),
        final_url: url_of(c.get("finalUrl")),
        page_title: text(c.get("pageTitle"), 200),
        latest_version: text(c.get("latestVersion"), 40),
        latest_game_version: text(c.get("latestGameVersion"), 20),
        last_updated: text(c.get("lastUpdated"), 30),
        note: text(c.get("note"), 300),
    })
}

/// A load order's mods as sent, cut down to what's kept.
pub fn clean_load_order(input: Option<&Value>) -> Vec<ActiveTruckMod> {
    let Some(Value::Array(a)) = input else { return vec![] };
    a.iter()
        .take(1000)
        .map(|m| {
            let field = |k: &str| m.get(k).map(js_string).unwrap_or_default();
            (
                cut(field("package").trim(), 255),
                cut(&squash_spaces(&field("name")), 200),
            )
        })
        .filter(|(p, n)| !p.is_empty() || !n.is_empty())
        .map(|(package, name)| ActiveTruckMod {
            name: if name.is_empty() { package.clone() } else { name },
            package,
        })
        .collect()
}

// ---- The store -----------------------------------------------------------------------------

const COLUMNS: &str = "id, game, name, source_url, workshop_id, category, game_version, mod_version, notes, files, extra, retired, link_check, updated_at";

fn row(r: &rusqlite::Row) -> rusqlite::Result<TrackedTruckMod> {
    let game: String = r.get(1)?;
    let files: String = r.get(9)?;
    let extra: String = r.get(10)?;
    let check: Option<String> = r.get(12)?;
    Ok(TrackedTruckMod {
        id: r.get(0)?,
        game: TruckGame::parse(&game).unwrap_or(TruckGame::Ats),
        name: r.get(2)?,
        source_url: r.get(3)?,
        workshop_id: r.get(4)?,
        category: r.get(5)?,
        game_version: r.get(6)?,
        mod_version: r.get(7)?,
        notes: r.get(8)?,
        files: serde_json::from_str(&files).unwrap_or_default(),
        extra: serde_json::from_str(&extra).unwrap_or_default(),
        retired: r.get::<_, i64>(11)? != 0,
        check: check
            .filter(|c| !c.is_empty())
            .and_then(|c| serde_json::from_str(&c).ok()),
        updated_at: r.get(13)?,
    })
}

pub fn list(conn: &Connection, game: TruckGame) -> rusqlite::Result<Vec<TrackedTruckMod>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM truck_mod_list WHERE game = ?1 ORDER BY retired, name COLLATE NOCASE, id"
    ))?;
    stmt.query_map([game.id()], row)?.collect()
}

pub fn get_one(conn: &Connection, id: i64) -> rusqlite::Result<Option<TrackedTruckMod>> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM truck_mod_list WHERE id = ?1"),
        [id],
        row,
    )
    .optional()
}

fn json_text<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

/// Adds mods to the list, merging each with the one already there that is the same mod: the same
/// Workshop item, one of the same files, or the same name once versions and noise are boiled off.
/// What the new one says wins; files are added up. A name taken from a file gives way to a
/// written one (from a sheet).
pub fn import(conn: &Connection, game: TruckGame, inputs: &[Value]) -> rusqlite::Result<Value> {
    let (mut added, mut updated) = (0, 0);
    let mut existing = list(conn, game)?;
    let at = crate::scanner::now();
    let tx = conn.unchecked_transaction()?;
    let empty = Map::new();
    for raw in inputs.iter().take(2000) {
        let Some(name) = text(raw.get("name"), 200) else {
            continue;
        };
        let raw = raw.as_object().unwrap_or(&empty);
        let source_url = url_of(raw.get("sourceUrl"));
        let workshop_id =
            workshop(raw.get("workshopId")).or_else(|| workshop_id_from_url(source_url.as_deref().unwrap_or("")));
        let files = file_list(raw.get("files"));
        let key = track_key(&name);
        let lower: Vec<String> = files.iter().map(|f| f.to_lowercase()).collect();
        let same = workshop_id
            .as_ref()
            .and_then(|w| existing.iter().position(|m| m.workshop_id.as_ref() == Some(w)))
            .or_else(|| {
                if lower.is_empty() {
                    return None;
                }
                existing
                    .iter()
                    .position(|m| m.files.iter().any(|f| lower.contains(&f.to_lowercase())))
            })
            .or_else(|| {
                if key.is_empty() {
                    return None;
                }
                existing
                    .iter()
                    .position(|m| track_key(&m.name) == key || m.files.iter().any(|f| track_key(f) == key))
            });
        let source = source_url.clone().or_else(|| workshop_id.as_deref().map(workshop_url));
        let category = text(raw.get("category"), 60);
        let game_version = text(raw.get("gameVersion"), 20);
        let mod_version = text(raw.get("modVersion"), 40);
        let notes = text(raw.get("notes"), 1000);
        let has_extra = match raw.get("extra") {
            Some(Value::Array(a)) => !a.is_empty(),
            Some(Value::String(s)) => !s.is_empty(),
            _ => false,
        };
        if let Some(i) = same {
            let cur = &existing[i];
            let auto_named = cur.source_url.is_none() && cur.category.is_none() && !cur.files.is_empty();
            let mut next = cur.clone();
            if auto_named && files.is_empty() {
                next.name = name.clone();
            }
            next.source_url = source.or_else(|| cur.source_url.clone());
            next.workshop_id = workshop_id.or_else(|| cur.workshop_id.clone());
            next.category = category.or_else(|| cur.category.clone());
            next.game_version = game_version.or_else(|| cur.game_version.clone());
            next.mod_version = mod_version.or_else(|| cur.mod_version.clone());
            next.notes = notes.or_else(|| cur.notes.clone());
            for f in files {
                if !next.files.contains(&f) {
                    next.files.push(f);
                }
            }
            next.files.truncate(50);
            if has_extra {
                next.extra = extra_list(raw.get("extra"));
            }
            next.retired = match raw.get("retired") {
                None | Some(Value::Null) => cur.retired,
                Some(v) => truthy(v),
            };
            let link_changed = next.source_url != cur.source_url;
            tx.execute(
                "UPDATE truck_mod_list SET name = ?1, source_url = ?2, workshop_id = ?3, category = ?4, game_version = ?5, \
                 mod_version = ?6, notes = ?7, files = ?8, extra = ?9, retired = ?10, \
                 link_check = CASE WHEN ?11 THEN NULL ELSE link_check END, updated_at = ?12 WHERE id = ?13",
                params![
                    next.name,
                    next.source_url,
                    next.workshop_id,
                    next.category,
                    next.game_version,
                    next.mod_version,
                    next.notes,
                    json_text(&next.files),
                    json_text(&next.extra),
                    next.retired as i64,
                    link_changed as i64,
                    at,
                    next.id
                ],
            )?;
            if link_changed {
                next.check = None;
            }
            existing[i] = next;
            updated += 1;
        } else {
            tx.execute(
                "INSERT INTO truck_mod_list (game, name, source_url, workshop_id, category, game_version, mod_version, notes, \
                 files, extra, retired, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    game.id(),
                    name,
                    source,
                    workshop_id,
                    category,
                    game_version,
                    mod_version,
                    notes,
                    json_text(&files),
                    json_text(&extra_list(raw.get("extra"))),
                    raw.get("retired").is_some_and(truthy) as i64,
                    at
                ],
            )?;
            if let Some(m) = get_one(&tx, tx.last_insert_rowid())? {
                existing.push(m);
            }
            added += 1;
        }
    }
    tx.commit()?;
    Ok(json!({ "added": added, "updated": updated, "mods": list(conn, game)? }))
}

/// Changes one mod; a new link clears the last check. A check may be set with it.
pub fn update(conn: &Connection, id: i64, patch: &Value) -> Result<Option<TrackedTruckMod>, AppError> {
    let Some(cur) = get_one(conn, id)? else { return Ok(None) };
    let has = |k: &str| patch.get(k).is_some();
    let name = if has("name") {
        text(patch.get("name"), 200)
    } else {
        Some(cur.name.clone())
    };
    let name = name.ok_or_else(|| AppError::BadRequest("Give the mod a name".into()))?;
    let source_url = if has("sourceUrl") {
        url_of(patch.get("sourceUrl"))
    } else {
        cur.source_url.clone()
    };
    if has("sourceUrl") && patch.get("sourceUrl").is_some_and(truthy) && source_url.is_none() {
        return Err(AppError::BadRequest("That isn't a web address".into()));
    }
    let workshop_id = if has("workshopId") {
        workshop(patch.get("workshopId"))
    } else if has("sourceUrl") {
        workshop_id_from_url(source_url.as_deref().unwrap_or("")).or_else(|| cur.workshop_id.clone())
    } else {
        cur.workshop_id.clone()
    };
    let mut check = cur.check.clone();
    if source_url != cur.source_url {
        check = None;
    }
    if let Some(c) = patch.get("check") {
        check = if c.is_null() { None } else { clean_check(c).or(check) };
    }
    let pick = |k: &str, max: usize, cur: &Option<String>| if has(k) { text(patch.get(k), max) } else { cur.clone() };
    conn.execute(
        "UPDATE truck_mod_list SET name = ?1, source_url = ?2, workshop_id = ?3, category = ?4, game_version = ?5, \
         mod_version = ?6, notes = ?7, files = ?8, retired = ?9, link_check = ?10, updated_at = ?11 WHERE id = ?12",
        params![
            name,
            source_url,
            workshop_id,
            pick("category", 60, &cur.category),
            pick("gameVersion", 20, &cur.game_version),
            pick("modVersion", 40, &cur.mod_version),
            pick("notes", 1000, &cur.notes),
            json_text(&if has("files") {
                file_list(patch.get("files"))
            } else {
                cur.files.clone()
            }),
            (if has("retired") {
                patch.get("retired").is_some_and(truthy)
            } else {
                cur.retired
            }) as i64,
            check.as_ref().map(json_text),
            crate::scanner::now(),
            id
        ],
    )?;
    Ok(get_one(conn, id)?)
}

pub fn remove(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM truck_mod_list WHERE id = ?1", [id])? > 0)
}

/// Every Workshop mod on the list checked against Steam's answer (items: what Steam still has).
pub fn apply_workshop_details(
    conn: &Connection,
    game: TruckGame,
    asked: &[String],
    items: &[WorkshopItem],
) -> rusqlite::Result<Vec<TrackedTruckMod>> {
    let at = crate::scanner::now();
    for m in list(conn, game)? {
        let Some(wid) = m.workshop_id.as_ref().filter(|w| asked.contains(w)) else {
            continue;
        };
        let check = match items.iter().find(|i| i.id == *wid) {
            Some(item) => ModLinkCheck {
                status: "live".into(),
                checked_at: at.clone(),
                final_url: None,
                page_title: Some(cut(&item.title, 200)),
                latest_version: None,
                latest_game_version: None,
                last_updated: item.updated_at.as_ref().map(|u| cut(u, 10)),
                note: (!item.app_id.is_empty() && item.app_id != game.steam_app_id())
                    .then(|| "This Workshop item is for another game".into()),
            },
            None => ModLinkCheck {
                status: "dead".into(),
                checked_at: at.clone(),
                final_url: None,
                page_title: None,
                latest_version: None,
                latest_game_version: None,
                last_updated: None,
                note: Some("Steam no longer has this Workshop item (removed or hidden)".into()),
            },
        };
        conn.execute(
            "UPDATE truck_mod_list SET link_check = ?1 WHERE id = ?2",
            params![json_text(&check), m.id],
        )?;
    }
    list(conn, game)
}

// ---- Load orders -----------------------------------------------------------------------------

pub fn load_orders(conn: &Connection, game: TruckGame) -> rusqlite::Result<Vec<TruckLoadOrder>> {
    let mut stmt = conn.prepare(
        "SELECT o.id, o.game, o.name, o.mods, u.display_name, o.updated_at FROM truck_load_orders o \
         LEFT JOIN users u ON u.id = o.updated_by WHERE o.game = ?1 ORDER BY o.updated_at DESC",
    )?;
    stmt.query_map([game.id()], |r| {
        let mods: String = r.get(3)?;
        Ok(TruckLoadOrder {
            id: r.get(0)?,
            game,
            name: r.get(2)?,
            mods: serde_json::from_str(&mods).unwrap_or_default(),
            updated_by: r.get(4)?,
            updated_at: r.get(5)?,
        })
    })?
    .collect()
}

/// Keeps a load order under a name (one with the same name is replaced).
pub fn save_load_order(
    conn: &Connection,
    game: TruckGame,
    name: &Value,
    mods: Option<&Value>,
    user_id: Option<i64>,
) -> Result<TruckLoadOrder, AppError> {
    let clean = text(Some(name), 80).ok_or_else(|| AppError::BadRequest("Give the load order a name".into()))?;
    let list = clean_load_order(mods);
    if list.is_empty() {
        return Err(AppError::BadRequest("The load order has no mods in it".into()));
    }
    conn.execute(
        "INSERT INTO truck_load_orders (game, name, mods, updated_by, updated_at) VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (game, name) DO UPDATE SET name = excluded.name, mods = excluded.mods, \
         updated_by = excluded.updated_by, updated_at = excluded.updated_at",
        params![game.id(), clean, json_text(&list), user_id, crate::scanner::now()],
    )?;
    let lower = clean.to_lowercase();
    load_orders(conn, game)?
        .into_iter()
        .find(|o| o.name.to_lowercase() == lower)
        .ok_or_else(|| AppError::Internal(anyhow::anyhow!("the saved load order is missing")))
}

pub fn remove_load_order(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM truck_load_orders WHERE id = ?1", [id])? > 0)
}

// ---- Routes ----------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/truck-mod-list", get(get_list))
        .route("/api/truck-mod-list/import", post(import_mods))
        .route("/api/truck-mod-list/workshop", post(add_workshop))
        .route("/api/truck-mod-list/check-workshop", post(check_all_workshop))
        .route("/api/truck-mod-list/{id}", patch(update_mod).delete(delete_mod))
        .route("/api/truck-load-orders", get(get_load_orders).put(put_load_order))
        .route("/api/truck-load-orders/{id}", delete(delete_load_order))
}

fn row_id(raw: &str) -> Result<i64, AppError> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::NotFound("Not found".into()))
}

fn body_game(body: &JsonBody) -> Result<TruckGame, AppError> {
    game_of(body.str("game"))
}

/// Asks Steam about the Workshop items and records what it said on the list.
async fn check_workshop(
    state: &AppState,
    game: TruckGame,
    ids: &[String],
) -> Result<(Vec<WorkshopItem>, Vec<TrackedTruckMod>), AppError> {
    let mut clean: Vec<String> = Vec::new();
    for id in ids {
        if (4..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) && !clean.contains(id) {
            clean.push(id.clone());
        }
    }
    let fetch = state.metadata.fetch.clone();
    let mut items = Vec::new();
    for chunk in clean.chunks(50) {
        items.extend(
            crate::workshop::details(fetch.as_ref(), chunk)
                .await
                .map_err(|e| AppError::status(502, e))?,
        );
    }
    let found = items.clone();
    let mods = state
        .with_db(move |c, _| Ok(apply_workshop_details(c, game, &clean, &found)?))
        .await?;
    Ok((items, mods))
}

async fn get_list(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<TrackedTruckMod>>, AppError> {
    viewer(&p)?;
    let game = game_of(q.get("game").map(String::as_str))?;
    state.with_db(move |c, _| Ok(list(c, game)?)).await.map(Json)
}

/// Body: `{ game, mods: [{ name, sourceUrl?, category?, ... }] }`; merged into the list.
async fn import_mods(State(state): State<AppState>, p: Principal, body: JsonBody) -> Result<Json<Value>, AppError> {
    viewer(&p)?;
    let game = body_game(&body)?;
    let Some(Value::Array(mods)) = body.get("mods").cloned() else {
        return Err(AppError::BadRequest("Send the mods to add".into()));
    };
    state
        .with_db(move |c, _| import(c, game, &mods).map_err(|e| AppError::BadRequest(e.to_string())))
        .await
        .map(Json)
}

/// Body: `{ game, ids }`: Workshop items (the subscriptions on a PC), added with Steam's titles and checked.
async fn add_workshop(State(state): State<AppState>, p: Principal, body: JsonBody) -> Result<Json<Value>, AppError> {
    viewer(&p)?;
    let game = body_game(&body)?;
    let ids: Vec<String> = match body.get("ids") {
        Some(Value::Array(a)) => a
            .iter()
            .map(js_string)
            .filter(|x| (4..=20).contains(&x.len()) && x.bytes().all(|b| b.is_ascii_digit()))
            .take(1000)
            .collect(),
        _ => vec![],
    };
    if ids.is_empty() {
        return Err(AppError::BadRequest("No Workshop items to add".into()));
    }
    let (items, _) = check_workshop(&state, game, &ids).await?;
    let inputs: Vec<Value> = ids
        .iter()
        .map(|wid| {
            let title = items.iter().find(|i| i.id == *wid).map(|i| i.title.clone());
            json!({ "name": title.unwrap_or_else(|| format!("Workshop item {wid}")), "workshopId": wid })
        })
        .collect();
    let mut result = state
        .with_db(move |c, _| import(c, game, &inputs).map_err(|e| AppError::BadRequest(e.to_string())))
        .await?;
    let (_, mods) = check_workshop(&state, game, &ids).await?;
    result["mods"] = json!(mods);
    Ok(Json(result))
}

/// Every Workshop mod on the list, checked with Steam.
async fn check_all_workshop(
    State(state): State<AppState>,
    p: Principal,
    body: JsonBody,
) -> Result<Json<Vec<TrackedTruckMod>>, AppError> {
    viewer(&p)?;
    let game = body_game(&body)?;
    let mods = state.with_db(move |c, _| Ok(list(c, game)?)).await?;
    let ids: Vec<String> = mods.iter().filter_map(|m| m.workshop_id.clone()).collect();
    if ids.is_empty() {
        return Ok(Json(mods));
    }
    Ok(Json(check_workshop(&state, game, &ids).await?.1))
}

async fn update_mod(
    State(state): State<AppState>,
    p: Principal,
    UrlPath(id): UrlPath<String>,
    body: JsonBody,
) -> Result<Json<TrackedTruckMod>, AppError> {
    viewer(&p)?;
    let id = row_id(&id)?;
    state
        .with_db(move |c, _| update(c, id, &body.0))
        .await?
        .map(Json)
        .ok_or_else(|| AppError::NotFound("That mod isn't on the list".into()))
}

async fn delete_mod(
    State(state): State<AppState>,
    p: Principal,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, AppError> {
    viewer(&p)?;
    let id = row_id(&id)?;
    if !state.with_db(move |c, _| Ok(remove(c, id)?)).await? {
        return Err(AppError::NotFound("That mod isn't on the list".into()));
    }
    Ok(Json(json!({ "ok": true })))
}

async fn get_load_orders(
    State(state): State<AppState>,
    p: Principal,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Vec<TruckLoadOrder>>, AppError> {
    viewer(&p)?;
    let game = game_of(q.get("game").map(String::as_str))?;
    state.with_db(move |c, _| Ok(load_orders(c, game)?)).await.map(Json)
}

/// Body: `{ game, name, mods: [{ package, name }] }` (top of the Mod Manager first); replaces one with that name.
async fn put_load_order(
    State(state): State<AppState>,
    p: Principal,
    body: JsonBody,
) -> Result<Json<TruckLoadOrder>, AppError> {
    viewer(&p)?;
    let game = body_game(&body)?;
    let user = p.user.as_ref().map(|u| u.id);
    state
        .with_db(move |c, _| {
            let name = body.get("name").cloned().unwrap_or(Value::Null);
            save_load_order(c, game, &name, body.get("mods"), user)
        })
        .await
        .map(Json)
}

async fn delete_load_order(
    State(state): State<AppState>,
    p: Principal,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Value>, AppError> {
    viewer(&p)?;
    let id = row_id(&id)?;
    if !state.with_db(move |c, _| Ok(remove_load_order(c, id)?)).await? {
        return Err(AppError::NotFound("That load order isn't there".into()));
    }
    Ok(Json(json!({ "ok": true })))
}
