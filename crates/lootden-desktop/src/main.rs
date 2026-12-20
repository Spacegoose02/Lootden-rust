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

fn main() {
    let server = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://localhost:8080".into());
    let _ = SERVER.set(server.clone());
    lootden_ui::set_server(server.clone());
    let token = std::env::var("LOOTDEN_TOKEN")
        .ok()
        .or_else(|| saved_tokens().remove(&server));
    if let Some(token) = token {
        lootden_ui::set_token(token);
    }
    lootden_ui::set_token_saver(save_token);
    // Theme, layout and other device choices live in the same file as the sign-in.
    lootden_ui::set_pref_store(lootden_ui::PrefStore {
        get: load_pref,
        set: save_pref,
    });
    lootden_ui::set_native_renderer();
    // reqwest needs a Tokio runtime around the futures Dioxus polls.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let _guard = rt.enter();
    // The window title comes from here: the UI no longer sets one with `document::Title`
    // (the web CSP blocks it), and dioxus-native would otherwise call the window "Dioxus App".
    let window = dioxus_native::WindowAttributes::default().with_title("LootDen");
    dioxus_native::launch_cfg(App, vec![], vec![Box::new(window)]);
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
    rsx! {
        LootDen {
            style { {NATIVE_CSS} }
            Gamepad {}
            WindowWidth {}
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
    let source = dioxus_native::use_wgpu(move || WidthProbe { tx, last: 0.0 });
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
        let css_width = width as f64 / scale.max(0.01);
        if (css_width - self.last).abs() >= 1.0 {
            self.last = css_width;
            let _ = self.tx.unbounded_send(css_width);
        }
        None
    }
}
