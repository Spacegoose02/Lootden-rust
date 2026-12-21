//! Profile (pages/Profile.tsx, SignInSecurity.tsx, SsoLink.tsx): name and raccoon, my games,
//! two-step sign-in (authenticator app with its QR code, passkeys, recovery codes), the
//! TinyAuth link, devices and tokens (pairing codes), and the password. Also the raccoon
//! builder (Progress.tsx `RaccoonBuilder`), play time today (`playtime`), game achievements
//! (Achievements.tsx `AchievementSummaryPanel`), game libraries (`libraries`) and push
//! notifications (`push`), and from Progress.tsx the holo card and the badges grid.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::{ApiTokenInfo, GameSummary, SsoLinkStatus, UserGameState};
use serde_json::{Value, json};

use crate::components::format_playtime;
use crate::layout::use_me;
use crate::pages::gamepanels::{local_time, thousands};
use crate::theme::{Appearance, theme};
use crate::{RefreshMe, Route};
use lootden_shared::family::{AchievementTier, AchievementView, Level, PlayerStats};
use lootden_shared::raccoon::{PartChoice, RACCOON_PARTS, RaccoonParts, locked_part, parse_raccoon_seed, raccoon_seed};

fn avatar_url(seed: &str) -> String {
    format!("/api/avatars/{}.svg", encode_component(seed))
}

/// "2026-12-19 14:05" from an ISO time.
fn short_time(iso: &str) -> String {
    iso.get(..16)
        .map(|s| s.replace('T', " "))
        .unwrap_or_else(|| iso.to_string())
}

/// Twelve random hex digits for a raccoon (Profile.tsx `newSeed`).
fn new_seed() -> String {
    let mut b = [0u8; 6];
    fill_random(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn fill_random(b: &mut [u8]) {
    #[cfg(feature = "web")]
    if let Some(c) = web_sys::window().and_then(|w| w.crypto().ok())
        && c.get_random_values_with_u8_array(b).is_ok()
    {
        return;
    }
    // Not for secrets: a raccoon's look. Mixes the clock into a simple generator.
    let mut x = (crate::components::now_ms() as u64) ^ (b.as_ptr() as u64).rotate_left(17);
    for v in b.iter_mut() {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *v = x as u8;
    }
}

#[component]
pub fn Profile() -> Element {
    let me = use_me();
    let look = use_context::<Appearance>();
    let current = theme(&look.theme.read()).name;
    let refresh = use_context::<RefreshMe>();
    let client = use_context::<Client>();
    let mut msg = use_signal(String::new);
    let Some(user) = me.user.clone() else {
        return rsx! {
            div { class: "profile",
                h1 { "Profile" }
                p { class: "muted", "Signed in with the service token: there is no profile." }
            }
        };
    };
    let mut name = use_signal(|| user.display_name.clone());
    let mut seeds = use_signal(|| (0..8).map(|_| new_seed()).collect::<Vec<_>>());
    let mut raccoon_mode = use_signal(|| "build");
    // The person's level: better raccoon parts unlock as it goes up.
    // Level, stats and badges: the holo card, the badges grid, and raccoon parts that unlock
    // as the level goes up.
    let progress = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move { client.send_as::<Progress>("GET", "/api/me/progress", None).await.ok() }
        }
    });
    let progress = progress.read().clone().flatten();
    let level = progress.as_ref().map(|p| p.level.level.max(1) as u32).unwrap_or(1);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move {
                let states = client.my_games().await.unwrap_or_default();
                let games = client.games().await.unwrap_or_default();
                (states, games)
            }
        }
    });
    let (states, games): (Vec<UserGameState>, Vec<GameSummary>) = data.read().clone().unwrap_or_default();
    // Saves a change to this person and reads them again.
    let save_me = use_callback({
        let client = client.clone();
        move |(patch, done): (Value, &'static str)| {
            let client = client.clone();
            spawn(async move {
                match client.send_json("PATCH", "/api/me", Some(&patch)).await {
                    Ok(_) => {
                        msg.set(done.into());
                        refresh.call(());
                    }
                    Err(e) => msg.set(e.message()),
                }
            });
        }
    });
    let title_of = |id: &str| games.iter().find(|g| g.id == id).map(|g| g.title.clone());
    rsx! {
        div { class: "profile",
            h1 { "Profile" }
            if !msg.read().is_empty() {
                p { class: "notice", "{msg}" }
            }
            section { class: "panel",
                h2 { "Settings" }
                p { class: "muted",
                    "Theme "
                    strong { "{current}" }
                    ". Your theme, controller, keyboard and this PC's options are under Settings, You."
                }
                div { class: "inline",
                    Link { class: "button secondary", to: Route::Settings { section: "themes".into() }, "Appearance" }
                    Link { class: "button secondary", to: Route::Settings { section: "controller".into() }, "Controller & handheld" }
                }
            }
            crate::bandit::BanditProfileCard {}
            div { class: "profile-hero",
                if let Some(p) = progress.clone() {
                    HoloCard {
                        name: user.display_name.clone(),
                        avatar: user.avatar.clone(),
                        level: p.level,
                        badges: p.achievements,
                        kid: user.kid_mode,
                        stats: Some(p.stats),
                    }
                }
                crate::pages::playtime::PlayTimeCard {}
            }
            section { class: "panel profile-card",
                img { src: client.url(&avatar_url(&user.avatar)), alt: "", width: 112, height: 112, class: "avatar" }
                div {
                    div { class: "inline",
                        input { value: "{name}", aria_label: "Display name", oninput: move |e| name.set(e.value()) }
                        button { onclick: move |_| save_me.call((json!({ "displayName": name.read().clone() }), "Name saved")), "Save name" }
                    }
                    div { class: "segmented", role: "tablist", aria_label: "Raccoon",
                        for (mode , label) in [("build", "🛠️ Build your raccoon"), ("random", "🎲 Surprise me")] {
                            button {
                                key: "{mode}",
                                role: "tab",
                                aria_selected: *raccoon_mode.read() == mode,
                                class: if *raccoon_mode.read() == mode { "active" },
                                onclick: move |_| raccoon_mode.set(mode),
                                "{label}"
                            }
                        }
                    }
                    if *raccoon_mode.read() == "build" {
                        RaccoonBuilder {
                            current: user.avatar.clone(),
                            level,
                            on_save: move |seed: String| save_me.call((json!({ "avatar": seed }), "Looking sharp!")),
                        }
                    } else {
                    div { class: "raccoon-picker",
                        div { class: "raccoon-grid", role: "listbox", aria_label: "Pick a raccoon",
                            for seed in seeds.read().clone() {
                                button {
                                    key: "{seed}",
                                    role: "option",
                                    aria_selected: seed == user.avatar,
                                    class: if seed == user.avatar { "active" },
                                    title: "Use this raccoon",
                                    onclick: {
                                        let seed = seed.clone();
                                        move |_| save_me.call((json!({ "avatar": seed }), "New raccoon!"))
                                    },
                                    img { src: client.url(&avatar_url(&seed)), alt: "", width: 48, height: 48 }
                                }
                            }
                        }
                        button { class: "secondary small", onclick: move |_| seeds.set((0..8).map(|_| new_seed()).collect()), "🎲 More raccoons" }
                    }
                    }
                    p { class: "muted small",
                        "@{user.username} · {user.role.as_str()}"
                        if user.kid_mode { " · kid profile" }
                    }
                }
            }
            if let Some(p) = progress.clone() {
                AchievementsGrid { achievements: p.achievements }
            }
            AchievementSummaryPanel {}
            section { class: "panel",
                h2 { "Export my library" }
                p { class: "muted small",
                    "Everything in your library and on your stores, with play time, status, rating, tags, favourites and your own fields. Open it in a spreadsheet, or keep it as a backup."
                }
                div { class: "inline",
                    a { class: "button", href: client.url("/api/me/export/library.csv"), download: "", "Spreadsheet (CSV)" }
                    a { class: "button ghost", href: client.url("/api/me/export/library.json"), download: "", "JSON" }
                }
            }
            section { class: "panel",
                h2 { "My games" }
                if states.is_empty() {
                    p { class: "muted", "Nothing installed yet. Installs and play time from the LootDen app show up here." }
                } else {
                    table { class: "table",
                        thead {
                            tr {
                                th { "Game" }
                                th { "Device" }
                                th { "Status" }
                                th { class: "num", "Played" }
                            }
                        }
                        tbody {
                            for s in states.iter() {
                                tr { key: "{s.game_id}{s.device}",
                                    td {
                                        match title_of(&s.game_id) {
                                            Some(t) => rsx! { Link { to: Route::game(&s.game_id), "{t}" } },
                                            None => rsx! { "{s.game_id}" },
                                        }
                                    }
                                    td { "{s.device}" }
                                    td {
                                        if s.uninstalled_at.is_some() { "Removed" } else if s.installed_at.is_some() { "Installed" } else { "—" }
                                    }
                                    td { class: "num", "{format_playtime(s.playtime_seconds)}" }
                                }
                            }
                        }
                    }
                }
            }
            crate::pages::libraries::GameLibraries { admin: user.role.as_str() == "admin" }
            crate::pages::push::PushToggle { admin: user.role.as_str() == "admin" }
            SignInSecurity {}
            SsoLink { has_password: user.has_password }
            DevicesAndTokens {}
            PasswordCard { has_password: user.has_password }
        }
    }
}

const PART_LABELS: [(&str, &str); 6] = [
    ("style", "Style"),
    ("accessory", "Gear"),
    ("fur", "Fur"),
    ("palette", "Background"),
    ("eyes", "Eyes"),
    ("mouth", "Mouth"),
];

fn part_list(part: &str) -> &'static [PartChoice] {
    let c = &RACCOON_PARTS;
    match part {
        "style" => c.style,
        "accessory" => c.accessory,
        "fur" => c.fur,
        "palette" => c.palette,
        "eyes" => c.eyes,
        _ => c.mouth,
    }
}

fn part_of(p: &RaccoonParts, part: &str) -> usize {
    match part {
        "style" => p.style.unwrap_or(0),
        "accessory" => p.accessory,
        "fur" => p.fur,
        "palette" => p.palette,
        "eyes" => p.eyes,
        _ => p.mouth,
    }
}

fn with_part(mut p: RaccoonParts, part: &str, i: usize) -> RaccoonParts {
    match part {
        "style" => p.style = Some(i),
        "accessory" => p.accessory = i,
        "fur" => p.fur = i,
        "palette" => p.palette = i,
        "eyes" => p.eyes = i,
        _ => p.mouth = i,
    }
    p
}

/// The builder starts from the person's built raccoon, or a plain one for a random raccoon.
/// A seed without a style is the first style, as TS's `{ style: 0, ...parts }`.
fn starting_parts(current: &str) -> RaccoonParts {
    match parse_raccoon_seed(current) {
        Some(p) => RaccoonParts {
            style: Some(p.style.unwrap_or(0)),
            ..p
        },
        None => RaccoonParts {
            style: Some(0),
            fur: 0,
            palette: 0,
            eyes: 0,
            mouth: 0,
            accessory: 2,
        },
    }
}

/// Build-a-raccoon: pick each part; parts past the starter set unlock as the level goes up.
#[component]
fn RaccoonBuilder(current: String, level: u32, on_save: EventHandler<String>) -> Element {
    let client = use_context::<Client>();
    let mut parts = use_signal(|| starting_parts(&current));
    let cur = current.clone();
    use_effect(use_reactive!(|cur| {
        if let Some(p) = parse_raccoon_seed(&cur) {
            parts.set(RaccoonParts {
                style: Some(p.style.unwrap_or(0)),
                ..p
            });
        }
    }));
    let mut tab = use_signal(|| "style");
    let p = *parts.read();
    let t = *tab.read();
    let seed = raccoon_seed(&p);
    let locked = locked_part(&p, level);
    let tab_label = PART_LABELS.iter().find(|(k, _)| *k == t).map(|(_, l)| *l).unwrap_or("");
    let save_label = match locked {
        Some((name, lv)) => format!("{name} unlocks at level {lv}"),
        None if seed == current => "This is you".to_string(),
        None => "Wear this raccoon".to_string(),
    };
    rsx! {
        div { class: "raccoon-builder",
            img { src: client.url(&avatar_url(&seed)), alt: "Your raccoon", width: 128, height: 128, class: "avatar raccoon-preview" }
            div { class: "raccoon-builder-main",
                div { class: "segmented", role: "tablist", aria_label: "Part",
                    for (k , label) in PART_LABELS {
                        button {
                            key: "{k}",
                            role: "tab",
                            aria_selected: t == k,
                            class: if t == k { "active" },
                            onclick: move |_| tab.set(k),
                            "{label}"
                        }
                    }
                }
                div { class: "raccoon-parts", role: "listbox", aria_label: "{tab_label}",
                    for (i , item) in part_list(t).iter().enumerate() {
                        // The starter set has two "None" gear slots (for random raccoons); show one.
                        if !(t == "accessory" && i == 1) {
                            {
                                let lock = item.level.filter(|l| *l > level);
                                let chosen = part_of(&p, t) == i;
                                rsx! {
                                    button {
                                        key: "{i}",
                                        role: "option",
                                        aria_selected: chosen,
                                        class: format!("raccoon-part{}{}", if chosen { " active" } else { "" }, if lock.is_some() { " locked" } else { "" }),
                                        title: match lock { Some(l) => format!("Unlocks at level {l}"), None => item.name.to_string() },
                                        onclick: move |_| parts.set(with_part(p, t, i)),
                                        img { src: client.url(&avatar_url(&raccoon_seed(&with_part(p, t, i)))), alt: "", width: 44, height: 44, loading: "lazy" }
                                        span { "{item.name}" }
                                        if let Some(l) = lock {
                                            small { class: "raccoon-lock", "🔒 LV {l}" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                div { class: "inline",
                    button {
                        class: "primary",
                        disabled: locked.is_some() || seed == current,
                        onclick: {
                            let seed = seed.clone();
                            move |_| on_save.call(seed.clone())
                        },
                        "{save_label}"
                    }
                }
            }
        }
    }
}

/// "21 Dec 2026", as the TS `when` shows a date.
fn when(iso: &str) -> String {
    local_time(iso, &[("day", "numeric"), ("month", "short"), ("year", "numeric")])
}

/// A summary game's or unlock's link inside LootDen (a game page or a store game page).
fn game_link(v: &Value) -> Element {
    let title = s(v, "title");
    match v["link"].as_str().filter(|l| !l.is_empty()) {
        Some(l) => rsx! { Link { to: Route::from_path(l), "{title}" } },
        None => rsx! { "{title}" },
    }
}

/// The person's store achievements across games looked up so far (Achievements.tsx
/// `AchievementSummaryPanel`).
#[component]
fn AchievementSummaryPanel() -> Element {
    let client = use_context::<Client>();
    let summary = use_resource(move || {
        let client = client.clone();
        async move { client.get_json("/api/me/achievements").await.ok() }
    });
    let Some(sm) = summary.read().clone().flatten() else {
        return rsx! {};
    };
    let list = |k: &str| sm[k].as_array().cloned().unwrap_or_default();
    if list("connected").is_empty() {
        return rsx! {
            section { class: "panel achievements",
                h2 { "Game achievements" }
                p { class: "muted small",
                    "Connect Steam, Xbox or RetroAchievements under Game libraries (below) and your achievements show on each game's page and here."
                }
            }
        };
    }
    let games = list("games");
    let recent = list("recent");
    let n = |v: &Value, k: &str| v[k].as_i64().unwrap_or(0);
    rsx! {
        section { class: "panel achievements",
            h2 { "Game achievements" }
            div { class: "stat-tiles",
                div { class: "stat-tile",
                    small { class: "muted", "Unlocked" }
                    strong { {thousands(n(&sm, "unlocked"))} }
                }
                div { class: "stat-tile",
                    small { class: "muted", "Perfect games" }
                    strong { "{n(&sm, \"perfectGames\")}" }
                }
                div { class: "stat-tile",
                    small { class: "muted", "Games tracked" }
                    strong { "{games.len()}" }
                }
            }
            if !recent.is_empty() {
                h3 { "Latest unlocks" }
                ul { class: "achievement-list compact",
                    for r in recent.iter() {
                        li { key: "{s(r, \"title\")}-{s(r, \"name\")}-{s(r, \"unlockedAt\")}", class: "unlocked",
                            if let Some(icon) = r["iconUrl"].as_str().filter(|i| !i.is_empty()) {
                                img { src: "{icon}", alt: "", loading: "lazy", referrerpolicy: "no-referrer" }
                            } else {
                                span { class: "achievement-icon", "🏅" }
                            }
                            span { class: "achievement-text",
                                strong { "{s(r, \"name\")}" }
                                small { class: "muted",
                                    {game_link(r)}
                                    " · {when(&s(r, \"unlockedAt\"))}"
                                }
                            }
                        }
                    }
                }
            }
            if !games.is_empty() {
                h3 { "Progress" }
                ul { class: "achievement-games",
                    for g in games.iter().take(20) {
                        {
                            let (u, t) = (n(g, "unlocked"), n(g, "total"));
                            let pct = if t > 0 { u as f64 / t as f64 * 100.0 } else { 0.0 };
                            rsx! {
                                li { key: "{s(g, \"source\")}-{s(g, \"sourceId\")}",
                                    span { {game_link(g)} }
                                    span { class: "achievement-progress small", aria_hidden: "true",
                                        span { style: "width: {pct}%" }
                                    }
                                    small { class: "muted",
                                        "{u}/{t}"
                                        if u == t { " 🏆" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            p { class: "muted small", "Games show up here once their page has been opened. Open a game to check it again." }
        }
    }
}

/// What /api/me/progress answers: level, stats and every LootDen badge.
#[derive(Clone, PartialEq, serde::Deserialize)]
struct Progress {
    level: Level,
    stats: PlayerStats,
    achievements: Vec<AchievementView>,
}

fn tier_name(t: AchievementTier) -> &'static str {
    match t {
        AchievementTier::Bronze => "bronze",
        AchievementTier::Silver => "silver",
        AchievementTier::Gold => "gold",
        AchievementTier::Legendary => "legendary",
    }
}

/// The best six unlocked badges: legendary first, then the newest within a tier.
fn best_badges(badges: &[AchievementView]) -> Vec<AchievementView> {
    let order = |t: AchievementTier| match t {
        AchievementTier::Legendary => 0,
        AchievementTier::Gold => 1,
        AchievementTier::Silver => 2,
        AchievementTier::Bronze => 3,
    };
    let mut best: Vec<_> = badges.iter().filter(|b| b.unlocked_at.is_some()).cloned().collect();
    best.sort_by(|a, b| {
        order(a.tier)
            .cmp(&order(b.tier))
            .then_with(|| b.unlocked_at.cmp(&a.unlocked_at))
    });
    best.truncate(6);
    best
}

/// The XP bar from this level to the next (Progress.tsx `XpBar`).
#[component]
fn XpBar(level: Level) -> Element {
    let span = level.next - level.floor;
    let pct = if span > 0 {
        (level.xp - level.floor) as f64 / span as f64 * 100.0
    } else {
        100.0
    };
    rsx! {
        div {
            class: "xp-bar",
            role: "progressbar",
            aria_valuemin: "{level.floor}",
            aria_valuemax: "{level.next}",
            aria_valuenow: "{level.xp}",
            aria_label: "Level {level.level}",
            div { style: "width: {pct.clamp(2.0, 100.0)}%" }
            span { "{level.xp - level.floor} / {span} XP to level {level.level + 1}" }
        }
    }
}

/// A holographic trading card for a profile: raccoon, level and rank, XP, and the best badges.
/// It tilts toward the pointer, like a foil card catching the light.
#[component]
fn HoloCard(
    name: String,
    avatar: String,
    level: Level,
    badges: Vec<AchievementView>,
    #[props(default)] kid: bool,
    #[props(default)] stats: Option<PlayerStats>,
) -> Element {
    let client = use_context::<Client>();
    let mut card = use_signal(|| None::<std::rc::Rc<MountedData>>);
    let mut size = use_signal(|| (0.0f64, 0.0f64));
    let mut tilt = use_signal(String::new);
    let best = best_badges(&badges);
    rsx! {
        div {
            class: "holo-card",
            style: "{tilt}",
            onmounted: move |e| card.set(Some(e.data())),
            // The card's size, to turn the pointer's spot into a tilt.
            onpointerenter: move |_| async move {
                let c = card.read().clone();
                if let Some(c) = c
                    && let Ok(r) = c.get_client_rect().await
                {
                    size.set((r.width(), r.height()));
                }
            },
            onpointermove: move |e| {
                let (w, h) = *size.read();
                if e.pointer_type() == "touch" || w <= 0.0 || h <= 0.0 {
                    return;
                }
                let p = e.element_coordinates();
                let (x, y) = (p.x / w, p.y / h);
                tilt.set(format!(
                    "--rx: {}deg; --ry: {}deg; --gx: {}%; --gy: {}%",
                    (0.5 - y) * 14.0,
                    (x - 0.5) * 18.0,
                    x * 100.0,
                    y * 100.0
                ));
            },
            onpointerleave: move |_| tilt.set(String::new()),
            div { class: "holo-shine", aria_hidden: "true" }
            div { class: "holo-top",
                span { class: "holo-level", "LV {level.level}" }
                span { class: "holo-rank", "{level.rank}" }
            }
            img { src: client.url(&avatar_url(&avatar)), alt: "", width: 128, height: 128, class: "holo-avatar" }
            h2 { class: "holo-name",
                "{name} "
                if kid {
                    span { class: "badge badge-kid", "Kid" }
                }
            }
            XpBar { level: level.clone() }
            if let Some(st) = stats {
                dl { class: "holo-stats",
                    div {
                        dt { "Played" }
                        dd { "{format_playtime(st.play_seconds)}" }
                    }
                    div {
                        dt { "Games" }
                        dd { "{st.games_played}" }
                    }
                    div {
                        dt { "Finished" }
                        dd { "{st.finished}" }
                    }
                    div {
                        dt { "Best streak" }
                        dd { "{st.best_streak}d" }
                    }
                }
            }
            ul { class: "holo-badges", aria_label: "Best badges",
                for b in best.iter() {
                    li { key: "{b.id}", class: "tier-{tier_name(b.tier)}", title: "{b.name}: {b.description}", "{b.icon}" }
                }
                if best.is_empty() {
                    li { class: "muted small holo-empty", "Badges show up here" }
                }
            }
        }
    }
}

/// Every badge: unlocked ones lit, the rest with how far along they are.
#[component]
fn AchievementsGrid(achievements: Vec<AchievementView>) -> Element {
    let got = achievements.iter().filter(|a| a.unlocked_at.is_some()).count();
    rsx! {
        section { class: "panel",
            h2 {
                "Badges "
                span { class: "muted small", "{got} of {achievements.len()}" }
            }
            ul { class: "badge-grid",
                for a in achievements.iter() {
                    li {
                        key: "{a.id}",
                        class: format!("badge-tile tier-{}{}", tier_name(a.tier), if a.unlocked_at.is_some() { " unlocked" } else { "" }),
                        title: a.unlocked_at.as_ref().map(|t| format!("Unlocked {}", local_time(t, crate::pages::gamepanels::DATE_ONLY))),
                        span { class: "badge-icon", aria_hidden: "true", "{a.icon}" }
                        strong { "{a.name}" }
                        span { class: "muted small", "{a.description}" }
                        if a.unlocked_at.is_some() {
                            span { class: "badge-xp", "+{a.xp} XP" }
                        } else {
                            span { class: "badge-progress", aria_label: "{a.progress} of {a.goal}",
                                span { style: format!("width: {}%", if a.goal > 0 { a.progress as f64 / a.goal as f64 * 100.0 } else { 0.0 }) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// An otpauth:// link as a QR code (SignInSecurity.tsx `Qr`), as SVG.
pub fn qr_svg(text: &str) -> Option<String> {
    let q = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let margin = 4;
    let size = q.size() + margin * 2;
    let mut path = String::new();
    for y in 0..q.size() {
        for x in 0..q.size() {
            if q.get_module(x, y) {
                path.push_str(&format!("M{},{}h1v1h-1z", x + margin, y + margin));
            }
        }
    }
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" width="100%" height="100%" shape-rendering="crispEdges"><rect width="{size}" height="{size}" fill="#ffffff"/><path d="{path}" fill="#000000"/></svg>"##
    ))
}

#[derive(Clone, PartialEq, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PasskeyInfo {
    id: String,
    name: String,
    created_at: String,
    last_used_at: Option<String>,
}

#[derive(Clone, PartialEq, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct MfaStatus {
    totp: bool,
    passkeys: Vec<PasskeyInfo>,
    recovery_left: u32,
}

/// Profile: authenticator app, passkeys and recovery codes.
#[component]
fn SignInSecurity() -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let status = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move { client.send_as::<MfaStatus>("GET", "/api/me/security", None).await }
        }
    });
    let mut setup = use_signal(|| None::<(String, String)>);
    let mut code = use_signal(String::new);
    let mut codes = use_signal(|| None::<Vec<String>>);
    let mut error = use_signal(String::new);
    let mut busy = use_signal(|| false);
    let mut passkey_name = use_signal(|| "Passkey".to_string());
    // Runs a call, shows recovery codes it answers, and reads the status again.
    let act = use_callback({
        let client = client.clone();
        move |(method, path, body): (&'static str, String, Option<Value>)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(v) => {
                        if path.ends_with("/totp") && method == "POST" {
                            setup.set(Some((s(&v, "secret"), s(&v, "uri"))));
                        }
                        if let Some(list) = v["recoveryCodes"].as_array().filter(|l| !l.is_empty()) {
                            codes.set(Some(list.iter().filter_map(|c| c.as_str().map(String::from)).collect()));
                        }
                        if path.ends_with("/confirm") {
                            setup.set(None);
                        }
                        code.set(String::new());
                        reload += 1;
                    }
                    Err(e) => error.set(e.message()),
                }
                busy.set(false);
            });
        }
    });
    let add_passkey = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            let name = passkey_name.read().trim().to_string();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                let res = async {
                    let options = client.send_json("POST", "/api/me/security/passkeys/options", None).await.map_err(|e| e.message())?;
                    let credential = crate::passkeys::create_passkey(&options).await?;
                    let body = json!({ "credential": credential, "name": if name.is_empty() { "Passkey".to_string() } else { name } });
                    client.send_json("POST", "/api/me/security/passkeys", Some(&body)).await.map_err(|e| e.message())
                }
                .await;
                match res {
                    Ok(v) => {
                        if let Some(list) = v["recoveryCodes"].as_array().filter(|l| !l.is_empty()) {
                            codes.set(Some(list.iter().filter_map(|c| c.as_str().map(String::from)).collect()));
                        }
                        reload += 1;
                    }
                    Err(e) => error.set(if e.contains("cancelled") { "Cancelled".into() } else { e }),
                }
                busy.set(false);
            });
        }
    };
    let st = match &*status.read() {
        Some(Ok(s)) => s.clone(),
        Some(Err(e)) => return rsx! { p { class: "error", "{e.message()}" } },
        None => return rsx! {},
    };
    let on = st.totp || !st.passkeys.is_empty();
    let b = *busy.read();
    let summary = if on {
        format!(
            "On. Signing in with your password also takes {}. {} recovery codes left.",
            if st.totp {
                "a code from your authenticator app"
            } else {
                "your passkey"
            },
            st.recovery_left
        )
    } else {
        "Off. Add an authenticator app or a passkey so a password alone isn't enough to get in.".to_string()
    };
    let c = code.read().clone();
    rsx! {
        section { class: "panel",
            h2 { "Two-step sign-in" }
            p { class: "muted small", "{summary}" }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            if let Some(list) = codes.read().clone() {
                div { class: "notice",
                    p {
                        strong { "Recovery codes." }
                        " Each one signs you in once if your phone or passkey is lost. Keep them somewhere safe; they aren't shown again."
                    }
                    pre { class: "code-block", "{list.join(\"\\n\")}" }
                    div { class: "inline",
                        button { class: "ghost small", onclick: move |_| codes.set(None), "I've saved them" }
                    }
                }
            }
            h3 { "Authenticator app" }
            if st.totp {
                div { class: "inline wrap",
                    input { placeholder: "Current code", inputmode: "numeric", autocomplete: "one-time-code", value: "{c}", aria_label: "Current code", oninput: move |e| code.set(e.value()) }
                    button {
                        class: "secondary",
                        disabled: b || c.is_empty(),
                        onclick: move |_| act.call(("POST", "/api/me/security/recovery".into(), Some(json!({ "code": code.read().clone() })))),
                        "New recovery codes"
                    }
                    button {
                        class: "danger",
                        disabled: b || c.is_empty(),
                        onclick: move |_| act.call(("POST", "/api/me/security/totp/off".into(), Some(json!({ "code": code.read().clone() })))),
                        "Turn off"
                    }
                }
            } else if let Some((secret, uri)) = setup.read().clone() {
                div { class: "totp-setup",
                    div { class: "totp-qr", role: "img", aria_label: "QR code for your authenticator app", dangerous_inner_html: qr_svg(&uri).unwrap_or_default() }
                    div {
                        p { class: "small",
                            "Scan this with Google Authenticator, Microsoft Authenticator, 1Password, Bitwarden or any authenticator app, or "
                            a { href: "{uri}", "open it on this phone" }
                            ". The key is "
                            code { "{group4(&secret)}" }
                            "."
                        }
                        div { class: "inline",
                            input { autofocus: true, placeholder: "123456", inputmode: "numeric", autocomplete: "one-time-code", value: "{c}", aria_label: "Code from the app", oninput: move |e| code.set(e.value()) }
                            button {
                                class: "primary",
                                disabled: b || c.len() < 6,
                                onclick: move |_| act.call(("POST", "/api/me/security/totp/confirm".into(), Some(json!({ "code": code.read().clone() })))),
                                "Turn on"
                            }
                            button { class: "ghost", onclick: move |_| setup.set(None), "Cancel" }
                        }
                    }
                }
            } else {
                button { class: "secondary", disabled: b, onclick: move |_| act.call(("POST", "/api/me/security/totp".into(), None)), "Set up an authenticator app" }
            }
            h3 { "Passkeys" }
            p { class: "muted small", "Sign in with your fingerprint, face or PIN on this device, a phone, or a security key, without typing a password." }
            if !st.passkeys.is_empty() {
                ul { class: "list",
                    for p in st.passkeys.iter() {
                        li { key: "{p.id}",
                            span {
                                "{p.name} "
                                small { class: "muted",
                                    "added {short_time(&p.created_at).get(..10).unwrap_or_default()}"
                                    if let Some(u) = &p.last_used_at { ", last used {short_time(u).get(..10).unwrap_or_default()}" }
                                }
                            }
                            crate::pages::settings::ConfirmButton {
                                label: "Remove",
                                class: "ghost",
                                disabled: b,
                                question: "Remove the passkey \"{p.name}\"?",
                                onconfirm: {
                                    let path = format!("/api/me/security/passkeys/{}", encode_component(&p.id));
                                    move |_| act.call(("DELETE", path.clone(), None))
                                },
                            }
                        }
                    }
                }
            }
            if crate::passkeys::passkeys_work() {
                div { class: "inline",
                    input { value: "{passkey_name}", aria_label: "Name this passkey (like Mum's phone)", oninput: move |e| passkey_name.set(e.value()) }
                    button { class: "secondary", disabled: b, onclick: add_passkey, "Add a passkey" }
                }
            } else {
                p { class: "muted small", "Passkeys need LootDen on https (or localhost) in a browser that has them." }
            }
        }
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// "ABCD EFGH IJ" from "ABCDEFGHIJ".
fn group4(secret: &str) -> String {
    secret
        .chars()
        .collect::<Vec<_>>()
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Profile: link this account to a TinyAuth sign-in (SsoLink.tsx).
#[component]
fn SsoLink(has_password: bool) -> Element {
    let client = use_context::<Client>();
    let mut status = use_signal(|| None::<SsoLinkStatus>);
    let mut msg = use_signal(String::new);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                if let Ok(s) = client.send_as::<SsoLinkStatus>("GET", "/api/me/sso", None).await {
                    status.set(Some(s));
                }
            });
        }
    });
    let act = use_callback({
        let client = client.clone();
        move |(method, path, done): (&'static str, &'static str, String)| {
            let client = client.clone();
            spawn(async move {
                match client.send_as::<SsoLinkStatus>(method, path, None).await {
                    Ok(s) => {
                        status.set(Some(s));
                        msg.set(done);
                    }
                    Err(e) => msg.set(e.message()),
                }
            });
        }
    });
    let Some(st) = status.read().clone() else {
        return rsx! {};
    };
    if !st.oidc_enabled && !st.header_enabled {
        return rsx! {};
    }
    let linked = st.username.is_some() || st.oidc;
    let seen = st
        .seen
        .clone()
        .filter(|s| st.header_enabled && s.to_lowercase() != st.username.clone().unwrap_or_default().to_lowercase());
    let link_url = client.url("/api/auth/oidc/link?returnTo=%2Fprofile");
    rsx! {
        section { class: "panel",
            h2 { "TinyAuth sign-in" }
            p { class: "muted small",
                if linked {
                    "Linked"
                    if let Some(u) = &st.username {
                        " to "
                        strong { "{u}" }
                    }
                    if st.oidc { " through {st.oidc_name}" }
                    ". Signing in with TinyAuth opens this account."
                } else {
                    "Not linked. Link it so signing in with TinyAuth opens this account instead of making a new one."
                }
            }
            if !msg.read().is_empty() {
                p { class: "notice small", "{msg}" }
            }
            div { class: "inline wrap",
                if let Some(seen) = seen {
                    button {
                        class: "primary",
                        disabled: st.seen_taken,
                        title: if st.seen_taken { "Another account is linked to it; an admin can move it" },
                        onclick: move |_| act.call(("POST", "/api/me/sso/header", format!("Linked to {seen}"))),
                        "Link TinyAuth account {st.seen.clone().unwrap_or_default()}"
                    }
                }
                if st.oidc_enabled {
                    a { class: "button secondary", href: "{link_url}",
                        if st.oidc { "Link a different {st.oidc_name} account" } else { "Link with {st.oidc_name}" }
                    }
                }
                if linked {
                    crate::pages::settings::ConfirmButton {
                        label: "Unlink",
                        class: "ghost",
                        disabled: !has_password,
                        question: "Unlink TinyAuth from this account?",
                        onconfirm: move |_| act.call(("DELETE", "/api/me/sso", "Unlinked".into())),
                    }
                }
            }
            if st.header_enabled && st.seen.is_none() && !st.oidc_enabled && !linked {
                p { class: "muted small", "Open LootDen through your TinyAuth address and sign in there, then come back here to link it." }
            }
        }
    }
}

/// Devices and tokens: each signed-in app's token, pairing codes, manual tokens.
#[component]
fn DevicesAndTokens() -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let tokens = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move {
                client
                    .send_as::<Vec<ApiTokenInfo>>("GET", "/api/me/tokens", None)
                    .await
                    .unwrap_or_default()
            }
        }
    });
    let mut pairing = use_signal(|| None::<(String, String)>);
    let mut new_token = use_signal(|| None::<String>);
    let mut error = use_signal(String::new);
    let call = use_callback({
        let client = client.clone();
        move |(method, path, body): (&'static str, String, Option<Value>)| {
            let client = client.clone();
            spawn(async move {
                error.set(String::new());
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(v) => {
                        if path == "/api/auth/pair" {
                            pairing.set(Some((s(&v, "code"), s(&v, "expiresAt"))));
                        } else if method == "POST" {
                            new_token.set(Some(s(&v, "token")));
                        }
                        reload += 1;
                    }
                    Err(e) => error.set(e.message()),
                }
            });
        }
    });
    rsx! {
        section { class: "panel",
            h2 { "Devices and tokens" }
            p { class: "muted small",
                "Each computer signed in with the LootDen app or "
                code { "lootden login" }
                " gets its own token. Revoke one to sign that device out."
            }
            if !error.read().is_empty() {
                p { class: "error", "{error}" }
            }
            ul { class: "list",
                for t in tokens.read().clone().unwrap_or_default() {
                    li { key: "{t.id}",
                        span {
                            "{t.name} "
                            small { class: "muted",
                                "last used {t.last_used_at.as_deref().map(short_time).unwrap_or_else(|| \"never\".into())}"
                            }
                        }
                        button { class: "ghost", onclick: move |_| call.call(("DELETE", format!("/api/me/tokens/{}", t.id), None)), "Revoke" }
                    }
                }
            }
            div { class: "inline",
                button { class: "primary", onclick: move |_| call.call(("POST", "/api/auth/pair".into(), None)), "Link another device" }
                span { class: "muted small", "A code to sign in on a handheld, TV or new PC without typing your password. Your store accounts come along." }
            }
            if let Some((code, until)) = pairing.read().clone() {
                p { class: "notice pairing-code",
                    "On the new device choose "
                    strong { "Sign in with a code" }
                    " and enter "
                    code { "{code}" }
                    ". It works once, until {short_time(&until).get(11..).unwrap_or_default()} (UTC)."
                }
            }
            button {
                class: "secondary",
                onclick: move |_| call.call(("POST", "/api/me/tokens".into(), Some(json!({ "name": "Manual token" })))),
                "Create token"
            }
            if let Some(t) = new_token.read().clone() {
                p { class: "notice small",
                    "Copy it now, it is not shown again: "
                    code { "{t}" }
                }
            }
        }
    }
}

#[component]
fn PasswordCard(has_password: bool) -> Element {
    let client = use_context::<Client>();
    let mut current = use_signal(String::new);
    let mut next = use_signal(String::new);
    let mut msg = use_signal(|| None::<(String, bool)>);
    let change = move |_| {
        let client = client.clone();
        let body = json!({ "currentPassword": current.read().clone(), "newPassword": next.read().clone() });
        spawn(async move {
            match client.send_json("POST", "/api/me/password", Some(&body)).await {
                Ok(_) => {
                    current.set(String::new());
                    next.set(String::new());
                    msg.set(Some(("Password changed".into(), false)));
                }
                Err(e) => msg.set(Some((e.message(), true))),
            }
        });
    };
    rsx! {
        section { class: "panel",
            h2 { "Password" }
            if let Some((m, err)) = msg.read().clone() {
                p { class: if err { "error small" } else { "notice small" }, "{m}" }
            }
            div { class: "inline",
                if has_password {
                    input { r#type: "password", placeholder: "Current password", value: "{current}", oninput: move |e| current.set(e.value()) }
                }
                input { r#type: "password", placeholder: "New password (8+ characters)", value: "{next}", oninput: move |e| next.set(e.value()) }
                button { onclick: change, if has_password { "Change" } else { "Set password" } }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_a_qr_code_and_groups_the_key() {
        let svg = qr_svg("otpauth://totp/LootDen:sam?secret=JBSWY3DPEHPK3PXP&issuer=LootDen").unwrap();
        assert!(svg.starts_with("<svg") && svg.contains("h1v1h-1z"));
        assert_eq!(group4("JBSWY3DPEHPK3PXP"), "JBSW Y3DP EHPK 3PXP");
        assert_eq!(new_seed().len(), 12);
    }

    #[test]
    fn best_badges_put_rare_and_new_first() {
        let b = |id: &str, tier: AchievementTier, at: Option<&str>| AchievementView {
            id: id.into(),
            name: id.into(),
            description: String::new(),
            icon: String::new(),
            tier,
            xp: 0,
            progress: 0,
            goal: 1,
            unlocked_at: at.map(String::from),
        };
        let list = [
            b("old-bronze", AchievementTier::Bronze, Some("2026-01-01")),
            b("locked", AchievementTier::Legendary, None),
            b("new-bronze", AchievementTier::Bronze, Some("2026-06-01")),
            b("gold", AchievementTier::Gold, Some("2025-01-01")),
        ];
        let ids: Vec<_> = best_badges(&list).into_iter().map(|x| x.id).collect();
        assert_eq!(ids, ["gold", "new-bronze", "old-bronze"]);
        assert_eq!(tier_name(AchievementTier::Legendary), "legendary");
    }

    #[test]
    fn raccoon_builder_parts() {
        // A random raccoon starts the builder from the plain one; a built seed without a
        // style gets the first style.
        let plain = starting_parts("a1b2c3d4e5f6");
        assert_eq!(raccoon_seed(&plain), "b-0-0-0-0-2-0");
        let built = starting_parts("b-1-2-3-4-5");
        assert_eq!(built.style, Some(0));
        let p = with_part(built, "fur", 9);
        assert_eq!(part_of(&p, "fur"), 9);
        assert_eq!(raccoon_seed(&p), "b-9-2-3-4-5-0");
        assert_eq!(part_list("palette").len(), RACCOON_PARTS.palette.len());
    }
}
