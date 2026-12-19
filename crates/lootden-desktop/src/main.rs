//! The LootDen desktop app, drawn by Dioxus's native renderer (Blitz, wgpu/vello):
//! no webview. Phase 0 spike for judging that renderer.
//!
//! `cargo run -p lootden-desktop -- http://server:8080` (default http://localhost:8080).
//! The server needs sign-in: set `LOOTDEN_TOKEN` to a token from `lootden login` (or the
//! server's `LOOTDEN_API_TOKEN`) until the app has its own sign-in screen.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use dioxus::prelude::*;
use futures_util::StreamExt;
use lootden_ui::{LootDen, Nav, NavKey};

fn main() {
    let server = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://localhost:8080".into());
    lootden_ui::set_server(server);
    if let Ok(token) = std::env::var("LOOTDEN_TOKEN") {
        lootden_ui::set_token(token);
    }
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
            WindowWidth {}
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
