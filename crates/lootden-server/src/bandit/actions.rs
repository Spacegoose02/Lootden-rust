//! Things Bandit can offer to do: send a game to a PC, wake a PC, make a shelf. He never does
//! them himself. His answer ends with an `[[action {...}]]` line, the app shows it as a button,
//! and only when the person presses it does the browser call `POST /api/helper/action`. That runs
//! with the person's own permissions, the same checks as doing it by hand. Port of the TS
//! `helper/actions.ts`.

use std::collections::{HashMap, HashSet};

use lootden_shared::PackageKind;
use lootden_shared::helper::HELPER_NAME;
use lootden_shared::organize::{SmartRules, clean_smart_rules, slice_utf16};
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::http::AppError;
use crate::library::{GameQuery, Library};
use crate::presence::{self, Presence, ToPc};
use crate::shelves;
use crate::users::UserRecord;

#[derive(Debug, Clone, PartialEq)]
pub enum HelperAction {
    Install {
        game_id: String,
        pc: String,
    },
    Wake {
        pc: String,
    },
    Shelf {
        name: String,
        emoji: Option<String>,
        game_ids: Option<Vec<String>>,
        rules: Option<Box<SmartRules>>,
        household: bool,
    },
}

pub const ACTION_PROMPT: &str = r#"You can also offer to do things in LootDen for them. You never do them yourself: you offer, and LootDen shows a button they press to go ahead. To offer one, end your answer with exactly one line like this (JSON on one line, nothing after it):
[[action {"type":"install","gameId":"<id>","pc":"<PC name>"}]]   send a game to a PC to download and install
[[action {"type":"wake","pc":"<PC name>"}]]   switch a PC on (Wake-on-LAN)
[[action {"type":"shelf","name":"<name>","emoji":"<one emoji>","gameIds":["<id>",...]}]]   a shelf with these games
[[action {"type":"shelf","name":"<name>","rules":{...}}]]   a smart shelf that fills itself; rules can have genres (list), platform, tags (list), played (true/false), installed (true/false), together (true for co-op/party games), kidSafe, minRating (0-100), fromYear, toYear, addedDays, search, sort (title/added/rating/release/random), limit
Only use PC names from the house list below, and only game ids that search_library gave you. Say in words what the button will do, ask if they'd like it, and never say it's done. Offer at most one action per answer, and only when they ask for something to be done."#;

/// Most games one library search returns to the AI.
pub const MAX_RESULTS: usize = 25;

/// What the AI may ask search_library for. Every field is optional; all of them narrow the list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LibrarySearch {
    pub query: Option<String>,
    pub genre: Option<String>,
    pub platform: Option<String>,
    pub together: Option<bool>,
    pub installed_on: Option<String>,
    /// title, added, release or rating.
    pub sort: Option<String>,
    pub limit: Option<usize>,
}

pub const LIBRARY_TOOL_NAME: &str = "search_library";

/// The search_library tool's description, for Bandit's API calls and the MCP endpoint.
pub fn library_tool_description() -> String {
    format!(
        "Searches the family's LootDen game library and returns matching games, one per line: id | title | platform | genres | release year | rating (0-100) | ways to play together | PCs it's installed on. \
         Use it before recommending or offering to install a game, to find what the family actually has and the game's id. Call it with no fields for a sample of the newest games. \
         Returns at most {MAX_RESULTS} games per call and says how many matched, so narrow the search (genre, together, platform) rather than paging."
    )
}

/// The tool's input schema (JSON Schema), as TS `LIBRARY_TOOL.input_schema`.
pub fn library_tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "query": { "type": "string", "description": "Words in the title, e.g. \"zelda\"" },
            "genre": { "type": "string", "description": "One genre, e.g. \"Racing\", \"Platform\", \"Puzzle\"" },
            "platform": { "type": "string", "description": "\"pc\", \"emulated\" (any console) or a console id such as \"snes\" or \"ps2\"" },
            "together": { "type": "boolean", "description": "true for games people can play together (co-op, split screen, party)" },
            "installedOn": { "type": "string", "description": "Only games installed on this PC (a name from the PC list)" },
            "sort": { "type": "string", "enum": ["title", "added", "release", "rating"], "description": "Order; the default is newest added first" },
            "limit": { "type": "integer", "minimum": 1, "maximum": MAX_RESULTS },
        },
        "additionalProperties": false,
    })
}

/// `Number(v)` for the values JSON can carry; None where JavaScript gives NaN.
fn js_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() { Some(0.0) } else { t.parse().ok() }
        }
        _ => None,
    }
}

/// The tool's input, checked: it came from the AI, so nothing is trusted. Errs on a wrong type.
pub fn clean_library_search(raw: &Value) -> Result<LibrarySearch, String> {
    let Some(r) = raw.as_object() else {
        return Err("search_library takes an object".into());
    };
    let mut out = LibrarySearch::default();
    for k in ["query", "genre", "platform", "installedOn"] {
        let v = match r.get(k) {
            None | Some(Value::Null) => continue,
            Some(Value::String(s)) if s.is_empty() => continue,
            Some(Value::String(s)) => slice_utf16(s.trim(), 100),
            Some(_) => return Err(format!("{k} is text")),
        };
        match k {
            "query" => out.query = Some(v),
            "genre" => out.genre = Some(v),
            "platform" => out.platform = Some(v),
            _ => out.installed_on = Some(v),
        }
    }
    match r.get("together") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(b)) => out.together = Some(*b),
        Some(_) => return Err("together is true or false".into()),
    }
    match r.get("sort") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if ["title", "added", "release", "rating"].contains(&s.as_str()) => {
            out.sort = Some(s.clone())
        }
        Some(_) => return Err("sort is title, added, release or rating".into()),
    }
    match r.get("limit") {
        None | Some(Value::Null) => {}
        Some(v) => match js_number(v).filter(|n| n.fract() == 0.0 && *n >= 1.0) {
            Some(n) => out.limit = Some((n.min(MAX_RESULTS as f64)) as usize),
            None => return Err(format!("limit is a whole number from 1 to {MAX_RESULTS}")),
        },
    }
    Ok(out)
}

/// Which PCs have each game installed (by game id).
fn installed_on(c: &Connection) -> rusqlite::Result<HashMap<String, Vec<String>>> {
    let mut installed: HashMap<String, Vec<String>> = HashMap::new();
    for (pc, _, copies) in presence::copies_by_pc(c)? {
        for copy in copies {
            installed.entry(copy.game_id).or_default().push(pc.clone());
        }
    }
    Ok(installed)
}

/// Runs search_library for this person: kid profiles only find kid-safe games.
pub fn search_library(
    c: &Connection,
    lib: &Library,
    user: &UserRecord,
    search: &LibrarySearch,
) -> rusqlite::Result<String> {
    let installed = installed_on(c)?;
    let sort = search.sort.clone().unwrap_or_else(|| "added".into());
    let query = GameQuery {
        kid_safe: user.kid_mode,
        search: search.query.clone().filter(|q| !q.is_empty()),
        genre: search.genre.clone().filter(|g| !g.is_empty()),
        platform: search.platform.clone().filter(|p| !p.is_empty()),
        desc: sort != "title",
        sort: Some(sort),
        ..Default::default()
    };
    let mut games = lib.list(c, &query)?;
    if search.together == Some(true) {
        games.retain(|g| !g.together.is_empty());
    }
    if let Some(pc) = search.installed_on.as_ref().filter(|p| !p.is_empty()) {
        let pc = pc.to_lowercase();
        games.retain(|g| {
            installed
                .get(&g.id)
                .is_some_and(|on| on.iter().any(|d| d.to_lowercase() == pc))
        });
    }
    if games.is_empty() {
        return Ok("No games in the library match that. Try fewer or broader filters.".into());
    }
    let shown = &games[..games.len().min(search.limit.unwrap_or(MAX_RESULTS))];
    let dash = |s: String| if s.is_empty() { "-".to_string() } else { s };
    let lines: Vec<String> = shown
        .iter()
        .map(|g| {
            [
                g.id.clone(),
                g.title.clone(),
                g.platform.clone(),
                dash(g.genres.join(", ")),
                g.release_year.map_or("-".into(), |y| y.to_string()),
                g.rating.map_or("-".into(), |r| r.to_string()),
                dash(g.together.join(", ")),
                dash(installed.get(&g.id).map(|on| on.join(", ")).unwrap_or_default()),
            ]
            .join(" | ")
        })
        .collect();
    let n = games.len();
    let showing = if n > shown.len() {
        format!(", showing {}", shown.len())
    } else {
        String::new()
    };
    Ok(format!(
        "{n} game{} matched{showing}:\n{}",
        if n == 1 { "" } else { "s" },
        lines.join("\n")
    ))
}

/// What the house has, for the prompt: the PCs, and how to find games (the library is a tool,
/// not a list).
pub fn house_context(
    c: &Connection,
    lib: &Library,
    presence: &Presence,
    user: &UserRecord,
) -> rusqlite::Result<String> {
    let count = lib
        .list(
            c,
            &GameQuery {
                kid_safe: user.kid_mode,
                ..Default::default()
            },
        )?
        .len();
    let pcs: Vec<String> = presence
        .pcs(c)?
        .iter()
        .map(|pc| {
            let who = pc
                .last_user
                .as_ref()
                .map(|u| format!(", used by {u}"))
                .unwrap_or_default();
            let now = pc
                .playing
                .first()
                .map(|p| format!(", {} is playing {}", p.name, p.title))
                .unwrap_or_default();
            format!("{}: {}{who}{now}", pc.name, if pc.online { "on" } else { "off" })
        })
        .collect();
    let pcs = if pcs.is_empty() {
        "(none yet: the LootDen app hasn't run on any PC)".to_string()
    } else {
        pcs.join("\n")
    };
    Ok([
        ACTION_PROMPT.to_string(),
        format!("The family's PCs:\n{pcs}"),
        format!(
            "The game library has {count} game{}. Use search_library to see what's in it before you recommend, name or offer to install one of the family's games.",
            if count == 1 { "" } else { "s" }
        ),
    ]
    .join("\n\n"))
}

fn text(v: Option<&Value>, max: usize) -> String {
    v.and_then(Value::as_str)
        .map(|s| slice_utf16(s.trim(), max))
        .unwrap_or_default()
}

fn bad(msg: impl Into<String>) -> AppError {
    AppError::BadRequest(msg.into())
}

/// Checks an action from the browser (it came from the AI, so nothing is trusted).
pub fn clean_action(raw: Option<&Value>) -> Result<HelperAction, AppError> {
    let a = raw.filter(|v| v.is_object()).cloned().unwrap_or_else(|| json!({}));
    match a.get("type").and_then(Value::as_str) {
        Some("install") => {
            let (game_id, pc) = (text(a.get("gameId"), 300), text(a.get("pc"), 100));
            if game_id.is_empty() || pc.is_empty() {
                return Err(bad("Which game, and which PC?"));
            }
            Ok(HelperAction::Install { game_id, pc })
        }
        Some("wake") => {
            let pc = text(a.get("pc"), 100);
            if pc.is_empty() {
                return Err(bad("Which PC?"));
            }
            Ok(HelperAction::Wake { pc })
        }
        Some("shelf") => {
            let name = text(a.get("name"), 60);
            if name.is_empty() {
                return Err(bad("Give the shelf a name"));
            }
            let game_ids = a.get("gameIds").and_then(Value::as_array).map(|list| {
                let mut seen = HashSet::new();
                list.iter()
                    .map(|x| text(Some(x), 300))
                    .filter(|x| !x.is_empty() && seen.insert(x.clone()))
                    .take(200)
                    .collect::<Vec<_>>()
            });
            let rules = clean_smart_rules(a.get("rules").unwrap_or(&Value::Null)).map(Box::new);
            if rules.is_none() && game_ids.as_ref().is_none_or(Vec::is_empty) {
                return Err(bad("The shelf needs games or rules"));
            }
            let emoji = text(a.get("emoji"), 8);
            Ok(HelperAction::Shelf {
                name,
                emoji: (!emoji.is_empty()).then_some(emoji),
                game_ids: if rules.is_some() { None } else { game_ids },
                rules,
                household: a.get("household") == Some(&Value::Bool(true)),
            })
        }
        _ => Err(bad(format!("{HELPER_NAME} can't do that yet"))),
    }
}

/// What happened, in words, and where to look.
pub struct ActionDone {
    pub text: String,
    pub link: Option<String>,
}

/// Runs an action the person said yes to, with their own permissions. Returns what happened, in words.
pub fn run_action(
    c: &Connection,
    lib: &Library,
    presence: &Presence,
    user: &UserRecord,
    admin: bool,
    action: HelperAction,
) -> Result<ActionDone, AppError> {
    let pc_ok = |pc: &str| -> Result<(), AppError> {
        if !presence.pcs(c)?.iter().any(|p| p.name == pc) {
            return Err(bad(format!("LootDen doesn't know a PC called {pc}")));
        }
        if !admin && presence::last_user_of(c, pc)? != Some(user.id) {
            return Err(bad("You can do that on PCs you use. Ask a grown-up for the others."));
        }
        Ok(())
    };
    match action {
        HelperAction::Install { game_id, pc } => {
            pc_ok(&pc)?;
            let game = lib
                .get(c, &game_id)?
                .filter(|g| !user.kid_mode || g.summary.kid_safe == Some(true))
                .ok_or_else(|| bad("That game isn't in the library"))?;
            if game.summary.kind != PackageKind::Game {
                return Err(bad("Updates and DLC are applied from the Updates page"));
            }
            let title = game.summary.title.clone();
            presence.send(
                c,
                &pc,
                &user.display_name,
                ToPc::Install {
                    game_id: game.summary.id.clone(),
                    title: title.clone(),
                },
            )?;
            let on = presence.pcs(c)?.iter().find(|p| p.name == pc).is_some_and(|p| p.online);
            Ok(ActionDone {
                text: if on {
                    format!("{title} is on its way to {pc}.")
                } else {
                    format!("{title} will install on {pc} when it next comes on.")
                },
                link: Some(format!("/games/{}", game.summary.id)),
            })
        }
        HelperAction::Wake { pc } => {
            pc_ok(&pc)?;
            presence.wake_pc(c, &pc)?;
            Ok(ActionDone {
                text: format!("Sent {pc} the wake-up signal. It should be on in a minute."),
                link: None,
            })
        }
        HelperAction::Shelf {
            name,
            emoji,
            game_ids,
            rules,
            household,
        } => {
            let smart = rules.is_some();
            let body = json!({
                "name": name,
                "emoji": emoji,
                "household": household && admin,
                "rules": rules,
            });
            let id = shelves::create(c, user.id, admin, &body)?;
            let mut added = 0;
            for game_id in game_ids.unwrap_or_default() {
                let ok = lib
                    .get(c, &game_id)?
                    .is_some_and(|g| !user.kid_mode || g.summary.kid_safe == Some(true));
                if !ok {
                    continue;
                }
                shelves::put_game(c, lib, id, user.id, admin, user.kid_mode, &game_id)?;
                added += 1;
            }
            Ok(ActionDone {
                text: if smart {
                    format!("Made the smart shelf \"{name}\". It fills itself as games match.")
                } else {
                    format!(
                        "Made the shelf \"{name}\" with {added} game{}.",
                        if added == 1 { "" } else { "s" }
                    )
                },
                link: Some("/library".into()),
            })
        }
    }
}
