//! Shelves (components/Shelves.tsx): hand-picked rows of games. The Library's Shelves tab makes
//! and changes them, a game's page puts the game on a shelf, and Home shows the ones marked for
//! it. Smart shelves (rules) show and keep their rules; making new rules here comes later.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::GameSummary;
use serde_json::{Value, json};

use crate::Route;
use crate::components::GameCard;
use crate::layout::{is_admin, use_me};
use crate::pages::settings::ConfirmButton;

const EMOJI: [&str; 12] = ["🎃", "🎄", "👾", "🕹️", "🏆", "🛋️", "🌈", "🦝", "🚀", "🧸", "⚔️", "🌙"];

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn games_of(shelf: &Value) -> Vec<GameSummary> {
    shelf["games"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| serde_json::from_value(g.clone()).ok())
        .collect()
}

/// The one-line summary under a shelf's name.
pub fn shelf_summary(shelf: &Value) -> String {
    let n = shelf["games"].as_array().map(|a| a.len()).unwrap_or(0);
    [
        (!shelf["rules"].is_null()).then(|| "✨ Smart".to_string()),
        Some(
            if shelf["household"] == true {
                "Household"
            } else {
                "Yours"
            }
            .to_string(),
        ),
        (shelf["onHome"] == true).then(|| "on Home".to_string()),
        Some(format!("{n} game{}", if n == 1 { "" } else { "s" })),
        shelf["description"]
            .as_str()
            .filter(|d| !d.is_empty())
            .map(String::from),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

#[component]
fn ShelfForm(shelf: Option<Value>, admin: bool, on_done: EventHandler<Value>, on_cancel: EventHandler<()>) -> Element {
    let sh = shelf.clone().unwrap_or(Value::Null);
    let mut name = use_signal(|| s(&sh, "name"));
    let mut emoji = use_signal(|| sh["emoji"].as_str().unwrap_or("🦝").to_string());
    let mut description = use_signal(|| s(&sh, "description"));
    let mut household = use_signal(|| sh["household"] == true);
    let mut on_home = use_signal(|| sh.is_null() || sh["onHome"] == true);
    let rules = sh["rules"].clone();
    rsx! {
        form {
            class: "panel shelf-form",
            onsubmit: move |e| {
                e.prevent_default();
                on_done.call(json!({
                    "name": *name.read(),
                    "emoji": *emoji.read(),
                    "description": *description.read(),
                    "household": *household.read(),
                    "onHome": *on_home.read(),
                    "rules": rules,
                }));
            },
            div { class: "emoji-pick", role: "radiogroup", aria_label: "Icon",
                for x in EMOJI {
                    button {
                        key: "{x}",
                        r#type: "button",
                        role: "radio",
                        aria_checked: *emoji.read() == x,
                        class: if *emoji.read() == x { "active" },
                        onclick: move |_| emoji.set(x.to_string()),
                        "{x}"
                    }
                }
            }
            div { class: "inline wrap",
                input { placeholder: "Shelf name, like Halloween picks", value: "{name}", maxlength: 60, aria_label: "Name", autofocus: true, style: "flex: 2", oninput: move |e| name.set(e.value()) }
                input { placeholder: "What's on it (optional)", value: "{description}", maxlength: 200, aria_label: "Description", style: "flex: 3", oninput: move |e| description.set(e.value()) }
            }
            if !sh["rules"].is_null() {
                p { class: "muted small", "✨ A smart shelf: it fills itself with the games that match its rules." }
            }
            div { class: "inline wrap",
                label { class: "check",
                    input { r#type: "checkbox", checked: *on_home.read(), onchange: move |e| on_home.set(e.checked()) }
                    "Show on Home"
                }
                if admin {
                    label { class: "check",
                        input { r#type: "checkbox", checked: *household.read(), onchange: move |e| household.set(e.checked()) }
                        "Household shelf (everyone sees it)"
                    }
                }
                button { class: "primary", r#type: "submit", disabled: name.read().trim().is_empty(), if shelf.is_some() { "Save" } else { "Make shelf" } }
                button { r#type: "button", class: "ghost", onclick: move |_| on_cancel.call(()), "Cancel" }
            }
        }
    }
}

/// Library, Shelves: the household's shelves and your own, made and changed here.
#[component]
pub fn ShelvesTab() -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let shelves = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move { client.get_json("/api/shelves").await.map_err(|e| e.message()) }
        }
    });
    let mut making = use_signal(|| false);
    let mut editing = use_signal(|| None::<i64>);
    let mut error = use_signal(String::new);
    let run = use_callback({
        let client = client.clone();
        move |(method, path, body): (&'static str, String, Option<Value>)| {
            let client = client.clone();
            spawn(async move {
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(_) => {
                        making.set(false);
                        editing.set(None);
                        error.set(String::new());
                    }
                    Err(e) => error.set(e.message()),
                }
                reload += 1;
            });
        }
    });
    let list: Option<Vec<Value>> = match &*shelves.read() {
        Some(Ok(v)) => Some(v.as_array().cloned().unwrap_or_default()),
        Some(Err(e)) => {
            if error.peek().is_empty() {
                error.set(e.clone());
            }
            Some(Vec::new())
        }
        None => None,
    };
    rsx! {
        div { class: "shelves",
            div { class: "inline shelves-head",
                p { class: "muted",
                    "Shelves are hand-picked rows of games. Add games from a game's page with "
                    strong { "Add to shelf" }
                    "."
                }
                if !*making.read() {
                    button { class: "primary", onclick: move |_| making.set(true), "+ New shelf" }
                }
            }
            if *making.read() {
                ShelfForm { admin, on_cancel: move |_| making.set(false), on_done: move |input| run.call(("POST", "/api/shelves".into(), Some(input))) }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            match list {
                None => rsx! { p { class: "muted", "Loading…" } },
                Some(l) if l.is_empty() && !*making.read() => rsx! {
                    div { class: "empty",
                        h2 { "No shelves yet 🦝" }
                        p { class: "muted", "Make one for your favourites, a holiday, or games to play together." }
                    }
                },
                Some(l) => rsx! {
                    for sh in l {
                        {
                            let id = sh["id"].as_i64().unwrap_or(0);
                            let can_edit = if sh["household"] == true { admin } else { sh["mine"] == true };
                            let name = s(&sh, "name");
                            let games = games_of(&sh);
                            rsx! {
                                section { key: "{id}", class: "row shelf",
                                    if *editing.read() == Some(id) {
                                        ShelfForm {
                                            shelf: sh.clone(),
                                            admin,
                                            on_cancel: move |_| editing.set(None),
                                            on_done: move |input| run.call(("PATCH", format!("/api/shelves/{id}"), Some(input))),
                                        }
                                    } else {
                                        div { class: "row-head",
                                            h2 {
                                                if let Some(e) = sh["emoji"].as_str() { span { aria_hidden: "true", "{e} " } }
                                                "{name}"
                                            }
                                            span { class: "muted small row-sub", "{shelf_summary(&sh)}" }
                                            if can_edit {
                                                span { class: "inline",
                                                    button { class: "ghost small", onclick: move |_| editing.set(Some(id)), "Edit" }
                                                    ConfirmButton {
                                                        label: "Delete",
                                                        class: "ghost small",
                                                        question: "Delete the {name} shelf? The games stay in the library.",
                                                        onconfirm: move |_| run.call(("DELETE", format!("/api/shelves/{id}"), None)),
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if games.is_empty() {
                                        p { class: "muted small",
                                            "Empty. Open a game in the "
                                            Link { to: Route::library(&[("tab", "all")]), "library" }
                                            " and choose Add to shelf."
                                        }
                                    } else {
                                        div { class: "row-track",
                                            for g in games {
                                                div { key: "{g.id}", class: "card-wrap shelf-item",
                                                    GameCard { game: g.clone() }
                                                    if can_edit {
                                                        button {
                                                            class: "ghost small shelf-remove",
                                                            title: "Take {g.title} off this shelf",
                                                            onclick: {
                                                                let gid = g.id.clone();
                                                                move |_| run.call(("DELETE", format!("/api/shelves/{id}/games/{}", encode_component(&gid)), None))
                                                            },
                                                            "✕"
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

/// On a game's page: put it on (or take it off) any shelf you can change, or a new one.
#[component]
pub fn ShelfButton(game_id: String) -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let mut open = use_signal(|| false);
    let mut reload = use_signal(|| 0u32);
    let gid = game_id.clone();
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let gid = gid.clone();
            let _ = reload();
            async move {
                let shelves = client
                    .get_json("/api/shelves")
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default();
                let on: Vec<i64> = client
                    .get_json(&format!("/api/games/{}/shelves", encode_component(&gid)))
                    .await
                    .ok()
                    .and_then(|v| serde_json::from_value(v).ok())
                    .unwrap_or_default();
                (shelves, on)
            }
        }
    });
    let mut name = use_signal(String::new);
    let mut error = use_signal(String::new);
    let (shelves, on) = data.read().clone().unwrap_or_default();
    let mine: Vec<Value> = shelves
        .into_iter()
        .filter(|x| {
            x["rules"].is_null()
                && if x["household"] == true {
                    admin
                } else {
                    x["mine"] == true
                }
        })
        .collect();
    let toggle = use_callback({
        let client = client.clone();
        let gid = game_id.clone();
        move |(id, now_on): (i64, bool)| {
            let client = client.clone();
            let path = format!("/api/shelves/{id}/games/{}", encode_component(&gid));
            spawn(async move {
                let res = client
                    .send_json(if now_on { "DELETE" } else { "PUT" }, &path, None)
                    .await;
                if let Err(e) = res {
                    error.set(e.message());
                }
                reload += 1;
            });
        }
    });
    let create = {
        let client = client.clone();
        let gid = game_id.clone();
        move |e: FormEvent| {
            e.prevent_default();
            let client = client.clone();
            let gid = gid.clone();
            let n = name.read().trim().to_string();
            spawn(async move {
                let made = client
                    .send_json("POST", "/api/shelves", Some(&json!({ "name": n, "emoji": "🦝" })))
                    .await;
                match made {
                    Ok(sh) => {
                        let id = sh["id"].as_i64().unwrap_or(0);
                        let _ = client
                            .send_json(
                                "PUT",
                                &format!("/api/shelves/{id}/games/{}", encode_component(&gid)),
                                None,
                            )
                            .await;
                        name.set(String::new());
                    }
                    Err(e) => error.set(e.message()),
                }
                reload += 1;
            });
        }
    };
    rsx! {
        div { class: "shelf-button",
            button { class: "secondary", aria_haspopup: "menu", aria_expanded: *open.read(), onclick: move |_| open.toggle(),
                if on.is_empty() { "📚 Add to shelf" } else { "📚 On a shelf" }
            }
            if *open.read() {
                div { class: "shelf-menu panel", role: "menu",
                    for sh in mine {
                        {
                            let id = sh["id"].as_i64().unwrap_or(0);
                            let checked = on.contains(&id);
                            rsx! {
                                label { key: "{id}", class: "check", role: "menuitemcheckbox", aria_checked: checked,
                                    input { r#type: "checkbox", checked, onchange: move |_| toggle.call((id, checked)) }
                                    {format!("{}{}", sh["emoji"].as_str().map(|e| format!("{e} ")).unwrap_or_default(), s(&sh, "name"))}
                                    if sh["household"] == true {
                                        small { class: "muted", " household" }
                                    }
                                }
                            }
                        }
                    }
                    form { class: "inline", onsubmit: create,
                        input { placeholder: "New shelf", value: "{name}", aria_label: "New shelf name", maxlength: 60, oninput: move |e| name.set(e.value()) }
                        button { class: "small", r#type: "submit", disabled: name.read().trim().is_empty(), "Add" }
                    }
                    if !error.read().is_empty() {
                        p { class: "error small", "{error}" }
                    }
                }
            }
        }
    }
}

/// Home: shelves marked for Home, as rows.
#[component]
pub fn HomeShelves() -> Element {
    let client = use_context::<Client>();
    let shelves = use_resource(move || {
        let client = client.clone();
        async move {
            client
                .get_json("/api/shelves")
                .await
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
        }
    });
    let list: Vec<Value> = shelves
        .read()
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|x| x["onHome"] == true && x["games"].as_array().is_some_and(|g| !g.is_empty()))
        .collect();
    rsx! {
        for sh in list {
            section { key: "{sh[\"id\"]}", class: "row shelf",
                div { class: "row-head",
                    h2 {
                        if let Some(e) = sh["emoji"].as_str() { span { aria_hidden: "true", "{e} " } }
                        "{s(&sh, \"name\")}"
                    }
                    if !s(&sh, "description").is_empty() {
                        span { class: "muted small row-sub", "{s(&sh, \"description\")}" }
                    }
                    Link { to: Route::library(&[("tab", "shelves")]), class: "muted small", "All shelves" }
                }
                div { class: "row-track",
                    for g in games_of(&sh) {
                        GameCard { key: "{g.id}", game: g }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn summarises_a_shelf() {
        let sh = serde_json::json!({ "rules": null, "household": true, "onHome": true, "games": [1, 2], "description": "Spooky" });
        assert_eq!(super::shelf_summary(&sh), "Household · on Home · 2 games · Spooky");
    }
}
