//! Emulation (pages/Emulation.tsx): the shelf of console systems, and one system's games with
//! box art shaped like its cases. The emulator and BIOS setup page (`/emulation/setup`) comes
//! with the desktop app's emulator installs.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::{GameSummary, platform_info};
use serde_json::Value;

use crate::Route;
use crate::components::{EmptyState, GameCard, format_bytes};
use crate::layout::{is_admin, use_me};
use crate::{Nav, Query};

/// `GET /api/emulation` once per page.
fn use_overview() -> Resource<Result<Value, String>> {
    let client = use_context::<Client>();
    use_resource(move || {
        let client = client.clone();
        async move { client.get_json("/api/emulation").await.map_err(|e| e.message()) }
    })
}

/// A system's entry in the overview's `platforms` (emulator, runner, note).
fn platform_json<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    data["platforms"].as_array()?.iter().find(|p| p["id"] == id)
}

/// The emulator that plays a system, from the overview.
fn emulator_json<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    let emu = platform_json(data, id)?["emulator"].as_str()?;
    data["emulators"].as_array()?.iter().find(|e| e["id"] == emu)
}

/// " · RetroArch", " · TeknoParrot" or "" for a system tile.
fn player_note(data: &Value, id: &str) -> String {
    match emulator_json(data, id) {
        Some(e) => format!(" · {}", e["name"].as_str().unwrap_or_default()),
        None if platform_json(data, id).is_some_and(|p| p["runner"] == "teknoparrot") => " · TeknoParrot".into(),
        None => String::new(),
    }
}

/// Chips for every system in the library.
#[component]
fn SystemTabs(data: Value, at: String) -> Element {
    let systems: Vec<Value> = data["library"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s["id"] != "pc")
        .collect();
    rsx! {
        nav { class: "system-tabs", aria_label: "Systems",
            Link { to: Route::Emulation {}, class: if at.is_empty() { "active" } else { "" }, "All systems" }
            for s in systems {
                {
                    let id = s["id"].as_str().unwrap_or_default().to_string();
                    let p = platform_info(&id);
                    rsx! {
                        Link {
                            key: "{id}",
                            to: Route::EmulationSystem { platform: id.clone(), query: Query::default() },
                            class: if at == id { "active" } else { "" },
                            style: "--system: {p.color}",
                            "{p.short} "
                            span { class: "muted", "{s[\"count\"]}" }
                        }
                    }
                }
            }
            Link { to: Route::from_path("/emulation/setup"), "Emulators and BIOS" }
        }
    }
}

/// The Emulation shelf: one tile per console, kept apart from the PC library.
#[component]
pub fn Emulation() -> Element {
    let overview = use_overview();
    let data = match &*overview.read() {
        None => return rsx! { p { class: "muted", "Loading…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e}" } },
        Some(Ok(d)) => d.clone(),
    };
    let systems: Vec<Value> = data["library"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s["id"] != "pc")
        .collect();
    let folders = data["platforms"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| p["id"].as_str())
                .filter(|id| *id != "pc")
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    rsx! {
        div { class: "emulation",
            h1 { "Emulation" }
            SystemTabs { data: data.clone(), at: String::new() }
            if systems.is_empty() {
                section { class: "panel",
                    h2 { "No console games yet" }
                    p {
                        "Put console games in an "
                        code { "Emulation" }
                        " folder inside your games folder, one folder per system. Each file or folder in a system's folder is one game:"
                    }
                    pre { class: "code-block",
                        "Emulation/\n  ps1/Crash Bandicoot (USA)/Crash Bandicoot (USA).cue + .bin\n  ps2/Okami (USA).iso\n  snes/Super Mario World (USA).sfc\n  arcade/Daytona3.teknoparrot/  (the game's files, played through TeknoParrot)"
                    }
                    p { class: "muted small",
                        "Folder names: {folders}. Admins can also send a download straight to a system from the Downloads page."
                    }
                }
            } else {
                div { class: "system-grid",
                    for s in systems {
                        {
                            let id = s["id"].as_str().unwrap_or_default().to_string();
                            let p = platform_info(&id);
                            let count = s["count"].as_u64().unwrap_or(0);
                            let size = format_bytes(s["sizeBytes"].as_u64().unwrap_or(0));
                            let player = player_note(&data, &id);
                            let word = if count == 1 { "game" } else { "games" };
                            rsx! {
                                Link {
                                    key: "{id}",
                                    to: Route::EmulationSystem { platform: id.clone(), query: Query::default() },
                                    class: "system-tile",
                                    style: "--system: {p.color}",
                                    span { class: "system-short", "{p.short}" }
                                    span { class: "system-name", "{p.name}" }
                                    span { class: "muted small",
                                        "{count} {word} · {size}{player}"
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

/// One console's shelf, with box art shaped like that console's cases.
#[component]
pub fn EmulationSystem(platform: String, query: Query) -> Element {
    if platform == "setup" {
        return rsx! {
            EmptyState { icon: "🚧", title: "Emulators and BIOS aren't in the new app yet",
                "Setting up emulators comes with the desktop app's installs in a later phase."
            }
        };
    }
    let overview = use_overview();
    let client = use_context::<Client>();
    let admin = is_admin(&use_me());
    let p = platform_info(&platform);
    let id = p.id.clone();
    let search = query.str("search").to_string();
    let sort = query.get("sort").unwrap_or("title").to_string();
    let games = use_resource(use_reactive!(|id, search, sort| {
        let client = client.clone();
        async move {
            crate::sleep(150).await;
            let desc = sort == "added" || sort == "rating";
            client
                .games_where(&[
                    ("platform", &id),
                    ("search", &search),
                    ("sort", &sort),
                    ("order", if desc { "desc" } else { "asc" }),
                ])
                .await
                .unwrap_or_default()
        }
    }));
    let mut note = use_signal(String::new);
    let nav = use_context::<Nav>();
    let list: Option<Vec<GameSummary>> = games.read().clone();
    let ids: Vec<String> = list.iter().flatten().map(|g| g.id.clone()).collect();
    use_effect(use_reactive!(|ids| nav.set_grid(ids)));
    let data = overview.read().clone().and_then(|r| r.ok());
    let emulator = data.as_ref().and_then(|d| emulator_json(d, &p.id)).cloned();
    let pj = data.as_ref().and_then(|d| platform_json(d, &p.id)).cloned();
    let needs = emulator.as_ref().is_some_and(|e| {
        e["bios"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|b| b["required"] == true && (b["platform"].is_null() || b["platform"] == p.id.as_str()))
    });
    let plays = match (&emulator, pj.as_ref().map(|j| j["runner"] == "teknoparrot")) {
        (Some(e), _) => format!(" · plays in {}", e["name"].as_str().unwrap_or_default()),
        (None, Some(true)) => " · plays in TeknoParrot".into(),
        _ => " · no emulator for this system yet".into(),
    };
    let needs_text = if needs {
        if pj.as_ref().is_some_and(|j| j["emulator"] == "eden") {
            " · needs keys"
        } else {
            " · needs a BIOS"
        }
    } else {
        ""
    };
    let count = match &list {
        Some(l) => format!("{} {}", l.len(), if l.len() == 1 { "game" } else { "games" }),
        None => "Loading…".into(),
    };
    let set = {
        let platform = platform.clone();
        let query = query.clone();
        move |key: &'static str, value: String| {
            navigator().replace(Route::EmulationSystem {
                platform: platform.clone(),
                query: query.with(key, &value),
            });
        }
    };
    let set2 = set.clone();
    let refresh = {
        let client = use_context::<Client>();
        let id = p.id.clone();
        let short = p.short.clone();
        move |_| {
            let client = client.clone();
            let (id, short) = (id.clone(), short.clone());
            spawn(async move {
                match client
                    .send_json(
                        "POST",
                        "/api/metadata/refresh",
                        Some(&serde_json::json!({ "scope": id })),
                    )
                    .await
                {
                    Ok(r) => {
                        let n = r["queued"].as_u64().unwrap_or(0);
                        note.set(format!(
                            "Refreshing {n} {short} {} in the background. Reload in a minute to see new box art.",
                            if n == 1 { "game" } else { "games" }
                        ));
                    }
                    Err(e) => note.set(e.message()),
                }
            });
        }
    };
    rsx! {
        div { class: "emulation", style: "--system: {p.color}",
            header { class: "system-banner",
                span { class: "system-short", "{p.short}" }
                div {
                    h1 { "{p.name}" }
                    p { class: "muted small", "{count}{plays}{needs_text}" }
                    if let Some(n) = pj.as_ref().and_then(|j| j["note"].as_str()) {
                        p { class: "muted small", "{n}" }
                    }
                }
            }
            if let Some(d) = data {
                SystemTabs { data: d, at: p.id.clone() }
            }
            div { class: "filters panel",
                input {
                    r#type: "search",
                    placeholder: "Search {p.short} games",
                    value: "{query.str(\"search\")}",
                    aria_label: "Search",
                    oninput: move |e| set("search", e.value()),
                }
                select { aria_label: "Sort", onchange: move |e| set2("sort", e.value()),
                    for (v , label) in [("title", "Title"), ("added", "Recently added"), ("rating", "Rating")] {
                        option { key: "{v}", value: "{v}", selected: sort == v, "{label}" }
                    }
                }
                if admin {
                    button {
                        class: "secondary",
                        title: "Look these games up again with the metadata sources and order under Settings",
                        onclick: refresh,
                        "⟳ Refresh metadata"
                    }
                }
            }
            if !note.read().is_empty() {
                p { class: "muted small", "{note}" }
            }
            match list {
                Some(l) if l.is_empty() => rsx! { p { class: "muted", "No {p.name} games match." } },
                Some(l) => rsx! {
                    div { class: "grid grid-shaped", style: "--cover-aspect: {p.cover_aspect}",
                        for g in l {
                            GameCard { key: "{g.id}", game: g }
                        }
                    }
                },
                None => rsx! {},
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_who_plays_a_system() {
        let data = json!({
            "platforms": [{ "id": "snes", "emulator": "retroarch" }, { "id": "arcade", "emulator": null, "runner": "teknoparrot" }, { "id": "x360", "emulator": null }],
            "emulators": [{ "id": "retroarch", "name": "RetroArch", "bios": [] }],
        });
        assert_eq!(player_note(&data, "snes"), " · RetroArch");
        assert_eq!(player_note(&data, "arcade"), " · TeknoParrot");
        assert_eq!(player_note(&data, "x360"), "");
    }
}
