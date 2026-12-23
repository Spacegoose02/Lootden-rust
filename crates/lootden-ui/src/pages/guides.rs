//! Guides & links on a game's page: one click to a wiki, a walkthrough video or your own notes.
//! Shared ones come from admins and show for everyone; the rest are the profile's own.
//! Port of the TS web app's components/GameGuides.tsx (TS #236).

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::guides::GameGuide;
use serde_json::{Value, json};

use crate::t;

#[derive(Clone, PartialEq)]
enum Editing {
    New,
    Guide(GameGuide),
}

#[component]
pub fn GuidesPanel(game_id: String, title: String, is_admin: bool, can_add: bool) -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let mut reading = use_signal(|| None::<GameGuide>);
    let mut editing = use_signal(|| None::<Editing>);
    let gid = game_id.clone();
    let loader = client.clone();
    let guides = use_resource(use_reactive!(|gid| {
        let client = loader.clone();
        let _ = reload();
        async move {
            let path = format!("/api/games/{}/guides", encode_component(&gid));
            client
                .send_as::<Vec<GameGuide>>("GET", &path, None)
                .await
                .unwrap_or_default()
        }
    }));
    // A different game: drop the form and the reader of the last one.
    use_effect(use_reactive!(|game_id| {
        let _ = game_id;
        editing.set(None);
        reading.set(None);
    }));
    let Some(list) = guides.read().clone() else {
        return rsx! {};
    };
    // Nothing to show and nothing to add (the service token): stay out of the way.
    if list.is_empty() && !can_add && !is_admin {
        return rsx! {};
    }
    let ed = editing.read().clone();
    rsx! {
        section { class: "panel guides",
            div { class: "guides-head",
                h2 { {t("Guides & links")} }
                if (can_add || is_admin) && ed.is_none() {
                    button { class: "ghost small", onclick: move |_| editing.set(Some(Editing::New)), "＋ " {t("Add")} }
                }
            }
            if list.is_empty() && ed.is_none() {
                p { class: "muted small", {t("Keep a wiki page, a walkthrough video or your own notes here, one click away.")} }
            }
            if !list.is_empty() {
                ul { class: "guide-list",
                    for g in list {
                        {
                            let (open, edit) = (g.clone(), g.clone());
                            rsx! {
                                li { key: "{g.id}",
                                    if g.body.is_some() {
                                        button { class: "secondary guide-open", onclick: move |_| reading.set(Some(open.clone())), "📝 {g.title}" }
                                    } else {
                                        a {
                                            class: "button secondary guide-open",
                                            href: g.url.clone().unwrap_or_default(),
                                            target: "_blank",
                                            rel: "noreferrer",
                                            "🔗 {g.title}"
                                        }
                                    }
                                    if g.shared {
                                        span { class: "badge", title: t("Everyone sees this one"), {t("Everyone")} }
                                    }
                                    if g.can_edit {
                                        button {
                                            class: "ghost small",
                                            aria_label: "{t(\"Edit\")} {g.title}",
                                            onclick: move |_| editing.set(Some(Editing::Guide(edit.clone()))),
                                            "✎"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(e) = ed {
                GuideForm {
                    game_id: game_id.clone(),
                    guide: match e {
                        Editing::New => None,
                        Editing::Guide(g) => Some(g),
                    },
                    is_admin,
                    can_add_own: can_add,
                    on_done: move |_| {
                        editing.set(None);
                        reload += 1;
                    },
                }
            }
            if let Some(g) = reading.read().clone() {
                GuideReader { guide: g, game_title: title.clone(), on_close: move |_| reading.set(None) }
            }
        }
    }
}

/// A written guide over the page, like the manual reader. B or Esc closes it; the right stick
/// scrolls it (`data-pad-scroll`).
#[component]
fn GuideReader(guide: GameGuide, game_title: String, on_close: EventHandler<()>) -> Element {
    rsx! {
        div {
            class: "manual-viewer guide-reader",
            role: "dialog",
            aria_modal: "true",
            aria_label: "{game_title}: {guide.title}",
            onkeydown: move |e: KeyboardEvent| {
                if e.key() == Key::Escape {
                    // Handled here, so the same Esc doesn't also go back a page.
                    e.prevent_default();
                    e.stop_propagation();
                    on_close.call(());
                }
            },
            div { class: "manual-bar",
                strong { "{game_title} · {guide.title}" }
                if let Some(url) = guide.url.clone() {
                    a { class: "button ghost", href: url, target: "_blank", rel: "noreferrer", "🔗 " {t("Open the link")} }
                }
                button { class: "secondary", autofocus: true, onclick: move |_| on_close.call(()), {t("Close")} }
            }
            div { class: "guide-text", "data-pad-scroll": "", {guide.body.clone().unwrap_or_default()} }
        }
    }
}

/// Add or edit a guide: a name, a link, some text, or a link with notes.
#[component]
fn GuideForm(
    game_id: String,
    guide: Option<GameGuide>,
    is_admin: bool,
    can_add_own: bool,
    on_done: EventHandler<()>,
) -> Element {
    let client = use_context::<Client>();
    let g0 = guide.clone();
    let mut name = use_signal(|| g0.as_ref().map(|g| g.title.clone()).unwrap_or_default());
    let mut url = use_signal(|| g0.as_ref().and_then(|g| g.url.clone()).unwrap_or_default());
    let mut body = use_signal(|| g0.as_ref().and_then(|g| g.body.clone()).unwrap_or_default());
    // The service token (an admin with no profile) can only add shared ones.
    let mut shared = use_signal(|| g0.as_ref().map(|g| g.shared).unwrap_or(!can_add_own));
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);

    let run = use_callback(move |(method, path, payload): (&'static str, String, Option<Value>)| {
        let client = client.clone();
        spawn(async move {
            busy.set(true);
            error.set(String::new());
            match client.send_json(method, &path, payload.as_ref()).await {
                Ok(_) => on_done.call(()),
                Err(e) => {
                    error.set(e.message());
                    busy.set(false);
                }
            }
        });
    });
    let fields = move || {
        let trimmed = |s: String| Some(s.trim().to_string()).filter(|s| !s.is_empty());
        json!({ "title": name(), "url": trimmed(url()), "body": trimmed(body()) })
    };
    let editing_id = guide.as_ref().map(|g| g.id);
    let submit = {
        let game_id = game_id.clone();
        move |e: FormEvent| {
            e.prevent_default();
            let mut f = fields();
            match editing_id {
                Some(id) => run.call(("PATCH", format!("/api/guides/{id}"), Some(f))),
                None => {
                    f["shared"] = json!(shared());
                    run.call((
                        "POST",
                        format!("/api/games/{}/guides", encode_component(&game_id)),
                        Some(f),
                    ));
                }
            }
        }
    };
    let b = busy();
    let empty = url.read().trim().is_empty() && body.read().trim().is_empty();
    rsx! {
        form { class: "guide-form", onsubmit: submit,
            label { class: "field",
                span { class: "field-label", {t("Name")} }
                input {
                    autofocus: true,
                    value: "{name}",
                    maxlength: 200,
                    placeholder: t("Walkthrough, wiki, cheats…"),
                    oninput: move |e| name.set(e.value()),
                }
            }
            label { class: "field",
                span { class: "field-label", {t("Link")} }
                input { inputmode: "url", value: "{url}", placeholder: "https://", oninput: move |e| url.set(e.value()) }
            }
            label { class: "field wide",
                span { class: "field-label", {t("Your guide or notes")} }
                textarea {
                    rows: 5,
                    value: "{body}",
                    placeholder: t("Paste a guide, or write the steps you always forget"),
                    oninput: move |e| body.set(e.value()),
                }
            }
            if guide.is_none() && is_admin && can_add_own {
                label { class: "toggle-row",
                    span { {t("Show for everyone")} }
                    input { r#type: "checkbox", checked: shared(), onchange: move |e: FormEvent| shared.set(e.checked()) }
                }
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            div { class: "row-actions",
                button { disabled: b || empty, if guide.is_some() { {t("Save")} } else { {t("Add")} } }
                button { r#type: "button", class: "ghost", disabled: b, onclick: move |_| on_done.call(()), {t("Cancel")} }
                if let Some(id) = editing_id {
                    button {
                        r#type: "button",
                        class: "ghost danger",
                        disabled: b,
                        onclick: move |_| run.call(("DELETE", format!("/api/guides/{id}"), None)),
                        {t("Delete")}
                    }
                }
            }
        }
    }
}
