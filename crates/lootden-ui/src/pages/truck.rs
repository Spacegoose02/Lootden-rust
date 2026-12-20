//! American Truck Simulator and Euro Truck Simulator 2 mods kept on the server for every PC
//! (components/TruckMods.tsx), as the browser sees it: the shared mods with what game version
//! each was made for, Download and Delete. This PC's mod folder, installing and the shared mod
//! list with its load order are the desktop app's (and a later port).

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::truckmods::{TruckGame, TruckMod};

use crate::components::format_bytes;
use crate::pages::settings::ConfirmButton;

/// The game's name, short name and TruckyMods page.
pub fn truck_info(g: TruckGame) -> (&'static str, &'static str, &'static str) {
    match g {
        TruckGame::Ats => (
            "American Truck Simulator",
            "ATS",
            "https://truckymods.io/american-truck-simulator",
        ),
        TruckGame::Ets2 => (
            "Euro Truck Simulator 2",
            "ETS2",
            "https://truckymods.io/euro-truck-simulator-2",
        ),
    }
}

/// A library or store game is a truck game when its Steam app id or its title says so
/// (shared `truckGameFor`).
pub fn truck_game_for(steam_app_id: Option<&str>, title: &str) -> Option<TruckGame> {
    for g in [TruckGame::Ats, TruckGame::Ets2] {
        if steam_app_id == Some(g.steam_app_id()) {
            return Some(g);
        }
    }
    let t = title.to_lowercase();
    if t.contains("american truck simulator") {
        return Some(TruckGame::Ats);
    }
    if t.contains("euro truck simulator 2") {
        return Some(TruckGame::Ets2);
    }
    None
}

/// "1.53, 1.54" from "1.53.*", "1.54.*".
fn for_list(v: &[String]) -> String {
    v.iter()
        .map(|x| x.strip_suffix(".*").unwrap_or(x))
        .collect::<Vec<_>>()
        .join(", ")
}

#[component]
pub fn TruckModsPanel(game: TruckGame) -> Element {
    let client = use_context::<Client>();
    let (name, short, trucky) = truck_info(game);
    let mut reload = use_signal(|| 0u32);
    let mut error = use_signal(String::new);
    let shared = use_resource(use_reactive!(|game| {
        let client = client.clone();
        let _ = reload();
        async move {
            client
                .send_as::<Vec<TruckMod>>("GET", &format!("/api/truck-mods?game={}", game.id()), None)
                .await
                .unwrap_or_else(|e| {
                    error.set(e.message());
                    Vec::new()
                })
        }
    }));
    let remove = use_callback({
        let client = use_context::<Client>();
        move |id: i64| {
            let client = client.clone();
            spawn(async move {
                if let Err(e) = client.send_json("DELETE", &format!("/api/truck-mods/{id}"), None).await {
                    error.set(e.message());
                }
                reload += 1;
            });
        }
    });
    let client = use_context::<Client>();
    let list = shared.read().clone();
    rsx! {
        section { class: "row truck-mods",
            div { class: "inline wrap", style: "justify-content: space-between",
                h2 { "{short} mods" }
                span { class: "inline wrap",
                    a { class: "button small", href: trucky, target: "_blank", rel: "noreferrer", "Get mods on TruckyMods" }
                }
            }
            p { class: "muted small", "Open LootDen's desktop app to download mods straight into the game's mod folder. Mods kept on the server are below." }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
            h3 { class: "small",
                "On the server for every PC"
                if let Some(l) = &list {
                    " ({l.len()})"
                }
            }
            if list.as_ref().is_some_and(|l| l.is_empty()) {
                p { class: "muted small", "Nothing yet. Mods downloaded in LootDen's browser land here." }
            }
            if let Some(l) = list.filter(|l| !l.is_empty()) {
                ul { class: "pkg-list truck-mod-list",
                    for m in l {
                        {
                            let versions = for_list(&m.compatible_versions);
                            // Without this PC's game version the fit can't be told (shared `truckModFit`).
                            let hint = if versions.is_empty() {
                                "The mod doesn't say which game versions it's for, or LootDen couldn't read it".to_string()
                            } else {
                                format!("The mod doesn't say which game versions it's for, or LootDen couldn't read it. Made for {versions}")
                            };
                            let day = m.updated_at.get(..10).unwrap_or_default().to_string();
                            let added = m.added_by.as_ref().map(|a| format!(" · added by {a}")).unwrap_or_default();
                            let (id, title) = (m.id, m.title.clone());
                            rsx! {
                                li { key: "{id}",
                                    div { class: "pkg-title",
                                        strong { "{m.title}" }
                                        if let Some(v) = &m.mod_version {
                                            span { class: "muted small", "v{v}" }
                                        }
                                        span { class: "badge badge-muted", title: "{hint}",
                                            "Unknown"
                                            if !versions.is_empty() { " ({versions})" }
                                        }
                                    }
                                    div { class: "inline wrap small",
                                        span { class: "muted", "{format_bytes(m.size_bytes.max(0) as u64)} · {m.file_name}{added} · {day}" }
                                        if let Some(u) = &m.source_url {
                                            a { href: "{u}", target: "_blank", rel: "noreferrer", "Mod page" }
                                        }
                                        a { class: "button ghost small", href: client.url(&format!("/api/truck-mods/{id}/file")), "Download" }
                                        if m.can_delete {
                                            ConfirmButton {
                                                label: "Delete",
                                                class: "ghost small",
                                                question: "Delete {title} from the server? PCs that have it keep their copy.",
                                                onconfirm: move |_| remove.call(id),
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            p { class: "muted small", "{name}: the shared mod list and load order are set up from the desktop app for now." }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spots_truck_games() {
        assert_eq!(truck_game_for(Some("270880"), "x"), Some(TruckGame::Ats));
        assert_eq!(
            truck_game_for(None, "Euro Truck Simulator 2 (v1.53)"),
            Some(TruckGame::Ets2)
        );
        assert_eq!(truck_game_for(Some("620"), "Portal 2"), None);
        assert_eq!(for_list(&["1.53.*".into(), "1.54".into()]), "1.53, 1.54");
    }
}
