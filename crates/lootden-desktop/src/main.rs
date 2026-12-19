//! The LootDen desktop app, drawn by Dioxus's native renderer (Blitz, wgpu/vello):
//! no webview. Phase 0 spike for judging that renderer.
//!
//! `cargo run -p lootden-desktop -- http://server:8080` (default http://localhost:8080).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use dioxus::prelude::*;
use futures_util::StreamExt;
use lootden_ui::{LootDen, Nav, NavKey};

fn main() {
    let server = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://localhost:8080".into());
    lootden_ui::set_server(server);
    // reqwest needs a Tokio runtime around the futures Dioxus polls.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    let _guard = rt.enter();
    dioxus_native::launch(App);
}

/// Fixes for what the native renderer draws differently from a browser.
const NATIVE_CSS: &str = include_str!("../assets/native.css");

#[component]
fn App() -> Element {
    rsx! {
        LootDen {
            style { {NATIVE_CSS} }
            Gamepad {}
        }
    }
}

/// Turns controller d-pad and A/B presses into [`NavKey`]s. gilrs reads XInput /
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
