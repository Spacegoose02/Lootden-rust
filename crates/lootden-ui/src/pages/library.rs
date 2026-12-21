//! The Library (pages/Library.tsx, LibraryLayout.tsx, InstalledGames.tsx): every game with
//! search, filters and sorting kept in the address, four layouts (grid, compact, cover wall,
//! list) with grouping, favourites, hidden games and tags (marks), bulk editing, the games on
//! the person's other stores (pages/storegames.rs, picked with the Library filter), and the
//! person's installs.

use std::collections::{HashMap, HashSet};

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::collate::locale_compare;
use lootden_shared::{GameSummary, TOGETHER_TAGS, UserGameState, platform_info, together_label};

use crate::components::{
    Badges, Cover, CoverSkeletons, EmptyState, GameCard, InstalledPill, LoadError, VersionTag, format_bytes,
    format_playtime,
};
use crate::layout::use_me;
use crate::{Nav, Query, Route, Select, opts, prefs};

const SORTS: &[(&str, &str)] = &[
    ("title", "Title"),
    ("added", "Recently added"),
    ("release", "Release year"),
    ("rating", "Rating"),
    ("size", "Size"),
    ("played", "Recently played"),
];

pub const VIEW_MODES: &[(&str, &str, &str)] = &[
    ("grid", "Grid", "▦"),
    ("compact", "Compact", "▪"),
    ("covers", "Cover wall", "▩"),
    ("list", "List", "☰"),
];
pub const GROUPS: &[(&str, &str)] = &[
    ("none", "No grouping"),
    ("genre", "By genre"),
    ("platform", "By system"),
    ("installed", "Installed or not"),
    ("letter", "A to Z"),
];

/// The tab a bare /library opens on: everything (the TS app opens the desktop app on Installed,
/// which needs installs on this PC, Phase 3).
const DEFAULT_TAB: &str = "all";

/// The layout this person picked, remembered on this device per user (LibraryLayout.tsx `useViewPrefs`).
#[derive(Clone, PartialEq, Debug)]
pub struct ViewPrefs {
    pub mode: String,
    pub group: String,
}

fn view_key(scope: &str) -> String {
    let me = use_me();
    let who = match &me.user {
        Some(u) => u.id.to_string(),
        None => me.role.as_str().to_string(),
    };
    format!("lootden.view.{who}.{scope}")
}

/// Changes the layout (mode, group); None leaves one as it is.
pub type SetView = Callback<(Option<String>, Option<String>)>;

pub fn use_view_prefs(scope: &str) -> (ViewPrefs, SetView) {
    let key = view_key(scope);
    let read = {
        let key = key.clone();
        move || {
            let v = prefs::get_json(&key);
            let s = |k: &str, d: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or(d).to_string();
            ViewPrefs {
                mode: s("mode", "grid"),
                group: s("group", "none"),
            }
        }
    };
    let mut state = use_signal(read);
    let update = use_callback(move |(mode, group): (Option<String>, Option<String>)| {
        let cur = state.peek().clone();
        let next = ViewPrefs {
            mode: mode.unwrap_or(cur.mode),
            group: group.unwrap_or(cur.group),
        };
        prefs::set_json(&key, &serde_json::json!({ "mode": next.mode, "group": next.group }));
        state.set(next);
    });
    (state.read().clone(), update)
}

/// Layout buttons and the grouping menu.
#[component]
pub fn ViewPicker(prefs: ViewPrefs, onchange: Callback<(Option<String>, Option<String>)>) -> Element {
    rsx! {
        div { class: "view-picker",
            div { class: "segmented", role: "radiogroup", aria_label: "Layout",
                for (mode , label , icon) in VIEW_MODES.iter().copied() {
                    button {
                        key: "{mode}",
                        role: "radio",
                        aria_checked: prefs.mode == mode,
                        class: if prefs.mode == mode { "active" },
                        title: "{label}",
                        onclick: move |_| onchange.call((Some(mode.to_string()), None)),
                        span { aria_hidden: "true", "{icon}" }
                        " "
                        span { class: "view-label", "{label}" }
                    }
                }
            }
            Select {
                aria_label: "Group",
                value: prefs.group.to_string(),
                options: opts(GROUPS.iter().copied()),
                onchange: move |v| onchange.call((None, Some(v))),
            }
        }
    }
}

/// Splits games into titled groups, keeping their order inside each group.
pub fn group_games(games: &[GameSummary], group: &str, installed: &HashSet<String>) -> Vec<(String, Vec<GameSummary>)> {
    if group == "none" || !["genre", "platform", "installed", "letter"].contains(&group) {
        return vec![(String::new(), games.to_vec())];
    }
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<GameSummary>> = HashMap::new();
    for g in games {
        let title = match group {
            "genre" => g.genres.first().cloned().unwrap_or_else(|| "No genre yet".into()),
            "platform" => platform_info(&g.platform).name,
            "installed" => if installed.contains(&g.id) {
                "Installed"
            } else {
                "Not installed"
            }
            .into(),
            _ => {
                let first = g
                    .title
                    .trim()
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_default();
                if first.len() == 1 && first.chars().all(|c| c.is_ascii_uppercase()) {
                    first
                } else {
                    "#".into()
                }
            }
        };
        if !groups.contains_key(&title) {
            order.push(title.clone());
        }
        groups.entry(title).or_default().push(g.clone());
    }
    let rank = |t: &str| match t {
        "Installed" | "PC" => -1,
        "No genre yet" | "#" | "Not installed" => 1,
        _ => 0,
    };
    let mut out: Vec<(String, Vec<GameSummary>)> = order
        .into_iter()
        .map(|t| {
            let g = groups.remove(&t).unwrap_or_default();
            (t, g)
        })
        .collect();
    out.sort_by(|a, b| {
        rank(&a.0)
            .cmp(&rank(&b.0))
            .then_with(|| {
                if group == "genre" {
                    b.1.len().cmp(&a.1.len())
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| locale_compare(&a.0, &b.0))
    });
    out
}

/// Games in the chosen layout, grouped (LibraryLayout.tsx `GameCollection`).
#[component]
pub fn GameCollection(
    games: Vec<GameSummary>,
    prefs: ViewPrefs,
    installed: HashSet<String>,
    #[props(default)] aspect: Option<f64>,
) -> Element {
    let groups = group_games(&games, &prefs.group, &installed);
    let style = aspect.map(|a| format!("--cover-aspect: {a}"));
    let shaped = if aspect.is_some() { " grid-shaped" } else { "" };
    // The native renderer's controller rows: each group cut into the grid's rows.
    let nav = use_context::<Nav>();
    let cols = if prefs.mode == "list" {
        1
    } else {
        (*nav.columns.read()).max(1)
    };
    let rows: Vec<Vec<String>> = groups
        .iter()
        .flat_map(|(_, list)| {
            list.chunks(cols)
                .map(|c| c.iter().map(|g| g.id.clone()).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        })
        .collect();
    use_effect(use_reactive!(|rows| nav.set_rows(rows)));
    rsx! {
        div { class: "collection view-{prefs.mode}",
            for (title , list) in groups {
                section { key: "{title}", class: "collection-group",
                    if !title.is_empty() {
                        h2 { class: "collection-title",
                            "{title} "
                            span { class: "muted small", "{list.len()}" }
                        }
                    }
                    if prefs.mode == "list" {
                        ul { class: "game-list",
                            for g in list {
                                li { key: "{g.id}",
                                    Link { to: Route::game(&g.id), class: "game-list-cover", tabindex: "-1", aria_hidden: "true",
                                        Cover { id: g.id.clone(), title: g.title.clone(), cover_url: g.cover_url.clone() }
                                    }
                                    div { class: "game-list-main",
                                        Link { to: Route::game(&g.id), class: "game-list-title", "{g.title}" }
                                        span { class: "muted small",
                                            {[g.release_year.map(|y| y.to_string()), Some(g.genres.iter().take(2).cloned().collect::<Vec<_>>().join(", "))].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")}
                                        }
                                    }
                                    Badges { game: g.clone(), compact: true }
                                    span { class: "muted small num", "{format_bytes(g.size_bytes)}" }
                                    span { class: "game-list-aside",
                                        VersionTag { game: g.clone(), inline: true }
                                        if installed.contains(&g.id) {
                                            span { class: "badge badge-kid",
                                                span { class: "installed-glyph", aria_hidden: "true" }
                                                " Installed"
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    } else if prefs.mode == "covers" {
                        div { class: "cover-wall{shaped}", style: style.clone(),
                            for g in list {
                                Link {
                                    key: "{g.id}",
                                    to: Route::game(&g.id),
                                    class: if installed.contains(&g.id) { "cover-tile is-installed" } else { "cover-tile" },
                                    aria_label: "{g.title}",
                                    title: "{g.title}",
                                    Cover { id: g.id.clone(), title: g.title.clone(), cover_url: g.cover_url.clone() }
                                    VersionTag { game: g.clone() }
                                    span { class: "cover-tile-name", "{g.title}" }
                                }
                            }
                        }
                    } else {
                        div {
                            class: if prefs.mode == "compact" { "grid grid-compact{shaped}" } else { "grid{shaped}" },
                            style: style.clone(),
                            for g in list {
                                // card-cell lets the browser skip drawing cards far off screen.
                                div { key: "{g.id}", class: "card-cell",
                                    div { class: if installed.contains(&g.id) { "card-wrap is-installed" } else { "card-wrap" },
                                        GameCard { game: g.clone() }
                                        if installed.contains(&g.id) {
                                            InstalledPill {}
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

#[component]
pub fn Library(query: Query) -> Element {
    let tab = query.get("tab").unwrap_or(DEFAULT_TAB).to_string();
    let nav = use_context::<Nav>();
    let tabs: Vec<(&str, &str)> = vec![
        ("installed", "My installs"),
        ("all", "All games"),
        ("backlog", "Backlog"),
        ("shelves", "Shelves"),
        ("family", "Family"),
        ("stats", "Stats"),
    ];
    let go = |t: &str| {
        if t == DEFAULT_TAB {
            Route::library(&[])
        } else {
            Route::library(&[("tab", t)])
        }
    };
    // LT and RT on the native renderer.
    let open = tabs.iter().position(|(t, _)| *t == tab).unwrap_or(1);
    let routes: Vec<Route> = tabs.iter().map(|(t, _)| go(t)).collect();
    use_effect(use_reactive!(|routes, open| nav.set_tabs(routes, open)));
    rsx! {
        div { class: "segmented library-tabs", role: "tablist", aria_label: "Library view", "data-nav-zone": "",
            for (t , label) in tabs.iter().copied() {
                button {
                    key: "{t}",
                    role: "tab",
                    aria_selected: tab == t,
                    class: if tab == t { "active" },
                    onclick: move |_| {
                        navigator().replace(go(t));
                    },
                    "{label}"
                }
            }
        }
        match tab.as_str() {
            "installed" => rsx! {
                    InstalledGames {}
                    // The desktop app: games other stores' launchers put on this PC.
                    crate::local::StoreGamesOnPc {}
                },
            "shelves" => rsx! { crate::pages::shelves::ShelvesTab {} },
            "family" => rsx! { crate::pages::family::FamilyRecap {} },
            "backlog" => rsx! { crate::pages::views::Backlog {} },
            "stats" => rsx! { crate::pages::views::Stats {} },
            _ => rsx! { AllGames { query: query.clone() } },
        }
    }
}

/// How a game sits on the server: still to set up, unpacked and ready, or in archives.
fn format_of(g: &GameSummary) -> &'static str {
    if g.needs_setup.is_some() {
        "setup"
    } else if g.packed {
        "packed"
    } else {
        "folder"
    }
}

/// Filters on the list the server sent (Library.tsx `shown`).
pub fn filter_games(
    games: &[GameSummary],
    q: &Query,
    installed: &HashSet<String>,
    states: &[UserGameState],
    marks: &HashMap<String, lootden_shared::organize::GameMarks>,
) -> Vec<GameSummary> {
    let only_installed = q.str("installed") == "true";
    let none = lootden_shared::organize::GameMarks::default();
    let (hidden, favourites, tag) = (q.str("hidden"), q.str("fav") == "1", q.str("tag"));
    let format = q.str("format");
    let together = q.str("together");
    let mut out: Vec<GameSummary> = games
        .iter()
        .filter(|g| !only_installed || installed.contains(&g.id))
        .filter(|g| format.is_empty() || format_of(g) == format)
        .filter(|g| match together {
            "" => true,
            "any" => !g.together.is_empty(),
            t => g.together.iter().any(|x| x == t),
        })
        .filter(|g| crate::marks::passes(marks.get(&g.id).unwrap_or(&none), hidden, favourites, tag))
        .cloned()
        .collect();
    if q.str("sort") == "played" {
        let mut last: HashMap<&str, &str> = HashMap::new();
        for s in states {
            if let Some(at) = s.last_played_at.as_deref() {
                let e = last.entry(s.game_id.as_str()).or_insert("");
                if *e < at {
                    *e = at;
                }
            }
        }
        out.sort_by(|a, b| {
            let (la, lb) = (
                last.get(a.id.as_str()).copied().unwrap_or(""),
                last.get(b.id.as_str()).copied().unwrap_or(""),
            );
            lb.cmp(la).then_with(|| locale_compare(&a.title, &b.title))
        });
    }
    out
}

/// The server's query for a Library address: the sort's order, "played" sorted here.
pub fn server_params(q: &Query) -> Vec<(String, String)> {
    let sort = q.get("sort").unwrap_or("title");
    let system = q.get("system").unwrap_or("pc");
    let desc = ["added", "rating", "release", "size"].contains(&sort);
    vec![
        ("search".into(), q.str("search").into()),
        ("genre".into(), q.str("genre").into()),
        ("controller".into(), q.str("controller").into()),
        (
            "kidSafe".into(),
            if q.str("kidSafe") == "true" {
                "true".into()
            } else {
                String::new()
            },
        ),
        (
            "platform".into(),
            if system == "all" { String::new() } else { system.into() },
        ),
        (
            "sort".into(),
            if sort == "played" { "title".into() } else { sort.into() },
        ),
        ("order".into(), if desc { "desc".into() } else { "asc".into() }),
    ]
}

#[component]
fn AllGames(query: Query) -> Element {
    let client = use_context::<Client>();
    let q = query.clone();
    let mut revision = use_signal(|| 0u32);
    let live = crate::live::use_live();
    // The list, fetched again 200 ms after the filters stop changing (and when the server says
    // the library changed).
    let games = use_resource(use_reactive!(|q| {
        let client = client.clone();
        let _ = revision();
        let _ = live.tick("library");
        async move {
            crate::sleep(200).await;
            let params = server_params(&q);
            let pairs: Vec<(&str, &str)> = params.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            client.games_where(&pairs).await
        }
    }));
    let system = query.get("system").unwrap_or("pc").to_string();
    let client2 = use_context::<Client>();
    let genres = use_resource(use_reactive!(|system| {
        let client = client2.clone();
        async move {
            client
                .genres(if system == "all" { None } else { Some(system.as_str()) })
                .await
                .unwrap_or_default()
        }
    }));
    let client3 = use_context::<Client>();
    let platforms = use_resource(move || {
        let client = client3.clone();
        async move { client.platforms().await.unwrap_or_default() }
    });
    let client4 = use_context::<Client>();
    let states = use_resource(move || {
        let client = client4.clone();
        async move { client.my_games().await.unwrap_or_default() }
    });
    // Kept between loads, so a new filter doesn't blank the page while it fetches.
    let mut last = use_signal(|| None::<Vec<GameSummary>>);
    let (prefs, set_prefs) = use_view_prefs("library");

    let states: Vec<UserGameState> = states.read().clone().unwrap_or_default();
    let installed: HashSet<String> = states
        .iter()
        .filter(|s| s.installed_at.is_some() && s.uninstalled_at.is_none())
        .map(|s| s.game_id.clone())
        .collect();
    let (list, error) = match &*games.read() {
        Some(Ok(g)) => (Some(g.clone()), None),
        Some(Err(e)) => (last.peek().clone(), Some(e.message())),
        None => (last.peek().clone(), None),
    };
    if let Some(Ok(g)) = &*games.read()
        && last.peek().as_ref() != Some(g)
    {
        last.set(Some(g.clone()));
    }

    let q = query.clone();
    let setq = use_callback(move |(key, value): (&'static str, String)| {
        navigator().replace(Route::Library {
            query: query.with(key, &value),
        });
    });
    let set = move |key: &'static str| move |value: String| setq.call((key, value));
    let filtered = [
        "search",
        "genre",
        "controller",
        "kidSafe",
        "installed",
        "format",
        "together",
        "tag",
        "fav",
        "hidden",
        "source",
    ]
    .iter()
    .any(|k| !q.str(k).is_empty())
        || system != "pc";
    let clear = {
        let q = q.clone();
        move |_| {
            let keep: Vec<(&str, &str)> = [("tab", q.str("tab")), ("sort", q.str("sort"))].into_iter().collect();
            navigator().replace(Route::library(&keep));
        }
    };
    // Which libraries: everything (LootDen, then the other stores), LootDen only, every other
    // store, or one store.
    let source = q.str("source").to_string();
    let store_games = crate::pages::storegames::use_store_games();
    let mut store_names: Vec<(String, String)> = Vec::new();
    for g in store_games.list() {
        if !store_names.iter().any(|(id, _)| *id == g.addon) {
            store_names.push((g.addon.clone(), g.store.clone()));
        }
    }
    store_names.sort_by(|a, b| locale_compare(&a.1, &b.1));
    let stores_only = !source.is_empty() && source != "lootden";
    let one_store = if stores_only && source != "stores" {
        source.clone()
    } else {
        String::new()
    };
    // The Show toggle: everything, what's installed, or only what the LootDen server hosts.
    // "On LootDen server" is the Library picker's "LootDen only", so the two stay in step.
    let show = if q.str("installed") == "true" {
        "pc"
    } else if source == "lootden" {
        "server"
    } else {
        "all"
    };
    let set_show = {
        let q = q.clone();
        let source = source.clone();
        use_callback(move |to: &'static str| {
            let mut next = q.with("installed", if to == "pc" { "true" } else { "" });
            if to == "server" {
                next = next.with("source", "lootden");
            } else if source == "lootden" {
                next = next.with("source", "");
            }
            navigator().replace(Route::Library { query: next });
        })
    };
    let shelf = (system != "all" && system != "pc").then(|| platform_info(&system).cover_aspect);
    let genres = genres.read().clone().unwrap_or_default();
    let platforms = platforms.read().clone().unwrap_or_default();
    let marks = crate::marks::use_marks();
    let all_marks = marks.all();
    let tags = crate::marks::tag_list(&all_marks);
    let hidden_count = all_marks.values().filter(|m| m.hidden).count();
    let mut selecting = use_signal(|| false);
    let mut picked = use_signal(Vec::<String>::new);
    let shown = list
        .as_ref()
        .map(|l| filter_games(l, &q, &installed, &states, &all_marks));
    let sort = q.get("sort").unwrap_or("title").to_string();

    rsx! {
        div { class: "filters panel",
            input {
                r#type: "search",
                placeholder: "Search games",
                value: "{q.str(\"search\")}",
                aria_label: "Search",
                oninput: move |e| set("search")(e.value()),
            }
            if !store_names.is_empty() {
                Select {
                    aria_label: "Library",
                    value: source.clone(),
                    options: opts([("", "All libraries"), ("lootden", "LootDen only"), ("stores", "Every other store")])
                        .into_iter()
                        .chain(store_names.iter().cloned())
                        .collect::<Vec<_>>(),
                    onchange: move |v| set("source")(v),
                }
            }
            if platforms.len() > 1 {
                Select {
                    aria_label: "System",
                    value: system.to_string(),
                    options: opts([("pc", "PC"), ("all", "All systems")])
                        .into_iter()
                        .chain(
                            platforms
                                .iter()
                                .filter(|p| p.id != "pc")
                                .map(|p| (p.id.clone(), format!("{} ({})", platform_info(&p.id).name, p.count))),
                        )
                        .collect::<Vec<_>>(),
                    onchange: move |v: String| set("system")(if v == "pc" { String::new() } else { v }),
                }
            }
            Select {
                aria_label: "Genre",
                value: q.str("genre").to_string(),
                options: opts([("", "All genres")])
                    .into_iter()
                    .chain(genres.iter().map(|g| (g.name.clone(), format!("{} ({})", g.name, g.count))))
                    .collect::<Vec<_>>(),
                onchange: move |v| set("genre")(v),
            }
            Select {
                aria_label: "Controller support",
                value: q.str("controller").to_string(),
                options: opts([("", "Any input"), ("any", "Full or partial controller support"), ("full", "Full controller support"), ("partial", "Partial controller support")]),
                onchange: move |v| set("controller")(v),
            }
            Select {
                aria_label: "Format",
                value: q.str("format").to_string(),
                options: opts([("", "Any format"), ("setup", "Installers and disc images"), ("folder", "Ready game folders"), ("packed", "Archives")]),
                onchange: move |v| set("format")(v),
            }
            Select {
                aria_label: "Play together",
                value: q.str("together").to_string(),
                options: opts([("", "Any players"), ("any", "👥 Play together")])
                    .into_iter()
                    .chain(TOGETHER_TAGS.iter().map(|t| (t.to_string(), format!("👥 {}", together_label(t)))))
                    .collect::<Vec<_>>(),
                onchange: move |v| set("together")(v),
            }
            Select {
                aria_label: "Sort",
                value: sort.to_string(),
                options: opts(SORTS.iter().copied()),
                onchange: move |v| set("sort")(v),
            }
            if !tags.is_empty() {
                Select {
                    aria_label: "Tag",
                    value: q.str("tag").to_string(),
                    options: opts([("", "Any tag")])
                        .into_iter()
                        .chain(tags.iter().map(|t| (t.to_string(), format!("🏷 {t}"))))
                        .collect::<Vec<_>>(),
                    onchange: move |v| set("tag")(v),
                }
            }
            label { class: "check",
                input {
                    r#type: "checkbox",
                    checked: q.str("kidSafe") == "true",
                    onchange: move |e| set("kidSafe")(if e.checked() { "true".into() } else { String::new() }),
                }
                "Kid-safe only"
            }
            label { class: "check",
                input {
                    r#type: "checkbox",
                    checked: q.str("fav") == "1",
                    onchange: move |e| set("fav")(if e.checked() { "1".into() } else { String::new() }),
                }
                "♥ Favourites"
            }
            Select {
                aria_label: "Hidden games",
                value: q.str("hidden").to_string(),
                options: vec![
                    (String::new(), "Leave out hidden games".to_string()),
                    ("1".into(), "Show hidden games too".into()),
                    (
                        "only".into(),
                        if hidden_count > 0 { format!("Only hidden games ({hidden_count})") } else { "Only hidden games".into() },
                    ),
                ],
                onchange: move |v| set("hidden")(v),
            }
            button {
                class: if *selecting.read() { "secondary active" } else { "ghost" },
                aria_pressed: *selecting.read(),
                onclick: move |_| {
                    selecting.toggle();
                    picked.set(Vec::new());
                },
                if *selecting.read() { "Stop selecting" } else { "Select…" }
            }
            if !installed.is_empty() || !store_names.is_empty() {
                div { class: "segmented pill-toggle", role: "radiogroup", aria_label: "Show",
                    button {
                        role: "radio",
                        aria_checked: show == "all",
                        class: if show == "all" { "active" },
                        onclick: move |_| set_show.call("all"),
                        "Everything"
                    }
                    button {
                        role: "radio",
                        aria_checked: show == "pc",
                        class: if show == "pc" { "active" },
                        onclick: move |_| set_show.call("pc"),
                        span { class: "installed-glyph", aria_hidden: "true" }
                        " Installed"
                    }
                    button {
                        role: "radio",
                        aria_checked: show == "server",
                        class: if show == "server" { "active" },
                        onclick: move |_| set_show.call("server"),
                        span { class: "server-glyph", aria_hidden: "true" }
                        " On LootDen server"
                    }
                }
            }
            ViewPicker { prefs: prefs.clone(), onchange: set_prefs }
        }
        if let (Some(e), Some(_)) = (&error, &shown) {
            LoadError { what: "the latest list", message: e.clone(), on_retry: move |_| revision += 1 }
        }
        match shown.clone().filter(|_| !stores_only) {
            None if stores_only => rsx! {},
            None => match error {
                Some(e) => rsx! { LoadError { what: "your games", message: e, on_retry: move |_| revision += 1 } },
                None => rsx! { CoverSkeletons {} },
            },
            Some(list) if list.is_empty() => rsx! {
                EmptyState { icon: "🔍", title: if filtered { "No games match these filters" } else { "No games here yet" },
                    if filtered {
                        button { class: "secondary", onclick: clear, "Clear filters" }
                    } else {
                        "Put games in the server's games folder and they show up here."
                    }
                }
            },
            Some(list) => rsx! {
                p { class: "muted count", "{list.len()} games" }
                if *selecting.read() {
                    crate::marks::BulkBar {
                        keys: picked.read().clone(),
                        on_clear: move |_| {
                            selecting.set(false);
                            picked.set(Vec::new());
                        },
                    }
                    SelectList { games: list, picked }
                } else {
                    GameCollection { games: list, prefs: prefs.clone(), installed: installed.clone(), aspect: shelf }
                }
            },
        }
        if source != "lootden" && store_games.0.read().is_some() && !*selecting.read() {
            crate::pages::storegames::StoreSection {
                store_games,
                search: q.str("search").to_string(),
                store: one_store,
                all: stores_only,
                only_installed: q.str("installed") == "true",
                hidden: q.str("hidden").to_string(),
                favourites: q.str("fav") == "1",
                tag: q.str("tag").to_string(),
                library_ids: if stores_only { None } else { shown.as_ref().map(|l| l.iter().map(|g| g.id.clone()).collect()) },
            }
        }
    }
}

/// The games installed on any of this person's devices (InstalledGames.tsx, as a browser sees it:
/// playing them is the desktop app's job).
#[component]
fn InstalledGames() -> Element {
    let client = use_context::<Client>();
    let data = use_resource(move || {
        let client = client.clone();
        async move {
            let games = client.games().await?;
            let states = client.my_games().await.unwrap_or_default();
            Ok::<_, lootden_client::Error>((games, states))
        }
    });
    let mut search = use_signal(String::new);
    let mut platform = use_signal(String::new);
    let mut sort = use_signal(|| "played".to_string());
    let (prefs, set_prefs) = use_view_prefs("installed");
    let (games, states) = match &*data.read() {
        None => return rsx! { p { class: "muted", "Loading…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e.message()}" } },
        Some(Ok(d)) => d.clone(),
    };
    let entries = installed_entries(&games, &states);
    let mut platforms: Vec<String> = entries
        .iter()
        .map(|e| e.game.platform.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    platforms.sort();
    let shown = sort_entries(
        entries
            .iter()
            .filter(|e| {
                let q = search.read().trim().to_lowercase();
                (q.is_empty() || e.game.title.to_lowercase().contains(&q))
                    && (platform.read().is_empty() || e.game.platform == *platform.read())
            })
            .cloned()
            .collect(),
        &sort.read(),
    );
    let facts = |e: &Entry| {
        [
            Some(match &e.last_played_at {
                Some(at) => format!("Played {}", crate::components::day_month(at)),
                None => "Not played yet".into(),
            }),
            (e.playtime_seconds > 0).then(|| format_playtime(e.playtime_seconds)),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
    };
    let on = |e: &Entry| {
        format!(
            "{} · play it from the LootDen app",
            if e.devices.is_empty() {
                "Installed".to_string()
            } else {
                format!("On {}", e.devices.join(", "))
            }
        )
    };
    rsx! {
        div { class: "filters panel",
            input { r#type: "search", placeholder: "Search installed games", value: "{search}", aria_label: "Search", oninput: move |e| search.set(e.value()) }
            if platforms.len() > 1 {
                Select {
                    aria_label: "System",
                    value: platform.read().clone(),
                    options: opts([("", "All systems")])
                        .into_iter()
                        .chain(platforms.iter().map(|p| (p.to_string(), platform_info(p).name.to_string())))
                        .collect::<Vec<_>>(),
                    onchange: move |v| platform.set(v),
                }
            }
            Select {
                aria_label: "Sort",
                value: sort.read().clone(),
                options: opts([("played", "Recently played"), ("installed", "Recently installed"), ("title", "Title"), ("playtime", "Most played"), ("size", "Size")]),
                onchange: move |v| sort.set(v),
            }
            div { class: "segmented", role: "radiogroup", aria_label: "Layout",
                for (m , label) in [("grid", "▦ Tiles"), ("list", "☰ List")] {
                    button {
                        key: "{m}",
                        role: "radio",
                        aria_checked: prefs.mode == m,
                        class: if prefs.mode == m { "active" },
                        onclick: move |_| set_prefs.call((Some(m.to_string()), None)),
                        "{label}"
                    }
                }
            }
        }
        p { class: "muted small",
            "Games installed through the LootDen app on any of your devices. Open LootDen on that PC to play them, or use the app on this one to play from here."
        }
        if entries.is_empty() {
            div { class: "panel",
                p { "Nothing installed yet." }
                p { class: "muted small",
                    "Install a game from its page in the "
                    Link { to: Route::library(&[("tab", "all")]), "library" }
                    " and it shows up here, ready to play."
                }
            }
        } else if shown.is_empty() {
            p { class: "muted", "No installed games match." }
        } else {
            p { class: "muted count", "{shown.len()} installed" }
            if prefs.mode == "list" {
                ul { class: "game-list installed-list",
                    for e in shown.iter() {
                        li { key: "{e.game.id}",
                            Link { to: Route::game(&e.game.id), class: "game-list-cover", tabindex: "-1", aria_hidden: "true",
                                Cover { id: e.game.id.clone(), title: e.game.title.clone(), cover_url: e.game.cover_url.clone() }
                            }
                            div { class: "game-list-main",
                                Link { to: Route::game(&e.game.id), class: "game-list-title", "{e.game.title}" }
                                span { class: "muted small", "{facts(e)}" }
                            }
                            span { class: "launcher-pill launcher-lootden", "LootDen" }
                            if e.game.platform != "pc" {
                                span { class: "badge badge-platform", "{platform_info(&e.game.platform).short}" }
                            }
                            span { class: "muted small num", "{format_bytes(e.game.size_bytes)}" }
                            span { class: "game-list-aside", span { class: "muted small", "{on(e)}" } }
                        }
                    }
                }
            } else {
                div { class: "play-grid", "data-nav-zone": "",
                    for e in shown.iter() {
                        article { key: "{e.game.id}", class: "play-card",
                            Link { to: Route::game(&e.game.id), class: "play-card-cover", aria_label: "{e.game.title}",
                                Cover { id: e.game.id.clone(), title: e.game.title.clone(), cover_url: e.game.cover_url.clone() }
                                if e.game.platform != "pc" {
                                    span { class: "badge badge-platform play-card-platform", "{platform_info(&e.game.platform).short}" }
                                }
                                span { class: "launcher-pill launcher-lootden play-card-launcher", "LootDen" }
                            }
                            div { class: "play-card-body",
                                Link { to: Route::game(&e.game.id), class: "card-title", "{e.game.title}" }
                                div { class: "card-meta", "{facts(e)}" }
                                div { class: "play-card-actions", span { class: "muted small", "{on(e)}" } }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One installed game joined with this person's play history.
#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    pub game: GameSummary,
    pub devices: Vec<String>,
    pub installed_at: Option<String>,
    pub last_played_at: Option<String>,
    pub playtime_seconds: i64,
}

pub fn installed_entries(games: &[GameSummary], states: &[UserGameState]) -> Vec<Entry> {
    let by_id: HashMap<&str, &GameSummary> = games.iter().map(|g| (g.id.as_str(), g)).collect();
    let mut out: Vec<Entry> = Vec::new();
    for s in states
        .iter()
        .filter(|s| s.installed_at.is_some() && s.uninstalled_at.is_none())
    {
        if out.iter().any(|e| e.game.id == s.game_id) {
            continue;
        }
        let Some(game) = by_id.get(s.game_id.as_str()) else {
            continue;
        };
        let mine: Vec<&UserGameState> = states.iter().filter(|x| x.game_id == s.game_id).collect();
        let on: Vec<&&UserGameState> = mine
            .iter()
            .filter(|x| x.installed_at.is_some() && x.uninstalled_at.is_none())
            .collect();
        out.push(Entry {
            game: (*game).clone(),
            devices: on.iter().map(|x| x.device.clone()).collect(),
            installed_at: on.iter().filter_map(|x| x.installed_at.clone()).max(),
            last_played_at: mine.iter().filter_map(|x| x.last_played_at.clone()).max(),
            playtime_seconds: mine.iter().map(|x| x.playtime_seconds).sum(),
        });
    }
    out
}

pub fn sort_entries(mut v: Vec<Entry>, sort: &str) -> Vec<Entry> {
    v.sort_by(|a, b| match sort {
        "title" => locale_compare(&a.game.title, &b.game.title),
        "size" => b.game.size_bytes.cmp(&a.game.size_bytes),
        "playtime" => b
            .playtime_seconds
            .cmp(&a.playtime_seconds)
            .then_with(|| locale_compare(&a.game.title, &b.game.title)),
        "installed" => b.installed_at.cmp(&a.installed_at),
        // Never-played games come after played ones, newest installs first.
        _ => b
            .last_played_at
            .cmp(&a.last_played_at)
            .then_with(|| b.installed_at.cmp(&a.installed_at))
            .then_with(|| locale_compare(&a.game.title, &b.game.title)),
    });
    v
}

/// Picking games for a bulk edit instead of opening them.
#[component]
fn SelectList(games: Vec<GameSummary>, picked: Signal<Vec<String>>) -> Element {
    let marks = crate::marks::use_marks();
    let all_ids: Vec<String> = games.iter().map(|g| g.id.clone()).collect();
    let all = !games.is_empty() && all_ids.iter().all(|id| picked.read().contains(id));
    let mut toggle = move |id: String| {
        let mut p = picked.write();
        match p.iter().position(|x| *x == id) {
            Some(i) => {
                p.remove(i);
            }
            None => p.push(id),
        }
    };
    rsx! {
        table { class: "table select-list",
            thead {
                tr {
                    th {
                        input {
                            r#type: "checkbox",
                            checked: all,
                            aria_label: "Select every game shown",
                            onchange: move |_| picked.set(if all { Vec::new() } else { all_ids.clone() }),
                        }
                    }
                    th { "Game" }
                    th { "Tags" }
                }
            }
            tbody {
                for g in games {
                    {
                        let m = marks.get(&g.id);
                        let on = picked.read().contains(&g.id);
                        let (id1, id2) = (g.id.clone(), g.id.clone());
                        rsx! {
                            tr { key: "{g.id}", class: if on { "picked" }, onclick: move |_| toggle(id1.clone()),
                                td {
                                    input {
                                        r#type: "checkbox",
                                        checked: on,
                                        aria_label: "Select {g.title}",
                                        onclick: move |e| e.stop_propagation(),
                                        onchange: move |_| toggle(id2.clone()),
                                    }
                                }
                                td {
                                    if m.favourite { "♥ " }
                                    Link { to: Route::game(&g.id), onclick: move |e: MouseEvent| e.stop_propagation(), "{g.title}" }
                                    if m.hidden {
                                        span { class: "muted small", " (hidden)" }
                                    }
                                }
                                td { class: "muted small", "{m.tags.join(\", \")}" }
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

    fn game(id: &str, title: &str, genres: &[&str], platform: &str) -> GameSummary {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": title, "source": title, "layout": "folder", "platform": platform, "sizeBytes": 1,
            "fileCount": 1, "packed": false, "needsSetup": null, "modifiedAt": "", "addedAt": "", "coverUrl": null,
            "genres": genres, "releaseYear": null, "rating": null, "controllerSupport": null, "kidSafe": null,
            "kind": "game", "version": null, "fromVersion": null, "baseGameId": null, "kindReason": null,
            "latestVersion": null
        }))
        .unwrap()
    }

    #[test]
    fn groups_like_library_layout() {
        let games = vec![
            game("1", "Zelda", &["Adventure"], "pc"),
            game("2", "2048", &[], "pc"),
            game("3", "Abzu", &["Adventure"], "snes"),
            game("4", "Celeste", &["Platform"], "pc"),
        ];
        let titles = |g: Vec<(String, Vec<GameSummary>)>| {
            g.into_iter()
                .map(|(t, l)| format!("{t}:{}", l.len()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            titles(group_games(&games, "genre", &HashSet::new())),
            ["Adventure:2", "Platform:1", "No genre yet:1"]
        );
        assert_eq!(
            titles(group_games(&games, "letter", &HashSet::new())),
            ["A:1", "C:1", "Z:1", "#:1"]
        );
        assert_eq!(
            titles(group_games(&games, "platform", &HashSet::new())),
            ["PC:3", "Super Nintendo:1"]
        );
        let inst: HashSet<String> = ["4".to_string()].into();
        assert_eq!(
            titles(group_games(&games, "installed", &inst)),
            ["Installed:1", "Not installed:3"]
        );
        assert_eq!(titles(group_games(&games, "none", &inst)), [":4"]);
    }

    #[test]
    fn asks_the_server_like_library_tsx() {
        let q = Query::from("sort=added&system=all&search=doom&kidSafe=true");
        let p: HashMap<String, String> = server_params(&q).into_iter().collect();
        assert_eq!(p["order"], "desc");
        assert_eq!(p["platform"], "");
        assert_eq!(p["search"], "doom");
        assert_eq!(p["kidSafe"], "true");
        let played: HashMap<String, String> = server_params(&Query::from("sort=played")).into_iter().collect();
        assert_eq!(
            (
                played["sort"].as_str(),
                played["order"].as_str(),
                played["platform"].as_str()
            ),
            ("title", "asc", "pc")
        );
    }

    #[test]
    fn filters_and_sorts_by_play() {
        let mut a = game("a", "Alpha", &[], "pc");
        a.together = vec!["couch".into()];
        let b = game("b", "Beta", &[], "pc");
        let states = vec![UserGameState {
            game_id: "b".into(),
            device: "PC".into(),
            installed_at: Some("2026-01-01".into()),
            uninstalled_at: None,
            install_path: None,
            playtime_seconds: 60,
            last_played_at: Some("2026-02-01".into()),
        }];
        let inst: HashSet<String> = ["b".to_string()].into();
        let all = vec![a.clone(), b.clone()];
        let ids = |v: Vec<GameSummary>| v.into_iter().map(|g| g.id).collect::<Vec<_>>();
        assert_eq!(
            ids(filter_games(
                &all,
                &Query::from("together=any"),
                &inst,
                &states,
                &HashMap::new()
            )),
            ["a"]
        );
        assert_eq!(
            ids(filter_games(
                &all,
                &Query::from("installed=true"),
                &inst,
                &states,
                &HashMap::new()
            )),
            ["b"]
        );
        assert_eq!(
            ids(filter_games(
                &all,
                &Query::from("sort=played"),
                &inst,
                &states,
                &HashMap::new()
            )),
            ["b", "a"]
        );
        let entries = installed_entries(&all, &states);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].devices, ["PC"]);
    }
}
