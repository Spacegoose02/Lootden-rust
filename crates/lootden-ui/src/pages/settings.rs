//! Settings (pages/Settings.tsx): this person's choices on this device ("You"), and for admins
//! the server's, in tabs of a few sections each. Here: Appearance (themes), Controller &
//! handheld (touch mode), Library (games folder, metadata, profiles with play time), Downloads
//! (Prowlarr, torrent client, SABnzbd, importing), Wanted & rules, Scanning & alerts, Sign-in &
//! services (public address, SSO, metadata keys, source priority) and Backups. Elsewhere: Steam,
//! Home Assistant and Discord (pages/admin_integrations.rs), Roblox (pages/admin_roblox.rs),
//! News & apps (pages/admin_content.rs), play limits and the family card
//! (pages/admin_playtime.rs), PCs and Den Duty (pages/admin_family.rs), Chat
//! (pages/admin_chat.rs), Release sources (pages/sources.rs) and Bandit (bandit.rs).

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::{GameSummary, LibraryStats, Role, User};
use serde_json::{Value, json};

use crate::components::format_bytes;
use crate::layout::{is_admin, use_me};
use crate::settings_ui::{Card, Field, Pill, Toggle};
use crate::theme::{Appearance, AppearanceSettings};
use crate::{Nav, Route, Select, opts};

struct Section {
    id: &'static str,
    title: &'static str,
    blurb: &'static str,
}

const SECTIONS: &[Section] = &[
    Section {
        id: "themes",
        title: "Appearance",
        blurb: "Theme, colours and banner size",
    },
    Section {
        id: "controller",
        title: "Controller & handheld",
        blurb: "Keyboard, rumble, sounds and buttons",
    },
    Section {
        id: "computer",
        title: "This PC",
        blurb: "Install folder, full screen and start-up",
    },
    Section {
        id: "library",
        title: "Library",
        blurb: "Scanning, metadata and profiles",
    },
    Section {
        id: "steam",
        title: "Steam & wishlist",
        blurb: "Your Steam ID and list feeds",
    },
    Section {
        id: "roblox",
        title: "Roblox",
        blurb: "Roblox games for the library and who sees them",
    },
    Section {
        id: "downloads",
        title: "Downloads",
        blurb: "Prowlarr, clients and importing",
    },
    Section {
        id: "wanted",
        title: "Wanted & rules",
        blurb: "Auto-search and what to grab",
    },
    Section {
        id: "sources",
        title: "Release sources",
        blurb: "Feeds and APIs that list new games",
    },
    Section {
        id: "safety",
        title: "Scanning & alerts",
        blurb: "Virus scan and notifications",
    },
    Section {
        id: "denduty",
        title: "Den Duty",
        blurb: "Chores first, time-outs and game time from the chore app",
    },
    Section {
        id: "pcs",
        title: "PCs",
        blurb: "Which PCs are on, free space and Wake-on-LAN",
    },
    Section {
        id: "helper",
        title: "Bandit (AI helper)",
        blurb: "AI key, model, budget and who can use him",
    },
    Section {
        id: "services",
        title: "Sign-in & services",
        blurb: "SSO, metadata keys, itch.io, Nexus",
    },
    Section {
        id: "content",
        title: "News & apps",
        blurb: "Feeds, videos and app builds",
    },
    Section {
        id: "homeassistant",
        title: "Home Assistant",
        blurb: "Who's playing, pause switches, wake buttons and smart plugs over MQTT",
    },
    Section {
        id: "discord",
        title: "Discord",
        blurb: "New games, game nights and achievements in a channel",
    },
    Section {
        id: "chat",
        title: "Chat (Dendrop)",
        blurb: "Share to chat, request and more-time buttons, Bandit in a channel",
    },
    Section {
        id: "backups",
        title: "Backups",
        blurb: "Copies of the database, daily or now, and restoring one",
    },
];

/// The tabs along the top: "You" is this person's own settings on this device; the rest change
/// the server for everyone, so only admins get them.
struct Group {
    id: &'static str,
    title: &'static str,
    admin: bool,
    sections: &'static [&'static str],
}

const GROUPS: &[Group] = &[
    Group {
        id: "you",
        title: "You",
        admin: false,
        sections: &["themes", "controller", "computer"],
    },
    Group {
        id: "library",
        title: "Library",
        admin: true,
        sections: &["library", "steam", "roblox"],
    },
    Group {
        id: "downloads",
        title: "Downloads",
        admin: true,
        sections: &["downloads", "wanted", "sources", "safety"],
    },
    Group {
        id: "family",
        title: "Family",
        admin: true,
        sections: &["denduty", "pcs", "helper"],
    },
    Group {
        id: "server",
        title: "Server",
        admin: true,
        sections: &["services", "content", "homeassistant", "chat", "discord", "backups"],
    },
];

/// This PC only makes sense inside the desktop app.
fn available(id: &str) -> bool {
    id != "computer" || crate::native_renderer()
}

/// The groups and sections this person sees.
fn groups_for(admin: bool) -> Vec<(&'static Group, Vec<&'static str>)> {
    GROUPS
        .iter()
        .filter(|g| admin || !g.admin)
        .map(|g| (g, g.sections.iter().copied().filter(|s| available(s)).collect()))
        .collect()
}

/// /settings: the default section (Library for admins, Appearance for everyone else).
#[component]
pub fn SettingsIndex() -> Element {
    let admin = is_admin(&use_me());
    rsx! { Settings { section: if admin { "library" } else { "themes" } } }
}

/// A message under the section title: what was saved, or what went wrong.
pub type Say = Callback<(String, bool)>;

#[component]
pub fn Settings(section: String) -> Element {
    let admin = is_admin(&use_me());
    let groups = groups_for(admin);
    let mut msg = use_signal(|| None::<(String, bool)>);
    let s2 = section.clone();
    use_effect(use_reactive!(|s2| {
        let _ = s2;
        msg.set(None);
    }));
    let say: Say =
        use_callback(move |(text, error): (String, bool)| msg.set((!text.is_empty()).then_some((text, error))));
    let nav = use_context::<Nav>();
    let routes: Vec<Route> = groups
        .iter()
        .map(|(_, s)| Route::Settings {
            section: s[0].to_string(),
        })
        .collect();
    let at = groups.iter().position(|(_, s)| s.contains(&section.as_str()));
    use_effect(use_reactive!(|routes, at| nav.set_tabs(routes, at.unwrap_or(0))));
    let Some((group, sections)) = at.map(|i| &groups[i]) else {
        navigator().replace(Route::SettingsIndex {});
        return rsx! {};
    };
    let current = SECTIONS.iter().find(|s| s.id == section).expect("known section");
    rsx! {
        div { class: "settings-page",
            div { class: "settings-head",
                h1 { {crate::t("Settings")} }
                if groups.len() > 1 {
                    div { class: "segmented settings-tabs", role: "tablist", aria_label: "Settings",
                        for (g , s) in groups.iter() {
                            button {
                                key: "{g.id}",
                                role: "tab",
                                aria_selected: g.id == group.id,
                                class: if g.id == group.id { "active" },
                                onclick: {
                                    let first = s[0];
                                    move |_| {
                                        navigator().push(Route::Settings { section: first.to_string() });
                                    }
                                },
                                "{g.title}"
                                if g.admin {
                                    small { class: "settings-admin-tag", {crate::t("Admin")} }
                                }
                            }
                        }
                    }
                }
            }
            div { class: "settings",
                aside { class: "settings-nav", aria_label: "Settings sections",
                    if group.admin {
                        p { class: "muted small settings-scope", "Server settings: these change LootDen for everyone." }
                    } else {
                        p { class: "muted small settings-scope", "Just for you, on this device." }
                    }
                    nav {
                        for id in sections.iter().copied() {
                            if let Some(s) = SECTIONS.iter().find(|s| s.id == id) {
                                Link {
                                    key: "{id}",
                                    to: Route::Settings { section: id.to_string() },
                                    class: if id == section { "active" } else { "" },
                                    strong { "{s.title}" }
                                    small { "{s.blurb}" }
                                }
                            }
                        }
                    }
                }
                div { class: "settings-content",
                    h2 { class: "settings-title", "{current.title}" }
                    if let Some((text, error)) = msg.read().clone() {
                        p { class: if error { "error settings-msg" } else { "notice settings-msg" }, role: "status", "{text}" }
                    }
                    match section.as_str() {
                        "themes" => rsx! { AppearanceSettings {} },
                        "controller" => rsx! { ControllerSettings {} },
                        "computer" => rsx! { crate::local::ThisPcSettings {} },
                        "library" => rsx! { LibrarySection { say } },
                        "downloads" => rsx! { DownloadsSection { say } },
                        "services" => rsx! { ServicesSection { say } },
                        "backups" => rsx! { BackupsSection { say } },
                        "sources" => rsx! { crate::pages::sources::SourcesSection { say } },
                        "content" => rsx! { crate::pages::admin_content::ContentSection { say } },
                        "steam" => rsx! { crate::pages::admin_integrations::SteamSection { say } },
                        "roblox" => rsx! { crate::pages::admin_roblox::RobloxSection { say } },
                        "wanted" => rsx! { WantedSection { say } },
                        "safety" => rsx! { SafetySection { say } },
                        "homeassistant" => rsx! { crate::pages::admin_integrations::HomeAssistantSection { say } },
                        "discord" => rsx! { crate::pages::admin_integrations::DiscordSection { say } },
                        "helper" => rsx! { crate::bandit::HelperSection { say } },
                        "pcs" => rsx! { crate::pages::admin_family::PcsSection { say } },
                        "denduty" => rsx! { crate::pages::admin_family::DenDutySection { say } },
                        "chat" => rsx! { crate::pages::admin_chat::ChatSection { say } },
                        _ => rsx! {
                            section { class: "panel",
                                p { "This section isn't in the new app yet." }
                                p { class: "muted small", "It comes in a later phase of the Rust rewrite, with the server routes it needs. The TypeScript app still has it." }
                            }
                        },
                    }
                }
            }
        }
    }
}

/// A button that asks "Sure?" in place before doing something that can't be undone (the TS app
/// uses the browser's confirm(), which the desktop renderer doesn't have).
#[component]
pub fn ConfirmButton(
    label: String,
    question: String,
    #[props(default)] class: String,
    #[props(default)] disabled: bool,
    /// Hover text on the button.
    #[props(default)]
    title: String,
    onconfirm: EventHandler<()>,
) -> Element {
    let mut asking = use_signal(|| false);
    if *asking.read() {
        return rsx! {
            span { class: "inline confirm",
                small { "{question}" }
                button {
                    class: "small danger",
                    onclick: move |_| {
                        asking.set(false);
                        onconfirm.call(());
                    },
                    "Yes"
                }
                button { class: "small ghost", onclick: move |_| asking.set(false), "No" }
            }
        };
    }
    rsx! {
        button { class: "{class}", title: (!title.is_empty()).then_some(title), disabled, onclick: move |_| asking.set(true), "{label}" }
    }
}

/// Runs a server call, reports it, and calls `reload` after.
fn act(
    client: Client,
    say: Say,
    mut busy: Signal<bool>,
    done: String,
    reload: Option<Callback<()>>,
    f: impl AsyncFnOnce(Client) -> lootden_client::Result<Value> + 'static,
) {
    spawn(async move {
        busy.set(true);
        match f(client).await {
            Ok(_) => {
                say.call((done, false));
                if let Some(r) = reload {
                    r.call(());
                }
            }
            Err(e) => say.call((e.message(), true)),
        }
        busy.set(false);
    });
}

// ---- You --------------------------------------------------------------------------------

/// Settings, You, Controller & handheld (ControllerSettings.tsx). The on-screen keyboard,
/// rumble, sounds and button hints come with the controller extras in a later phase.
#[component]
fn ControllerSettings() -> Element {
    let look = use_context::<Appearance>();
    let touch = *look.touch.read() == "on";
    rsx! {
        Card { title: "Handheld", description: "For the ROG Ally, Steam Deck, Legion Go and tablets.",
            Toggle {
                checked: touch,
                onchange: move |v| look.set_touch(v),
                label: "Bigger buttons and text",
                hint: "Larger targets for fingers and a small screen.",
            }
            p { class: "muted small",
                "On the ROG Ally, set Armoury Crate's Control Mode to Gamepad. In Auto or Desktop mode the controller acts as a mouse and LootDen can't see it."
            }
        }
        Card { title: "Buttons", description: "What the controller does here.",
            p { class: "muted small",
                "D-pad or left stick: move. A: open or press. B: back. LB / RB: the sections of the top menu. LT / RT: the page's tabs. Y: between the filters and the games. R3: back to the top."
            }
        }
    }
}

// ---- Library ----------------------------------------------------------------------------

#[derive(Clone, PartialEq, Default, serde::Deserialize)]
struct MetadataStatus {
    providers: Vec<String>,
    queued: u64,
    running: bool,
    matched: u64,
    unmatched: u64,
}

/// An ISO time as "2026-12-19 14:05" (UTC), for the last scan.
fn short_time(iso: &str) -> String {
    iso.get(..16)
        .map(|s| s.replace('T', " "))
        .unwrap_or_else(|| iso.to_string())
}

#[component]
fn LibrarySection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move {
                let stats = client.library_stats().await.ok();
                let meta = client
                    .send_as::<MetadataStatus>("GET", "/api/metadata/status", None)
                    .await
                    .ok();
                let unmatched = client
                    .games_where(&[("missingMetadata", "true")])
                    .await
                    .unwrap_or_default();
                (stats, meta, unmatched)
            }
        }
    });
    let busy = use_signal(|| false);
    let b = *busy.read();
    let again = use_callback(move |_| reload += 1);
    let (stats, meta, unmatched): (Option<LibraryStats>, Option<MetadataStatus>, Vec<GameSummary>) =
        data.read().clone().unwrap_or_default();
    let folder = match &stats {
        Some(s) => format!(
            "{} games, {}. Last scan {}.",
            s.game_count,
            format_bytes(s.total_bytes),
            s.last_scan_at
                .as_deref()
                .map(short_time)
                .unwrap_or_else(|| "never".into())
        ),
        None => "Loading…".into(),
    };
    let meta_text = match &meta {
        Some(m) => format!(
            "Sources: {}. {} matched, {} without metadata{}.",
            if m.providers.is_empty() {
                "none".to_string()
            } else {
                m.providers.join(", ")
            },
            m.matched,
            m.unmatched,
            if m.running {
                format!(", {} in the queue", m.queued)
            } else {
                String::new()
            }
        ),
        None => "Loading…".into(),
    };
    let no_igdb = meta.as_ref().is_some_and(|m| !m.providers.iter().any(|p| p == "igdb"));
    let igdb_pill = if no_igdb {
        rsx! { Pill { tone: "warn", "No IGDB keys" } }
    } else {
        rsx! {}
    };
    let post = move |body: Value, done: &'static str| {
        let path = "/api/metadata/refresh";
        act(client.clone(), say, busy, done.into(), Some(again), async move |c| {
            c.send_json("POST", path, Some(&body)).await
        });
    };
    let post2 = post.clone();
    let post3 = post.clone();
    let rescan_client = use_context::<Client>();
    rsx! {
        Card {
            title: "Games folder",
            description: folder,
            actions: rsx! {
                button {
                    disabled: b,
                    onclick: move |_| act(rescan_client.clone(), say, busy, "Library rescanned".into(), Some(again), async |c| c.send_json("POST", "/api/library/rescan", None).await),
                    "Rescan now"
                }
            },
            if let Some(d) = stats.as_ref().and_then(|s| s.disk.clone()) {
                div { class: "meter", title: "{format_bytes(d.free_bytes)} free",
                    div { style: "width: {((d.total_bytes - d.free_bytes) as f64 / d.total_bytes.max(1) as f64) * 100.0}%" }
                    span { "{format_bytes(d.free_bytes)} free of {format_bytes(d.total_bytes)}" }
                }
            }
        }
        Card {
            title: "Metadata",
            description: meta_text,
            status: igdb_pill,
            actions: rsx! {
                button { class: "ghost", disabled: b, onclick: move |_| post(json!({ "force": true }), "Retrying every unmatched game"), "Retry unmatched" }
                button {
                    class: "ghost",
                    disabled: b,
                    title: "Look every game up again with the current sources and their priority. Hand-picked matches keep their pick.",
                    onclick: move |_| post2(json!({ "scope": "all" }), "Refreshing every game's metadata in the background"),
                    "Refresh all"
                }
                button { disabled: b, onclick: move |_| post3(json!({ "force": false }), "Looking up new games"), "Look up new games" }
            },
            if no_igdb {
                p { class: "muted small",
                    "Add IGDB keys under "
                    Link { to: Route::Settings { section: "services".into() }, "Sign-in & services" }
                    " for covers, age ratings, Time to Beat and better matches."
                }
            }
            if !unmatched.is_empty() {
                details {
                    summary { "{unmatched.len()} games need a match" }
                    ul { class: "list compact",
                        for g in unmatched.iter().take(50) {
                            li { key: "{g.id}",
                                Link { to: Route::game(&g.id), "{g.title}" }
                                small { class: "muted", "{g.source}" }
                            }
                        }
                    }
                }
            }
        }
        Profiles { say }
        crate::pages::admin_playtime::FamilySettingsCard { say }
    }
}

/// The TinyAuth button's hover text.
fn sso_title(u: &User) -> String {
    match &u.sso {
        Some(s) if s.username.is_some() => format!(
            "Linked to TinyAuth account {}",
            s.username.as_deref().unwrap_or_default()
        ),
        Some(s) if s.oidc => "Linked to a TinyAuth sign-in".into(),
        _ => "Link to a TinyAuth account".into(),
    }
}

/// A tick on the TinyAuth button when the profile is linked.
fn sso_tick(u: &User) -> &'static str {
    if u.sso.as_ref().is_some_and(|s| s.username.is_some() || s.oidc) {
        " ✓"
    } else {
        ""
    }
}

fn avatar_url(seed: &str) -> String {
    format!("/api/avatars/{}.svg", encode_component(seed))
}

/// Who can sign in (Settings.tsx `Profiles`): kid profiles, roles, play time limits
/// (pages/admin_playtime.rs), browser rules, TinyAuth links and merging (pages/admin_profiles.rs),
/// two-step reset, adding and deleting profiles.
#[component]
fn Profiles(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let users = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move {
                client
                    .send_as::<Vec<User>>("GET", "/api/users", None)
                    .await
                    .unwrap_or_default()
            }
        }
    });
    let again = use_callback(move |_| reload += 1);
    let busy = use_signal(|| false);
    let b = *busy.read();
    let mut username = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut kid = use_signal(|| false);
    // Which editor is open under which profile: "limits", "browser", "sso" or "merge".
    let mut open = use_signal(|| None::<(i64, &'static str)>);
    let all = users.read().clone().unwrap_or_default();
    let update = {
        let client = client.clone();
        move |id: i64, patch: Value, done: &'static str| {
            act(client.clone(), say, busy, done.into(), Some(again), async move |c| {
                c.send_json("PATCH", &format!("/api/users/{id}"), Some(&patch)).await
            })
        }
    };
    let mut add = {
        let client = client.clone();
        move |_| {
            let pw = password.read().clone();
            let body = json!({ "username": username.read().clone(), "password": if pw.is_empty() { None } else { Some(pw) }, "kidMode": *kid.read(), "role": "user" });
            username.set(String::new());
            password.set(String::new());
            kid.set(false);
            act(
                client.clone(),
                say,
                busy,
                "Profile created".into(),
                Some(again),
                async move |c| c.send_json("POST", "/api/users", Some(&body)).await,
            )
        }
    };
    rsx! {
        Card { title: "Profiles", description: "Who can sign in. Kid profiles only see games marked family friendly.",
            ul { class: "list users",
                for u in all.clone() {
                    li { key: "{u.id}",
                        span { class: "inline",
                            img { src: client.url(&avatar_url(&u.avatar)), alt: "", width: 32, height: 32, class: "avatar" }
                            "{u.display_name} "
                            small { class: "muted", "@{u.username}" }
                        }
                        span { class: "inline",
                            label { class: "check",
                                input {
                                    r#type: "checkbox",
                                    checked: u.kid_mode,
                                    onchange: {
                                        let update = update.clone();
                                        move |e: FormEvent| update(u.id, json!({ "kidMode": e.checked() }), "Saved")
                                    },
                                }
                                "Kid"
                            }
                            Select {
                                aria_label: "Role",
                                value: if u.role == Role::Admin { "admin" } else { "user" },
                                options: opts([("user", "User"), ("admin", "Admin")]),
                                onchange: {
                                    let update = update.clone();
                                    move |v: String| update(u.id, json!({ "role": v }), "Saved")
                                },
                            }
                            button {
                                class: "ghost small",
                                aria_expanded: *open.read() == Some((u.id, "limits")),
                                title: "Daily play time, bedtime and bonus time",
                                onclick: move |_| {
                                    let was = *open.peek() == Some((u.id, "limits"));
                                    open.set(if was { None } else { Some((u.id, "limits")) });
                                },
                                "Play time"
                            }
                            button {
                                class: "ghost small",
                                aria_expanded: *open.read() == Some((u.id, "browser")),
                                title: "What they can open in the app's web browser",
                                onclick: move |_| {
                                    let was = *open.peek() == Some((u.id, "browser"));
                                    open.set(if was { None } else { Some((u.id, "browser")) });
                                },
                                "Browser"
                            }
                            button {
                                class: "ghost small",
                                aria_expanded: *open.read() == Some((u.id, "sso")),
                                title: sso_title(&u),
                                onclick: move |_| {
                                    let was = *open.peek() == Some((u.id, "sso"));
                                    open.set(if was { None } else { Some((u.id, "sso")) });
                                },
                                "TinyAuth{sso_tick(&u)}"
                            }
                            button {
                                class: "ghost small",
                                aria_expanded: *open.read() == Some((u.id, "merge")),
                                title: "Same person twice? Move another profile's play time, installs and settings into this one",
                                onclick: move |_| {
                                    let was = *open.peek() == Some((u.id, "merge"));
                                    open.set(if was { None } else { Some((u.id, "merge")) });
                                },
                                "Merge"
                            }
                            ConfirmButton {
                                label: "Reset 2-step",
                                class: "ghost small",
                                title: "For someone who lost their phone or passkey: clears their authenticator app and passkeys so their password works alone",
                                question: "Turn off two-step sign-in for {u.username}?",
                                onconfirm: {
                                    let client = client.clone();
                                    move |_| act(client.clone(), say, busy, "Two-step sign-in turned off".into(), Some(again), async move |c| c.send_json("DELETE", &format!("/api/users/{}/mfa", u.id), None).await)
                                },
                            }
                            ConfirmButton {
                                label: "Delete",
                                class: "ghost small",
                                question: "Delete {u.username}?",
                                onconfirm: {
                                    let client = client.clone();
                                    move |_| act(client.clone(), say, busy, "Deleted".into(), Some(again), async move |c| c.send_json("DELETE", &format!("/api/users/{}", u.id), None).await)
                                },
                            }
                        }
                        match *open.read() {
                            Some((id, "limits")) if id == u.id => rsx! {
                                crate::pages::admin_playtime::PlayLimitsEditor { user_id: u.id, name: u.display_name.clone(), say }
                            },
                            Some((id, "browser")) if id == u.id => rsx! {
                                crate::pages::admin_profiles::BrowserRules { user_id: u.id, name: u.display_name.clone(), say }
                            },
                            Some((id, "sso")) if id == u.id => rsx! {
                                crate::pages::admin_profiles::SsoEditor { user: u.clone(), say, done: move |_| again.call(()) }
                            },
                            Some((id, "merge")) if id == u.id => rsx! {
                                crate::pages::admin_profiles::MergeEditor {
                                    keep: u.clone(),
                                    users: all.clone(),
                                    say,
                                    done: move |_| {
                                        open.set(None);
                                        again.call(());
                                    },
                                }
                            },
                            _ => rsx! {},
                        }
                    }
                }
            }
            form {
                class: "inline wrap",
                onsubmit: move |e| {
                    e.prevent_default();
                    add(());
                },
                input { placeholder: "Username", value: "{username}", required: true, oninput: move |e| username.set(e.value()) }
                input { r#type: "password", placeholder: "Password (blank for SSO only)", value: "{password}", oninput: move |e| password.set(e.value()) }
                label { class: "check",
                    input { r#type: "checkbox", checked: *kid.read(), onchange: move |e| kid.set(e.checked()) }
                    "Kid profile"
                }
                button { r#type: "submit", disabled: b, "Add profile" }
            }
        }
    }
}

// ---- Loosely typed settings (connectors, integrations) ----------------------------------

/// The string at a dotted path ("prowlarr.url").
fn s_at(v: &Value, path: &str) -> String {
    path.split('.')
        .fold(v, |v, k| &v[k])
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn b_at(v: &Value, path: &str) -> Option<bool> {
    path.split('.').fold(v, |v, k| &v[k]).as_bool()
}

/// Sets a dotted path, making objects on the way.
fn put(v: &mut Value, path: &str, value: Value) {
    let mut cur = v;
    let parts: Vec<&str> = path.split('.').collect();
    for (i, k) in parts.iter().enumerate() {
        if !cur.is_object() {
            *cur = json!({});
        }
        let obj = cur.as_object_mut().expect("object");
        if i == parts.len() - 1 {
            obj.insert(k.to_string(), value);
            return;
        }
        cur = obj.entry(k.to_string()).or_insert(json!({}));
    }
}

/// A text box bound to a dotted path of a JSON settings signal.
#[component]
fn JsonInput(
    data: Signal<Option<Value>>,
    path: &'static str,
    #[props(default)] placeholder: String,
    #[props(default)] secret: bool,
) -> Element {
    let value = data.read().as_ref().map(|v| s_at(v, path)).unwrap_or_default();
    rsx! {
        input {
            r#type: if secret { "password" } else { "text" },
            placeholder: "{placeholder}",
            value: "{value}",
            oninput: move |e| {
                if let Some(v) = data.write().as_mut() {
                    put(v, path, Value::String(e.value()));
                }
            },
        }
    }
}

// ---- Downloads --------------------------------------------------------------------------

const CLIENTS: &[(&str, &str)] = &[
    ("qbittorrent", "qBittorrent"),
    ("transmission", "Transmission"),
    ("deluge", "Deluge"),
];

/// What to do once the connectors are saved.
#[derive(Clone)]
enum Then {
    /// Say this.
    Say(String),
    /// Test the named connector ("prowlarr is reachable").
    Test(String),
    /// Call this check (a POST answering `{message}`) and say its message.
    Check(&'static str),
}

/// The connectors settings, loaded once and saved whole (SettingsUi.tsx `useConnectors`).
type SaveConnectors = Callback<Then>;

fn use_connectors(say: Say) -> (Signal<Option<Value>>, Signal<bool>, SaveConnectors) {
    let client = use_context::<Client>();
    let mut c = use_signal(|| None::<Value>);
    let mut busy = use_signal(|| false);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/connectors").await {
                    Ok(v) => c.set(Some(v)),
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    // Saves the whole set, then says a message, tests a connector or runs a check.
    let save = use_callback(move |then: Then| {
        let client = client.clone();
        let Some(body) = c.peek().clone() else { return };
        spawn(async move {
            busy.set(true);
            match client.send_json("PUT", "/api/connectors", Some(&body)).await {
                Ok(v) => {
                    c.set(Some(v));
                    let said = match then {
                        Then::Say(done) => Ok(done),
                        Then::Test(name) => client
                            .send_json("POST", &format!("/api/connectors/{name}/test"), None)
                            .await
                            .map(|r| format!("{} is reachable", r["message"].as_str().unwrap_or(&name))),
                        Then::Check(path) => client
                            .send_json("POST", path, None)
                            .await
                            .map(|r| r["message"].as_str().unwrap_or_default().to_string()),
                    };
                    match said {
                        Ok(m) => say.call((m, false)),
                        Err(e) => say.call((e.message(), true)),
                    }
                }
                Err(e) => say.call((e.message(), true)),
            }
            busy.set(false);
        });
    });
    (c, busy, save)
}

#[component]
fn DownloadsSection(say: Say) -> Element {
    let (mut c, busy, save) = use_connectors(say);
    let mut mapping = use_signal(|| None::<String>);
    let Some(v) = c.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let b = *busy.read();
    let configured = |url: String| {
        if url.is_empty() {
            rsx! { Pill { tone: "muted", "Not set up" } }
        } else {
            rsx! { Pill { tone: "good", "Set up" } }
        }
    };
    let tc = v["torrentClient"].as_str().unwrap_or("qbittorrent").to_string();
    let tcs: &'static str = CLIENTS
        .iter()
        .find(|(k, _)| *k == tc)
        .map(|(k, _)| *k)
        .unwrap_or("qbittorrent");
    let map_text = mapping.read().clone().unwrap_or_else(|| {
        v["import"]["pathMappings"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|m| format!("{} => {}", s_at(m, "from"), s_at(m, "to")))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_default()
    });
    let field = |name: &'static str| -> &'static str {
        // Paths for the chosen client, as &'static strs for JsonInput.
        match (tcs, name) {
            ("qbittorrent", "url") => "qbittorrent.url",
            ("qbittorrent", "username") => "qbittorrent.username",
            ("qbittorrent", "password") => "qbittorrent.password",
            ("qbittorrent", "category") => "qbittorrent.category",
            ("qbittorrent", _) => "qbittorrent.savePath",
            ("transmission", "url") => "transmission.url",
            ("transmission", "username") => "transmission.username",
            ("transmission", "password") => "transmission.password",
            ("transmission", "category") => "transmission.category",
            ("transmission", _) => "transmission.savePath",
            (_, "url") => "deluge.url",
            (_, "username") => "deluge.username",
            (_, "password") => "deluge.password",
            (_, "category") => "deluge.category",
            _ => "deluge.savePath",
        }
    };
    let mut set = move |path: &str, value: Value| {
        if let Some(v) = c.write().as_mut() {
            put(v, path, value);
        }
    };
    let map_now = map_text.clone();
    let save_import = move |_| {
        let text = mapping.peek().clone().unwrap_or_else(|| map_now.clone());
        let maps: Vec<Value> = text
            .lines()
            .filter_map(|l| {
                let p: Vec<&str> = l.split("=>").map(str::trim).collect();
                (p.len() == 2 && !p[0].is_empty() && !p[1].is_empty()).then(|| json!({ "from": p[0], "to": p[1] }))
            })
            .collect();
        set("import.pathMappings", Value::Array(maps));
        mapping.set(None);
        save.call(Then::Say("Import settings saved".into()));
    };
    let hint = match tcs {
        "deluge" => "Deluge's web UI, usually port 8112",
        "transmission" => "Usually port 9091",
        _ => "The web UI, usually port 8080",
    };
    let ph = match tcs {
        "deluge" => "http://tower:8112",
        "transmission" => "http://tower:9091",
        _ => "http://tower:8080",
    };
    let tidy = |k: &str| b_at(&v, &format!("import.tidy.{k}"));
    rsx! {
        Card {
            title: "Prowlarr",
            description: "Searches your indexers. Add indexers, and FlareSolverr for sites behind Cloudflare, in Prowlarr itself.",
            status: configured(s_at(&v, "prowlarr.url")),
            actions: rsx! { button { disabled: b, onclick: move |_| save.call(Then::Test("prowlarr".into())), "Save and test" } },
            div { class: "field-grid",
                Field { label: "Address", JsonInput { data: c, path: "prowlarr.url", placeholder: "http://tower:9696" } }
                Field { label: "API key", JsonInput { data: c, path: "prowlarr.apiKey", secret: true } }
            }
        }
        Card {
            title: "Torrent client",
            description: "LootDen fetches the torrent from Prowlarr itself and hands the client the magnet or .torrent file, then checks the client really added it.",
            status: configured(s_at(&v, field("url"))),
            actions: rsx! { button { disabled: b, onclick: move |_| save.call(Then::Test(tcs.into())), "Save and test" } },
            div { class: "segmented", role: "tablist", aria_label: "Torrent client",
                for (k , name) in CLIENTS.iter().copied() {
                    button {
                        key: "{k}",
                        role: "tab",
                        aria_selected: tcs == k,
                        class: if tcs == k { "active" },
                        onclick: move |_| set("torrentClient", Value::String(k.into())),
                        "{name}"
                    }
                }
            }
            div { class: "field-grid",
                Field { label: "Address", hint: hint.to_string(), JsonInput { data: c, path: field("url"), placeholder: ph.to_string() } }
                if tcs != "deluge" {
                    Field { label: "Username", JsonInput { data: c, path: field("username") } }
                }
                Field { label: "Password", JsonInput { data: c, path: field("password"), secret: true } }
                Field {
                    label: if tcs == "qbittorrent" { "Category" } else { "Label" },
                    hint: if tcs == "deluge" { Some("Needs Deluge's Label plugin".to_string()) } else { None },
                    JsonInput { data: c, path: field("category") }
                }
                Field { label: "Save to (optional)", hint: "As the client sees it; blank uses the client's default", JsonInput { data: c, path: field("savePath"), placeholder: "/downloads/games" } }
            }
        }
        Card {
            title: "SABnzbd",
            description: "Usenet downloads.",
            status: configured(s_at(&v, "sabnzbd.url")),
            actions: rsx! { button { disabled: b, onclick: move |_| save.call(Then::Test("sabnzbd".into())), "Save and test" } },
            div { class: "field-grid",
                Field { label: "Address", JsonInput { data: c, path: "sabnzbd.url", placeholder: "http://tower:8085" } }
                Field { label: "API key", JsonInput { data: c, path: "sabnzbd.apiKey", secret: true } }
                Field { label: "Category", JsonInput { data: c, path: "sabnzbd.category" } }
            }
        }
        Card {
            title: "Importing",
            description: "What happens when a download finishes, and the folder LootDen watches for games you copy in yourself.",
            actions: rsx! { button { class: "primary", disabled: b, onclick: save_import, "Save" } },
            div { class: "field-grid",
                Field { label: "When a download finishes",
                    Select {
                        value: s_at(&v, "import.mode").to_string(),
                        options: opts([("move", "Import it, then delete the download"), ("copy", "Copy it (keeps torrents seeding)"), ("off", "Leave it where it is")]),
                        onchange: move |x| set("import.mode", Value::String(x)),
                    }
                }
                Field { label: "Store the game as",
                    Select {
                        value: s_at(&v, "import.tidy.repack").to_string(),
                        options: opts([("zip", "One zip, \"Title v1.2.zip\""), ("folder", "A folder, \"Title v1.2\"")]),
                        onchange: move |x| set("import.tidy.repack", Value::String(x)),
                    }
                }
            }
            Toggle {
                checked: tidy("stripJunk").unwrap_or(false),
                onchange: move |x| set("import.tidy.stripJunk", Value::Bool(x)),
                label: "Remove junk",
                hint: "Site links, .nfo files, read-me and \"install tutorial\" files",
            }
            Toggle {
                checked: tidy("extract").unwrap_or(false),
                onchange: move |x| set("import.tidy.extract", Value::Bool(x)),
                label: "Unpack archives",
                hint: "Including archives inside archives. Disc images stay as folders.",
            }
            Toggle {
                checked: tidy("installers") != Some(false),
                onchange: move |x| set("import.tidy.installers", Value::Bool(x)),
                label: "Install installer games on the server",
                hint: "Unpacks Inno Setup installers, which most GOG games use, so PCs download the game ready to play. Other installers still run on a PC.",
            }
            Field { label: "Downloads folder", hint: "As this container sees it. Games sitting there are listed on the Downloads page.", wide: true,
                JsonInput { data: c, path: "import.folder", placeholder: "/downloads/complete" }
            }
            Toggle {
                checked: b_at(&v, "import.autoImportFolder").unwrap_or(false),
                onchange: move |x| set("import.autoImportFolder", Value::Bool(x)),
                label: "Import new games from that folder automatically",
            }
            Field { label: "Path mappings", hint: "One per line: client path => path in this container", wide: true,
                textarea {
                    rows: 3,
                    value: "{map_text}",
                    placeholder: "/data/torrents => /downloads",
                    oninput: move |e| mapping.set(Some(e.value())),
                }
            }
        }
    }
}

// ---- Wanted & rules ---------------------------------------------------------------------

/// A word list as it's typed: "GOG, DRM-Free".
fn list_text(v: &Value) -> String {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The words in a typed list, split on commas or new lines.
fn unlist(s: &str) -> Vec<String> {
    s.split([',', '\n'])
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .map(String::from)
        .collect()
}

/// A number box read the way JS `Number()` reads it: blank is 0, anything else not a number
/// is NaN, which JSON sends as null.
fn num(s: &str) -> Value {
    let t = s.trim();
    if t.is_empty() {
        return json!(0);
    }
    if let Ok(n) = t.parse::<i64>() {
        return json!(n);
    }
    t.parse::<f64>()
        .ok()
        .filter(|f| f.is_finite())
        .map_or(Value::Null, Value::from)
}

/// A number as a number box shows it.
fn num_text(v: &Value) -> String {
    if v.is_number() { v.to_string() } else { String::new() }
}

/// Settings, Wanted & rules: auto-search of the wishlist, and the rules every search follows.
#[component]
fn WantedSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let (mut c, busy, save) = use_connectors(say);
    let mut text = use_signal(std::collections::BTreeMap::<&'static str, String>::new);
    let Some(v) = c.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let b = *busy.read();
    let mut set = move |path: &str, value: Value| {
        if let Some(v) = c.write().as_mut() {
            put(v, path, value);
        }
    };
    let flag = |k: &str| b_at(&v, &format!("wanted.{k}")).unwrap_or(false);
    let list_field = |k: &'static str, placeholder: &'static str| {
        let value = text.read().get(k).cloned().unwrap_or_else(|| list_text(&v["rules"][k]));
        rsx! {
            input {
                placeholder,
                value: "{value}",
                oninput: move |e| {
                    let typed = e.value();
                    set(&format!("rules.{k}"), json!(unlist(&typed)));
                    text.write().insert(k, typed);
                },
            }
        }
    };
    let number = |k: &'static str, min: i64, max: Option<i64>| {
        let value = num_text(&v["rules"][k]);
        rsx! {
            input {
                r#type: "number",
                min,
                max: max.map(|m| m.to_string()),
                value: "{value}",
                oninput: move |e| set(&format!("rules.{k}"), num(&e.value())),
            }
        }
    };
    let run_now = move |_| {
        let client = client.clone();
        spawn(async move {
            match client.send_json("POST", "/api/wanted/run", None).await {
                Ok(_) => say.call(("Searching due games now".into(), false)),
                Err(e) => say.call((e.message(), true)),
            }
        });
    };
    let no_prowlarr = s_at(&v, "prowlarr.url").is_empty();
    rsx! {
        Card {
            title: "Wanted list",
            description: "Wishlist games you don't own yet are searched through Prowlarr. The best release your rules allow shows on the Wishlist page.",
            status: no_prowlarr.then(|| rsx! { Pill { tone: "warn", "Prowlarr not set up" } }),
            actions: rsx! {
                button { class: "ghost", disabled: b, onclick: run_now, "Search now" }
                button { class: "primary", disabled: b, onclick: move |_| save.call(Then::Say("Wanted settings saved".into())), "Save" }
            },
            Toggle {
                checked: flag("autoSearch"),
                onchange: move |x| set("wanted.autoSearch", json!(x)),
                label: "Search automatically",
                hint: "Monitored games are searched on a schedule, one at a time.",
            }
            Toggle {
                checked: flag("autoGrab"),
                disabled: !flag("autoSearch"),
                onchange: move |x| set("wanted.autoGrab", json!(x)),
                label: "Send the best match to the download client",
                hint: "Off: you get an alert and press Grab yourself.",
            }
            Toggle {
                checked: flag("onlyReleased"),
                onchange: move |x| set("wanted.onlyReleased", json!(x)),
                label: "Only search games that are out",
            }
            div { class: "field-grid",
                Field { label: "Search each game every (hours)",
                    input {
                        r#type: "number",
                        min: 1,
                        max: 168,
                        value: "{num_text(&v[\"wanted\"][\"intervalHours\"])}",
                        oninput: move |e| set("wanted.intervalHours", num(&e.value())),
                    }
                }
            }
        }
        Card {
            title: "Release rules",
            description: "Applied to every search, by hand or automatic. Comma separated; whole words, any case.",
            actions: rsx! {
                button { class: "primary", disabled: b, onclick: move |_| save.call(Then::Say("Rules saved".into())), "Save" }
            },
            div { class: "field-grid",
                Field { label: "Must contain", hint: "Every word here must be in the name", {list_field("mustContain", "e.g. GOG")} }
                Field { label: "Must not contain", {list_field("mustNotContain", "")} }
                Field { label: "Preferred words", hint: "Earlier words rank higher", {list_field("preferred", "e.g. GOG, DRM-Free")} }
                Field { label: "Blocked indexers", {list_field("blockedIndexers", "")} }
                Field { label: "Smallest size (MB)", hint: "0 for no limit", {number("minSizeMb", 0, None)} }
                Field { label: "Largest size (MB)", hint: "0 for no limit", {number("maxSizeMb", 0, None)} }
                Field { label: "Fewest seeders (torrents)", {number("minSeeders", 0, None)} }
                Field { label: "Prefer",
                    Select {
                        value: s_at(&v, "rules.preferProtocol"),
                        options: opts([("any", "Either"), ("torrent", "Torrents"), ("usenet", "Usenet")]),
                        onchange: move |x| set("rules.preferProtocol", Value::String(x)),
                    }
                }
            }
        }
    }
}

// ---- Scanning & alerts ------------------------------------------------------------------

/// The alerts that can be switched on: setting, label, hint (Settings.tsx `ALERT_KINDS`).
const ALERT_KINDS: [(&str, &str, &str); 13] = [
    (
        "released",
        "A wishlist game comes out",
        "Once per game, when its release date passes",
    ),
    (
        "found",
        "A wanted game is found",
        "The search found a release your rules allow",
    ),
    ("grabbed", "A download starts", "Sent to the torrent or usenet client"),
    ("imported", "A game joins the library", "After importing and scanning"),
    (
        "updates",
        "A game has an update",
        "This copy is behind GOG, itch.io or Steam",
    ),
    ("flagged", "The virus scan flags something", "Held for review"),
    (
        "sources",
        "A wishlist game shows up in a release source",
        "From the sources under Release sources",
    ),
    (
        "requests",
        "Someone asks for a game",
        "Approve or decline it under Requests",
    ),
    (
        "deals",
        "A wishlist game is on sale",
        "Prices from IsThereAnyDeal, set up on the Wishlist page",
    ),
    (
        "installed",
        "A game is installed on a PC",
        "Which game, which PC and who",
    ),
    (
        "timeLimit",
        "A kid reaches today's play time",
        "While they're playing, once a day",
    ),
    (
        "gameNight",
        "Game night starts in an hour",
        "Players get a reminder on their phones too",
    ),
    (
        "saveFailed",
        "A save backup fails",
        "The desktop app couldn't back up a game's saves",
    ),
];

/// Settings, Scanning & alerts: the virus scan on import, and which alerts are sent where.
#[component]
fn SafetySection(say: Say) -> Element {
    let (mut c, busy, save) = use_connectors(say);
    let Some(v) = c.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let b = *busy.read();
    let mut set = move |path: &str, value: Value| {
        if let Some(v) = c.write().as_mut() {
            put(v, path, value);
        }
    };
    let clamav = s_at(&v, "scan.clamav");
    let scan_off = clamav == "off" && s_at(&v, "scan.virusTotalKey").is_empty();
    let no_apprise = s_at(&v, "notify.appriseUrl").is_empty();
    let scan_pill = if scan_off {
        rsx! { Pill { tone: "muted", "Off" } }
    } else {
        rsx! { Pill { tone: "good", "On" } }
    };
    rsx! {
        Card {
            title: "Virus scan on import",
            description: "Every finished download is scanned before it joins the library.",
            status: scan_pill,
            actions: rsx! {
                Link { class: "button ghost", to: Route::Downloads { query: crate::Query::default() }, "Held items" }
                button { disabled: b, onclick: move |_| save.call(Then::Check("/api/scans/test")), "Save and test" }
            },
            div { class: "field-grid",
                Field { label: "ClamAV",
                    Select {
                        value: clamav.clone(),
                        options: opts([("off", "Off"), ("clamd", "ClamAV container (clamd)"), ("clamscan", "clamscan in this container")]),
                        onchange: move |x| set("scan.clamav", Value::String(x)),
                    }
                }
                if clamav == "clamd" {
                    Field { label: "ClamAV host", JsonInput { data: c, path: "scan.clamdHost" } }
                    Field { label: "Port",
                        input {
                            r#type: "number",
                            value: "{num_text(&v[\"scan\"][\"clamdPort\"])}",
                            oninput: move |e| set("scan.clamdPort", num(&e.value())),
                        }
                    }
                }
                Field {
                    label: "VirusTotal API key (optional)",
                    hint: "Looks up the main programs by hash; nothing is uploaded. Free keys allow 4 lookups a minute.",
                    JsonInput { data: c, path: "scan.virusTotalKey", secret: true }
                }
            }
            if clamav == "clamd" {
                p { class: "muted small", "Mount the games folder into the ClamAV container at the same path as here, so ClamAV can read the files." }
            }
            Toggle {
                checked: b_at(&v, "scan.hold").unwrap_or(false),
                onchange: move |x| set("scan.hold", json!(x)),
                label: "Hold flagged games for review",
                hint: "They wait in .held/ until you release or delete them on the Downloads page.",
            }
        }
        Card {
            title: "Alerts",
            description: "Shown under the bell at the top, and sent through Apprise to Discord, Telegram, ntfy, email and the rest.",
            actions: rsx! {
                button { class: "ghost", disabled: b || no_apprise, onclick: move |_| save.call(Then::Check("/api/alerts/test")), "Send a test" }
                button { class: "primary", disabled: b, onclick: move |_| save.call(Then::Say("Alert settings saved".into())), "Save" }
            },
            div { class: "field-grid",
                Field { label: "Apprise address", hint: "An Apprise API server; add /notify/<key> to use a saved config",
                    JsonInput { data: c, path: "notify.appriseUrl", placeholder: "http://tower:8000" }
                }
                Field { label: "Targets (without a saved config)", hint: "Apprise URLs, comma separated",
                    JsonInput { data: c, path: "notify.appriseTargets", placeholder: "discord://id/token, ntfys://topic" }
                }
                Field { label: "Chat webhook", hint: "A Dendrop or Discord webhook address, for sharing Surprise us picks to the family chat",
                    JsonInput { data: c, path: "notify.chatWebhook", placeholder: "https://chat.example.com/api/hooks/3/…" }
                }
            }
            div { class: "toggle-list",
                for (k , label , hint) in ALERT_KINDS {
                    Toggle {
                        key: "{k}",
                        checked: b_at(&v, &format!("notify.{k}")).unwrap_or(false),
                        onchange: move |x| set(&format!("notify.{k}"), json!(x)),
                        label,
                        hint,
                    }
                }
            }
            p { class: "muted small", "Failed downloads always alert." }
        }
    }
}

// ---- Sign-in & services ----------------------------------------------------------------

fn source_label(id: &str) -> &str {
    match id {
        "igdb" => "IGDB",
        "screenscraper" => "ScreenScraper",
        "launchbox" => "LaunchBox Games DB",
        "thegamesdb" => "TheGamesDB",
        "rawg" => "RAWG",
        "steam" => "Steam store",
        other => other,
    }
}

/// One reorderable list of metadata sources: tried top to bottom, unticked ones skipped.
#[component]
fn SourceOrder(title: String, data: Signal<Option<Value>>, list: &'static str, ready: Vec<String>) -> Element {
    let path = format!("settings.metadataOrder.{list}");
    let entries: Vec<Value> = data
        .read()
        .as_ref()
        .and_then(|v| path.split('.').fold(v, |v, k| &v[k]).as_array().cloned())
        .unwrap_or_default();
    let n = entries.len();
    let mut write = move |f: &dyn Fn(&mut Vec<Value>)| {
        if let Some(v) = data.write().as_mut() {
            let mut cur = path_vec(v, list);
            f(&mut cur);
            put(v, &format!("settings.metadataOrder.{list}"), Value::Array(cur));
        }
    };
    rsx! {
        div { class: "source-order",
            strong { "{title}" }
            ol {
                for (i , e) in entries.into_iter().enumerate() {
                    {
                        let id = e["id"].as_str().unwrap_or_default().to_string();
                        let on = e["on"].as_bool().unwrap_or(false);
                        let label = source_label(&id).to_string();
                        rsx! {
                            li { key: "{id}", class: if on { "" } else { "muted" },
                                label { class: "check",
                                    input {
                                        r#type: "checkbox",
                                        checked: on,
                                        onchange: move |ev| {
                                            let checked = ev.checked();
                                            write(&|l: &mut Vec<Value>| l[i]["on"] = Value::Bool(checked));
                                        },
                                    }
                                    "{label}"
                                }
                                if on && !ready.contains(&id) {
                                    small { class: "muted", if id == "launchbox" { " not turned on" } else { " needs its key" } }
                                }
                                span { class: "order-buttons",
                                    button {
                                        r#type: "button",
                                        class: "secondary small",
                                        aria_label: "Move {label} up",
                                        disabled: i == 0,
                                        onclick: move |_| write(&|l: &mut Vec<Value>| l.swap(i, i - 1)),
                                        "↑"
                                    }
                                    button {
                                        r#type: "button",
                                        class: "secondary small",
                                        aria_label: "Move {label} down",
                                        disabled: i + 1 == n,
                                        onclick: move |_| write(&|l: &mut Vec<Value>| l.swap(i, i + 1)),
                                        "↓"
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

fn path_vec(v: &Value, list: &str) -> Vec<Value> {
    v["settings"]["metadataOrder"][list]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Sign-in & services: public address, single sign-on, metadata keys and source priority
/// (AdminIntegrations.tsx), then itch.io, NexusMods and HowLongToBeat (`OtherServices`).
#[component]
fn ServicesSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut view = use_signal(|| None::<Value>);
    let mut busy = use_signal(|| false);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/settings/integrations").await {
                    Ok(v) => view.set(Some(v)),
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    // Saves, then tests a source or refreshes a list of games, as asked.
    let run = use_callback(move |(then, what): (&'static str, String)| {
        let client = client.clone();
        let Some(v) = view.peek().clone() else { return };
        spawn(async move {
            busy.set(true);
            let saved = client
                .send_json("PUT", "/api/settings/integrations", Some(&v["settings"]))
                .await;
            match saved {
                Err(e) => say.call((e.message(), true)),
                Ok(nv) => {
                    view.set(Some(nv));
                    let msg = match then {
                        "test" => client
                            .send_json("POST", &format!("/api/settings/integrations/{what}/test"), None)
                            .await
                            .map(|r| r["message"].as_str().unwrap_or("OK").to_string()),
                        "refresh" => client
                            .send_json("POST", "/api/metadata/refresh", Some(&json!({ "scope": what })))
                            .await
                            .map(|r| {
                                let n = r["queued"].as_u64().unwrap_or(0);
                                format!(
                                    "Saved. Refreshing {n} {} games in the background",
                                    if what == "pc" { "PC" } else { "emulated" }
                                )
                            }),
                        _ => Ok("Source priority saved".to_string()),
                    };
                    match msg {
                        Ok(m) => say.call((m, false)),
                        Err(e) => say.call((e.message(), true)),
                    }
                }
            }
            busy.set(false);
        });
    });
    let Some(v) = view.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let b = *busy.read();
    let env: Vec<String> = v["fromEnvironment"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let ready: Vec<String> = v["ready"]
        .as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let env_note = |k: &str| {
        env.iter()
            .any(|e| e == k)
            .then_some(" Set in the container's environment; values here take priority.")
    };
    let origin = page_origin(&use_context::<Client>());
    let callback = v["callbackUrl"].as_str().map(String::from).unwrap_or_else(|| {
        let base = s_at(&v, "settings.publicUrl");
        format!(
            "{}/api/auth/oidc/callback",
            if base.is_empty() { origin.clone() } else { base }
        )
    });
    let test = move |name: &'static str| move |_| run.call(("test", name.into()));
    let o2 = origin.clone();
    let mut setv = move |path: &str, value: Value| {
        if let Some(x) = view.write().as_mut() {
            put(x, path, value);
        }
    };
    rsx! {
        div { class: "settings-legacy",
            section { class: "panel integrations", id: "integrations",
                h2 { "Sign-in and game info keys" }
                h3 { "Public address" }
                div { class: "inline",
                    JsonInput { data: view, path: "settings.publicUrl", placeholder: origin.clone() }
                    button { r#type: "button", class: "secondary", onclick: move |_| setv("settings.publicUrl", Value::String(o2.clone())), "Use this address" }
                }
                p { class: "muted small", "How people reach the server, e.g. https://games.example.com. Needed for single sign-on.{env_note(\"publicUrl\").unwrap_or_default()}" }

                h3 { "Single sign-on (TinyAuth or any OIDC provider)" }
                ol { class: "steps small muted",
                    li { "In TinyAuth, add an OIDC client for LootDen with this redirect URL: " code { "{callback}" } }
                    li { "Paste TinyAuth's address and the client ID and secret it gives you below." }
                    li { "Press Save and test. A \"Sign in with …\" button then appears on the login page." }
                }
                div { class: "grid-form",
                    label { "Issuer (TinyAuth's address)" JsonInput { data: view, path: "settings.oidc.issuer", placeholder: "https://auth.example.com" } }
                    label { "Client ID" JsonInput { data: view, path: "settings.oidc.clientId" } }
                    label { "Client secret" JsonInput { data: view, path: "settings.oidc.clientSecret", secret: true } }
                    label { "Button label" JsonInput { data: view, path: "settings.oidc.name", placeholder: "TinyAuth" } }
                    label { "Admin group (optional)" JsonInput { data: view, path: "settings.oidc.adminGroup", placeholder: "admins" } }
                    label { class: "check",
                        input {
                            r#type: "checkbox",
                            checked: b_at(&v, "settings.oidc.autoCreate").unwrap_or(false),
                            onchange: move |e| setv("settings.oidc.autoCreate", Value::Bool(e.checked())),
                        }
                        "Create a profile on first sign-in"
                    }
                }
                button { disabled: b, onclick: test("oidc"), "Save and test" }
                if let Some(n) = env_note("oidc") {
                    small { class: "muted", "{n}" }
                }

                h3 { "Game information and artwork" }
                p { class: "muted small", "All free. Steam and PCGamingWiki always work without keys; these add better matches and artwork." }
                div { class: "api-row",
                    div {
                        strong { "IGDB" }
                        " "
                        small { class: "muted", "best metadata · Twitch developer app at dev.twitch.tv/console" }
                        if let Some(n) = env_note("igdb") { small { class: "muted", "{n}" } }
                    }
                    JsonInput { data: view, path: "settings.igdb.clientId", placeholder: "Client ID" }
                    JsonInput { data: view, path: "settings.igdb.clientSecret", placeholder: "Client secret", secret: true }
                    button { disabled: b, onclick: test("igdb"), "Save and test" }
                }
                div { class: "api-row",
                    div {
                        strong { "SteamGridDB" }
                        " "
                        small { class: "muted", "covers and backgrounds · key at steamgriddb.com, Preferences, API" }
                        if let Some(n) = env_note("steamgriddb") { small { class: "muted", "{n}" } }
                    }
                    JsonInput { data: view, path: "settings.steamgriddb.apiKey", placeholder: "API key", secret: true }
                    button { disabled: b, onclick: test("steamgriddb"), "Save and test" }
                }
                div { class: "api-row",
                    div {
                        strong { "RAWG" }
                        " "
                        small { class: "muted", "large catalogue · key at rawg.io/apidocs" }
                        if let Some(n) = env_note("rawg") { small { class: "muted", "{n}" } }
                    }
                    JsonInput { data: view, path: "settings.rawg.apiKey", placeholder: "API key", secret: true }
                    button { disabled: b, onclick: test("rawg"), "Save and test" }
                }

                h3 { "Retro and emulated games" }
                p { class: "muted small", "Box art, screenshots and descriptions for ROMs. Each one is optional." }
                div { class: "api-row",
                    div {
                        strong { "ScreenScraper" }
                        " "
                        small { class: "muted",
                            "matches ROMs by checksum · developer login from the screenscraper.fr forum, plus your own account (optional) for more lookups a day"
                        }
                        if let Some(n) = env_note("screenscraper") { small { class: "muted", "{n}" } }
                    }
                    JsonInput { data: view, path: "settings.screenscraper.devId", placeholder: "Developer ID" }
                    JsonInput { data: view, path: "settings.screenscraper.devPassword", placeholder: "Developer password", secret: true }
                    JsonInput { data: view, path: "settings.screenscraper.username", placeholder: "Username (optional)" }
                    JsonInput { data: view, path: "settings.screenscraper.password", placeholder: "Password (optional)", secret: true }
                    button { disabled: b, onclick: test("screenscraper"), "Save and test" }
                }
                div { class: "api-row",
                    div {
                        strong { "TheGamesDB" }
                        " "
                        small { class: "muted", "console box art · API key from the API key thread on forums.thegamesdb.net" }
                        if let Some(n) = env_note("thegamesdb") { small { class: "muted", "{n}" } }
                    }
                    JsonInput { data: view, path: "settings.thegamesdb.apiKey", placeholder: "API key", secret: true }
                    button { disabled: b, onclick: test("thegamesdb"), "Save and test" }
                }
                div { class: "api-row",
                    div {
                        strong { "LaunchBox Games DB" }
                        " "
                        small { class: "muted", "no key · the server downloads the whole database (about 100 MB) once a month and searches it locally" }
                        if let Some(n) = env_note("launchbox") { small { class: "muted", "{n}" } }
                    }
                    label { class: "check",
                        input {
                            r#type: "checkbox",
                            checked: b_at(&v, "settings.launchbox.enabled").unwrap_or(false),
                            onchange: move |e| setv("settings.launchbox.enabled", Value::Bool(e.checked())),
                        }
                        "Use LaunchBox"
                    }
                    button { disabled: b, onclick: test("launchbox"), "Save and test" }
                }

                h3 { "Source priority" }
                p { class: "muted small",
                    "Sources are tried from the top until one finds a confident match. Later sources fill in a missing cover, description or screenshots."
                }
                div { class: "source-orders",
                    SourceOrder { title: "PC games", data: view, list: "pc", ready: ready.clone() }
                    SourceOrder { title: "Emulated games", data: view, list: "emulated", ready: ready.clone() }
                }
                div { class: "inline",
                    button { disabled: b, onclick: move |_| run.call(("save", String::new())), "Save priority" }
                    button { class: "secondary", disabled: b, onclick: move |_| run.call(("refresh", "pc".into())), "Save and refresh PC games" }
                    button { class: "secondary", disabled: b, onclick: move |_| run.call(("refresh", "emulated".into())), "Save and refresh emulated games" }
                }
                p { class: "muted small",
                    "A new order only changes games looked up from now on, so refresh to apply it to the games already matched. Hand-picked matches keep their pick. IGDB is throttled to about 3 requests a second, under its limit of 4."
                }
            }
        }
        OtherServices { say }
    }
}

/// Settings, Sign-in & services, "Other services": itch.io and NexusMods keys, and
/// HowLongToBeat (Settings.tsx `ServicesSection`). They live in the connectors settings.
#[component]
fn OtherServices(say: Say) -> Element {
    let (mut c, busy, save) = use_connectors(say);
    let Some(v) = c.read().clone() else {
        return rsx! {};
    };
    let b = *busy.read();
    let no_nexus = s_at(&v, "nexus.apiKey").is_empty();
    rsx! {
        Card {
            title: "Other services",
            actions: rsx! {
                button { disabled: b || no_nexus, onclick: move |_| save.call(Then::Check("/api/mods/test")), "Save and test NexusMods" }
                button { class: "primary", disabled: b, onclick: move |_| save.call(Then::Say("Saved".into())), "Save" }
            },
            div { class: "field-grid",
                label { class: "field",
                    span { class: "field-label", "itch.io API key" }
                    JsonInput { data: c, path: "itch.apiKey", secret: true }
                    small { class: "muted",
                        "Adds free itch.io games from Discover straight into the library, and checks them for updates. "
                        a { href: "https://itch.io/user/settings/api-keys", target: "_blank", rel: "noreferrer", "Get a key" }
                    }
                }
                label { class: "field",
                    span { class: "field-label", "NexusMods API key" }
                    JsonInput { data: c, path: "nexus.apiKey", secret: true }
                    small { class: "muted",
                        "Shows a Trending mods row on each PC game's page, under the game details. Save and test NexusMods checks the key. "
                        a { href: "https://next.nexusmods.com/settings/api-keys", target: "_blank", rel: "noreferrer", "Get a key" }
                    }
                }
            }
            div { class: "toggle-list",
                Toggle {
                    checked: b_at(&v, "hltb.enabled") != Some(false),
                    onchange: move |x| {
                        if let Some(v) = c.write().as_mut() {
                            put(v, "hltb.enabled", json!(x));
                        }
                    },
                    label: "Time to beat from HowLongToBeat",
                    hint: "Main story, extras and completionist hours on game pages. HowLongToBeat has no official API, so when it can't be reached IGDB's times show instead (with IGDB keys).",
                }
            }
        }
    }
}

/// The address this page was opened at (web), else the server's.
fn page_origin(client: &Client) -> String {
    #[cfg(feature = "web")]
    if let Some(o) = web_sys::window().and_then(|w| w.location().origin().ok()) {
        return o;
    }
    client.base().to_string()
}

// ---- Backups ----------------------------------------------------------------------------

/// Settings, Backups (Backups.tsx): daily copies of the database, making, downloading,
/// uploading, deleting and restoring one.
#[component]
fn BackupsSection(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut s = use_signal(|| None::<Value>);
    let mut busy = use_signal(|| false);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/backups").await {
                    Ok(v) => s.set(Some(v)),
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let run = use_callback({
        let client = client.clone();
        move |(method, path, body, done): (&'static str, String, Option<Value>, &'static str)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(v) => {
                        s.set(Some(v));
                        if !done.is_empty() {
                            say.call((done.into(), false));
                        }
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        }
    });
    let upload = {
        let client = client.clone();
        move |e: FormEvent| {
            let client = client.clone();
            let files = e.files();
            spawn(async move {
                let Some(f) = files.into_iter().next() else { return };
                busy.set(true);
                let res = match f.read_bytes().await {
                    Ok(bytes) => client
                        .send_bytes::<Value>(
                            "POST",
                            "/api/backups/upload",
                            bytes.to_vec(),
                            "application/octet-stream",
                        )
                        .await
                        .map_err(|e| e.message()),
                    Err(e) => Err(e.to_string()),
                };
                match res {
                    Ok(v) => {
                        s.set(Some(v));
                        say.call(("Uploaded. Restore it from the list below.".into(), false));
                    }
                    Err(m) => say.call((m, true)),
                }
                busy.set(false);
            });
        }
    };
    let Some(v) = s.read().clone() else {
        return rsx! { p { class: "muted", "Loading…" } };
    };
    let b = *busy.read();
    let daily = b_at(&v, "settings.daily").unwrap_or(true);
    let keep = v["settings"]["keep"].as_u64().unwrap_or(7);
    let backups = v["backups"].as_array().cloned().unwrap_or_default();
    rsx! {
        section { class: "panel",
            p { class: "muted small",
                "A backup is a copy of LootDen's database: everyone's accounts, play time, journals, tags, shelves, achievements and settings. Artwork, save backups and the games themselves aren't in it. Backups are kept in the data folder under "
                code { "backups" }
                "."
            }
            div { class: "inline wrap",
                label { class: "check",
                    input {
                        r#type: "checkbox",
                        checked: daily,
                        onchange: move |e| run.call(("PUT", "/api/backups/settings".into(), Some(json!({ "daily": e.checked() })), "")),
                    }
                    "Make one every day"
                }
                label { class: "inline",
                    "Keep the newest"
                    input {
                        r#type: "number",
                        min: 1,
                        max: 60,
                        value: "{keep}",
                        style: "width: 5rem",
                        onchange: move |e| {
                            if let Ok(n) = e.value().parse::<u64>() {
                                run.call(("PUT", "/api/backups/settings".into(), Some(json!({ "keep": n })), ""));
                            }
                        },
                    }
                }
                button { class: "primary", disabled: b, onclick: move |_| run.call(("POST", "/api/backups".into(), None, "Backup made.")), "Back up now" }
                label { class: "button ghost",
                    "Upload a backup…"
                    input { r#type: "file", accept: ".db,application/octet-stream", hidden: true, disabled: b, onchange: upload }
                }
            }
        }
        if v["pendingRestore"].as_bool().unwrap_or(false) {
            p { class: "notice",
                "A restore is waiting. "
                strong { "Restart LootDen" }
                " (on Unraid, restart the container) to finish it; the current database is kept beside it as "
                code { ".before-restore" }
                ". "
                button {
                    class: "small ghost",
                    onclick: move |_| run.call(("DELETE", "/api/backups/restore".into(), None, "Restore cancelled.")),
                    "Cancel the restore"
                }
            }
        }
        section { class: "panel",
            h3 { "Backups" }
            if backups.is_empty() {
                p { class: "muted", "None yet." }
            } else {
                table { class: "table",
                    thead {
                        tr {
                            th { "Made" }
                            th { class: "num", "Size" }
                            th {}
                        }
                    }
                    tbody {
                        for bk in backups {
                            {
                                let name = s_at(&bk, "name");
                                let made = short_time(&s_at(&bk, "createdAt"));
                                let kind = ["daily", "upload", "manual"].into_iter().find(|k| name.ends_with(&format!("-{k}.db"))).unwrap_or("");
                                let bytes = bk["bytes"].as_u64().unwrap_or(0);
                                let path = format!("/api/backups/{}", encode_component(&name));
                                let (p1, p2) = (path.clone(), path.clone());
                                rsx! {
                                    tr { key: "{name}",
                                        td {
                                            "{made} "
                                            small { class: "muted", "{kind}" }
                                        }
                                        td { class: "num", "{format_bytes(bytes)}" }
                                        td { class: "inline",
                                            a { class: "button small", href: client.url(&path), download: "", "Download" }
                                            ConfirmButton {
                                                label: "Restore",
                                                class: "small secondary",
                                                disabled: b,
                                                question: "Restore the backup from {made}? Everything since then is replaced when LootDen restarts (a backup of now is made first).",
                                                onconfirm: move |_| run.call(("POST", format!("{p1}/restore"), None, "Restore staged. Restart LootDen to finish it.")),
                                            }
                                            button { class: "small ghost", disabled: b, onclick: move |_| run.call(("DELETE", p2.clone(), None, "")), "Delete" }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_paths_read_and_write() {
        let mut v = json!({ "prowlarr": { "url": "http://x" } });
        assert_eq!(s_at(&v, "prowlarr.url"), "http://x");
        assert_eq!(s_at(&v, "prowlarr.missing"), "");
        put(&mut v, "import.tidy.extract", Value::Bool(true));
        assert_eq!(b_at(&v, "import.tidy.extract"), Some(true));
        put(&mut v, "prowlarr.apiKey", json!("k"));
        assert_eq!(v["prowlarr"], json!({ "url": "http://x", "apiKey": "k" }));
    }

    #[test]
    fn rule_words_and_numbers() {
        assert_eq!(list_text(&json!(["GOG", "DRM-Free"])), "GOG, DRM-Free");
        assert_eq!(list_text(&Value::Null), "");
        assert_eq!(unlist(" GOG,, DRM-Free\nrepack "), ["GOG", "DRM-Free", "repack"]);
        assert_eq!(num(""), json!(0));
        assert_eq!(num("12"), json!(12));
        assert_eq!(num("1.5"), json!(1.5));
        assert_eq!(num("x"), Value::Null);
        assert_eq!(num_text(&json!(24)), "24");
        assert_eq!(num_text(&Value::Null), "");
    }

    #[test]
    fn admins_get_every_tab() {
        assert_eq!(groups_for(true).len(), 5);
        let you = groups_for(false);
        assert_eq!(you.len(), 1);
        // This PC is the desktop app's.
        assert_eq!(you[0].1, ["themes", "controller"]);
        assert_eq!(short_time("2026-12-19T14:05:33.120Z"), "2026-12-19 14:05");
    }
}
