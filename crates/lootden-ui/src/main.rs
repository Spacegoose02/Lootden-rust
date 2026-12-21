//! The web app. Served by `dx serve` in development; the API is proxied to the
//! server (Dioxus.toml), so it talks to the page's own origin.

fn main() {
    // A panic in wasm otherwise shows only as "unreachable": print what went wrong.
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&format!("LootDen crashed: {info}").into());
    }));
    let origin = web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default();
    lootden_ui::set_server(origin);
    register_service_worker();
    dioxus::launch(App);
}

/// Installing as an app, an offline start and push notifications need the service worker.
/// Release builds over https (or localhost) only, as the TS app does.
fn register_service_worker() {
    if cfg!(debug_assertions) {
        return;
    }
    let Some(w) = web_sys::window() else { return };
    if !w.is_secure_context() {
        return;
    }
    // Older browsers have no service workers: the app works the same without one.
    let has = js_sys::Reflect::has(&w.navigator(), &"serviceWorker".into()).unwrap_or(false);
    if has {
        let _ = w.navigator().service_worker().register("/sw.js");
    }
}

#[dioxus::prelude::component]
fn App() -> dioxus::prelude::Element {
    use dioxus::prelude::*;
    rsx! { lootden_ui::LootDen {} }
}
