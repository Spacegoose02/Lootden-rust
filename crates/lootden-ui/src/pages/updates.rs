//! Updates (pages/Updates.tsx): patches and DLC on the server, grouped by the game they belong
//! to. Applying one is the desktop app's job (Phase 3), so here each says how. Admins also get
//! newer copies and DLC found on the household's PCs (pages/pcshare.rs).

use std::collections::HashMap;

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::collate::locale_compare;
use lootden_shared::packages::PackageKind;
use lootden_shared::{GameSummary, version_label};

use crate::Route;
use crate::components::{Cover, format_bytes};
use crate::pages::game::{KindBadge, package_version};

/// How to apply an update or DLC from here (UpdateActions.tsx outside the desktop app).
#[component]
pub fn UpdateActions(update: GameSummary) -> Element {
    if update.base_game_id.is_none() {
        return rsx! { p { class: "muted small", "Update only: its game isn't on the server, so it can't be installed on its own." } };
    }
    rsx! {
        p { class: "muted small",
            "Apply it from the LootDen app, or run "
            code { "lootden apply {update.id}" }
            "."
        }
    }
}

/// Which updates the tabs show.
pub fn shown(addons: &[GameSummary], filter: &str) -> Vec<GameSummary> {
    addons
        .iter()
        .filter(|u| match filter {
            "updates" => u.kind == PackageKind::Update,
            "dlc" => u.kind == PackageKind::Dlc,
            "only" => u.base_game_id.is_none(),
            _ => true,
        })
        .cloned()
        .collect()
}

/// Updates grouped by their game, games by name, update-only packages last.
pub fn group(list: Vec<GameSummary>, games: &HashMap<String, GameSummary>) -> Vec<(String, Vec<GameSummary>)> {
    let mut order: Vec<String> = Vec::new();
    let mut by: HashMap<String, Vec<GameSummary>> = HashMap::new();
    for u in list {
        let k = u.base_game_id.clone().unwrap_or_default();
        if !by.contains_key(&k) {
            order.push(k.clone());
        }
        by.entry(k).or_default().push(u);
    }
    let title = |id: &str| games.get(id).map(|g| g.title.clone()).unwrap_or_default();
    order.sort_by(|a, b| {
        a.is_empty()
            .cmp(&b.is_empty())
            .then_with(|| locale_compare(&title(a), &title(b)))
    });
    order
        .into_iter()
        .map(|k| {
            let v = by.remove(&k).unwrap_or_default();
            (k, v)
        })
        .collect()
}

#[component]
pub fn Updates() -> Element {
    let client = use_context::<Client>();
    let admin = crate::layout::is_admin(&crate::layout::use_me());
    let data = use_resource(move || {
        let client = client.clone();
        async move {
            let addons = client
                .games_where(&[("kind", "addon"), ("sort", "added"), ("order", "desc")])
                .await?;
            let games = client.games().await?;
            Ok::<_, lootden_client::Error>((addons, games))
        }
    });
    let mut filter = use_signal(|| "all".to_string());
    let (addons, games) = match &*data.read() {
        None => return rsx! { p { class: "muted", "Loading…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e.message()}" } },
        Some(Ok(d)) => d.clone(),
    };
    let by_id: HashMap<String, GameSummary> = games.iter().map(|g| (g.id.clone(), g.clone())).collect();
    let f = filter.read().clone();
    let groups = group(shown(&addons, &f), &by_id);
    let moved: Vec<GameSummary> = games
        .iter()
        .filter(|g| {
            g.kind_reason
                .as_ref()
                .is_some_and(|r| r.by == "size" || r.by == "content")
        })
        .cloned()
        .collect();
    rsx! {
        section { class: "pkg-page",
            h1 { "Updates" }
            p { class: "muted",
                "Patches and DLC on the server, apart from full games. Apply one to a game installed on this PC; the files it replaces are kept so it can be undone."
            }
            if admin {
                crate::pages::pcshare::RefreshFromPc {}
                crate::pages::pcshare::DlcFromPc {}
            }
            div { class: "tabs",
                for (id , label) in [("all", "All"), ("updates", "Updates"), ("dlc", "DLC"), ("only", "Update only")] {
                    button {
                        key: "{id}",
                        class: if f == id { "tab active" } else { "tab" },
                        onclick: move |_| filter.set(id.to_string()),
                        "{label} "
                        span { class: "muted", "{shown(&addons, id).len()}" }
                    }
                }
            }
            if addons.is_empty() {
                div { class: "panel",
                    p { "No updates or DLC on the server yet." }
                    p { class: "muted small",
                        "Put patches in an "
                        code { "Updates" }
                        " folder (and DLC in "
                        code { "DLC" }
                        ") in your games folder, or name them like "
                        code { "Game Name Update v1.2" }
                        ". Each is matched to its game by name."
                    }
                }
            } else if groups.is_empty() {
                p { class: "muted", "Nothing here." }
            }
            if !moved.is_empty() && f == "all" {
                article { class: "panel pkg-group",
                    h2 { "Full games named as updates" }
                    p { class: "muted small", "These are as big as their game, or hold a full installer, so they're in the library as games. An admin can change that from their page." }
                    ul { class: "pkg-list",
                        for g in moved {
                            li { key: "{g.id}",
                                div { class: "pkg-title",
                                    Link { to: Route::game(&g.id), "{g.title}" }
                                    KindBadge { kind: g.kind, reason: g.kind_reason.clone(), detail: true }
                                }
                            }
                        }
                    }
                }
            }
            for (base_id , items) in groups {
                {
                    let base = by_id.get(&base_id).cloned();
                    rsx! {
                        article { key: "{base_id}", class: "panel pkg-group",
                            header { class: "pkg-head",
                                if let Some(b) = &base {
                                    Link { to: Route::game(&b.id), class: "pkg-cover",
                                        Cover { id: b.id.clone(), title: b.title.clone(), cover_url: b.cover_url.clone() }
                                    }
                                }
                                div {
                                    h2 {
                                        match &base {
                                            Some(b) => rsx! { Link { to: Route::game(&b.id), "{b.title}" } },
                                            None => rsx! { "Update only" },
                                        }
                                    }
                                    p { class: "muted small",
                                        match &base {
                                            None => "Their games aren't on the server. An admin can match them to a game from their page.".to_string(),
                                            Some(b) => b.version.as_deref().map(|v| format!("Server copy {}", version_label(v))).unwrap_or_default(),
                                        }
                                    }
                                }
                            }
                            ul { class: "pkg-list",
                                for u in items {
                                    li { key: "{u.id}",
                                        div { class: "pkg-title",
                                            Link { to: Route::game(&u.id), "{u.title}" }
                                            KindBadge { kind: u.kind, reason: u.kind_reason.clone() }
                                            if !package_version(&u).is_empty() {
                                                span { class: "muted small", "{package_version(&u)}" }
                                            }
                                            span { class: "muted small", "{format_bytes(u.size_bytes)}" }
                                        }
                                        UpdateActions { update: u.clone() }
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
