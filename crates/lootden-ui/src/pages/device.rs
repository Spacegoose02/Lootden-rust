//! Pages that belong to the apps (pages/DeviceApps.tsx, Browser.tsx). On the web they say so,
//! as the TS web app does: the Android app's On this handheld goes back to the library, and
//! the built-in web browser is part of the desktop app.

use dioxus::prelude::*;

use crate::Route;

/// `/handheld`: the Android app's list of what's installed on the device.
#[component]
pub fn Handheld() -> Element {
    let page = crate::local::handheld_page();
    // After the first render: changing the route while rendering isn't allowed.
    use_effect(move || {
        if page.is_none() {
            navigator().replace(Route::library(&[]));
        }
    });
    match page {
        Some(page) => page(),
        None => rsx! {},
    }
}

/// `/browser`: the desktop app's built-in web browser.
#[component]
pub fn WebBrowser() -> Element {
    rsx! {
        p { class: "muted center", "The web browser is part of the LootDen app. Update the app to use it." }
    }
}
