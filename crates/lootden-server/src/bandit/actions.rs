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
Only use game ids and PC names from the house list below. Say in words what the button will do, ask if they'd like it, and never say it's done. Offer at most one action per answer, and only when they ask for something to be done."#;

const MAX_GAMES: usize = 500;

/// What the house has, for the prompt: games with ids, which PCs have them, and the PCs.
pub fn house_context(
    c: &Connection,
    lib: &Library,
    presence: &Presence,
    user: &UserRecord,
) -> rusqlite::Result<String> {
    let mut installed: HashMap<String, Vec<String>> = HashMap::new();
    for (pc, _, copies) in presence::copies_by_pc(c)? {
        for copy in copies {
            installed.entry(copy.game_id).or_default().push(pc.clone());
        }
    }
    let query = GameQuery {
        kid_safe: user.kid_mode,
        ..Default::default()
    };
    let mut games = lib.list(c, &query)?;
    games.truncate(MAX_GAMES);
    let lines: Vec<String> = games
        .iter()
        .map(|g| {
            let mut bits = vec![g.id.clone(), g.title.clone()];
            if g.platform != "pc" {
                bits.push(g.platform.clone());
            }
            if !g.together.is_empty() {
                bits.push(format!("together: {}", g.together.join(", ")));
            }
            if let Some(on) = installed.get(&g.id).filter(|on| !on.is_empty()) {
                bits.push(format!("installed on: {}", on.join(", ")));
            }
            bits.join(" | ")
        })
        .collect();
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
    let lines = if lines.is_empty() {
        "(empty)".to_string()
    } else {
        lines.join("\n")
    };
    let first = if games.len() == MAX_GAMES {
        format!(", the first {MAX_GAMES}")
    } else {
        String::new()
    };
    Ok([
        ACTION_PROMPT.to_string(),
        format!("The family's PCs:\n{pcs}"),
        format!(
            "The game library (id | title | platform | ways to play together | PCs it's installed on){first}:\n{lines}"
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
