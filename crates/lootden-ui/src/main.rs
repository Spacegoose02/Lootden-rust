//! The web app. Served by `dx serve` in development; the API is proxied to the
//! server (Dioxus.toml), so it talks to the page's own origin.

fn main() {
    let origin = web_sys::window()
        .and_then(|w| w.location().origin().ok())
        .unwrap_or_default();
    lootden_ui::set_server(origin);
    dioxus::launch(App);
}

#[dioxus::prelude::component]
fn App() -> dioxus::prelude::Element {
    use dioxus::prelude::*;
    rsx! { lootden_ui::LootDen {} }
}
