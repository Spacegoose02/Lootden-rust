//! Pages of the TS app that later phases port.

use dioxus::prelude::*;

use crate::Route;
use crate::components::EmptyState;

/// Says the page isn't in this app yet, with a way back.
#[component]
pub fn NotYet(segments: Vec<String>) -> Element {
    let path = format!("/{}", segments.join("/"));
    rsx! {
        EmptyState { icon: "🚧", title: "This page isn't in the new app yet",
            p { "{path} comes in a later phase of the Rust rewrite. The TypeScript app still has it." }
            div {
                Link { class: "button secondary", to: Route::Home {}, "Back to Home" }
            }
        }
    }
}
