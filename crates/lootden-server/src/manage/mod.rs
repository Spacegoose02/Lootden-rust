//! Library management from `routes/games.ts`: uploading the installed copy of a disc or
//! installer game (in one go or in parts), refreshing a library copy from a PC with a newer one,
//! sharing DLC a PC installed outside LootDen, and replacing, retiring and deleting games.

pub mod jobs;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    Json, Router,
    body::Body,
    extract::{Path as UrlPath, Query, State},
    http::{HeaderMap, header},
    routing::{get, post, put},
};
use futures_util::StreamExt;
use lootden_shared::family::js_string;
use lootden_shared::presence::{DlcCandidate, DlcShareJob, RefreshCandidate, RefreshJob};
use lootden_shared::{GameDetail, PackageKind, safe_folder_name};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::http::{Admin, AppError, MaybePrincipal};
use crate::library::PackageUpdate;
use crate::scanner::{DLC_FOLDERS, game_id_for};
use crate::{AppState, Principal, game_not_found};

/// Carries the one-time ticket of a library refresh (or DLC share) a PC was asked for.
pub const REFRESH_TICKET_HEADER: &str = "x-lootden-ticket";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/games/{id}/prepared", put(put_prepared))
        .route("/api/games/{id}/prepared/parts/{upload}", get(part_size).put(put_part))
        .route("/api/games/{id}/prepared/parts/{upload}/finish", post(finish_parts))
        .route("/api/library/dlc", get(dlc_list))
        .route("/api/games/{id}/share-dlc", post(share_dlc))
        .route("/api/library/dlc/{ticket}/fail", post(dlc_fail))
        .route("/api/library/refresh", get(refresh_list))
        .route("/api/games/{id}/refresh", post(refresh_start))
        .route("/api/library/refresh/{ticket}/fail", post(refresh_fail))
}

/// File system errors in words an admin can act on (the container usually runs as 99:100 on Unraid).
pub fn write_problem(err: &std::io::Error) -> String {
    match err.kind() {
        ErrorKind::ReadOnlyFilesystem => "The games folder is mounted read-only. Remove :ro (or set it to Read/Write in the Unraid template) so uploads can be saved.".into(),
        ErrorKind::PermissionDenied => format!(
            "The server isn't allowed to write in the games folder ({err}). Give the container's user write access to it."
        ),
        ErrorKind::StorageFull => "The games folder is out of space.".into(),
        _ => err.to_string(),
    }
}

fn ms_now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

/// Where a moved-out entry goes: `<folder>/<ms>-<source with "/" as " - ">`.
fn parked_name(source: &str) -> String {
    format!("{}-{}", ms_now(), source.replace('/', " - "))
}

/// The entry's path in the games folder, refusing anything that would leave it.
fn entry_path(games_dir: &Path, source: &str) -> Option<PathBuf> {
    use std::path::Component;
    let rel = Path::new(source);
    let ok = rel.components().all(|c| matches!(c, Component::Normal(_))) && !source.is_empty();
    ok.then(|| games_dir.join(rel))
}

fn is_upload_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn part_file(games_dir: &Path, upload: &str) -> Result<PathBuf, AppError> {
    if !is_upload_id(upload) {
        return Err(AppError::BadRequest("Bad upload id".into()));
    }
    Ok(games_dir.join(format!(".lootden-upload-{upload}.part")))
}

/// Parts from uploads that were never finished, after a day.
async fn remove_stale_parts(games_dir: &Path) {
    let Ok(mut rd) = tokio::fs::read_dir(games_dir).await else {
        return;
    };
    let cutoff = SystemTime::now() - Duration::from_secs(24 * 3600);
    while let Ok(Some(e)) = rd.next_entry().await {
        let name = e.file_name().to_string_lossy().into_owned();
        let stale_name = name.starts_with(".lootden-upload-") && name.ends_with(".part") && name.len() > 21;
        if !stale_name {
            continue;
        }
        if let Ok(m) = e.metadata().await
            && m.modified().is_ok_and(|t| t < cutoff)
        {
            let _ = tokio::fs::remove_file(e.path()).await;
        }
    }
}

async fn size_of(file: &Path) -> Option<u64> {
    tokio::fs::metadata(file).await.ok().map(|m| m.len())
}

fn is_octet_stream(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/octet-stream")
        })
}

/// Writes the body to `file`, from the start or appended; returns the write error, if any.
async fn write_body(body: Body, file: &Path, append: bool) -> Result<(), std::io::Error> {
    let mut out = if append {
        tokio::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(file)
            .await?
    } else {
        tokio::fs::File::create(file).await?
    };
    let mut stream = body.into_data_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(std::io::Error::other)?;
        out.write_all(&chunk).await?;
    }
    out.flush().await
}

/// Who may send a zip: an admin, or a PC an admin asked to refresh the library copy of this
/// game (or share its DLC), with the one-time ticket that came with the request.
struct Uploader {
    game: GameDetail,
    refresh: Option<RefreshJob>,
    dlc: Option<DlcShareJob>,
}

async fn uploader(
    state: &AppState,
    who: Option<Principal>,
    headers: &HeaderMap,
    id: &str,
) -> Result<Uploader, AppError> {
    let ticket = headers.get(REFRESH_TICKET_HEADER).and_then(|v| v.to_str().ok());
    let refresh = state.pc_uploads.open_refresh(ticket, id);
    // A PC sharing DLC an admin asked it for uses the same parts upload, with its own ticket.
    let dlc = if refresh.is_some() {
        None
    } else {
        state.pc_uploads.open_dlc(ticket, id)
    };
    let who = who.ok_or_else(AppError::sign_in_first)?;
    if refresh.is_some() || dlc.is_some() {
        let id = id.to_string();
        let game = state
            .with_db(move |c, lib| lib.get(c, &id)?.ok_or_else(game_not_found))
            .await?;
        return Ok(Uploader { game, refresh, dlc });
    }
    if !who.is_admin() {
        return Err(AppError::status(403, "Admins only"));
    }
    let game = state.visible_game(&who, id.to_string()).await?;
    Ok(Uploader {
        game,
        refresh: None,
        dlc: None,
    })
}

/// Admin: replace a disc-image or installer game with the zipped, installed game
/// (application/octet-stream). The original moves to .replaced/ in the games folder. The desktop
/// app sends it in parts (below); this one-shot form is kept for older apps.
async fn put_prepared(
    State(state): State<AppState>,
    Admin(p): Admin,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<GameDetail>, AppError> {
    let game = state.visible_game(&p, id).await?;
    if !is_octet_stream(&headers) {
        return Err(AppError::BadRequest("Send the zip as application/octet-stream".into()));
    }
    let games_dir = state.library.games_dir().to_path_buf();
    let temp = games_dir.join(format!(".lootden-upload-{}.part", uuid_like()));
    if let Err(e) = write_body(body, &temp, false).await {
        let _ = tokio::fs::remove_file(&temp).await;
        return Err(AppError::BadRequest(e.to_string()));
    }
    let title = game.summary.title.clone();
    state
        .finish_prepared(&game.summary.id, &title, &temp, q.get("version").map(String::as_str))
        .await
        .map(Json)
}

fn uuid_like() -> String {
    let b = crate::auth::random_bytes::<16>();
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

#[derive(Serialize)]
struct Size {
    size: u64,
}

/// How much of an upload in parts has arrived, so the app can carry on after a dropped connection.
async fn part_size(
    State(state): State<AppState>,
    MaybePrincipal(who): MaybePrincipal,
    UrlPath((id, upload)): UrlPath<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Size>, AppError> {
    uploader(&state, who, &headers, &id).await?;
    let file = part_file(state.library.games_dir(), &upload)?;
    Ok(Json(Size {
        size: size_of(&file).await.unwrap_or(0),
    }))
}

/// One part of the zip, appended at ?offset= (0 starts the upload over).
async fn put_part(
    State(state): State<AppState>,
    MaybePrincipal(who): MaybePrincipal,
    UrlPath((id, upload)): UrlPath<(String, String)>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Size>, AppError> {
    let up = uploader(&state, who, &headers, &id).await?;
    if !is_octet_stream(&headers) {
        return Err(AppError::BadRequest("Send the part as application/octet-stream".into()));
    }
    let games_dir = state.library.games_dir().to_path_buf();
    let file = part_file(&games_dir, &upload)?;
    // Number(offset ?? 0): anything that isn't a number lines up with nothing.
    let raw = q.get("offset").map(String::as_str).unwrap_or("0").trim();
    let offset: Option<u64> = if raw.is_empty() { Some(0) } else { raw.parse().ok() };
    if offset == Some(0) {
        remove_stale_parts(&games_dir).await;
    }
    if let Some(j) = up.refresh.as_ref() {
        state.pc_uploads.uploading(&j.ticket);
    }
    if let Some(j) = up.dlc.as_ref() {
        state.pc_uploads.uploading(&j.ticket);
    }
    let size = size_of(&file).await.unwrap_or(0);
    let Some(offset) = offset.filter(|o| *o == 0 || *o == size) else {
        let shown = offset.map(|o| o.to_string()).unwrap_or_else(|| "NaN".into());
        return Err(AppError::status(
            409,
            format!("The server has {size} bytes of this upload, not {shown}"),
        ));
    };
    if let Err(e) = write_body(body, &file, offset != 0).await {
        // Drop the half-written part so a retry at the same offset lines up again.
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(&file) {
            let _ = f.set_len(offset);
        }
        return Err(AppError::BadRequest(write_problem(&e)));
    }
    Ok(Json(Size {
        size: size_of(&file).await.unwrap_or(0),
    }))
}

async fn finish_parts(
    State(state): State<AppState>,
    MaybePrincipal(who): MaybePrincipal,
    UrlPath((id, upload)): UrlPath<(String, String)>,
    Query(q): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Json<GameDetail>, AppError> {
    let Uploader { game, refresh, dlc } = uploader(&state, who, &headers, &id).await?;
    let file = part_file(state.library.games_dir(), &upload)?;
    if size_of(&file).await.is_none() {
        return Err(AppError::NotFound("Nothing was uploaded for this game".into()));
    }
    let (game_id, title) = (game.summary.id.clone(), game.summary.title.clone());
    if let Some(job) = dlc {
        return match state.finish_dlc(&game_id, &title, &job.names, &file).await {
            Ok(pkg) => {
                state.pc_uploads.finish_dlc(&job.ticket, &pkg.summary.id);
                Ok(Json(pkg))
            }
            Err(e) => {
                state.pc_uploads.fail_dlc(&job.ticket, &e.message());
                Err(e)
            }
        };
    }
    let Some(job) = refresh else {
        return state
            .finish_prepared(&game_id, &title, &file, q.get("version").map(String::as_str))
            .await
            .map(Json);
    };
    // A refresh: the PC's copy replaces the library's, and the updates and older full copies it
    // makes unnecessary move out too (to .replaced/, like the original).
    let (gid, version) = (game_id.clone(), job.version.clone());
    let plan = state
        .with_db(move |c, lib| Ok(lib.refresh_plan(c, &gid, &version)?))
        .await?;
    let name = plan.as_ref().map(|p| p.name.clone()).unwrap_or(title);
    let fresh = match state.finish_prepared(&game_id, &name, &file, Some(&job.version)).await {
        Ok(f) => f,
        Err(e) => {
            state.pc_uploads.fail_refresh(&job.ticket, &e.message());
            return Err(e);
        }
    };
    let ids: Vec<String> = plan
        .map(|p| {
            p.updates
                .into_iter()
                .chain(p.old_copies)
                .map(|g| g.summary.id)
                .collect()
        })
        .unwrap_or_default();
    let cleared = state.retire(&ids).await.unwrap_or_default();
    state
        .pc_uploads
        .finish_refresh(&job.ticket, &fresh.summary.id, &cleared);
    let fresh_id = fresh.summary.id.clone();
    let now = state.with_db(move |c, lib| Ok(lib.get(c, &fresh_id)?)).await?;
    Ok(Json(now.unwrap_or(fresh)))
}

impl AppState {
    /// Puts an uploaded zip in the games folder and swaps it in for the disc or installer copy.
    pub async fn finish_prepared(
        &self,
        game_id: &str,
        title: &str,
        temp: &Path,
        raw_version: Option<&str>,
    ) -> Result<GameDetail, AppError> {
        let result = async {
            if size_of(temp).await.unwrap_or(0) == 0 {
                return Err(AppError::BadRequest("The upload was empty".into()));
            }
            let version = raw_version.map(|v| {
                let v = v.trim();
                match v.as_bytes().first() {
                    Some(b'v' | b'V') => v[1..].to_string(),
                    _ => v.to_string(),
                }
            });
            let base = safe_folder_name(&match version.filter(|v| !v.is_empty()) {
                Some(v) => format!("{title} v{v}"),
                None => title.to_string(),
            });
            let games_dir = self.library.games_dir().to_path_buf();
            // A name that's taken (say, by a zip a failed earlier try left behind) gets a number.
            let mut name = format!("{base}.zip");
            let mut n = 2;
            while tokio::fs::metadata(games_dir.join(&name)).await.is_ok() {
                name = format!("{base} ({n}).zip");
                n += 1;
            }
            let target = games_dir.join(&name);
            tokio::fs::rename(temp, &target)
                .await
                .map_err(|e| AppError::BadRequest(write_problem(&e)))?;
            match self.replace_game(game_id, &name).await {
                Ok(g) => Ok(g),
                Err(e) => {
                    // Don't leave the zip behind as a second copy of the game.
                    let _ = tokio::fs::remove_file(&target).await;
                    Err(AppError::status(
                        500,
                        format!("The upload arrived but the original couldn't be moved to .replaced: {e}"),
                    ))
                }
            }
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(temp).await;
        }
        result
    }

    /// Swaps a game for a new copy (the zipped install made from a disc image or installer).
    /// The new file is already in the games folder; the old one moves to .replaced/ and its
    /// metadata, overrides, play history and saves carry over to the new id.
    pub async fn replace_game(&self, old_id: &str, new_source: &str) -> Result<GameDetail, String> {
        let old = self.library.scanned(old_id).ok_or("Unknown game")?;
        let new_id = game_id_for(new_source);
        let games_dir = self.library.games_dir().to_path_buf();
        let replaced = games_dir.join(".replaced");
        tokio::fs::create_dir_all(&replaced)
            .await
            .map_err(|e| write_problem(&e))?;
        let from = entry_path(&games_dir, &old.source).ok_or("Unknown game")?;
        tokio::fs::rename(&from, replaced.join(parked_name(&old.source)))
            .await
            .map_err(|e| write_problem(&e))?;
        let (old_id, nid, src) = (old_id.to_string(), new_id.clone(), new_source.to_string());
        self.with_db(move |c, _| {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO games (id, source, added_at, title_override, kid_safe_override, controller_override, cover_override, background_override, save_path, kind_override, base_game_override, together_override)
                 SELECT ?1, ?2, added_at, title_override, kid_safe_override, controller_override, cover_override, background_override, save_path, kind_override, base_game_override, together_override FROM games WHERE id = ?3
                 ON CONFLICT(id) DO NOTHING",
                rusqlite::params![nid, src, old_id],
            )?;
            for table in ["metadata", "metadata_attempts", "user_games", "saves", "play_sessions", "shelf_games"] {
                tx.execute(&format!("UPDATE OR IGNORE {table} SET game_id = ?1 WHERE game_id = ?2"), [&nid, &old_id])?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
        .map_err(|e| e.message())?;
        self.rescan().await.map_err(|e| e.message())?;
        self.with_db(move |c, lib| Ok(lib.get(c, &new_id)?))
            .await
            .map_err(|e| e.message())?
            .ok_or_else(|| format!("{new_source} didn't show up in the library after the upload"))
    }

    /// Moves entries out of the library into .replaced/ (kept, like a replaced original), then
    /// rescans. Answers the sources that moved.
    pub async fn retire(&self, ids: &[String]) -> std::io::Result<Vec<String>> {
        let games_dir = self.library.games_dir().to_path_buf();
        let replaced = games_dir.join(".replaced");
        tokio::fs::create_dir_all(&replaced).await?;
        let mut moved = Vec::new();
        for id in ids {
            let Some(g) = self.library.scanned(id) else { continue };
            let Some(full) = entry_path(&games_dir, &g.source) else {
                continue;
            };
            tokio::fs::rename(&full, replaced.join(parked_name(&g.source))).await?;
            moved.push(g.source);
        }
        if !moved.is_empty() {
            self.rescan().await.map_err(|e| std::io::Error::other(e.message()))?;
        }
        Ok(moved)
    }

    /// Admin: takes a game out of the library. Its files move to .deleted/ in the games folder,
    /// or are removed for good with `permanent`. Its settings, artwork and saves stay in the
    /// database, so moving the files back brings the game back as it was.
    pub async fn delete_game(&self, id: &str, permanent: bool) -> std::io::Result<()> {
        let unknown = || std::io::Error::other("Unknown game");
        let game = self.library.scanned(id).ok_or_else(unknown)?;
        let games_dir = self.library.games_dir().to_path_buf();
        let full = entry_path(&games_dir, &game.source).ok_or_else(unknown)?;
        if permanent {
            let removed = match tokio::fs::metadata(&full).await {
                Ok(m) if m.is_dir() => tokio::fs::remove_dir_all(&full).await,
                Ok(_) => tokio::fs::remove_file(&full).await,
                Err(_) => Ok(()),
            };
            removed?;
        } else {
            let deleted = games_dir.join(".deleted");
            tokio::fs::create_dir_all(&deleted).await?;
            tokio::fs::rename(&full, deleted.join(parked_name(&game.source))).await?;
        }
        self.rescan().await.map_err(|e| std::io::Error::other(e.message()))
    }

    /// Puts a PC's shared DLC in the games folder's DLC folder as "<Game> DLC - <names>.zip" and
    /// matches it to its game, so every PC with the game gets Add to game.
    pub async fn finish_dlc(
        &self,
        game_id: &str,
        title: &str,
        names: &[String],
        temp: &Path,
    ) -> Result<GameDetail, AppError> {
        let result = async {
            let io = |e: std::io::Error| AppError::BadRequest(write_problem(&e));
            if size_of(temp).await.unwrap_or(0) == 0 {
                return Err(AppError::BadRequest("The upload was empty".into()));
            }
            let games_dir = self.library.games_dir().to_path_buf();
            let mut folder = None;
            let mut rd = tokio::fs::read_dir(&games_dir).await.map_err(io)?;
            while let Some(e) = rd.next_entry().await.map_err(io)? {
                let name = e.file_name().to_string_lossy().into_owned();
                if e.file_type().await.is_ok_and(|t| t.is_dir()) && DLC_FOLDERS.is_match(&name).unwrap_or(false) {
                    folder = Some(name);
                    break;
                }
            }
            let folder = folder.unwrap_or_else(|| "DLC".into());
            tokio::fs::create_dir_all(games_dir.join(&folder)).await.map_err(io)?;
            let list = names.join(", ");
            let list = if list.chars().count() > 120 {
                format!("{}...", list.chars().take(117).collect::<String>())
            } else {
                list
            };
            let base = safe_folder_name(&format!("{title} DLC - {list}"));
            let mut name = format!("{base}.zip");
            let mut n = 2;
            while tokio::fs::metadata(games_dir.join(&folder).join(&name)).await.is_ok() {
                name = format!("{base} ({n}).zip");
                n += 1;
            }
            tokio::fs::rename(temp, games_dir.join(&folder).join(&name))
                .await
                .map_err(io)?;
            let source = format!("{folder}/{name}");
            self.rescan().await?;
            let id = game_id_for(&source);
            let (gid, base_id) = (id.clone(), game_id.to_string());
            self.with_db(move |c, lib| {
                if lib.scanned(&gid).is_none() {
                    return Err(AppError::status(
                        500,
                        format!("{source} didn't show up in the library after the upload"),
                    ));
                }
                // Named after the game, but the match is made sure of rather than left to the name.
                lib.set_package(
                    c,
                    &gid,
                    &PackageUpdate {
                        kind: Some(Some(PackageKind::Dlc)),
                        base_game_id: Some(Some(base_id)),
                        setup: None,
                    },
                )
                .map_err(AppError::BadRequest)?;
                lib.get(c, &gid)?.ok_or_else(game_not_found)
            })
            .await
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(temp).await;
        }
        result
    }
}

/// `DELETE /api/games/{id}`: files go to .deleted/ in the games folder unless ?permanent=true.
pub async fn delete_game(
    State(state): State<AppState>,
    _: Admin,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, AppError> {
    if state.library.scanned(&id).is_none() {
        return Err(game_not_found());
    }
    let permanent = q.get("permanent").is_some_and(|v| v == "true");
    state
        .delete_game(&id, permanent)
        .await
        .map_err(|e| AppError::status(500, format!("Couldn't delete the game's files: {}", write_problem(&e))))?;
    Ok(Json(json!({ "deleted": id })))
}

fn from_name(p: &Principal) -> String {
    p.user
        .as_ref()
        .map(|u| u.display_name.clone())
        .unwrap_or_else(|| "An admin".into())
}

fn body_str(body: &Option<Json<Value>>, key: &str) -> String {
    js_string(body.as_ref().and_then(|b| b.get(key)))
}

#[derive(Serialize)]
struct DlcList {
    candidates: Vec<DlcCandidate>,
    jobs: Vec<DlcShareJob>,
}

/// Games with DLC on a PC that the server doesn't have, and shares under way.
async fn dlc_list(State(state): State<AppState>, _: Admin) -> Result<Json<DlcList>, AppError> {
    let s = state.clone();
    let candidates = state
        .with_db(move |c, lib| Ok(s.pc_uploads.dlc_candidates(c, lib)?))
        .await?;
    Ok(Json(DlcList {
        candidates,
        jobs: state.pc_uploads.dlc_jobs(),
    }))
}

/// Ask a PC to zip the files its DLC added to the game and upload them as a DLC package.
async fn share_dlc(
    State(state): State<AppState>,
    Admin(p): Admin,
    UrlPath(id): UrlPath<String>,
    body: Option<Json<Value>>,
) -> Result<Json<DlcShareJob>, AppError> {
    let device = body_str(&body, "device");
    let from = from_name(&p);
    let s = state.clone();
    state
        .with_db(move |c, lib| {
            s.pc_uploads
                .start_dlc(c, lib, &s.presence, &id, &device, &from)
                .map_err(AppError::BadRequest)
        })
        .await
        .map(Json)
}

/// The PC couldn't do it; the ticket itself says which share.
async fn dlc_fail(
    State(state): State<AppState>,
    _: Principal,
    UrlPath(ticket): UrlPath<String>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    state.pc_uploads.fail_dlc(&ticket, &body_str(&body, "message"));
    Json(json!({ "ok": true }))
}

#[derive(Serialize)]
struct RefreshList {
    candidates: Vec<RefreshCandidate>,
    jobs: Vec<RefreshJob>,
}

/// Games a PC has a newer copy of, and refreshes under way.
async fn refresh_list(State(state): State<AppState>, _: Admin) -> Result<Json<RefreshList>, AppError> {
    let s = state.clone();
    let candidates = state
        .with_db(move |c, lib| Ok(s.pc_uploads.refresh_candidates(c, lib)?))
        .await?;
    Ok(Json(RefreshList {
        candidates,
        jobs: state.pc_uploads.refresh_jobs(),
    }))
}

/// Ask a PC to zip its copy of the game and upload it as the library copy.
async fn refresh_start(
    State(state): State<AppState>,
    Admin(p): Admin,
    UrlPath(id): UrlPath<String>,
    body: Option<Json<Value>>,
) -> Result<Json<RefreshJob>, AppError> {
    let device = body_str(&body, "device");
    let version = body
        .as_ref()
        .and_then(|b| b.get("version"))
        .and_then(Value::as_str)
        .map(String::from);
    let from = from_name(&p);
    let s = state.clone();
    state
        .with_db(move |c, lib| {
            s.pc_uploads
                .start_refresh(c, lib, &s.presence, &id, &device, &from, version.as_deref())
                .map_err(AppError::BadRequest)
        })
        .await
        .map(Json)
}

/// The PC couldn't do it; the ticket itself says which refresh.
async fn refresh_fail(
    State(state): State<AppState>,
    _: Principal,
    UrlPath(ticket): UrlPath<String>,
    body: Option<Json<Value>>,
) -> Json<Value> {
    state.pc_uploads.fail_refresh(&ticket, &body_str(&body, "message"));
    Json(json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_ids_and_entry_paths() {
        assert!(is_upload_id("upload-1234"));
        assert!(!is_upload_id("x"));
        assert!(!is_upload_id("../../etc/passwd"));
        let root = Path::new("/games");
        assert!(entry_path(root, "Updates/a.zip").is_some());
        assert!(entry_path(root, "../a").is_none());
        assert!(entry_path(root, "/etc").is_none());
    }
}
