//! The building blocks of the Settings page (SettingsUi.tsx).

use dioxus::prelude::*;

/// One settings card: a title, a sentence on what it's for, the fields, then its buttons.
#[component]
pub fn Card(
    title: String,
    #[props(default)] description: Option<String>,
    #[props(default)] status: Option<Element>,
    #[props(default)] actions: Option<Element>,
    children: Element,
) -> Element {
    rsx! {
        section { class: "settings-card",
            header {
                div {
                    h2 { "{title}" }
                    if let Some(d) = description {
                        p { class: "muted small", "{d}" }
                    }
                }
                if let Some(s) = status {
                    div { class: "settings-status", {s} }
                }
            }
            div { class: "settings-body", {children} }
            if let Some(a) = actions {
                footer { class: "settings-actions", {a} }
            }
        }
    }
}

/// A labelled field with an optional hint under it.
#[component]
pub fn Field(
    label: String,
    #[props(default)] hint: Option<String>,
    #[props(default)] wide: bool,
    children: Element,
) -> Element {
    rsx! {
        label { class: if wide { "field wide" } else { "field" },
            span { class: "field-label", "{label}" }
            {children}
            if let Some(h) = hint {
                small { class: "muted", "{h}" }
            }
        }
    }
}

/// An on/off switch with a label and a hint.
#[component]
pub fn Toggle(
    checked: bool,
    onchange: EventHandler<bool>,
    label: String,
    #[props(default)] hint: Option<String>,
    #[props(default)] disabled: bool,
) -> Element {
    rsx! {
        label { class: "toggle-row",
            span {
                span { class: "toggle-label", "{label}" }
                if let Some(h) = hint {
                    small { class: "muted", "{h}" }
                }
            }
            span { class: "switch",
                input {
                    r#type: "checkbox",
                    role: "switch",
                    checked,
                    disabled,
                    onchange: move |e| onchange.call(e.checked()),
                }
                span { aria_hidden: "true" }
            }
        }
    }
}

/// "Connected", "Not set up" and friends. `tone`: good, warn, bad or muted.
#[component]
pub fn Pill(tone: String, children: Element) -> Element {
    rsx! { span { class: "pill {tone}", {children} } }
}
