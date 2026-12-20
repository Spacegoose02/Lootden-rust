//! A drop-down choice that works on both renderers. The browser gets a plain `<select>`. The
//! native renderer (Blitz 0.2) has no `<select>`: it drew every option's text in a row and
//! never opened or changed, so the desktop app gets a button that opens a list of choices
//! instead (styled in the desktop crate's native.css, `.ld-select`).

use dioxus::prelude::*;

/// `options` are (value, label) pairs; `value` is the chosen one (the first option when none
/// matches, as a browser shows it). `onchange` gets the new value.
#[component]
pub fn Select(
    #[props(default)] aria_label: Option<String>,
    value: String,
    options: Vec<(String, String)>,
    onchange: EventHandler<String>,
    #[props(default)] disabled: bool,
) -> Element {
    if !crate::native_renderer() {
        return rsx! {
            select {
                aria_label: aria_label.clone(),
                disabled,
                onchange: move |e| onchange.call(e.value()),
                for (v , label) in options.iter() {
                    option { key: "{v}", value: "{v}", selected: *v == value, "{label}" }
                }
            }
        };
    }
    let mut open = use_signal(|| false);
    let current = options
        .iter()
        .find(|(v, _)| *v == value)
        .or(options.first())
        .map(|(_, l)| l.clone())
        .unwrap_or_default();
    rsx! {
        span { class: if open() { "ld-select open" } else { "ld-select" },
            button {
                class: if open() { "ld-select-button open" } else { "ld-select-button" },
                aria_label: aria_label.clone(),
                aria_expanded: open(),
                disabled,
                onclick: move |_| open.toggle(),
                span { class: "ld-select-label", "{current}" }
                span { class: "ld-select-arrow", aria_hidden: "true", "▾" }
            }
            if open() {
                span { class: "ld-select-list", role: "listbox",
                    for (v , label) in options.iter().cloned() {
                        button {
                            key: "{v}",
                            role: "option",
                            class: if v == value { "ld-select-option active" } else { "ld-select-option" },
                            aria_selected: v == value,
                            onclick: move |_| {
                                open.set(false);
                                onchange.call(v.clone());
                            },
                            "{label}"
                        }
                    }
                }
            }
        }
    }
}

/// (value, label) pairs from string slices, for [`Select`]'s `options`.
pub fn opts<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<(String, String)> {
    pairs.into_iter().map(|(v, l)| (v.to_string(), l.to_string())).collect()
}
