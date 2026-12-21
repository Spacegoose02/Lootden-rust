//! The LootDen desktop app, drawn by Dioxus's native renderer (Blitz, wgpu/vello):
//! no webview. Phase 0 spike for judging that renderer.
//!
//! `cargo run -p lootden-desktop -- http://server:8080` (default http://localhost:8080).
//! The app signs in on its own sign-in screen and keeps the personal API token it gets in
//! `<config dir>/LootDen/desktop.json`, one per server. `LOOTDEN_TOKEN` overrides it.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use dioxus::prelude::*;
use futures_util::StreamExt;
use lootden_ui::{LootDen, Nav, NavKey};

mod first_run;
mod links;
mod local;
mod setup;
mod single;
mod sso;
mod update;

fn main() {
    mark("main");
    // A release build has no console, so a crash would leave no trace: keep the panic
    // message beside the settings (`crash.log`) as well.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(file) = token_file().map(|f| f.with_file_name("crash.log")) {
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let bt = std::backtrace::Backtrace::force_capture();
            let _ = std::fs::write(&file, format!("{info}\n\n{bt}\n"));
        }
        default_hook(info);
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let names = setup::names();
    // The setup program (by its name, or --install) installs this copy and starts it.
    if args.iter().any(|a| a == "--install") || setup::is_setup_program() {
        match setup::install(&names) {
            Ok(exe) => {
                let pass: Vec<&String> = args.iter().filter(|a| !a.starts_with("--")).collect();
                let _ = std::process::Command::new(exe).args(pass).spawn();
            }
            Err(e) => eprintln!("Couldn't install LootDen: {e}"),
        }
        return;
    }
    if args.iter().any(|a| a == "--uninstall") {
        if let Err(e) = setup::uninstall(&names) {
            eprintln!("Couldn't uninstall LootDen: {e}");
        }
        return;
    }
    setup::tidy(&names);
    let link = args
        .iter()
        .find(|a| setup::parse_link(a, &names.schemes).is_some())
        .cloned();
    // One copy at a time: a second one (a link, the Start menu) hands over and exits.
    if single::hand_over(&names.id, link.as_deref().unwrap_or("show")) {
        return;
    }
    single::listen(&names.id, links::send);
    if let Some(l) = link {
        links::send(l);
    }
    // The server: given on the command line (then remembered), or the one used last time.
    let server = args
        .iter()
        .find(|a| a.starts_with("http://") || a.starts_with("https://"))
        .cloned()
        .or_else(|| std::env::var("LOOTDEN_SERVER").ok())
        .or_else(|| settings_json()["server"].as_str().map(String::from));
    // A fresh install that wasn't told its server asks for it first.
    let Some(server) = server else {
        let window = dioxus_native::WindowAttributes::default()
            .with_title("LootDen")
            .with_inner_size(dioxus_native::LogicalSize::new(720.0, 520.0));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        let _guard = rt.enter();
        dioxus_native::launch_cfg(first_run::FirstRun, vec![], vec![Box::new(window)]);
        return;
    };
    let mut v = settings_json();
    if v["server"].as_str() != Some(server.as_str()) {
        v["server"] = server.clone().into();
        write_settings(&v);
    }
    let _ = SERVER.set(server.clone());
    lootden_ui::set_server(server.clone());
    let token = std::env::var("LOOTDEN_TOKEN")
        .ok()
        .or_else(|| saved_tokens().remove(&server));
    local::set_token(token.as_deref());
    if let Some(token) = token {
        lootden_ui::set_token(token);
    }
    lootden_ui::set_token_saver(save_token);
    // Single sign-on runs in the system browser and comes back as a lootden://auth link.
    lootden_ui::set_sso_starter(sso::start);
    // Theme, layout and other device choices live in the same file as the sign-in.
    lootden_ui::set_pref_store(lootden_ui::PrefStore {
        get: load_pref,
        set: save_pref,
    });
    lootden_ui::set_native_renderer();
    // The d-pad and A move focus over every button, link and field (patched dioxus-native-dom).
    lootden_ui::set_spatial_navigation(spatial_key);
    // reqwest needs a Tokio runtime around the futures Dioxus polls.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let _guard = rt.enter();
    // Installs, playing and the rest on this PC (lootden-client's engine), for the UI.
    local::start(&rt, server.clone());
    // The window title comes from here: the UI no longer sets one with `document::Title`
    // (the web CSP blocks it), and dioxus-native would otherwise call the window "Dioxus App".
    // winit's default window (800x600) is below the web app's wide layout, and Settings'
    // narrow layout draws badly in Blitz; start at a size the pages are made for.
    let window = dioxus_native::WindowAttributes::default()
        .with_title("LootDen")
        .with_inner_size(dioxus_native::LogicalSize::new(1280.0, 820.0))
        .with_min_inner_size(dioxus_native::LogicalSize::new(720.0, 480.0))
        // Handheld mode: full screen on the main display, like a console's home screen.
        .with_fullscreen(handheld().then_some(winit::window::Fullscreen::Borderless(None)));
    mark("launch");
    dioxus_native::launch_cfg(App, vec![], vec![Box::new(window)]);
}

/// Startup timing, for profiling: with `LOOTDEN_TIMING` set to a file, each step of the start
/// (process start, launch, first render, each of the first frames) is appended to it with the
/// milliseconds since `main`.
fn mark(what: &str) {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = *START.get_or_init(std::time::Instant::now);
    if let Some(file) = std::env::var_os("LOOTDEN_TIMING") {
        use std::io::Write;
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
            let _ = writeln!(f, "{ms:8.1} {what}");
        }
    }
}

static SERVER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Where the app keeps its sign-in: `%APPDATA%\LootDen` on Windows, `$XDG_CONFIG_HOME/lootden`
/// (or `~/.config/lootden`) elsewhere.
fn token_file() -> Option<std::path::PathBuf> {
    let dir = if cfg!(windows) {
        std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("LootDen"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
            .map(|d| d.join("lootden"))
    }?;
    Some(dir.join("desktop.json"))
}

/// Server address -> personal API token.
fn saved_tokens() -> std::collections::BTreeMap<String, String> {
    token_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| serde_json::from_value(v["tokens"].clone()).ok())
        .unwrap_or_default()
}

/// Keeps (or with None, forgets) this server's token. Errors only cost a sign-in next start.
fn save_token(token: Option<&str>) {
    local::set_token(token);
    let Some(server) = SERVER.get() else { return };
    let mut v = settings_json();
    let mut tokens = saved_tokens();
    match token {
        Some(t) => tokens.insert(server.clone(), t.to_string()),
        None => tokens.remove(server),
    };
    v["tokens"] = serde_json::json!(tokens);
    write_settings(&v);
}

/// The settings file as JSON (empty when missing or unreadable).
fn settings_json() -> serde_json::Value {
    token_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}))
}

fn write_settings(v: &serde_json::Value) {
    let Some(file) = token_file() else { return };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    write_private(&file, &v.to_string());
}

/// A device choice (theme, layout...) the UI saved, under "prefs".
fn load_pref(key: &str) -> Option<String> {
    settings_json()["prefs"][key].as_str().map(String::from)
}

fn save_pref(key: &str, value: &str) {
    let mut v = settings_json();
    if !v["prefs"].is_object() {
        v["prefs"] = serde_json::json!({});
    }
    v["prefs"][key] = value.into();
    write_settings(&v);
}

/// Writes the settings file, readable by this user only on Unix (the token signs in as them).
fn write_private(file: &std::path::Path, text: &str) {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let _ = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(file)
            .and_then(|mut f| f.write_all(text.as_bytes()));
    }
    #[cfg(not(unix))]
    let _ = std::fs::write(file, text);
}

/// Fixes for what the native renderer draws differently from a browser.
const NATIVE_CSS: &str = include_str!("../assets/native.css");

#[component]
fn App() -> Element {
    // The test driver can swap in another copy of native.css (`css <file>`) to try CSS fixes
    // without a rebuild.
    let css = use_context_provider(|| Signal::new(NATIVE_CSS.to_string()));
    use_hook(|| mark("first render"));
    rsx! {
        LootDen {
            style { {css} }
            Gamepad {}
            WindowWidth {}
            links::Links {}
            if std::env::var_os("LOOTDEN_DRIVE").is_some() {
                Driver {}
            }
        }
    }
}

/// Turns controller presses into [`NavKey`]s: d-pad, A, B, Y, the bumpers (LB/RB: sections),
/// the triggers (LT/RT: tabs), R3 (top) and the guide button (Home), as the web app maps them. gilrs reads XInput /
/// Windows.Gaming.Input on Windows and evdev on Linux, on its own thread.
#[component]
fn Gamepad() -> Element {
    let nav = use_context::<Nav>();
    use_hook(move || {
        let (tx, mut rx) = futures_channel::mpsc::unbounded::<NavKey>();
        std::thread::spawn(move || {
            let Ok(mut gilrs) = gilrs::Gilrs::new() else {
                return;
            };
            loop {
                while let Some(ev) = gilrs.next_event_blocking(None) {
                    use gilrs::{Button, EventType};
                    let key = match ev.event {
                        EventType::ButtonPressed(Button::DPadLeft, _) => NavKey::Left,
                        EventType::ButtonPressed(Button::DPadRight, _) => NavKey::Right,
                        EventType::ButtonPressed(Button::DPadUp, _) => NavKey::Up,
                        EventType::ButtonPressed(Button::DPadDown, _) => NavKey::Down,
                        EventType::ButtonPressed(Button::South, _) => NavKey::Select,
                        EventType::ButtonPressed(Button::East, _) => NavKey::Back,
                        EventType::ButtonPressed(Button::North, _) => NavKey::SwitchZone,
                        EventType::ButtonPressed(Button::LeftTrigger, _) => NavKey::PrevSection,
                        EventType::ButtonPressed(Button::RightTrigger, _) => NavKey::NextSection,
                        EventType::ButtonPressed(Button::LeftTrigger2, _) => NavKey::PrevTab,
                        EventType::ButtonPressed(Button::RightTrigger2, _) => NavKey::NextTab,
                        EventType::ButtonPressed(Button::RightThumb, _) => NavKey::Top,
                        EventType::ButtonPressed(Button::Mode, _) => NavKey::Home,
                        _ => continue,
                    };
                    if tx.unbounded_send(key).is_err() {
                        return;
                    }
                }
            }
        });
        spawn(async move {
            while let Some(key) = rx.next().await {
                nav.press(key);
            }
        });
    });
    rsx! {}
}

/// A test driver for checking the app without a person at the PC: with `LOOTDEN_DRIVE` set
/// to a file, the app reads commands from it every 200 ms and empties it. `go /library?view=list`
/// opens a page; `css <file>` swaps in another native.css; `key down` (up, left, right, enter, back, lb, rb, lt, rt, y, r3, guide) presses
/// as a controller would. Used by `scripts/drive-desktop.ps1`; off unless the variable is set.
#[component]
fn Driver() -> Element {
    let nav = use_context::<Nav>();
    let mut css = use_context::<Signal<String>>();
    use_hook(move || {
        let Some(file) = std::env::var_os("LOOTDEN_DRIVE").map(std::path::PathBuf::from) else {
            return;
        };
        spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                let Ok(text) = std::fs::read_to_string(&file) else {
                    continue;
                };
                if text.trim().is_empty() {
                    continue;
                }
                let _ = std::fs::write(&file, "");
                for line in text.lines() {
                    let (cmd, arg) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
                    match cmd {
                        "go" => nav.open(arg.trim()),
                        "css" => {
                            if let Ok(text) = std::fs::read_to_string(arg.trim()) {
                                css.set(text);
                            }
                        }
                        "key" => {
                            if let Some(key) = drive_key(arg.trim()) {
                                nav.press(key);
                            }
                        }
                        _ => {}
                    }
                }
            }
        });
    });
    rsx! {}
}

fn drive_key(name: &str) -> Option<NavKey> {
    Some(match name {
        "left" => NavKey::Left,
        "right" => NavKey::Right,
        "up" => NavKey::Up,
        "down" => NavKey::Down,
        "enter" | "a" => NavKey::Select,
        "back" | "b" => NavKey::Back,
        "y" => NavKey::SwitchZone,
        "lb" => NavKey::PrevSection,
        "rb" => NavKey::NextSection,
        "lt" => NavKey::PrevTab,
        "rt" => NavKey::NextTab,
        "r3" => NavKey::Top,
        "guide" => NavKey::Home,
        _ => return None,
    })
}

/// Reports the window's width to [`Nav`], because the native renderer doesn't send
/// `onresize` (dioxus-native 0.7: "requires support in blitz"). A full-width, 1px-high
/// `<canvas>` is drawn by a custom paint source, and Blitz tells that source the canvas's size
/// on every frame it paints, resizes included. It draws nothing.
#[component]
fn WindowWidth() -> Element {
    let nav = use_context::<Nav>();
    let (tx, rx) = use_hook(|| {
        let (tx, rx) = futures_channel::mpsc::unbounded::<f64>();
        (tx, std::rc::Rc::new(std::cell::RefCell::new(Some(rx))))
    });
    let source = dioxus_native::use_wgpu(move || WidthProbe {
        tx,
        last: 0.0,
        frames: 0,
    });
    use_hook(move || {
        let rx = rx.borrow_mut().take();
        if let Some(mut rx) = rx {
            spawn(async move {
                while let Some(width) = rx.next().await {
                    nav.set_window_width(width);
                }
            });
        }
    });
    rsx! { canvas { class: "width-probe", "src": "{source}" } }
}

struct WidthProbe {
    tx: futures_channel::mpsc::UnboundedSender<f64>,
    last: f64,
    frames: u32,
}

impl dioxus_native::CustomPaintSource for WidthProbe {
    fn resume(&mut self, _device: &dioxus_native::DeviceHandle) {}
    fn suspend(&mut self) {}
    fn render(
        &mut self,
        _ctx: dioxus_native::CustomPaintCtx<'_>,
        width: u32,
        _height: u32,
        scale: f64,
    ) -> Option<dioxus_native::TextureHandle> {
        if self.frames < 60 {
            self.frames += 1;
            mark(&format!("frame {}", self.frames));
        }
        let css_width = width as f64 / scale.max(0.01);
        if (css_width - self.last).abs() >= 1.0 {
            self.last = css_width;
            let _ = self.tx.unbounded_send(css_width);
        }
        None
    }
}

/// D-pad and A for [lootden_ui::set_spatial_navigation]: focus moves to the nearest element
/// that way, and A clicks it. The rest (B, bumpers, triggers) stay with [Nav].
fn spatial_key(key: NavKey) -> bool {
    use dioxus_native::spatial::{Dir, SpatialCmd, request};
    let cmd = match key {
        NavKey::Left => SpatialCmd::Move(Dir::Left),
        NavKey::Right => SpatialCmd::Move(Dir::Right),
        NavKey::Up => SpatialCmd::Move(Dir::Up),
        NavKey::Down => SpatialCmd::Move(Dir::Down),
        NavKey::Select => SpatialCmd::Activate,
        _ => return false,
    };
    request(cmd);
    true
}

/// Handheld mode (Settings, You, This PC): full screen with the UI's touch-size controls.
pub(crate) fn handheld() -> bool {
    settings_json()["handheld"].as_bool().unwrap_or(false)
}

/// Turns handheld mode on or off for the next start; on also turns on the big controls.
pub(crate) fn set_handheld(on: bool) {
    let mut v = settings_json();
    v["handheld"] = on.into();
    write_settings(&v);
    if on {
        save_pref("gm-touch", "on");
    }
}

/// The key the server gave this PC's name (`peerKey`), sent back with each heartbeat so no other
/// app can report under the same name.
pub(crate) fn pc_key() -> Option<String> {
    settings_json()["pcKey"].as_str().map(String::from)
}

pub(crate) fn set_pc_key(key: &str) {
    let mut v = settings_json();
    if v["pcKey"].as_str() != Some(key) {
        v["pcKey"] = key.into();
        write_settings(&v);
    }
}

/// Linux: the runner chosen for a Windows game (`wine` or a Proton build), kept per game.
pub(crate) fn runner_for(game_id: &str) -> Option<String> {
    settings_json()["runners"][game_id].as_str().map(String::from)
}

pub(crate) fn set_runner(game_id: &str, runner: &str) {
    let mut v = settings_json();
    if !v["runners"].is_object() {
        v["runners"] = serde_json::json!({});
    }
    v["runners"][game_id] = runner.into();
    write_settings(&v);
}

/// Opens a web page in the system browser.
pub(crate) fn open_in_browser(url: &str) {
    let _ = if cfg!(windows) {
        std::process::Command::new("explorer").arg(url).spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
}
