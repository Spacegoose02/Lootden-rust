//! Launch options for a game on one PC (TS `packages/shared/src/launch.ts`): extra ways to
//! start it (a mod launcher like SMAPI), each made of steps run in order with waits between
//! them, and steps run before the game starts and after it closes. Kept per PC in the desktop
//! app's settings, because paths differ from PC to PC.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One step: start a program, wait, or close a program by name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum LaunchStep {
    /// Starts a program. Relative paths are inside the game's folder; `{game}` is the folder.
    #[serde(rename_all = "camelCase")]
    Run {
        path: String,
        /// Command-line arguments, as typed (quotes group words).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        args: Option<String>,
        /// Folder it starts in; blank means the program's own folder.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
        /// Wait until it closes before the next step.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        wait_for_exit: bool,
        /// Start it without a window (scripts).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        hidden: bool,
    },
    /// Waits a number of seconds before the next step.
    Wait { seconds: u32 },
    /// Closes every running program with this file name, e.g. "Discord.exe".
    Close { name: String },
}

impl LaunchStep {
    /// A plain "start this program" step.
    pub fn run(path: impl Into<String>) -> Self {
        LaunchStep::Run {
            path: path.into(),
            args: None,
            cwd: None,
            wait_for_exit: false,
            hidden: false,
        }
    }
}

/// One way to start a game: "Play with SMAPI", "LSPDFR".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchAction {
    pub id: String,
    pub name: String,
    pub steps: Vec<LaunchStep>,
}

/// A program ▶ Play starts, with its arguments. Relative paths are inside the game's folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchProgram {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<String>,
}

/// Everything set for one game on this PC.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchProfile {
    pub actions: Vec<LaunchAction>,
    /// The action ▶ Play uses; None means the game's own way.
    #[serde(default)]
    pub default_action: Option<String>,
    #[serde(default)]
    pub before: Vec<LaunchStep>,
    #[serde(default)]
    pub after: Vec<LaunchStep>,
    /// Skip the steps every game runs (set under This computer).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_global: bool,
    /// The program ▶ Play starts in place of the game's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<LaunchProgram>,
}

/// Steps every game on this PC runs before it starts and after it closes.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GlobalLaunchScripts {
    pub before: Vec<LaunchStep>,
    pub after: Vec<LaunchStep>,
}

/// The key a LootDen game's launch options are kept under.
pub fn launch_key(game_id: &str) -> String {
    format!("lootden:{game_id}")
}

/// The key another store's game's launch options are kept under.
pub fn store_launch_key(addon: &str, external_id: &str) -> String {
    format!("store:{addon}:{external_id}")
}

pub const MAX_LAUNCH_STEPS: usize = 20;
pub const MAX_LAUNCH_ACTIONS: usize = 10;
/// Longest single wait: ten minutes.
pub const MAX_LAUNCH_WAIT: u32 = 600;

/// `String(v ?? "")` with line breaks and NULs as spaces, trimmed, at most `max` characters.
fn text(v: Option<&Value>, max: usize) -> String {
    let s = match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    };
    let s: String = s
        .chars()
        .map(|c| if matches!(c, '\0' | '\r' | '\n') { ' ' } else { c })
        .collect();
    s.trim().chars().take(max).collect()
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// A step as typed in the app, checked and trimmed. An error for one that can't run.
pub fn clean_launch_step(input: &Value) -> Result<LaunchStep, String> {
    let get = |k: &str| input.get(k);
    match get("type").and_then(Value::as_str) {
        Some("wait") => {
            let n = match get("seconds") {
                Some(Value::Number(n)) => n.as_f64(),
                Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
                _ => None,
            };
            match n.map(|f| (f + 0.5).floor()) {
                Some(s) if s.is_finite() && s >= 1.0 && s <= f64::from(MAX_LAUNCH_WAIT) => {
                    Ok(LaunchStep::Wait { seconds: s as u32 })
                }
                _ => Err(format!("A wait is 1 to {MAX_LAUNCH_WAIT} seconds")),
            }
        }
        Some("close") => {
            let name = text(get("name"), 260);
            if name.is_empty() || name.contains(['\\', '/']) {
                return Err("Close takes a program's file name, like Discord.exe".into());
            }
            Ok(LaunchStep::Close { name })
        }
        Some("run") => {
            let path = text(get("path"), 1024);
            if path.is_empty() {
                return Err("Pick the program to start".into());
            }
            let args = Some(text(get("args"), 2000)).filter(|s| !s.is_empty());
            let cwd = Some(text(get("cwd"), 1024)).filter(|s| !s.is_empty());
            Ok(LaunchStep::Run {
                path,
                args,
                cwd,
                wait_for_exit: truthy(get("waitForExit")),
                hidden: truthy(get("hidden")),
            })
        }
        _ => Err("Unknown step".into()),
    }
}

pub fn clean_launch_steps(input: Option<&Value>) -> Result<Vec<LaunchStep>, String> {
    let list = input.and_then(Value::as_array).cloned().unwrap_or_default();
    if list.len() > MAX_LAUNCH_STEPS {
        return Err(format!("At most {MAX_LAUNCH_STEPS} steps"));
    }
    list.iter().map(clean_launch_step).collect()
}

fn looks_like_id(s: &str) -> bool {
    (1..=40).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// A whole profile from the app's editor, checked. Ids are kept when they look like ids,
/// otherwise made up.
pub fn clean_launch_profile(input: &Value) -> Result<LaunchProfile, String> {
    let raw = input
        .get("actions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if raw.len() > MAX_LAUNCH_ACTIONS {
        return Err(format!("At most {MAX_LAUNCH_ACTIONS} ways to start a game"));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut actions = Vec::new();
    for (i, a) in raw.iter().enumerate() {
        let given = text(a.get("id"), 1000);
        let mut id = if looks_like_id(&given) {
            given
        } else {
            format!("a{}", i + 1)
        };
        while seen.contains(&id) {
            id = format!("{id}-{i}");
        }
        seen.push(id.clone());
        let name = Some(text(a.get("name"), 60))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| format!("Option {}", i + 1));
        let steps = clean_launch_steps(a.get("steps"))?;
        if !steps.iter().any(|s| matches!(s, LaunchStep::Run { .. })) {
            return Err(format!("\"{name}\" needs a program to start"));
        }
        actions.push(LaunchAction { id, name, steps });
    }
    let default_action = input
        .get("defaultAction")
        .and_then(Value::as_str)
        .filter(|d| seen.iter().any(|s| s == d))
        .map(String::from);
    Ok(LaunchProfile {
        actions,
        default_action,
        before: clean_launch_steps(input.get("before"))?,
        after: clean_launch_steps(input.get("after"))?,
        skip_global: truthy(input.get("skipGlobal")),
        program: clean_launch_program(input.get("program"))?,
    })
}

/// The program ▶ Play starts, checked; None when none is picked (the game's own way).
pub fn clean_launch_program(input: Option<&Value>) -> Result<Option<LaunchProgram>, String> {
    let empty = Value::Null;
    let r = input.unwrap_or(&empty);
    let path = text(r.get("path"), 1024);
    let args = text(r.get("args"), 2000);
    if path.is_empty() {
        if !args.is_empty() {
            return Err("Pick the program ▶ Play starts, or clear its arguments".into());
        }
        return Ok(None);
    }
    Ok(Some(LaunchProgram {
        path,
        args: Some(args).filter(|a| !a.is_empty()),
    }))
}

/// The program ▶ Play starts as a launch step.
pub fn program_step(p: &LaunchProgram) -> LaunchStep {
    LaunchStep::Run {
        path: p.path.clone(),
        args: p.args.clone(),
        cwd: None,
        wait_for_exit: false,
        hidden: false,
    }
}

/// Nothing set: the profile can be dropped.
pub fn empty_launch_profile(p: &LaunchProfile) -> bool {
    p.actions.is_empty() && p.before.is_empty() && p.after.is_empty() && !p.skip_global && p.program.is_none()
}

/// Splits typed arguments into a list: spaces separate, "double quotes" group.
pub fn split_args(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut has) = (false, false);
    for ch in input.chars() {
        if ch == '"' {
            quoted = !quoted;
            has = true;
        } else if ch.is_whitespace() && !quoted {
            if has {
                out.push(std::mem::take(&mut cur));
            }
            cur.clear();
            has = false;
        } else {
            cur.push(ch);
            has = true;
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// A short line describing a step, for lists.
pub fn describe_launch_step(s: &LaunchStep) -> String {
    match s {
        LaunchStep::Wait { seconds } => format!("Wait {seconds} s"),
        LaunchStep::Close { name } => format!("Close {name}"),
        LaunchStep::Run {
            path,
            args,
            wait_for_exit,
            ..
        } => {
            let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
            let args = args.as_deref().map(|a| format!(" {a}")).unwrap_or_default();
            let wait = if *wait_for_exit { " and wait for it" } else { "" };
            format!("Start {name}{args}{wait}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_profiles_from_the_editor() {
        let p = clean_launch_profile(&json!({
            "actions": [{ "id": "smapi", "name": " SMAPI ", "steps": [{ "type": "run", "path": "StardewModdingAPI.exe", "args": "" }] }],
            "defaultAction": "smapi",
            "before": [{ "type": "close", "name": "Discord.exe" }],
            "after": [],
        }))
        .unwrap();
        assert_eq!(p.actions[0].name, "SMAPI");
        assert_eq!(p.default_action.as_deref(), Some("smapi"));
        assert!(!empty_launch_profile(&p));
        let err = |v: Value| clean_launch_profile(&v).unwrap_err();
        assert!(
            err(json!({ "actions": [{ "name": "x", "steps": [{ "type": "wait", "seconds": 5 }] }] }))
                .contains("needs a program")
        );
        assert!(err(json!({ "actions": [], "before": [{ "type": "wait", "seconds": 9999 }] })).contains("1 to 600"));
        assert!(
            err(json!({ "actions": [], "before": [{ "type": "close", "name": "C:\\x.exe" }] })).contains("file name")
        );
        assert_eq!(
            clean_launch_profile(&json!({ "actions": [], "defaultAction": "gone" }))
                .unwrap()
                .default_action,
            None
        );
        assert_eq!(launch_key("abc"), "lootden:abc");
        assert_eq!(store_launch_key("steam", "271590"), "store:steam:271590");
        assert_eq!(describe_launch_step(&LaunchStep::Wait { seconds: 30 }), "Wait 30 s");
    }

    #[test]
    fn keeps_the_program_play_starts_in_place_of_the_games_own() {
        let p = clean_launch_profile(
            &json!({ "actions": [], "program": { "path": " Game\\Bin\\TS4_x64.exe ", "args": " -w " } }),
        )
        .unwrap();
        let program = p.program.clone().unwrap();
        assert_eq!(
            program,
            LaunchProgram {
                path: "Game\\Bin\\TS4_x64.exe".into(),
                args: Some("-w".into())
            }
        );
        assert!(!empty_launch_profile(&p));
        assert_eq!(
            serde_json::to_value(program_step(&program)).unwrap(),
            json!({ "type": "run", "path": "Game\\Bin\\TS4_x64.exe", "args": "-w" })
        );
        assert_eq!(
            clean_launch_profile(&json!({ "actions": [], "program": { "path": "  " } }))
                .unwrap()
                .program,
            None
        );
        assert!(empty_launch_profile(
            &clean_launch_profile(&json!({ "actions": [], "program": null })).unwrap()
        ));
        assert!(
            clean_launch_profile(&json!({ "actions": [], "program": { "path": "", "args": "-w" } }))
                .unwrap_err()
                .contains("Pick the program")
        );
    }

    #[test]
    fn splits_arguments_with_quotes() {
        assert_eq!(split_args("-a \"two words\" -b  c"), ["-a", "two words", "-b", "c"]);
        assert_eq!(split_args("\"\""), [""]);
    }

    #[test]
    fn steps_read_and_write_the_ts_json() {
        let step: LaunchStep =
            serde_json::from_value(json!({ "type": "run", "path": "x.exe", "waitForExit": true })).unwrap();
        assert_eq!(
            step,
            LaunchStep::Run {
                path: "x.exe".into(),
                args: None,
                cwd: None,
                wait_for_exit: true,
                hidden: false
            }
        );
        assert_eq!(
            serde_json::to_value(&step).unwrap(),
            json!({ "type": "run", "path": "x.exe", "waitForExit": true })
        );
    }
}
