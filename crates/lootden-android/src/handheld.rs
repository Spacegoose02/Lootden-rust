//! On this handheld (`/handheld`, DeviceApps.tsx): the Android games and apps installed on the
//! device, to start from LootDen. Games are what Android files under Games; anything can be
//! moved between the two, as some games don't say they're games.

use std::collections::HashMap;

use dioxus::prelude::*;
use lootden_ui::Route;

use crate::android::{self, DeviceApp};
use crate::install::{Library, format_bytes};

/// The LootDen games this handheld installed from APKs, by package.
fn from_lootden() -> HashMap<String, String> {
    let Ok(files) = android::files_dir() else {
        return HashMap::new();
    };
    Library::new(&files)
        .all()
        .into_iter()
        .filter_map(|g| g.package.map(|p| (p, g.game_id)))
        .collect()
}

/// Games first, then apps, each by name.
fn load() -> Result<Vec<DeviceApp>, String> {
    let mut apps = android::device_apps()?;
    apps.sort_by_key(|a| (!a.game, a.label.to_lowercase()));
    Ok(apps)
}

#[component]
pub fn DeviceApps() -> Element {
    let mut apps = use_signal(|| None::<Vec<DeviceApp>>);
    let mut games_tab = use_signal(|| true);
    let mut search = use_signal(String::new);
    let mut error = use_signal(String::new);
    let mut open = use_signal(|| None::<String>);
    let ours = use_hook(from_lootden);

    let mut reload = move || match load() {
        Ok(v) => apps.set(Some(v)),
        Err(e) => error.set(e),
    };
    use_hook(move || {
        reload();
        // Back from Android's installer, uninstaller or app settings: the list may have changed.
        spawn(async move {
            let mut seen = android::resumes();
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                let now = android::resumes();
                if now != seen {
                    seen = now;
                    reload();
                }
            }
        });
    });

    let all = apps.read().clone();
    let q = search().trim().to_lowercase();
    let shown: Vec<DeviceApp> = all
        .iter()
        .flatten()
        .filter(|a| {
            a.game == games_tab() && (q.is_empty() || a.label.to_lowercase().contains(&q) || a.package.contains(&q))
        })
        .cloned()
        .collect();
    let games = all.iter().flatten().filter(|a| a.game).count();
    let others = all.iter().flatten().filter(|a| !a.game).count();

    rsx! {
        div { class: "device-apps",
            h1 { "On this handheld" }
            p { class: "muted",
                "Android games and apps installed on this handheld. Android games on your LootDen server are under "
                Link { to: Route::from_path("/emulation/android"), "Emulation, Android" }
                ": installing one there puts it here too."
            }
            div { class: "inline device-apps-bar",
                nav { class: "system-tabs", aria_label: "Games or apps",
                    a {
                        href: "#games",
                        class: if games_tab() { "active" } else { "" },
                        onclick: move |e| {
                            e.prevent_default();
                            games_tab.set(true);
                        },
                        "Games "
                        span { class: "muted", "{games}" }
                    }
                    a {
                        href: "#apps",
                        class: if !games_tab() { "active" } else { "" },
                        onclick: move |e| {
                            e.prevent_default();
                            games_tab.set(false);
                        },
                        "Apps "
                        span { class: "muted", "{others}" }
                    }
                }
                input {
                    r#type: "search",
                    placeholder: "Search",
                    aria_label: "Search games and apps",
                    value: "{search}",
                    oninput: move |e| search.set(e.value()),
                }
            }
            if !error().is_empty() {
                p { class: "error", "{error}" }
            }
            if all.is_none() {
                p { class: "muted", "Looking at what's installed…" }
            } else if shown.is_empty() {
                p { class: "panel muted",
                    if !q.is_empty() {
                        "Nothing matches."
                    } else if games_tab() {
                        "No games found. Some games don't tell Android they're games: find them under Apps and choose Move to Games."
                    } else {
                        "No other apps."
                    }
                }
            } else {
                div { class: "device-app-grid",
                    for a in shown {
                        AppTile {
                            key: "{a.package}",
                            game_id: ours.get(&a.package).cloned(),
                            open: open() == Some(a.package.clone()),
                            on_toggle: move |pkg: String| open.set(if open() == Some(pkg.clone()) { None } else { Some(pkg) }),
                            on_error: move |e: String| error.set(e),
                            on_moved: move |_| {
                                open.set(None);
                                reload();
                            },
                            app: a,
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn AppTile(
    app: DeviceApp,
    game_id: Option<String>,
    open: bool,
    on_toggle: EventHandler<String>,
    on_error: EventHandler<String>,
    on_moved: EventHandler<()>,
) -> Element {
    let pkg = app.package.clone();
    let details: Vec<String> = [
        app.version.as_ref().map(|v| format!("Version {v}")),
        (app.size_bytes > 0).then(|| format_bytes(app.size_bytes)),
        app.system.then(|| "Came with the handheld".to_string()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let initial = app.label.chars().next().map(String::from).unwrap_or_default();
    let (p1, p2, p3, p4, p5) = (pkg.clone(), pkg.clone(), pkg.clone(), pkg.clone(), pkg.clone());
    let (game, detected) = (app.game, app.detected_game);
    rsx! {
        div { class: "device-app",
            button {
                class: "device-app-main",
                title: "Open {app.label}",
                onclick: move |_| {
                    on_error.call(String::new());
                    if let Err(e) = android::launch_app(&p1) {
                        on_error.call(e);
                    }
                },
                if let Some(icon) = &app.icon {
                    img { src: "{icon}", alt: "", width: "64", height: "64" }
                } else {
                    span { class: "device-app-noicon", "{initial}" }
                }
                span { class: "device-app-label", "{app.label}" }
            }
            button {
                class: "ghost small device-app-more",
                aria_label: "More for {app.label}",
                aria_expanded: "{open}",
                onclick: move |_| on_toggle.call(p2.clone()),
                "⋯"
            }
            if open {
                div { class: "device-app-menu",
                    p { class: "muted small", {details.join(" · ")} }
                    if let Some(id) = &game_id {
                        Link { class: "button small secondary", to: Route::from_path(&format!("/games/{id}")), "In LootDen" }
                    }
                    button {
                        class: "small secondary",
                        onclick: move |_| {
                            let to_game = !game;
                            // Back to Android's own sorting when that's where it's going anyway.
                            let kind = if to_game == detected { "" } else if to_game { "game" } else { "app" };
                            android::set_app_kind(&p3, kind);
                            on_moved.call(());
                        },
                        if game { "Move to Apps" } else { "Move to Games" }
                    }
                    button { class: "small ghost", onclick: move |_| android::app_details(&p4), "App info" }
                    if !app.system {
                        button { class: "small ghost", onclick: move |_| android::uninstall_app(&p5), "Uninstall" }
                    }
                }
            }
        }
    }
}
