//! LootDen as an MCP server: AI apps (Claude Desktop, Claude Code, Home Assistant's assistant)
//! can search the family's library, see the PCs and send a game to a PC, as the person whose API
//! token they use, with that person's permissions and kid-safe filter. Port of the TS
//! `mcp/server.ts` and `routes/mcp.ts` (TS #240).
//!
//! It speaks MCP's Streamable HTTP transport in its simplest form: stateless, one JSON-RPC
//! request per POST, a JSON reply, no server-sent events. That's all these tools need.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use lootden_shared::helper::HELPER_NAME;
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::AppState;
use crate::bandit::actions::{
    LIBRARY_TOOL_NAME, clean_action, clean_library_search, library_tool_description, library_tool_schema, run_action,
    search_library,
};
use crate::http::{AppError, Body, MaybePrincipal};
use crate::presence;
use crate::users::UserRecord;

/// Newest first; a client asking for one of these gets it, anything else gets the newest.
pub const MCP_PROTOCOL_VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

const INSTRUCTIONS_TAIL: &str = "is LootDen's own helper; you are a separate assistant.";

fn instructions() -> String {
    format!(
        "LootDen is this family's self-hosted game library. Use search_library to find games (and their ids) before talking about what the family has, game_details for one game, and household_status for the PCs. send_to_pc and wake_pc act on real PCs in the house: say what you're about to do and check with the person first. {HELPER_NAME} {INSTRUCTIONS_TAIL}"
    )
}

/// Who is calling: the token's person, and whether they are an admin.
#[derive(Clone)]
pub struct McpCaller {
    pub user: UserRecord,
    pub admin: bool,
}

/// The tools, in the order `tools/list` gives them.
fn tools() -> Vec<Value> {
    let read_only = json!({ "readOnlyHint": true, "openWorldHint": false });
    let acts =
        json!({ "readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false });
    vec![
        json!({
            "name": LIBRARY_TOOL_NAME,
            "title": "Search the game library",
            "description": library_tool_description(),
            "inputSchema": library_tool_schema(),
            "annotations": read_only,
        }),
        json!({
            "name": "game_details",
            "title": "A game's details",
            "description": "One game from the library by id (from search_library): what it's about, genres, modes, age suitability, size, versions, and which PCs have it installed.",
            "inputSchema": { "type": "object", "properties": { "gameId": { "type": "string", "description": "The game's id from search_library" } }, "required": ["gameId"], "additionalProperties": false },
            "annotations": read_only,
        }),
        json!({
            "name": "household_status",
            "title": "The family's PCs",
            "description": "The family's PCs: which are on, who used each last, and what's being played on them right now.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "annotations": read_only,
        }),
        json!({
            "name": "send_to_pc",
            "title": "Install a game on a PC",
            "description": "Sends a game to one of the family's PCs to download and install (Send to PC). It starts when the PC's LootDen app is running. Only for PCs the person uses, unless they're an admin. Confirm with the person first.",
            "inputSchema": {
                "type": "object",
                "properties": { "gameId": { "type": "string", "description": "The game's id from search_library" }, "pc": { "type": "string", "description": "The PC's name from household_status" } },
                "required": ["gameId", "pc"],
                "additionalProperties": false,
            },
            "annotations": acts,
        }),
        json!({
            "name": "wake_pc",
            "title": "Switch a PC on",
            "description": "Switches one of the family's PCs on with Wake-on-LAN. Only for PCs the person uses, unless they're an admin.",
            "inputSchema": { "type": "object", "properties": { "pc": { "type": "string", "description": "The PC's name from household_status" } }, "required": ["pc"], "additionalProperties": false },
            "annotations": acts,
        }),
    ]
}

/// One game for `game_details`, in the TS field order.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Details {
    id: String,
    title: String,
    platform: String,
    kind: lootden_shared::PackageKind,
    summary: Option<String>,
    genres: Vec<String>,
    modes: Vec<String>,
    themes: Vec<String>,
    release_year: Option<i32>,
    rating: Option<i64>,
    kid_safe: Option<bool>,
    controller_support: Option<lootden_shared::ControllerSupport>,
    together: Vec<String>,
    version: Option<String>,
    size_bytes: u64,
    installed_on: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PcStatus {
    name: String,
    online: bool,
    last_user: Option<String>,
    last_seen_at: String,
    playing: Vec<PcNow>,
}

#[derive(Serialize)]
struct PcNow {
    who: String,
    title: String,
    since: String,
}

fn required_text(v: Option<&Value>, what: &str) -> Result<String, String> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .ok_or_else(|| format!("{what} is required"))
}

fn pretty(v: &impl Serialize) -> Result<String, String> {
    serde_json::to_string_pretty(v).map_err(|e| e.to_string())
}

/// Database work for one tool, run on the database thread.
type DbJob = Box<dyn FnOnce(&rusqlite::Connection, &crate::library::Library) -> Result<String, String> + Send>;

/// Runs one tool; an Err is the words the model sees as a failed result.
async fn run_tool(state: &AppState, who: &McpCaller, name: &str, args: Value) -> Result<String, String> {
    let (user, admin) = (who.user.clone(), who.admin);
    let presence = state.presence.clone();
    let db = |f: DbJob| async move {
        state
            .with_db(move |c, lib| Ok(f(c, lib)))
            .await
            .map_err(|e| e.message())?
    };
    match name {
        LIBRARY_TOOL_NAME => {
            let search = clean_library_search(&args)?;
            db(Box::new(move |c, lib| {
                search_library(c, lib, &user, &search).map_err(|e| e.to_string())
            }))
            .await
        }
        "game_details" => {
            let id = required_text(args.get("gameId"), "gameId")?;
            db(Box::new(move |c, lib| {
                let g = lib
                    .get(c, &id)
                    .map_err(|e| e.to_string())?
                    .filter(|g| !user.kid_mode || g.summary.kid_safe == Some(true))
                    .ok_or("No game with that id; use search_library to find one")?;
                let installed_on = presence::copies_by_pc(c)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .filter(|(_, _, copies)| copies.iter().any(|x| x.game_id == g.summary.id))
                    .map(|(pc, _, _)| pc)
                    .collect();
                let s = g.summary;
                let m = g.metadata;
                pretty(&Details {
                    id: s.id,
                    title: s.title,
                    platform: s.platform,
                    kind: s.kind,
                    summary: m.as_ref().and_then(|m| m.summary.clone()),
                    genres: s.genres,
                    modes: m.as_ref().map(|m| m.game_modes.clone()).unwrap_or_default(),
                    themes: m.as_ref().map(|m| m.themes.clone()).unwrap_or_default(),
                    release_year: s.release_year,
                    rating: s.rating,
                    kid_safe: s.kid_safe,
                    controller_support: s.controller_support,
                    together: s.together,
                    version: s.version,
                    size_bytes: s.size_bytes,
                    installed_on,
                })
            }))
            .await
        }
        "household_status" => {
            db(Box::new(move |c, _| {
                let pcs: Vec<PcStatus> = presence
                    .pcs(c)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .map(|pc| PcStatus {
                        name: pc.name,
                        online: pc.online,
                        last_user: pc.last_user,
                        last_seen_at: pc.last_seen_at,
                        playing: pc
                            .playing
                            .into_iter()
                            .map(|p| PcNow {
                                who: p.name,
                                title: p.title,
                                since: p.started_at,
                            })
                            .collect(),
                    })
                    .collect();
                pretty(&json!({ "pcs": pcs }))
            }))
            .await
        }
        "send_to_pc" | "wake_pc" => {
            let action = if name == "send_to_pc" {
                json!({ "type": "install", "gameId": args.get("gameId"), "pc": args.get("pc") })
            } else {
                json!({ "type": "wake", "pc": args.get("pc") })
            };
            let action = clean_action(Some(&action)).map_err(|e| e.message())?;
            db(Box::new(move |c, lib| {
                run_action(c, lib, &presence, &user, admin, action)
                    .map(|done| done.text)
                    .map_err(|e| e.message())
            }))
            .await
        }
        _ => Err(format!("Unknown tool: {name}")),
    }
}

fn rpc_error(id: Option<&Value>, code: i64, message: impl Into<String>) -> Value {
    json!({ "jsonrpc": "2.0", "id": id.cloned().unwrap_or(Value::Null), "error": { "code": code, "message": message.into() } })
}

/// Answers one JSON-RPC message. None for a notification (nothing to send back). Tool failures
/// are results with isError, so the model sees what went wrong; protocol mistakes are JSON-RPC
/// errors.
pub async fn handle_mcp(state: &AppState, who: &McpCaller, message: &Value, version: &str) -> Option<Value> {
    let Some(m) = message.as_object() else {
        return Some(rpc_error(None, -32600, "Send one JSON-RPC request per POST"));
    };
    let id = m.get("id");
    let method = match (m.get("jsonrpc"), m.get("method")) {
        (Some(Value::String(v)), Some(Value::String(method))) if v == "2.0" => method.clone(),
        _ => return Some(rpc_error(id, -32600, "Not a JSON-RPC 2.0 request")),
    };
    // A notification has no id at all (null is an id).
    let id = id?.clone();
    let empty = Map::new();
    let params = m.get("params").and_then(Value::as_object).unwrap_or(&empty);
    let ok = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    match method.as_str() {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version_used = if MCP_PROTOCOL_VERSIONS.contains(&asked) {
                asked
            } else {
                MCP_PROTOCOL_VERSIONS[0]
            };
            ok(json!({
                "protocolVersion": version_used,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "lootden", "title": "LootDen", "version": version },
                "instructions": instructions(),
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({ "tools": tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            if !tools().iter().any(|t| t["name"] == name) {
                let shown = match params.get("name") {
                    None => "undefined".to_string(),
                    Some(Value::String(s)) => s.clone(),
                    Some(v) => v.to_string(),
                };
                return Some(rpc_error(Some(&id), -32602, format!("Unknown tool: {shown}")));
            }
            let args = params
                .get("arguments")
                .filter(|a| a.is_object() || a.is_array())
                .cloned()
                .unwrap_or_else(|| json!({}));
            match run_tool(state, who, name, args).await {
                Ok(text) => ok(json!({ "content": [{ "type": "text", "text": text }], "isError": false })),
                Err(text) => ok(json!({ "content": [{ "type": "text", "text": text }], "isError": true })),
            }
        }
        _ => Some(rpc_error(Some(&id), -32601, format!("Method not found: {method}"))),
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/mcp", post(mcp).get(not_here).delete(not_here))
}

/// POST /api/mcp: signs in like the rest of the API, normally with a personal API token from
/// Profile as "Authorization: Bearer ...".
async fn mcp(
    State(state): State<AppState>,
    MaybePrincipal(p): MaybePrincipal,
    headers: HeaderMap,
    Body(b): Body,
) -> Result<Response, AppError> {
    // A page on another site must not drive this with the person's cookie (MCP asks servers to
    // check Origin).
    if let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|o| !o.is_empty())
    {
        let host = url::Url::parse(origin)
            .ok()
            .and_then(|u| {
                u.host_str()
                    .map(|h| u.port().map_or(h.to_string(), |port| format!("{h}:{port}")))
            })
            .unwrap_or_default();
        if Some(host.as_str()) != headers.get(header::HOST).and_then(|v| v.to_str().ok()) {
            return Err(AppError::status(403, "Requests from other sites aren't allowed"));
        }
    }
    let p = p.ok_or_else(AppError::sign_in_first)?;
    let admin = p.is_admin();
    let user = p
        .user
        .ok_or_else(|| AppError::status(400, "The service token has no profile; use a personal account"))?;
    let who = McpCaller { user, admin };
    match handle_mcp(&state, &who, &b, env!("CARGO_PKG_VERSION")).await {
        Some(answer) => Ok(Json(answer).into_response()),
        None => Ok(StatusCode::ACCEPTED.into_response()),
    }
}

/// Stateless: no server-to-client stream and no sessions to end.
async fn not_here() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST")],
        Json(json!({ "error": "LootDen's MCP endpoint takes POST only" })),
    )
        .into_response()
}
