//! The heartbeat the desktop app sends too (`POST /api/me/presence`), from the TS Android app's
//! `Presence.kt`: what's playing here for Playing now and parents' limits, this handheld on the
//! PCs page, and what the server sends back (a parent's message, a request to stop, a game sent
//! to this handheld).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// A game playing on the handheld.
#[derive(Debug, Clone, PartialEq)]
pub struct Playing {
    pub game_id: String,
    pub title: String,
    pub started_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disk {
    pub path: String,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

/// The request body, as the TS Android app sent it.
pub fn body(
    device: &str,
    version: &str,
    playing: Option<&Playing>,
    addresses: &[String],
    disks: &[Disk],
    moonlight: bool,
) -> Value {
    let playing: Vec<Value> = playing
        .map(|p| json!({ "gameId": p.game_id, "title": p.title, "source": "emulated", "startedAt": p.started_at }))
        .into_iter()
        .collect();
    json!({
        "device": device,
        "playing": playing,
        "pc": {
            "platform": "android",
            "appVersion": version,
            "addresses": addresses,
            "disks": disks,
            "moonlight": moonlight,
            "sunshine": false,
        },
    })
}

/// Something the server asks of this handheld.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Command {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub game_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
}

/// What to do about a command.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Show a message (title, text).
    Notice(String, String),
    /// Install a game someone sent here, then say so.
    Install {
        game_id: String,
        title: String,
        from: String,
    },
}

/// The server's answer: the commands to act on, and seconds until the next beat (10 to 300).
pub fn read_answer(answer: &Value) -> (Vec<Command>, u64) {
    let next = answer
        .get("nextInSeconds")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(10, 300);
    let commands = answer
        .get("commands")
        .and_then(|c| serde_json::from_value(c.clone()).ok())
        .unwrap_or_default();
    (commands, next)
}

/// Turns a command into what the app does, in the TS app's words. `installed` says whether
/// the game is on the handheld already (a sent game then needs nothing).
pub fn act(cmd: &Command, installed: impl Fn(&str) -> bool) -> Option<Action> {
    let from = cmd
        .from
        .clone()
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| "Someone".into());
    let text = cmd.text.clone().unwrap_or_default();
    match cmd.kind.as_str() {
        "message" => Some(Action::Notice(format!("Message from {from}"), text)),
        "close" => Some(Action::Notice(
            format!("{from} asks you to stop playing"),
            format!("{text} Save your game and close the emulator.")
                .trim()
                .to_string(),
        )),
        "install" => {
            let game_id = cmd.game_id.clone().filter(|g| !g.is_empty())?;
            if installed(&game_id) {
                return None;
            }
            Some(Action::Install {
                game_id,
                title: cmd.title.clone().unwrap_or_else(|| "A game".into()),
                from,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_says_what_plays_here() {
        let p = Playing {
            game_id: "abc".into(),
            title: "Zelda".into(),
            started_at: "2026-12-21T10:00:00.000Z".into(),
        };
        let disks = [Disk {
            path: "/storage/emulated/0".into(),
            free_bytes: 10,
            total_bytes: 20,
        }];
        let b = body("Retroid", "0.1.0", Some(&p), &["192.168.1.9".into()], &disks, true);
        assert_eq!(b["playing"][0]["source"], "emulated");
        assert_eq!(b["pc"]["platform"], "android");
        assert_eq!(b["pc"]["disks"][0]["freeBytes"], 10);
        assert_eq!(body("R", "v", None, &[], &[], false)["playing"], json!([]));
    }

    #[test]
    fn commands_become_notices_and_installs() {
        let (cmds, next) = read_answer(&json!({
            "nextInSeconds": 5,
            "commands": [
                { "id": "1", "kind": "message", "from": "Mum", "text": "Dinner!" },
                { "id": "2", "kind": "close", "from": "", "text": "Bedtime." },
                { "id": "3", "kind": "install", "from": "Dad", "gameId": "g1", "title": "Mario" },
                { "id": "4", "kind": "install", "gameId": "g2" },
                { "id": "5", "kind": "dance" },
            ],
        }));
        assert_eq!(next, 10);
        let none = |_: &str| false;
        assert_eq!(
            act(&cmds[0], none),
            Some(Action::Notice("Message from Mum".into(), "Dinner!".into()))
        );
        assert_eq!(
            act(&cmds[1], none),
            Some(Action::Notice(
                "Someone asks you to stop playing".into(),
                "Bedtime. Save your game and close the emulator.".into()
            ))
        );
        assert_eq!(
            act(&cmds[2], none),
            Some(Action::Install {
                game_id: "g1".into(),
                title: "Mario".into(),
                from: "Dad".into()
            })
        );
        assert_eq!(act(&cmds[3], |g| g == "g2"), None);
        assert_eq!(act(&cmds[4], none), None);
        assert_eq!(read_answer(&json!({})).1, 30);
    }
}
