//! A game's page (pages/GameDetail.tsx): art, details, badges (earn locks, ROM checks), Send
//! to PC and chat buttons, how to install it, then tabs: Overview (journal, achievements, play
//! history, screenshots, trending mods, Steam Workshop), Updates (its updates and DLC, the
//! developer's latest posts), Saves & files (save backups, PS3 licences, the file list with
//! downloads) and,
//! for admins, Admin (what the entry is, metadata matching, overrides, artwork, Den Duty
//! earners, deleting the game). The panels from their own TS components are in `gamepanels`.
//!
//! The desktop app's Install button (download, unpack, install, play) comes in Phase 3.
//! Trailers are in `preview`; streaming is desktop-only and not on this page.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component, with_query};
use lootden_shared::packages::{PackageKind, version_label};
use lootden_shared::{GameDetail as Game, GameSummary, KindReason, SetupKind, TOGETHER_TAGS, together_label};

use crate::components::{Badges, Cover, EmptyState, LoadError, format_bytes};
use crate::layout::{is_admin, use_me};
use crate::pages::gamepanels as gp;
use crate::{Nav, Query, Route, Select};

/// "v1.2 → v1.3", "v1.3" or "" for an update or DLC (UpdateActions.tsx `versionLabel`).
pub(crate) fn package_version(g: &GameSummary) -> String {
    match (&g.from_version, &g.version) {
        (Some(f), Some(v)) => format!("{} → {}", version_label(f), version_label(v)),
        (None, Some(v)) => version_label(v),
        _ => String::new(),
    }
}

fn reason_label(by: &str) -> &str {
    match by {
        "admin" => "set by admin",
        "folder" => "folder",
        "name" => "name",
        "size" => "size",
        "content" => "files",
        other => other,
    }
}

fn kind_str(k: PackageKind) -> &'static str {
    match k {
        PackageKind::Game => "game",
        PackageKind::Update => "update",
        PackageKind::Dlc => "dlc",
    }
}

/// What LootDen decided an entry is and why: "Update · name", "Full game · size".
#[component]
pub(crate) fn KindBadge(kind: PackageKind, reason: Option<KindReason>, #[props(default)] detail: bool) -> Element {
    let Some(r) = reason else { return rsx! {} };
    let label = match kind {
        PackageKind::Dlc => "DLC",
        PackageKind::Update => "Update",
        PackageKind::Game => "Full game",
    };
    let note = r
        .note
        .split_once(':')
        .filter(|(h, _)| !h.contains(' ') || h.len() < 40)
        .map(|(_, t)| t.trim_start())
        .unwrap_or(&r.note)
        .to_string();
    rsx! {
        span { class: "kind-reason",
            span {
                class: "badge kind-{kind_str(kind)} conf-{r.confidence}",
                title: "{r.note} ({r.confidence} confidence)",
                "{label} · {reason_label(&r.by)}"
                if r.confidence == "low" { " ?" }
            }
            if detail {
                span { class: "muted small", "{note}" }
            }
        }
    }
}

#[component]
pub fn GameDetail(id: String, query: Query) -> Element {
    let client = use_context::<Client>();
    let mut attempt = use_signal(|| 0u32);
    let mut game = use_signal(|| None::<Game>);
    let mut error = use_signal(|| None::<(String, bool)>);
    let id2 = id.clone();
    use_resource(use_reactive!(|id2| {
        let client = client.clone();
        let _ = attempt();
        async move {
            game.set(None);
            error.set(None);
            match client.game(&id2).await {
                Ok(g) => game.set(Some(g)),
                Err(e) => error.set(Some((e.message(), e.status() == Some(404)))),
            }
        }
    }));
    let mut tab = use_signal(|| query.get("tab").unwrap_or("overview").to_string());
    crate::bandit::use_helper_game(
        game.read()
            .as_ref()
            .map(|g| crate::bandit::HelperGame::library(&g.summary.id, &g.summary.title)),
    );
    let nav = use_context::<Nav>();
    use_effect(move || nav.set_rows(Vec::new()));

    if let Some((msg, gone)) = error.read().clone() {
        if gone {
            return rsx! {
                EmptyState { icon: "📦", title: "This game isn't in the library any more",
                    "It may have been renamed or removed from the server's games folder."
                    div {
                        Link { class: "button secondary", to: Route::library(&[("tab", "all")]), "Back to the library" }
                    }
                }
            };
        }
        return rsx! { LoadError { what: "this game", message: msg, on_retry: move |_| attempt += 1 } };
    }
    let Some(g) = game.read().clone() else {
        return rsx! {
            article { class: "detail detail-loading", role: "status", aria_label: "Loading game",
                div { class: "detail-head",
                    div { class: "skeleton skeleton-card detail-skeleton-cover" }
                    div { class: "detail-info",
                        div { class: "skeleton skeleton-line", style: "height: 2rem; width: 60%" }
                        div { class: "skeleton skeleton-line", style: "width: 40%" }
                        div { class: "skeleton skeleton-line", style: "width: 80%" }
                    }
                }
            }
        };
    };
    let me = use_me();
    let admin = is_admin(&me);
    let s = &g.summary;
    let is_addon = s.kind != PackageKind::Game;
    let client = use_context::<Client>();
    let art = g.background_url.clone().or(s.cover_url.clone()).map(|u| client.url(&u));
    let facts = [
        s.release_year.map(|y| y.to_string()),
        Some(s.genres.join(", ")).filter(|x| !x.is_empty()),
        Some(format_bytes(s.size_bytes)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let m = g.metadata.clone();
    let mut tabs: Vec<(&str, &str)> = vec![
        ("overview", "Overview"),
        (
            "updates",
            if s.platform == "pc" && !is_addon {
                "Updates & mods"
            } else {
                "Updates"
            },
        ),
        ("files", "Saves & files"),
    ];
    if admin {
        tabs.push(("admin", "Admin"));
    }
    let open = if tabs.iter().any(|(t, _)| *t == *tab.read()) {
        tab.read().clone()
    } else {
        "overview".to_string()
    };
    let on_change = move |ng: Game| game.set(Some(ng));

    rsx! {
        article { class: "detail",
            div {
                class: if g.background_url.is_some() { "detail-bg wide" } else { "detail-bg" },
                style: art.map(|a| crate::components::art_style(&a)),
            }
            div { class: "detail-head",
                Cover { id: s.id.clone(), title: s.title.clone(), cover_url: s.cover_url.clone(), background_url: g.background_url.clone(), hero: true }
                div { class: "detail-info",
                    h1 { "{s.title}" }
                    p { class: "muted", "{facts}" }
                    if is_addon {
                        p { class: "pkg-for",
                            if s.kind_reason.is_some() {
                                KindBadge { kind: s.kind, reason: s.kind_reason.clone() }
                            } else {
                                span { class: "badge badge-muted", if s.kind == PackageKind::Dlc { "DLC" } else { "Update" } }
                            }
                            " "
                            if let Some(base) = &g.base_game {
                                "for "
                                Link { to: Route::game(&base.id), "{base.title}" }
                            } else {
                                "Update only: its game isn't on the server"
                            }
                            if !package_version(s).is_empty() {
                                span { class: "muted", " · {package_version(s)}" }
                            }
                        }
                    }
                    if !is_addon && s.kind_reason.is_some() {
                        p { class: "pkg-for",
                            KindBadge { kind: s.kind, reason: s.kind_reason.clone(), detail: true }
                        }
                    }
                    Badges { game: s.clone() }
                    if me.user.is_some() && !is_addon {
                        gp::EarnLockBanner { game_id: s.id.clone() }
                    }
                    if s.platform == "pc" {
                        if let Some(app) = g.metadata.as_ref().and_then(|m| m.steam_app_id.clone()) {
                            crate::pages::extras::CompatBadges { steam_app_id: app }
                        }
                    }
                    if s.platform != "pc" && s.platform != "android" && !is_addon {
                        gp::RomBadge { game_id: s.id.clone(), admin }
                    }
                    if me.user.is_some() && !is_addon {
                        div { class: "inline wrap mark-row",
                            crate::pages::shelves::ShelfButton { game_id: s.id.clone() }
                            crate::marks::MarkButtons { game_key: s.id.clone() }
                            gp::SendToPcButton { game_id: s.id.clone(), title: s.title.clone(), size_bytes: s.size_bytes, platform: s.platform.clone() }
                            crate::chat_buttons::ChatButtons { game_id: s.id.clone() }
                        }
                    }
                    if let Some(m) = &m {
                        if !m.age_ratings.is_empty() {
                            p { class: "muted small",
                                "Age ratings: "
                                {m.age_ratings.iter().map(|r| format!("{} {}", r.organization, r.rating)).collect::<Vec<_>>().join(", ")}
                            }
                        }
                        if let Some(sum) = &m.summary {
                            p { class: "summary", "{sum}" }
                        }
                    }
                    if crate::pages::play::plays_in_browser(&g) {
                        crate::pages::play::PlayInBrowserButton { game: g.clone() }
                    }
                    InstallPanel { game: g.clone() }
                }
            }
            div { class: "segmented detail-tabs", role: "tablist", aria_label: "Game sections",
                for (t , label) in tabs.iter().copied() {
                    button {
                        key: "{t}",
                        role: "tab",
                        aria_selected: open == t,
                        class: if open == t { "active" },
                        onclick: move |_| tab.set(t.to_string()),
                        {crate::t(label)}
                    }
                }
            }
            match open.as_str() {
                "updates" => rsx! {
                    if !g.addons.is_empty() {
                        section { class: "panel",
                            h2 { "Updates and DLC" }
                            ul { class: "pkg-list",
                                for u in g.addons.iter() {
                                    li { key: "{u.id}",
                                        div { class: "pkg-title",
                                            Link { to: Route::game(&u.id), "{u.title}" }
                                            KindBadge { kind: u.kind, reason: u.kind_reason.clone() }
                                            if !package_version(u).is_empty() {
                                                span { class: "muted small", "{package_version(u)}" }
                                            }
                                            span { class: "muted small", "{format_bytes(u.size_bytes)}" }
                                        }
                                        crate::pages::updates::UpdateActions { update: u.clone() }
                                    }
                                }
                            }
                        }
                    } else {
                        p { class: "muted", "No updates or DLC for this game on the server." }
                    }
                    if !is_addon {
                        gp::UpdatesPanel { game_id: s.id.clone() }
                    }
                },
                "files" => rsx! {
                    if !is_addon {
                        gp::SavesPanel { game: g.clone(), on_change }
                    }
                    if s.platform == "ps3" && !is_addon {
                        gp::LicencesPanel { game_id: s.id.clone(), is_admin: admin }
                    }
                    section { class: "panel",
                        h2 { {crate::t("Files")} }
                        table { class: "table",
                            tbody {
                                for f in g.files.iter() {
                                    tr { key: "{f.index}",
                                        td {
                                            a {
                                                href: client.url(&format!("/api/games/{}/files/{}", encode_component(&s.id), f.index)),
                                                download: "",
                                                "{f.path}"
                                            }
                                        }
                                        td { class: "muted", {f.archive.map(|a| format!("{a:?}").to_uppercase()).unwrap_or_default()} }
                                        td { class: "num", "{format_bytes(f.size)}" }
                                    }
                                }
                            }
                        }
                    }
                },
                "admin" if admin => rsx! {
                    if s.platform == "pc" {
                        PackageAdmin { game: g.clone(), on_change }
                    }
                    AdminTools { game: g.clone(), on_change }
                    if !is_addon {
                        gp::EarnersAdmin { game_id: s.id.clone() }
                        crate::pages::extras::ManualAdmin { game_id: s.id.clone() }
                    }
                },
                _ => rsx! {
                    if me.user.is_some() && !is_addon {
                        crate::pages::extras::JournalPanel { game_id: s.id.clone() }
                        crate::pages::extras::AchievementsPanel {
                            path: format!("/api/games/{}/achievements", encode_component(&s.id)),
                            journal_id: Some(s.id.clone()),
                        }
                        gp::GameSessionsPanel { game_id: s.id.clone() }
                        crate::marks::TagsPanel { game_key: s.id.clone() }
                    }
                    if !is_addon {
                        crate::pages::extras::ManualsPanel { game_id: s.id.clone(), title: s.title.clone() }
                        crate::pages::guides::GuidesPanel { game_id: s.id.clone(), title: s.title.clone(), is_admin: admin, can_add: me.user.is_some() }
                    }
                    if let Some(m) = m.filter(|m| !m.screenshots.is_empty()) {
                        section { class: "row",
                            h2 { {crate::t("Screenshots")} }
                            div { class: "row-track shots",
                                for shot in m.screenshots.iter() {
                                    a { key: "{shot}", href: client.url(shot), target: "_blank", rel: "noreferrer",
                                        img { src: client.url(shot), alt: "", loading: "lazy" }
                                    }
                                }
                            }
                        }
                    }
                    if s.platform == "pc" && !is_addon {
                        crate::pages::extras::ModsPanel { game_id: s.id.clone(), title: s.title.clone() }
                        if !me.user.as_ref().is_some_and(|u| u.kid_mode) {
                            crate::pages::extras::WorkshopPanel { base: format!("/api/games/{}/workshop", encode_component(&s.id)), admin }
                        }
                        if me.user.as_ref().is_some_and(|u| !u.kid_mode)
                            && lootden_shared::stardewmods::is_stardew(
                                g.metadata.as_ref().and_then(|m| m.steam_app_id.as_deref()),
                                Some(&s.title),
                            )
                        {
                            crate::pages::stardew::StardewModsPanel { admin }
                        }
                        if let Some(tg) = (!me.user.as_ref().is_some_and(|u| u.kid_mode))
                            .then(|| crate::pages::truck::truck_game_for(g.metadata.as_ref().and_then(|m| m.steam_app_id.as_deref()), &s.title))
                            .flatten()
                        {
                            crate::pages::truck::TruckModsPanel { game: tg }
                            crate::pages::truck::TruckModListPanel { game: tg }
                        }
                    }
                },
            }
        }
    }
}

/// How to get the game onto a device.
#[component]
fn InstallPanel(game: Game) -> Element {
    let s = &game.summary;
    let mut copied = use_signal(|| false);
    // The desktop app installs, plays and removes games itself.
    if crate::local::use_local().is_some() {
        return rsx! { crate::local::LocalPanel { game: game.clone() } };
    }
    if s.kind != PackageKind::Game {
        return rsx! {
            div { class: "install panel",
                p { class: "muted small", "Updates and DLC are applied over the installed game by the LootDen app." }
            }
        };
    }
    if crate::native_renderer() {
        return rsx! {
            div { class: "install panel",
                button { class: "primary", disabled: true, "Install" }
                p { class: "muted small", "Installing from this app comes in a later phase of the rewrite. Use the LootDen app for now." }
            }
        };
    }
    if s.platform == "android" {
        return rsx! {
            div { class: "install panel",
                p { class: "muted small",
                    "An Android game: it installs on an Android handheld or phone with the LootDen Android app ("
                    Link { to: Route::from_path("/apps"), "Get the app" }
                    "). Send it to one, or open this page on the handheld."
                }
            }
        };
    }
    let command = format!("lootden install {}", s.id);
    let cmd = command.clone();
    rsx! {
        div { class: "install panel",
            a { class: "button primary", href: "lootden://install/{s.id}", {crate::t("Install on this PC")} }
            p { class: "muted small",
                "Opens the LootDen app. Or run "
                code {
                    role: "button",
                    tabindex: "0",
                    onclick: move |_| {
                        copy_text(&cmd);
                        copied.set(true);
                    },
                    "{command}"
                }
                if *copied.read() { " (copied)" }
                " with the command-line client. Archives are unpacked and removed automatically."
            }
        }
    }
}

fn copy_text(_text: &str) {
    #[cfg(feature = "web")]
    if let Some(w) = web_sys::window() {
        let _ = w.navigator().clipboard().write_text(_text);
    }
}

/// Admin: say what an entry is (game, update or DLC) and which game an update belongs to.
#[component]
fn PackageAdmin(game: Game, on_change: EventHandler<Game>) -> Element {
    let client = use_context::<Client>();
    let is_addon = game.summary.kind != PackageKind::Game;
    let games = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move {
                if is_addon {
                    client.games_where(&[("platform", "pc")]).await.unwrap_or_default()
                } else {
                    Vec::new()
                }
            }
        }
    });
    let mut error = use_signal(String::new);
    let id = game.summary.id.clone();
    let save = use_callback(move |patch: serde_json::Value| {
        let client = client.clone();
        let id = id.clone();
        spawn(async move {
            error.set(String::new());
            match client
                .send_as::<Game>(
                    "PUT",
                    &format!("/api/games/{}/package", encode_component(&id)),
                    Some(&patch),
                )
                .await
            {
                Ok(g) => on_change.call(g),
                Err(e) => error.set(e.message()),
            }
        });
    });
    let po = &game.package_overrides;
    let auto = po.kind.is_none();
    let s = &game.summary;
    let how = if auto {
        format!(
            "Worked out from its {}",
            match s.kind_reason.as_ref().map(|r| r.by.as_str()) {
                Some("folder") => "folder",
                Some("size") => "size next to its game",
                Some("content") => "files",
                _ => "name",
            }
        )
    } else {
        "Changed by an admin".into()
    };
    let why = match (&s.kind_reason, auto) {
        (Some(r), true) => format!(" ({})", r.note),
        _ => String::new(),
    };
    let kind_value = po.kind.map(kind_str).unwrap_or("");
    let auto_kind = if s.kind == PackageKind::Dlc {
        "DLC"
    } else {
        kind_str(s.kind)
    };
    let base_value = po.base_game_id.clone().unwrap_or_default();
    let setup_value = po.setup.map(|x| x.as_str()).unwrap_or("");
    let auto_setup = match (po.setup, s.needs_setup) {
        (None, Some(SetupKind::Disc)) => "disc image",
        (None, Some(SetupKind::Installer)) => "installer",
        _ => "ready to play",
    };
    let auto_base = match (&po.base_game_id, &game.base_game) {
        (None, Some(b)) => format!("Automatic ({})", b.title),
        _ => "Automatic".into(),
    };
    rsx! {
        section { class: "panel",
            h2 { "Game, update or DLC" }
            p { class: "muted small",
                "{how}{why}. Updates and DLC are kept out of the library, listed under Updates, and applied over the installed game."
            }
            div { class: "inline",
                label {
                    "This is "
                    Select {
                        value: kind_value.to_string(),
                        options: vec![
                            (String::new(), format!("Automatic ({auto_kind})")),
                            ("game".into(), "A full game".into()),
                            ("update".into(), "An update".into()),
                            ("dlc".into(), "DLC".into()),
                        ],
                        onchange: move |v: String| save.call(serde_json::json!({ "kind": Some(v).filter(|v| !v.is_empty()) })),
                    }
                }
                if is_addon {
                    label {
                        "for "
                        Select {
                            value: base_value.to_string(),
                            options: [(String::new(), auto_base.to_string()), ("none".into(), "No game on the server".into())]
                                .into_iter()
                                .chain(games.read().clone().unwrap_or_default().into_iter().map(|o| (o.id, o.title)))
                                .collect::<Vec<_>>(),
                            onchange: move |v: String| save.call(serde_json::json!({ "baseGameId": Some(v).filter(|v| !v.is_empty()) })),
                        }
                    }
                } else {
                    label {
                        "Files are "
                        Select {
                            value: setup_value.to_string(),
                            options: vec![
                                (String::new(), format!("Automatic ({auto_setup})")),
                                ("none".into(), "The game, ready to play".into()),
                                ("installer".into(), "An installer".into()),
                                ("disc".into(), "A disc image".into()),
                            ],
                            onchange: move |v: String| save.call(serde_json::json!({ "setup": Some(v).filter(|v| !v.is_empty()) })),
                        }
                    }
                }
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
        }
    }
}

/// A metadata match offered by the search.
#[derive(Clone, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    provider: String,
    provider_id: String,
    name: String,
    year: Option<i64>,
    cover_url: Option<String>,
    score: f64,
}

/// Admin: metadata matching, overrides and artwork.
#[component]
fn AdminTools(game: Game, on_change: EventHandler<Game>) -> Element {
    let client = use_context::<Client>();
    let s = game.summary.clone();
    let mut query = use_signal(|| s.title.clone());
    let mut results = use_signal(|| None::<Vec<Candidate>>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut title = use_signal(|| game.overrides.title.clone().unwrap_or_default());
    let mut version = use_signal(|| game.overrides.version.clone().unwrap_or_default());
    let id = s.id.clone();
    let base = format!("/api/games/{}", encode_component(&id));
    let path = move |tail: &str| format!("{base}{tail}");
    // Runs an admin action that answers the game, and shows it.
    let search_path = path("/metadata/search");
    let run = use_callback({
        let client = client.clone();
        move |(method, tail, body): (&'static str, String, Option<serde_json::Value>)| {
            let client = client.clone();
            let p = path(&tail);
            let game_path = path("");
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                let res = match client.send_json(method, &p, body.as_ref()).await {
                    // Clearing the match answers nothing; read the game again.
                    Ok(v) if v.is_null() || v.get("ok").is_some() => client.game_from(&game_path).await,
                    Ok(v) => serde_json::from_value::<Game>(v).map_err(|e| lootden_client::Error::Api {
                        status: 500,
                        message: e.to_string(),
                    }),
                    Err(e) => Err(e),
                };
                match res {
                    Ok(g) => {
                        results.set(None);
                        on_change.call(g);
                    }
                    Err(e) => error.set(e.message()),
                }
                busy.set(false);
            });
        }
    });
    let search = {
        let client = client.clone();
        let p = search_path;
        move |_| {
            let client = client.clone();
            let url = with_query(&p, &[("q", &query.read())]);
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                match client.send_as::<Vec<Candidate>>("GET", &url, None).await {
                    Ok(r) => results.set(Some(r)),
                    Err(e) => error.set(e.message()),
                }
                busy.set(false);
            });
        }
    };
    let b = *busy.read();
    let together = s.together.clone();
    let overrides_together = game.overrides.together.is_some();
    let kid_value = match game.overrides.kid_safe {
        None => "",
        Some(true) => "true",
        Some(false) => "false",
    };
    let kid_auto = match (&game.metadata, s.kid_safe) {
        (Some(m), k) if !m.age_ratings.is_empty() => {
            if k == Some(true) {
                "yes"
            } else {
                "no"
            }
        }
        _ => "unknown",
    };
    let ctl_value = game.overrides.controller_support.map(|c| c.as_str()).unwrap_or("");
    let ctl_auto = game
        .metadata
        .as_ref()
        .and_then(|m| m.controller_support)
        .map(|c| c.as_str())
        .unwrap_or("unknown");
    let meta_line = match &game.metadata {
        Some(m) => format!(
            " · Metadata from {}{}",
            m.provider,
            if m.locked { " (matched by hand)" } else { "" }
        ),
        None => " · No metadata yet".into(),
    };
    let version_placeholder = match (&game.overrides.version, &s.version) {
        (None, Some(v)) => format!("Version (from the files: {v})"),
        _ => "Version, e.g. 1.2.3".into(),
    };
    rsx! {
        section { class: "panel admin-tools",
            h2 { "Admin" }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            p { class: "muted small",
                "Folder: "
                code { "{s.source}" }
                "{meta_line}"
            }
            form {
                class: "inline",
                onsubmit: move |e| {
                    e.prevent_default();
                    search(());
                },
                input { value: "{query}", aria_label: "Search metadata", oninput: move |e| query.set(e.value()) }
                button { disabled: b, r#type: "submit", "Find metadata" }
                button {
                    r#type: "button",
                    class: "secondary",
                    disabled: b,
                    title: if game.metadata.as_ref().is_some_and(|m| m.locked) { "Fetch the hand-picked match's details again" } else { "Match it again with the current sources and their priority" },
                    onclick: move |_| run.call(("POST", "/metadata/refresh".into(), None)),
                    "⟳ Refresh metadata"
                }
                if game.metadata.is_some() {
                    button { r#type: "button", class: "ghost", disabled: b, onclick: move |_| run.call(("DELETE", "/metadata".into(), None)), "Clear match" }
                }
            }
            if let Some(list) = results.read().clone() {
                div { class: "candidates",
                    if list.is_empty() {
                        p { class: "muted", "Nothing found." }
                    }
                    for c in list.into_iter().take(12) {
                        button {
                            key: "{c.provider}:{c.provider_id}",
                            class: "candidate",
                            disabled: b,
                            onclick: {
                                let body = serde_json::json!({ "provider": c.provider, "providerId": c.provider_id });
                                move |_| run.call(("PUT", "/metadata".into(), Some(body.clone())))
                            },
                            if let Some(u) = &c.cover_url {
                                img { src: "{u}", alt: "" }
                            } else {
                                span { class: "cover-mini" }
                            }
                            span {
                                "{c.name} "
                                if let Some(y) = c.year { "({y})" }
                                br {}
                                small { class: "muted", "{c.provider} · {(c.score * 100.0).round()}% match" }
                            }
                        }
                    }
                }
            }
            div { class: "inline",
                input { placeholder: "Title override", value: "{title}", aria_label: "Title override", oninput: move |e| title.set(e.value()) }
                button {
                    disabled: b,
                    onclick: move |_| {
                        let t = title.read().clone();
                        run.call(("PATCH", String::new(), Some(serde_json::json!({ "title": if t.is_empty() { None } else { Some(t) } }))))
                    },
                    if title.read().is_empty() { "Reset title" } else { "Set title" }
                }
            }
            if s.kind == PackageKind::Game {
                div { class: "inline",
                    input { placeholder: "{version_placeholder}", value: "{version}", aria_label: "Version override", oninput: move |e| version.set(e.value()) }
                    button {
                        disabled: b,
                        onclick: move |_| {
                            let v = version.read().trim().to_string();
                            run.call(("PATCH", String::new(), Some(serde_json::json!({ "version": if v.is_empty() { None } else { Some(v) } }))))
                        },
                        if version.read().trim().is_empty() { "Reset version" } else { "Set version" }
                    }
                }
            }
            div { class: "inline",
                label {
                    "Kid-safe "
                    Select {
                        value: kid_value.to_string(),
                        options: vec![(String::new(), format!("Automatic ({kid_auto})")), ("true".into(), "Yes".into()), ("false".into(), "No".into())],
                        onchange: move |v: String| {
                            let kid = if v.is_empty() { serde_json::Value::Null } else { serde_json::Value::Bool(v == "true") };
                            run.call(("PATCH", String::new(), Some(serde_json::json!({ "kidSafe": kid }))))
                        },
                    }
                }
                label {
                    "Controller "
                    Select {
                        value: ctl_value.to_string(),
                        options: vec![
                            (String::new(), format!("Automatic ({ctl_auto})")),
                            ("full".into(), "Full".into()),
                            ("partial".into(), "Partial".into()),
                            ("none".into(), "None".into()),
                        ],
                        onchange: move |v: String| {
                            run.call(("PATCH", String::new(), Some(serde_json::json!({ "controllerSupport": if v.is_empty() { None } else { Some(v) } }))))
                        },
                    }
                }
            }
            fieldset { class: "together-edit",
                legend {
                    "Play together "
                    small { class: "muted",
                        if overrides_together { "(set by hand) " } else { "(automatic from metadata)" }
                        if overrides_together {
                            button {
                                r#type: "button",
                                class: "ghost small",
                                disabled: b,
                                onclick: move |_| run.call(("PATCH", String::new(), Some(serde_json::json!({ "together": null })))),
                                "Back to automatic"
                            }
                        }
                    }
                }
                for tag in TOGETHER_TAGS.iter().copied() {
                    label { key: "{tag}", class: "check",
                        input {
                            r#type: "checkbox",
                            checked: together.iter().any(|t| t == tag),
                            disabled: b,
                            onchange: {
                                let together = together.clone();
                                move |_| {
                                    let on = together.iter().any(|t| t == tag);
                                    let next: Vec<String> = if on {
                                        together.iter().filter(|t| *t != tag).cloned().collect()
                                    } else {
                                        together.iter().cloned().chain(std::iter::once(tag.to_string())).collect()
                                    };
                                    run.call(("PATCH", String::new(), Some(serde_json::json!({ "together": next }))))
                                }
                            },
                        }
                        "{together_label(tag)}"
                    }
                }
            }
            ArtworkEditor { game: game.clone(), on_change }
            DeleteGame { game: game.clone() }
        }
    }
}

/// One artwork choice from SteamGridDB or the metadata.
#[derive(Clone, PartialEq, serde::Deserialize)]
struct ArtworkOption {
    url: String,
    thumb: String,
    #[serde(default)]
    source: String,
}

/// Admin: replace a game's cover or background with an upload, a URL, or found art (ArtworkEditor.tsx).
#[component]
fn ArtworkEditor(game: Game, on_change: EventHandler<Game>) -> Element {
    rsx! {
        ArtworkPicker {
            base: format!("/api/games/{}/artwork/", encode_component(&game.summary.id)),
            cover: game.summary.cover_url.clone(),
            background: game.background_url.clone(),
            custom_cover: game.overrides.cover.is_some(),
            custom_background: game.overrides.background.is_some(),
            on_change: move |v: serde_json::Value| {
                if let Ok(g) = serde_json::from_value::<Game>(v) {
                    on_change.call(g);
                }
            },
        }
    }
}

/// Cover or background (components/ArtworkEditor.tsx `ArtworkPicker`): an upload, a URL, or
/// art found on SteamGridDB and the matched metadata. `base` ends in `/artwork/`; `title`
/// goes along as `?title=` (store games known only by their title); every change answers the
/// game, handed to `on_change` as JSON.
#[component]
pub fn ArtworkPicker(
    base: String,
    cover: Option<String>,
    background: Option<String>,
    custom_cover: bool,
    custom_background: bool,
    #[props(default)] title: String,
    #[props(default = "Reset to metadata".to_string())] reset_label: String,
    on_change: EventHandler<serde_json::Value>,
) -> Element {
    let client = use_context::<Client>();
    let mut kind = use_signal(|| "cover");
    let mut options = use_signal(|| None::<Vec<ArtworkOption>>);
    let mut query = use_signal(String::new);
    let mut url = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let k = *kind.read();
    let custom = if k == "cover" { custom_cover } else { custom_background };
    let current = if k == "cover" {
        cover.clone()
    } else {
        background.clone()
    };
    let t = title.clone();
    let act = use_callback({
        let client = client.clone();
        let base = base.clone();
        let t = t.clone();
        move |(method, body): (&'static str, Option<serde_json::Value>)| {
            let client = client.clone();
            let p = with_query(&format!("{base}{}", kind.peek()), &[("title", &t)]);
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                match client.send_json(method, &p, body.as_ref()).await {
                    Ok(g) => {
                        options.set(None);
                        url.set(String::new());
                        on_change.call(g);
                    }
                    Err(e) => error.set(e.message()),
                }
                busy.set(false);
            });
        }
    });
    let find = {
        let client = client.clone();
        let base = base.clone();
        let title = title.clone();
        move |_| {
            let client = client.clone();
            let p = with_query(
                &format!("{base}{}", kind.peek()),
                &[("q", &query.read()), ("title", &title)],
            );
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                match client.send_as::<Vec<ArtworkOption>>("GET", &p, None).await {
                    Ok(o) => options.set(Some(o)),
                    Err(e) => error.set(e.message()),
                }
                busy.set(false);
            });
        }
    };
    let upload = {
        let client = client.clone();
        let t2 = t.clone();
        move |e: FormEvent| {
            let client = client.clone();
            let p = with_query(&format!("{base}{}", kind.peek()), &[("title", &t2)]);
            let files = e.files();
            spawn(async move {
                let Some(f) = files.into_iter().next() else { return };
                busy.set(true);
                error.set(String::new());
                let name = f.name().to_lowercase();
                let mime = match name.rsplit('.').next() {
                    Some("png") => "image/png",
                    Some("webp") => "image/webp",
                    Some("gif") => "image/gif",
                    Some("avif") => "image/avif",
                    _ => "image/jpeg",
                };
                match f.read_bytes().await {
                    Ok(bytes) => match client
                        .send_bytes::<serde_json::Value>("PUT", &p, bytes.to_vec(), mime)
                        .await
                    {
                        Ok(g) => on_change.call(g),
                        Err(e) => error.set(e.message()),
                    },
                    Err(e) => error.set(e.to_string()),
                }
                busy.set(false);
            });
        }
    };
    let b = *busy.read();
    rsx! {
        div { class: "artwork",
            h3 { "Artwork" }
            div { class: "inline",
                div { class: "segmented", role: "tablist",
                    for (kk , label) in [("cover", "Cover"), ("background", "Background")] {
                        button {
                            key: "{kk}",
                            role: "tab",
                            aria_selected: k == kk,
                            class: if k == kk { "active" },
                            onclick: move |_| {
                                kind.set(kk);
                                options.set(None);
                            },
                            "{label}"
                        }
                    }
                }
                small { class: "muted",
                    if custom { "Custom image set" } else if current.is_some() { "From metadata" } else { "None yet" }
                }
            }
            div { class: "artwork-current",
                if let Some(c) = &current {
                    img { src: client.url(c), alt: "", class: if k == "cover" { "art-cover" } else { "art-bg" } }
                } else {
                    span { class: "muted small", "No {k}." }
                }
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            div { class: "inline",
                label { class: "button",
                    "Upload image"
                    input {
                        r#type: "file",
                        accept: "image/png,image/jpeg,image/webp,image/gif,image/avif",
                        hidden: true,
                        disabled: b,
                        onchange: upload,
                    }
                }
                button { disabled: b, onclick: find, "Find artwork" }
                input { placeholder: "Search name (optional)", value: "{query}", style: "width: 180px", oninput: move |e| query.set(e.value()) }
                if custom {
                    button { class: "ghost", disabled: b, onclick: move |_| act.call(("DELETE", None)), "{reset_label}" }
                }
            }
            form {
                class: "inline",
                onsubmit: move |e| {
                    e.prevent_default();
                    let u = url.read().trim().to_string();
                    if !u.is_empty() {
                        act.call(("PUT", Some(serde_json::json!({ "url": u }))));
                    }
                },
                input { placeholder: "…or paste an image URL", value: "{url}", style: "flex: 1", oninput: move |e| url.set(e.value()) }
                button { r#type: "submit", disabled: b || url.read().trim().is_empty(), "Use URL" }
            }
            if let Some(list) = options.read().clone() {
                div { class: "art-options art-options-{k}",
                    if list.is_empty() {
                        p { class: "muted small", "Nothing found. Add a SteamGridDB key in Settings, Sign-in & services for many more choices." }
                    }
                    for o in list {
                        button {
                            key: "{o.url}",
                            class: "art-option",
                            disabled: b,
                            title: "{o.source}",
                            onclick: {
                                let u = o.url.clone();
                                move |_| act.call(("PUT", Some(serde_json::json!({ "url": u }))))
                            },
                            img { src: "{o.thumb}", alt: "", loading: "lazy" }
                        }
                    }
                }
            }
        }
    }
}

/// Admin: take the game out of the library, its files to `.deleted` (or deleted for good).
#[component]
fn DeleteGame(game: Game) -> Element {
    let client = use_context::<Client>();
    let mut permanent = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let title = game.summary.title.clone();
    let id = game.summary.id.clone();
    let question = if *permanent.read() {
        format!(
            "Delete {title} and its files ({}) for good? This can't be undone.",
            format_bytes(game.summary.size_bytes)
        )
    } else {
        format!(
            "Remove {title} from the library? Its files move to .deleted in the games folder, so you can put them back or delete them later."
        )
    };
    let remove = move |_| {
        let client = client.clone();
        let path = format!(
            "/api/games/{}{}",
            encode_component(&id),
            if *permanent.read() { "?permanent=true" } else { "" }
        );
        spawn(async move {
            busy.set(true);
            error.set(String::new());
            match client.send_json("DELETE", &path, None).await {
                Ok(_) => {
                    navigator().replace(Route::library(&[]));
                }
                Err(e) => {
                    error.set(e.message());
                    busy.set(false);
                }
            }
        });
    };
    rsx! {
        div { class: "delete-game",
            h3 { "Delete game" }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            div { class: "inline",
                label { class: "check",
                    input { r#type: "checkbox", checked: *permanent.read(), onchange: move |e| permanent.set(e.checked()) }
                    "Also delete the files from the games folder"
                }
                crate::pages::settings::ConfirmButton {
                    label: if *permanent.read() { "Delete game and files" } else { "Delete game" },
                    class: "danger",
                    disabled: *busy.read(),
                    question,
                    onconfirm: remove,
                }
            }
            p { class: "muted small",
                if *permanent.read() {
                    "Frees the space now and can't be undone."
                } else {
                    "The files go to "
                    code { ".deleted" }
                    " in the games folder. Move them back to restore the game with its settings."
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_versions_read_like_the_web_app() {
        let mut g: GameSummary = serde_json::from_value(serde_json::json!({
            "id": "u", "title": "Game Update", "source": "x", "layout": "folder", "platform": "pc", "sizeBytes": 1,
            "fileCount": 1, "packed": false, "needsSetup": null, "modifiedAt": "", "addedAt": "", "coverUrl": null,
            "genres": [], "releaseYear": null, "rating": null, "controllerSupport": null, "kidSafe": null,
            "kind": "update", "version": "1.3", "fromVersion": "1.2", "baseGameId": null, "kindReason": null,
            "latestVersion": null
        }))
        .unwrap();
        assert_eq!(package_version(&g), "v1.2 → v1.3");
        g.from_version = None;
        assert_eq!(package_version(&g), "v1.3");
        g.version = Some("Build 99".into());
        assert_eq!(package_version(&g), "Build 99");
    }
}
