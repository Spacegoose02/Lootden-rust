//! Playing in the browser: EmulatorJS pages (browser-play.ts) and PS2 through TabStationToo
//! (ps2-web.ts).

use std::path::Path;

use fancy_regex::Regex;
use lootden_shared::GameDetail;
use lootden_shared::emulation::{
    EMULATORS, IndexedFile, PlatformInfo, ServerBiosFile, browser_rom_file, platform_info, shared_save_path,
};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;

use crate::http::uri_component;
use crate::settings_row;

/// Where the server serves TabStationToo.
pub const PS2_WEB_PREFIX: &str = "/emulators/ps2/";

/// Headers for pages that run the emulator: its threads share memory, which browsers allow only
/// on a cross-origin isolated page.
pub const ISOLATION_HEADERS: [(&str, &str); 3] = [
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-embedder-policy", "require-corp"),
    ("cross-origin-resource-policy", "same-origin"),
];

/// LootDen's own play page around the emulator's frame ("credentialless" keeps cover art from
/// other sites loading there).
pub const PLAY_PAGE_ISOLATION_HEADERS: [(&str, &str); 2] = [
    ("cross-origin-opener-policy", "same-origin"),
    ("cross-origin-embedder-policy", "credentialless"),
];

const PS2_BIOS_BYTES: u64 = 4 * 1024 * 1024;
const SETTINGS_KEY: &str = "emulation";

/// Whether a game can be played in the browser, and with which file.
pub fn browser_playable(game: &GameDetail) -> Option<IndexedFile> {
    let files: Vec<IndexedFile> = game
        .files
        .iter()
        .map(|f| IndexedFile {
            path: f.path.clone(),
            index: f.index,
        })
        .collect();
    browser_rom_file(&files, &platform_info(&game.summary.platform))
}

/// The admin's switch for PS2 in the browser (on by default).
pub fn ps2_enabled(conn: &Connection) -> bool {
    settings_row::load(conn, SETTINGS_KEY)
        .get("ps2Browser")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// Saves the switch; anything but true or false is refused, as in TS.
pub fn save_settings(conn: &Connection, incoming: &Value) -> Result<(), String> {
    let mut next = settings_row::load(conn, SETTINGS_KEY);
    if !next.is_object() {
        next = Value::Object(Default::default());
    }
    next["ps2Browser"] = Value::Bool(ps2_enabled(conn));
    match incoming.get("ps2Browser") {
        None => {}
        Some(Value::Bool(b)) => next["ps2Browser"] = Value::Bool(*b),
        Some(_) => return Err("ps2Browser is true or false".into()),
    }
    settings_row::save(conn, SETTINGS_KEY, &next).map_err(|e| e.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ps2BrowserStatus {
    pub enabled: bool,
    pub installed: bool,
    pub bios: Option<String>,
    pub available: bool,
    pub reason: Option<String>,
}

fn pattern(p: &str) -> Option<Regex> {
    Regex::new(&format!("(?i){p}")).ok()
}

/// The PS2 BIOS among the server's files: one uploaded for PCSX2, or else a 4 MB one whose name
/// fits (SCPH-39001.bin reads as a PS1 BIOS by name alone; PS1 BIOS files are 512 KB).
pub fn ps2_bios_file(bios: &[ServerBiosFile]) -> Option<&ServerBiosFile> {
    let re = EMULATORS
        .iter()
        .find(|e| e.id == "pcsx2")
        .and_then(|e| e.bios.first())
        .and_then(|b| pattern(&b.pattern))?;
    let fits: Vec<_> = bios.iter().filter(|f| re.is_match(&f.name).unwrap_or(false)).collect();
    fits.iter()
        .find(|f| f.emulator == "pcsx2")
        .or_else(|| fits.iter().find(|f| f.size >= PS2_BIOS_BYTES))
        .copied()
}

pub fn ps2_installed(dir: Option<&Path>) -> bool {
    dir.is_some_and(|d| d.join("index.html").exists())
}

pub fn ps2_status(conn: &Connection, bios: &[ServerBiosFile], dir: Option<&Path>) -> Ps2BrowserStatus {
    let enabled = ps2_enabled(conn);
    let installed = ps2_installed(dir);
    let file = ps2_bios_file(bios);
    let reason = if !enabled {
        Some("An admin turned off PS2 in the browser.")
    } else if !installed {
        Some("This server doesn't include the PS2 browser emulator.")
    } else if file.is_none() {
        Some("An admin needs to upload a PS2 BIOS under Emulation, Emulators and BIOS.")
    } else {
        None
    };
    Ps2BrowserStatus {
        enabled,
        installed,
        bios: file.map(|f| f.name.clone()),
        available: reason.is_none(),
        reason: reason.map(String::from),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The emulator's page for one game: it fetches the BIOS and streams the disc from this server.
pub fn ps2_play_url(game: &GameDetail, bios_name: &str) -> Option<String> {
    let rom = browser_playable(game)?;
    let bios = format!("/api/emulation/bios/{}", uri_component(bios_name));
    let disc = format!(
        "/api/games/{}/files/{}/{}",
        uri_component(&game.summary.id),
        rom.index,
        uri_component(file_name(&rom.path))
    );
    Some(format!(
        "{PS2_WEB_PREFIX}index.html?{}",
        crate::metadata::http::query(&[("bios", &bios), ("disc", &disc)])
    ))
}

/// JSON for a script: `JSON.stringify(v).replace(/</g, "\\u003c")`.
fn js<T: Serialize + ?Sized>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default().replace('<', "\\u003c")
}

const SYNC_SCRIPT: &str = include_str!("play-sync.js");

/// A standalone page that runs EmulatorJS for one game; the web app shows it in a frame. It
/// shares the in-game save with the desktop app through the player's save backups.
pub fn play_page(game: &GameDetail, bios: &[ServerBiosFile], data: &str) -> Option<String> {
    let platform: PlatformInfo = platform_info(&game.summary.platform);
    let rom = browser_playable(game)?;
    let core = platform.browser_core.clone()?;
    let name = file_name(&rom.path);
    let needs: Vec<_> = EMULATORS
        .iter()
        .find(|e| Some(&e.id) == platform.emulator.as_ref())
        .map(|e| {
            e.bios
                .iter()
                .filter(|b| b.platform.as_ref().is_none_or(|p| *p == platform.id))
                .filter_map(|b| pattern(&b.pattern))
                .collect()
        })
        .unwrap_or_default();
    let bios_file = bios
        .iter()
        .find(|f| needs.iter().any(|n: &Regex| n.is_match(&f.name).unwrap_or(false)));
    let config = serde_json::json!({
        "gameId": game.summary.id,
        "savePath": shared_save_path(&platform, name),
        "data": data,
    });
    let title: String = game
        .summary
        .title
        .chars()
        .map(|c| if c == '<' || c == '&' { ' ' } else { c })
        .collect();
    let bios_line = bios_file
        .map(|f| {
            format!(
                "window.EJS_biosUrl = {};",
                js(&format!("/api/emulation/bios/{}", uri_component(&f.name)))
            )
        })
        .unwrap_or_default();
    Some(format!(
        r##"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>html,body{{margin:0;height:100%;background:#000;overflow:hidden}}#game{{width:100%;height:100%}}#sync{{position:fixed;right:8px;bottom:8px;font:12px system-ui;color:#ccc;background:#0008;padding:2px 8px;border-radius:6px;pointer-events:none}}</style>
</head>
<body>
<div id="game"></div>
<div id="sync"></div>
<script>
window.EJS_player = "#game";
window.EJS_core = {core};
window.EJS_gameName = {game_name};
window.EJS_gameUrl = {game_url};
window.EJS_pathtodata = {data_js};
window.EJS_startOnLoaded = true;
window.EJS_color = {color};
{bios_line}
window.LOOTDEN = {config};
</script>
<script>{SYNC_SCRIPT}</script>
<script src="{loader}loader.js"></script>
</body>
</html>"##,
        core = js(&core),
        game_name = js(&game.summary.title),
        game_url = js(&format!(
            "/api/games/{}/files/{}/{}",
            game.summary.id,
            rom.index,
            uri_component(name)
        )),
        data_js = js(data),
        color = js(&platform.color),
        config = js(&config),
        loader = data.replace('"', ""),
    ))
}
