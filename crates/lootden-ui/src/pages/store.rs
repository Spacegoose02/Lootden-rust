//! A game from another store (pages/StoreGame.tsx): its details from IGDB, RAWG or Steam,
//! Open in the store's launcher, the person's own title, metadata match and artwork, their
//! journal, favourite/hide, tags and fields, achievements (Steam, Xbox), save backups, and the
//! Steam Workshop.
//!
//! For ATS and ETS2 the truck mods and the household's mod list sit at the bottom (pages/truck.rs).
//!
//! The web has no view of what's installed on this PC (the desktop app's launcher scan), so
//! Play here always hands over to the store. Not here: local screenshots, the desktop app's.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component, with_query};
use serde_json::{Value, json};

use crate::Query;
use crate::Route;
use crate::components::format_playtime;
use crate::layout::use_me;
use crate::pages::discover::{GameMedia, listing_date};
use crate::pages::extras::{AchievementsPanel, JournalPanel, StoreSavesPanel, WorkshopPanel};
use crate::pages::game::ArtworkPicker;

const ROBLOX: &str = "roblox";

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn source_name(p: &str) -> &str {
    match p {
        "igdb" => "IGDB",
        "rawg" => "RAWG",
        "steam" => "Steam",
        other => other,
    }
}

/// `/api/store-games/<addon>/<id>` with an optional tail and the local title.
fn store_path(addon: &str, id: &str, tail: &str, title: &str) -> String {
    let base = format!(
        "/api/store-games/{}/{}{tail}",
        encode_component(addon),
        encode_component(id)
    );
    with_query(&base, &[("title", title)])
}

/// The game as the store lists it, or a stand-in for one only known by its title.
pub fn shown_game(detail: &Value, addon: &str, id: &str, title: &str) -> Value {
    if !detail["game"].is_null() {
        return detail["game"].clone();
    }
    json!({
        "addon": addon, "store": addon, "externalId": id,
        "title": detail["custom"]["title"].as_str().unwrap_or(title),
        "coverUrl": null, "storeUrl": null, "launchUrl": null,
        "playtimeSeconds": null, "lastPlayedAt": null, "libraryGameId": null,
    })
}

#[component]
pub fn StoreGame(addon: String, id: String, query: Query) -> Element {
    let me = use_me();
    let client = use_context::<Client>();
    let title = query.str("title").to_string();
    let mut detail = use_signal(|| None::<Value>);
    let mut error = use_signal(String::new);
    let mut editing = use_signal(|| false);
    let (a2, i2, t2) = (addon.clone(), id.clone(), title.clone());
    use_effect(use_reactive!(|a2, i2, t2| {
        let client = client.clone();
        detail.set(None);
        error.set(String::new());
        spawn(async move {
            match client.get_json(&store_path(&a2, &i2, "", &t2)).await {
                Ok(v) => detail.set(Some(v)),
                Err(e) => error.set(e.message()),
            }
        });
    }));
    let helper_title = detail.read().as_ref().map(|d| {
        shown_game(d, &addon, &id, &title)["title"]
            .as_str()
            .unwrap_or(&title)
            .to_string()
    });
    crate::bandit::use_helper_game(helper_title.map(|t| crate::bandit::HelperGame::store(&addon, &id, &t)));
    if !error.read().is_empty() {
        return rsx! { p { class: "error", "{error}" } };
    }
    let Some(d) = detail.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let client = use_context::<Client>();
    let info = d["info"].clone();
    let game = shown_game(&d, &addon, &id, &title);
    let name = s(&game, "title");
    let store = s(&game, "store");
    let roblox = addon == ROBLOX;
    let date = (!info.is_null() && !roblox).then(|| listing_date(&info));
    let genres = info["genres"]
        .as_array()
        .map(|g| g.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    let facts = [date, Some(genres).filter(|g| !g.is_empty())]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let launch = game["launchUrl"].as_str().map(String::from);
    let played = game["playtimeSeconds"].as_i64().filter(|n| *n > 0);
    let journal_key = format!("store:{addon}:{id}");
    let steam_app = addon == "steam" && !id.is_empty() && id.chars().all(|c| c.is_ascii_digit());
    let kid = me.user.as_ref().is_some_and(|u| u.kid_mode);
    let admin = crate::layout::is_admin(&me);
    let open = {
        let client = client.clone();
        let (addon, id, name) = (addon.clone(), id.clone(), name.clone());
        move |_| {
            // Counted as a play from LootDen, as the TS app does when it hands over to the store.
            let client = client.clone();
            let path = store_path(&addon, &id, "/played", "");
            let body = json!({ "title": name });
            spawn(async move {
                let _ = client.send_json("POST", &path, Some(&body)).await;
            });
        }
    };
    rsx! {
        article { class: "detail store-game",
            if let Some(bg) = d["backgroundUrl"].as_str() {
                div { class: "detail-bg wide", style: crate::components::art_style(&client.url(bg)) }
            }
            div { class: "detail-head", "data-nav-zone": "",
                match d["coverUrl"].as_str() {
                    Some(c) => rsx! { img { class: "cover cover-hero cover-natural", src: client.url(c), alt: "" } },
                    None => rsx! { div { class: "cover cover-hero cover-placeholder", "{name}" } },
                }
                div { class: "detail-info",
                    h1 { "{name}" }
                    p { class: "muted", "{facts}" }
                    div { class: "inline wrap",
                        span { class: "badge", "{store}" }
                        if roblox {
                            if let Some(r) = info["ageRatings"][0]["rating"].as_str() {
                                span { class: "badge", "{r}" }
                            }
                        }
                        if let Some(p) = played {
                            span { class: "badge", "{format_playtime(p)} played" }
                        }
                        if let Some(r) = info["rating"].as_i64() {
                            span { class: "badge", "★ {r}/100" }
                        }
                    }
                    if let Some(at) = game["lastPlayedAt"].as_str() {
                        p { class: "muted small", "Last played {at.get(..10).unwrap_or_default()}" }
                    }
                    if info["developers"].as_array().is_some_and(|d| !d.is_empty()) {
                        p { class: "muted small",
                            "By {info[\"developers\"].as_array().unwrap().iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(\", \")}"
                        }
                    }
                    if let Some(sum) = info["summary"].as_str() {
                        p { class: "summary", "{sum}" }
                    }
                    if info.is_null() {
                        p { class: "muted", "No details found for this title yet. Use Edit to pick the right game." }
                    }
                    div { class: "inline wrap",
                        if let Some(l) = launch {
                            a { class: "button primary", href: "{l}", onclick: open, "Open in {store}" }
                        }
                        if let Some(g) = game["libraryGameId"].as_str() {
                            Link { class: "button secondary", to: Route::game(g), "In LootDen" }
                        }
                        if let Some(u) = game["storeUrl"].as_str() {
                            a { class: "button", href: "{u}", target: "_blank", rel: "noreferrer",
                                if roblox { "Roblox page" } else { "Store page" }
                            }
                        }
                        if !roblox {
                            if let Some(u) = info["url"].as_str() {
                                a { class: "button ghost", href: "{u}", target: "_blank", rel: "noreferrer", "View on {source_name(&s(&info, \"provider\"))}" }
                            }
                            button { class: "ghost", aria_expanded: *editing.read(), onclick: move |_| editing.toggle(),
                                if *editing.read() { "Done editing" } else { "Edit" }
                            }
                        }
                    }
                    if roblox {
                        p { class: "muted small",
                            "Plays in the Roblox app (open LootDen's desktop app on a PC with Roblox installed). It starts signed in to whichever Roblox account that PC uses."
                        }
                    }
                }
            }
            if *editing.read() && me.user.is_some() {
                StoreGameEditor { addon: addon.clone(), id: id.clone(), title: title.clone(), detail: d.clone(), on_change: move |v| detail.set(Some(v)) }
            }
            if me.user.is_some() && !roblox {
                JournalPanel { game_id: journal_key.clone() }
            }
            if me.user.is_some() {
                div { class: "inline mark-row",
                    crate::marks::MarkButtons { game_key: journal_key.clone() }
                }
                crate::marks::TagsPanel { game_key: journal_key.clone() }
            }
            if me.user.is_some() && (addon == "steam" || addon == "xbox") {
                AchievementsPanel { path: store_path(&addon, &id, "/achievements", ""), journal_id: Some(journal_key.clone()) }
            }
            if !info.is_null() {
                GameMedia { info: info.clone() }
            }
            if me.user.is_some() && !roblox {
                StoreSavesPanel { addon: addon.clone(), id: id.clone(), title: name.clone() }
            }
            if steam_app && !kid {
                WorkshopPanel { base: format!("/api/store-games/steam/{}/workshop", encode_component(&id)), on_steam: true, admin }
            }
            if let Some(tg) = (steam_app && !kid).then(|| crate::pages::truck::truck_game_for(Some(id.as_str()), "")).flatten() {
                crate::pages::truck::TruckModsPanel { game: tg }
                crate::pages::truck::TruckModListPanel { game: tg }
            }
            if me.user.is_some()
                && !kid
                && lootden_shared::stardewmods::is_stardew(if addon == "steam" { Some(id.as_str()) } else { None }, Some(&name))
            {
                crate::pages::stardew::StardewModsPanel { admin }
            }
        }
    }
}

/// A person's own title and metadata match for one store game. Only they see the changes.
#[component]
fn StoreGameEditor(addon: String, id: String, title: String, detail: Value, on_change: EventHandler<Value>) -> Element {
    let client = use_context::<Client>();
    let shown = detail["custom"]["title"]
        .as_str()
        .or(detail["game"]["title"].as_str())
        .unwrap_or(&title)
        .to_string();
    let mut name = use_signal(|| shown.clone());
    let mut query = use_signal(|| shown.clone());
    let mut matches = use_signal(|| None::<Vec<Value>>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    // One request at a time; a game detail back replaces the page's.
    let run = use_callback({
        let client = client.clone();
        move |(method, path, body, is_search): (&'static str, String, Option<Value>, bool)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(v) if is_search => matches.set(Some(v.as_array().cloned().unwrap_or_default())),
                    Ok(v) => {
                        matches.set(None);
                        on_change.call(v);
                    }
                    Err(e) => error.set(e.message()),
                }
                busy.set(false);
            });
        }
    });
    let b = *busy.read();
    let (a1, i1, t1) = (addon.clone(), id.clone(), title.clone());
    let put = move |patch: Value| run.call(("PUT", store_path(&a1, &i1, "", &t1), Some(patch), false));
    let put2 = put.clone();
    let put3 = put.clone();
    let put4 = put.clone();
    let store_title = detail["game"]["title"].as_str().unwrap_or(&title).to_string();
    let matched = detail["info"].clone();
    let (a2, i2, t2) = (addon.clone(), id.clone(), title.clone());
    let (a3, i3, t3) = (addon.clone(), id.clone(), title.clone());
    rsx! {
        section { class: "panel store-edit", "data-nav-zone": "",
            h2 { "Edit" }
            p { class: "muted small", "Changes here are yours only, and show on every device you sign in on." }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            h3 { "Title" }
            form {
                class: "inline",
                onsubmit: move |e| {
                    e.prevent_default();
                    let t = name.read().trim().to_string();
                    put(json!({ "title": if t.is_empty() { Value::Null } else { Value::String(t) } }));
                },
                input { value: "{name}", aria_label: "Title", style: "flex: 1", oninput: move |e| name.set(e.value()) }
                button { r#type: "submit", disabled: b || name.read().trim().is_empty() || name.read().trim() == shown, "Save title" }
                if !detail["custom"]["title"].is_null() {
                    button {
                        r#type: "button",
                        class: "ghost",
                        disabled: b,
                        onclick: move |_| {
                            name.set(store_title.clone());
                            put2(json!({ "title": null }));
                        },
                        "Use the store's title"
                    }
                }
            }
            h3 { "Details" }
            p { class: "muted small",
                if matched.is_null() {
                    "Nothing matched this title."
                } else {
                    {
                        format!(
                            "Showing {} from {}{}.",
                            s(&matched, "name"),
                            source_name(&s(&matched, "provider")),
                            if detail["custom"]["match"].is_null() { "" } else { " (picked by you)" }
                        )
                    }
                }
                " Wrong game? Search and pick the right one."
            }
            form {
                class: "inline",
                onsubmit: move |e| {
                    e.prevent_default();
                    let path = format!(
                        "/api/store-games/{}/{}/matches",
                        encode_component(&a2),
                        encode_component(&i2)
                    );
                    run.call(("GET", with_query(&path, &[("q", &query.read()), ("title", &t2)]), None, true));
                },
                input { r#type: "search", value: "{query}", aria_label: "Search for the game", style: "flex: 1", oninput: move |e| query.set(e.value()) }
                button { r#type: "submit", disabled: b || query.read().trim().is_empty(), "Search" }
                button {
                    r#type: "button",
                    class: "secondary",
                    disabled: b,
                    title: "Look the game and its details up again",
                    onclick: move |_| run.call(("POST", store_path(&a3, &i3, "/refresh", &t3), None, false)),
                    "⟳ Refresh details"
                }
                if !detail["custom"]["match"].is_null() {
                    button { r#type: "button", class: "ghost", disabled: b, onclick: move |_| put3(json!({ "match": null })), "Match automatically" }
                }
            }
            if let Some(list) = matches.read().clone() {
                div { class: "match-list",
                    if list.is_empty() {
                        p { class: "muted small", "Nothing found. Try a shorter name." }
                    }
                    for m in list {
                        {
                            let put = put4.clone();
                            let pick = json!({ "match": { "provider": m["provider"], "providerId": m["providerId"] } });
                            let sub = [m["dateText"].as_str().map(String::from), Some(source_name(&s(&m, "provider")).to_string())]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" · ");
                            rsx! {
                                button {
                                    key: "{s(&m, \"provider\")}:{s(&m, \"providerId\")}",
                                    class: "match-option",
                                    disabled: b,
                                    onclick: move |_| put(pick.clone()),
                                    match m["coverUrl"].as_str() {
                                        Some(c) => rsx! { img { src: client.url(c), alt: "", loading: "lazy" } },
                                        None => rsx! { span { class: "match-noimg" } },
                                    }
                                    span {
                                        strong { "{s(&m, \"name\")}" }
                                        small { class: "muted", "{sub}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            ArtworkPicker {
                base: format!("/api/store-games/{}/{}/artwork/", encode_component(&addon), encode_component(&id)),
                title: title.clone(),
                cover: detail["coverUrl"].as_str().map(String::from),
                background: detail["backgroundUrl"].as_str().map(String::from),
                custom_cover: !detail["custom"]["cover"].is_null(),
                custom_background: !detail["custom"]["background"].is_null(),
                reset_label: "Use the found image",
                on_change: move |v| on_change.call(v),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stands_in_for_a_game_only_known_by_title() {
        let d = json!({ "game": null, "custom": { "title": null } });
        let g = shown_game(&d, "gog", "123", "Heroes");
        assert_eq!(g["title"], "Heroes");
        assert_eq!(g["store"], "gog");
        let d = json!({ "game": null, "custom": { "title": "Mine" } });
        assert_eq!(shown_game(&d, "gog", "123", "Heroes")["title"], "Mine");
        assert_eq!(
            store_path("steam", "620", "/refresh", ""),
            "/api/store-games/steam/620/refresh"
        );
        assert_eq!(
            store_path("local", "a b", "", "T"),
            "/api/store-games/local/a%20b?title=T"
        );
    }
}
