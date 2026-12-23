//! Discover, a game outside the library, and the release calendar (pages/Discover.tsx,
//! DiscoverGame.tsx, Calendar.tsx, components/Listing.tsx). Admins find downloads (on the
//! Downloads page); everyone else, kids too, requests games. The Free games tab is
//! components/FreeGames.tsx.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component, with_query};
use serde_json::{Value, json};

use crate::components::{day_month, now_ms, parse_iso_ms};
use crate::layout::{is_admin, use_me};
use crate::{Query, Route};

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn strs(v: &Value, k: &str) -> Vec<String> {
    v[k].as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(String::from))
        .collect()
}

/// The in-app page for a game that isn't in the library.
pub fn discover_route(l: &Value) -> Route {
    Route::from_path(&format!(
        "/discover/{}/{}",
        encode_component(&s(l, "provider")),
        encode_component(&s(l, "providerId"))
    ))
}

/// "5 Mar 2027", the service's words, or "TBA".
pub fn listing_date(l: &Value) -> String {
    match l["releaseDate"].as_str() {
        Some(d) => format!("{} {}", day_month(d), d.get(..4).unwrap_or_default()),
        None => l["dateText"].as_str().map(String::from).unwrap_or_else(|| "TBA".into()),
    }
}

/// Titles compared without case or punctuation (Requests.tsx `sameGame`).
fn same_game(a: &str, b: &str) -> bool {
    let n = |t: &str| {
        t.to_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
    };
    n(a) == n(b)
}

/// "Request it" for a game that isn't in the library; "✓ Requested" once this person asked.
#[component]
pub fn RequestButton(game: Value, #[props(default)] small: bool) -> Element {
    let client = use_context::<Client>();
    let name = s(&game, "name");
    let n2 = name.clone();
    let mine = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let name = n2.clone();
            async move {
                client
                    .get_json("/api/requests")
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
                    .is_some_and(|l| {
                        l.iter()
                            .any(|r| r["status"] != "declined" && same_game(&s(r, "title"), &name))
                    })
            }
        }
    });
    let mut asked = use_signal(|| false);
    let mut error = use_signal(String::new);
    let size = if small { " small" } else { "" };
    if *asked.read() || mine.read().unwrap_or(false) {
        return rsx! { Link { class: "button secondary{size}", to: Route::from_path("/requests"), "✓ Requested" } };
    }
    let steam = game["steamAppId"].as_i64().or_else(|| {
        (game["provider"] == "steam")
            .then(|| s(&game, "providerId").parse().ok())
            .flatten()
    });
    let body = json!({ "title": name, "url": game["url"], "image": game["coverUrl"], "steamAppId": steam });
    rsx! {
        button {
            class: "secondary{size}",
            onclick: move |_| {
                let client = client.clone();
                let body = body.clone();
                spawn(async move {
                    match client.send_json("POST", "/api/requests", Some(&body)).await {
                        Ok(_) => asked.set(true),
                        Err(e) => error.set(e.message()),
                    }
                });
            },
            "Request it"
        }
        if !error.read().is_empty() {
            span { class: "error small", "{error}" }
        }
    }
}

/// A game from IGDB, RAWG or Steam that may or may not be in the library.
#[component]
pub fn ListingCard(item: Value, #[props(default)] action: Option<Element>) -> Element {
    let client = use_context::<Client>();
    let image = item["imageUrl"]
        .as_str()
        .or(item["coverUrl"].as_str())
        .map(|u| client.url(u));
    let name = s(&item, "name");
    let initial: String = name.chars().take(1).collect();
    let library = s(&item, "libraryId");
    let to = if library.is_empty() {
        discover_route(&item)
    } else {
        Route::game(&library)
    };
    let genre = strs(&item, "genres")
        .first()
        .map(|g| format!(" · {g}"))
        .unwrap_or_default();
    rsx! {
        div { class: "listing",
            Link { to, class: "listing-link",
                span { class: "listing-image",
                    match image {
                        Some(i) => rsx! { img { src: "{i}", alt: "", loading: "lazy", referrerpolicy: "no-referrer" } },
                        None => rsx! { span { class: "listing-blank", "{initial}" } },
                    }
                    if !library.is_empty() {
                        span { class: "tag in-library", "In library" }
                    }
                }
                span { class: "listing-body",
                    span { class: "card-title", "{name}" }
                    span { class: "card-meta", "{listing_date(&item)}{genre}" }
                }
            }
            {action}
        }
    }
}

/// What a listing offers: Open, Find downloads (admins) or Request it.
fn listing_action(item: &Value, admin: bool, always: bool) -> Option<Element> {
    let library = s(item, "libraryId");
    if !library.is_empty() {
        return always.then(|| rsx! { Link { class: "button small", to: Route::game(&library), "Open" } });
    }
    if admin {
        let q = s(item, "name");
        return always.then(|| rsx! { Link { class: "button small", to: Route::Downloads { query: Query::from_pairs(&[("q", &q)]) }, "Find downloads" } });
    }
    Some(rsx! { RequestButton { game: item.clone(), small: true } })
}

/// Find games that aren't in the library yet.
#[component]
pub fn Discover(query: Query) -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let q = query.str("q").to_string();
    let mut text = use_signal(|| q.clone());
    let mut attempt = use_signal(|| 0u32);
    let recent = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move { client.get_json("/api/discover").await.map_err(|e| e.message()) }
        }
    });
    let q2 = q.clone();
    let results = use_resource(use_reactive!(|q2| {
        let client = client.clone();
        let _ = attempt();
        async move {
            if q2.is_empty() {
                return None;
            }
            Some(
                client
                    .get_json(&with_query("/api/discover/search", &[("q", &q2)]))
                    .await
                    .map_err(|e| e.message()),
            )
        }
    }));
    let tab = if query.str("tab") == "free" { "free" } else { "search" };
    let submit = {
        let q = q.clone();
        move |e: FormEvent| {
            e.prevent_default();
            let t = text.read().trim().to_string();
            if t == q {
                attempt += 1;
            } else {
                navigator().push(Route::Discover {
                    query: Query::from_pairs(&[("q", &t)]),
                });
            }
        }
    };
    let res = results.read().clone();
    let rec = recent.read().clone();
    rsx! {
        div { class: "discover",
            h1 { "Discover" }
            nav { class: "tabs",
                // Buttons, as TS: the stylesheet styles `.tabs button`.
                button { class: if tab == "search" { "active" } else { "" }, onclick: move |_| { navigator().push(Route::Discover { query: Query::default() }); }, "Find games" }
                button { class: if tab == "free" { "active" } else { "" }, onclick: move |_| { navigator().push(Route::Discover { query: Query::from_pairs(&[("tab", "free")]) }); }, "Free games" }
            }
            if tab == "free" {
                FreeGames { admin }
            } else {
                form { class: "panel inline search-hero", onsubmit: submit,
                    input {
                        r#type: "search",
                        placeholder: "Search every game, not just your library",
                        value: "{text}",
                        style: "flex: 1",
                        autofocus: true,
                        oninput: move |e| text.set(e.value()),
                    }
                    button { class: "primary", r#type: "submit", disabled: text.read().trim().is_empty(), "Search" }
                }
                if let Some(Err(e)) = &rec {
                    p { class: "error", "{e}" }
                }
                if !q.is_empty() {
                    section { class: "row",
                        h2 { "Results for “{q}”" }
                        match res.flatten() {
                            None => rsx! { p { class: "muted", "Searching…" } },
                            Some(Err(e)) => rsx! {
                                div { class: "inline",
                                    p { class: "error", "Search failed: {e}" }
                                    button { class: "small", onclick: move |_| attempt += 1, "Try again" }
                                }
                            },
                            Some(Ok(v)) => {
                                let list = v.as_array().cloned().unwrap_or_default();
                                if list.is_empty() {
                                    rsx! { p { class: "muted", "Nothing found." } }
                                } else {
                                    rsx! {
                                        div { class: "listing-grid",
                                            for r in list {
                                                ListingCard { key: "{s(&r, \"provider\")}:{s(&r, \"providerId\")}", item: r.clone(), action: listing_action(&r, admin, true) }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(Ok(d)) = rec {
                    section { class: "row",
                        div { class: "row-head",
                            h2 { "Recently released" }
                            Link { to: Route::from_path("/calendar"), class: "muted small", "Coming soon" }
                        }
                        {
                            let items = d["recent"]["items"].as_array().cloned().unwrap_or_default();
                            if items.is_empty() {
                                rsx! { p { class: "muted", "Nothing new right now." } }
                            } else {
                                rsx! {
                                    div { class: "listing-grid",
                                        for r in items {
                                            ListingCard { key: "{s(&r, \"provider\")}:{s(&r, \"providerId\")}", item: r.clone(), action: listing_action(&r, admin, false) }
                                        }
                                    }
                                }
                            }
                        }
                        p { class: "muted small",
                            "From {s(&d[\"recent\"], \"source\")}. Open a game for its trailer and details"
                            if admin { " and to find downloads" }
                            "."
                        }
                    }
                }
                crate::pages::sources::SourceReleases { admin }
            }
        }
    }
}

/// A game that isn't in the library yet, shown from IGDB, RAWG or Steam.
#[component]
pub fn DiscoverGame(provider: String, id: String) -> Element {
    let admin = is_admin(&use_me());
    let client = use_context::<Client>();
    let (p2, i2) = (provider.clone(), id.clone());
    let data = use_resource(use_reactive!(|p2, i2| {
        let client = client.clone();
        async move {
            client
                .get_json(&format!(
                    "/api/discover/game/{}/{}",
                    encode_component(&p2),
                    encode_component(&i2)
                ))
                .await
                .map_err(|e| e.message())
        }
    }));
    let client = use_context::<Client>();
    let g = match &*data.read() {
        None => return rsx! { p { class: "muted", "Loading…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e}" } },
        Some(Ok(g)) => g.clone(),
    };
    let name = s(&g, "name");
    let shots = strs(&g, "screenshots");
    let bg = g["imageUrl"]
        .as_str()
        .map(String::from)
        .or(shots.first().cloned())
        .or(g["coverUrl"].as_str().map(String::from))
        .map(|u| client.url(&u));
    let facts = [
        Some(listing_date(&g)),
        Some(strs(&g, "genres").join(", ")).filter(|x| !x.is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let library = s(&g, "libraryId");
    let source = match g["provider"].as_str() {
        Some("igdb") => "IGDB",
        Some("rawg") => "RAWG",
        Some("steam") => "Steam",
        _ => "source",
    };
    rsx! {
        article { class: "detail discover-game",
            if let Some(b) = bg {
                div { class: "detail-bg wide", style: crate::components::art_style(&b) }
            }
            div { class: "detail-head",
                match g["coverUrl"].as_str() {
                    Some(c) => rsx! { img { class: "cover cover-hero cover-natural", src: client.url(c), alt: "" } },
                    None => rsx! { div { class: "cover cover-hero cover-placeholder", "{name}" } },
                }
                div { class: "detail-info",
                    h1 { "{name}" }
                    p { class: "muted", "{facts}" }
                    div { class: "inline wrap",
                        if let Some(r) = g["rating"].as_i64() {
                            span { class: "badge", "★ {r}/100" }
                        }
                        for p in strs(&g, "platforms") {
                            span { key: "{p}", class: "badge", "{p}" }
                        }
                    }
                    if !strs(&g, "developers").is_empty() {
                        p { class: "muted small", "By {strs(&g, \"developers\").join(\", \")}" }
                    }
                    if g["ageRatings"].as_array().is_some_and(|a| !a.is_empty()) {
                        p { class: "muted small",
                            "Age ratings: "
                            {g["ageRatings"].as_array().into_iter().flatten().map(|r| format!("{} {}", s(r, "organization"), s(r, "rating"))).collect::<Vec<_>>().join(", ")}
                        }
                    }
                    if let Some(sum) = g["summary"].as_str() {
                        p { class: "summary", "{sum}" }
                    }
                    div { class: "inline wrap",
                        if admin && library.is_empty() {
                            Link { class: "button primary", to: Route::Downloads { query: Query::from_pairs(&[("q", &name)]) }, "Search for releases" }
                        }
                        if library.is_empty() && !admin {
                            RequestButton { game: g.clone() }
                        }
                        if !library.is_empty() {
                            Link { class: "button primary", to: Route::game(&library), "In your library" }
                        }
                        if let Some(u) = g["url"].as_str() {
                            a { class: "button", href: "{u}", target: "_blank", rel: "noreferrer", "View on {source}" }
                        }
                    }
                }
            }
            GameMedia { info: g.clone() }
        }
    }
}

/// A game's trailer (a YouTube no-cookie frame or a video file) and screenshots, from its
/// IGDB, RAWG or Steam details (components/GameMedia.tsx).
#[component]
pub fn GameMedia(info: Value) -> Element {
    let client = use_context::<Client>();
    let name = s(&info, "name");
    let shots = strs(&info, "screenshots");
    let trailer = info["trailer"].clone();
    rsx! {
    if let Some(yt) = trailer["youtubeId"].as_str() {
        section { class: "row",
            h2 { "Trailer" }
            div { class: "video-frame trailer",
                iframe {
                    src: "https://www.youtube-nocookie.com/embed/{yt}?rel=0",
                    title: "{name} trailer",
                    allow: "encrypted-media; picture-in-picture; fullscreen",
                    allowfullscreen: true,
                }
            }
        }
    } else if let Some(u) = trailer["url"].as_str() {
        section { class: "row",
            h2 { "Trailer" }
            div { class: "video-frame trailer",
                video { src: "{u}", poster: trailer["poster"].as_str().unwrap_or_default(), controls: true, preload: "none" }
            }
        }
    }
    if !shots.is_empty() {
        section { class: "row",
            h2 { "Screenshots" }
            div { class: "screenshots",
                for sh in shots {
                    a { key: "{sh}", class: "screenshot", href: client.url(&sh), target: "_blank", rel: "noreferrer",
                        img { src: client.url(&sh), alt: "", loading: "lazy" }
                    }
                }
            }
        }
    }
    }
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DOW: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Today as YYYY-MM-DD (UTC).
fn today() -> String {
    let days = (now_ms() / 86_400_000.0).floor() as i64;
    ymd(days)
}

fn ymd(days: i64) -> String {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{m:02}-{d:02}", yoe + era * 400 + i64::from(m <= 2))
}

fn dow(date: &str) -> &'static str {
    let ms = crate::components::parse_iso_ms(&format!("{date}T12:00:00Z")).unwrap_or(0.0);
    DOW[((ms / 86_400_000.0).floor() as i64 + 4).rem_euclid(7) as usize]
}

/// Upcoming releases grouped by month, then by day; the rest under "Date to be confirmed".
/// A month (YYYY-MM) and its days, each a date and its releases.
pub type Month = (String, Vec<(String, Vec<Value>)>);

pub fn group_by_month(items: &[Value]) -> (Vec<Month>, Vec<Value>) {
    let mut months: Vec<Month> = Vec::new();
    let mut later = Vec::new();
    for i in items {
        let Some(date) = i["releaseDate"].as_str() else {
            later.push(i.clone());
            continue;
        };
        let month = date.get(..7).unwrap_or(date).to_string();
        let m = match months.iter().position(|(k, _)| *k == month) {
            Some(p) => p,
            None => {
                months.push((month, Vec::new()));
                months.len() - 1
            }
        };
        let days = &mut months[m].1;
        match days.iter_mut().find(|(d, _)| d == date) {
            Some((_, l)) => l.push(i.clone()),
            None => days.push((date.to_string(), vec![i.clone()])),
        }
    }
    (months, later)
}

#[component]
pub fn Calendar() -> Element {
    let me = use_me();
    let admin = is_admin(&me);
    let kid = me.user.as_ref().is_some_and(|u| u.kid_mode);
    let client = use_context::<Client>();
    let mut days = use_signal(|| 90u32);
    let mut platform = use_signal(|| "pc");
    let mut past = use_signal(|| 0u32);
    let mut reload = use_signal(|| 0u32);
    let mut adding = use_signal(|| false);
    let mut view = use_signal(|| {
        if crate::prefs::get(VIEW_KEY).as_deref() == Some("list") {
            "list"
        } else {
            "grid"
        }
    });
    // The month the grid shows, counted from this month.
    let mut offset = use_signal(|| 0i64);
    let mut picked = use_signal(|| None::<String>);
    let mut pick_view = move |v: &'static str| {
        view.set(v);
        crate::prefs::set(VIEW_KEY, v);
    };
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            // The grid asks for exactly the month on screen; the list for its chosen range.
            let (qd, qp) = if *view.read() == "grid" {
                let m = shown_month(&today(), *offset.read());
                (m.days, m.past)
            } else {
                (*days.read(), *past.read())
            };
            let (d, p, ps) = (qd.to_string(), *platform.read(), qp.to_string());
            let _ = reload();
            async move {
                client
                    .get_json(&with_query(
                        "/api/calendar",
                        &[("days", &d), ("platform", p), ("past", &ps)],
                    ))
                    .await
                    .map_err(|e| e.message())
            }
        }
    });
    let remove = use_callback({
        let client = client.clone();
        move |id: String| {
            let client = client.clone();
            spawn(async move {
                let _ = client
                    .send_json(
                        "DELETE",
                        &format!("/api/calendar/entries/{}", encode_component(&id)),
                        None,
                    )
                    .await;
                reload += 1;
            });
        }
    });
    let today = today();
    let d = data.read().clone();
    let items: Vec<Value> = d
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .and_then(|v| v["items"].as_array().cloned())
        .unwrap_or_default();
    let grid_view = (*view.read() == "grid").then(|| shown_month(&today, *offset.read()));
    let (months, later) = if grid_view.is_some() {
        (Vec::new(), Vec::new())
    } else {
        group_by_month(&items)
    };
    rsx! {
        div { class: "calendar",
            div { class: "inline", style: "justify-content: space-between",
                h1 { "Release calendar" }
                div { class: "inline",
                    div { class: "segmented", role: "tablist", aria_label: "View",
                        for (v , l) in [("grid", "Calendar"), ("list", "List")] {
                            button { key: "{v}", role: "tab", aria_selected: *view.read() == v, class: if *view.read() == v { "active" }, onclick: move |_| pick_view(v), "{l}" }
                        }
                    }
                    div { class: "segmented", role: "tablist", aria_label: "Platforms",
                        for (p , l) in [("pc", "PC"), ("all", "All platforms")] {
                            button { key: "{p}", role: "tab", aria_selected: *platform.read() == p, class: if *platform.read() == p { "active" }, onclick: move |_| platform.set(p), "{l}" }
                        }
                    }
                    if *view.read() == "list" {
                        div { class: "segmented", role: "tablist", aria_label: "Past",
                            for (p , l) in [(0u32, "From today"), (30, "Last month too"), (90, "Last 3 months too")] {
                                button { key: "{p}", role: "tab", aria_selected: *past.read() == p, class: if *past.read() == p { "active" }, onclick: move |_| past.set(p), "{l}" }
                            }
                        }
                        div { class: "segmented", role: "tablist", aria_label: "Range",
                            for (n , l) in [(30u32, "Month"), (90, "3 months"), (180, "6 months")] {
                                button { key: "{n}", role: "tab", aria_selected: *days.read() == n, class: if *days.read() == n { "active" }, onclick: move |_| days.set(n), "{l}" }
                            }
                        }
                    }
                    if !kid {
                        button { class: "primary", aria_expanded: *adding.read(), onclick: move |_| adding.toggle(), "Add a date" }
                    }
                }
            }
            if *adding.read() {
                AddEntry { on_added: move |_| { adding.set(false); reload += 1; } }
            }
            match &d {
                None => rsx! { p { class: "muted", "Loading…" } },
                Some(Err(e)) => rsx! { p { class: "error", "{e}" } },
                Some(Ok(v)) => rsx! {
                    if let Some(e) = v["error"].as_str() {
                        p { class: "error small", "Couldn't load store releases right now: {e}" }
                    }
                    if !s(v, "source").is_empty() {
                        p { class: "muted small",
                            "From {s(v, \"source\")}, plus your wishlist and dates people added."
                            if v["source"] == "Steam" {
                                if admin {
                                    " Steam only lists PC games and often has no exact date; add an IGDB or RAWG key in "
                                    Link { to: Route::Settings { section: "services".into() }, "Settings" }
                                    " for a fuller calendar."
                                } else {
                                    " Steam only lists PC games."
                                }
                            }
                        }
                    }
                    if grid_view.is_none() && items.is_empty() {
                        p { class: "muted", "Nothing announced for this range." }
                    }
                },
            }
            if let Some(month) = grid_view {
                MonthGrid {
                    month,
                    today: today.clone(),
                    items: items.clone(),
                    loading: d.is_none(),
                    offset: *offset.read(),
                    on_move: move |n: i64| {
                        offset.set(n);
                        picked.set(None);
                    },
                    picked: picked.read().clone(),
                    on_pick: move |day: Option<String>| picked.set(day),
                    can_request: !admin,
                    on_delete: remove,
                }
            }
            for (month , days_) in months {
                section { key: "{month}", class: "cal-month",
                    h2 {
                        {
                            let m: usize = month.get(5..7).and_then(|x| x.parse().ok()).unwrap_or(1);
                            format!("{} {}", MONTHS[m.clamp(1, 12) - 1], month.get(..4).unwrap_or_default())
                        }
                    }
                    for (date , list) in days_ {
                        div {
                            key: "{date}",
                            class: if date == today { "cal-day today" } else { "cal-day" },
                            div { class: "cal-date",
                                span { class: "cal-dow", "{dow(&date)}" }
                                span { class: "cal-num", {date.get(8..10).map(|d| d.trim_start_matches('0').to_string()).unwrap_or_default()} }
                            }
                            div { class: "cal-games",
                                for i in list {
                                    CalendarGame { key: "{s(&i, \"provider\")}:{s(&i, \"providerId\")}", item: i, can_request: !admin, on_delete: remove }
                                }
                            }
                        }
                    }
                }
            }
            if !later.is_empty() {
                section { class: "cal-month",
                    h2 { "Date to be confirmed" }
                    div { class: "cal-games loose",
                        for i in later {
                            CalendarGame { key: "{s(&i, \"provider\")}:{s(&i, \"providerId\")}", item: i, can_request: !admin, on_delete: remove }
                        }
                    }
                }
            }
        }
    }
}

const VIEW_KEY: &str = "lootden.calendarView";
/// How far the month grid can page: the server looks at most a year either way.
const MONTH_LIMIT: i64 = 11;
const MAX_IN_CELL: usize = 3;
const GRID_DOW: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Days since 1970-01-01 for a civil date (the inverse of `ymd`).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The month the grid shows: its first day (days since 1970), how many days it has, and the
/// `days` and `past` that make the server's range cover all of it.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownMonth {
    pub year: i64,
    pub month: i64,
    pub first: i64,
    pub len: i64,
    pub days: u32,
    pub past: u32,
}

pub fn shown_month(today: &str, offset: i64) -> ShownMonth {
    let part = |r: std::ops::Range<usize>| today.get(r).and_then(|x| x.parse::<i64>().ok()).unwrap_or(1);
    let (y, m, d) = (part(0..4), part(5..7), part(8..10));
    let index = y * 12 + (m - 1) + offset;
    let (year, month) = (index.div_euclid(12), index.rem_euclid(12) + 1);
    let first = days_from_civil(year, month, 1);
    let next = days_from_civil((index + 1).div_euclid(12), (index + 1).rem_euclid(12) + 1, 1);
    let now = days_from_civil(y, m, d);
    ShownMonth {
        year,
        month,
        first,
        len: next - first,
        past: (now - first + 1).max(0) as u32,
        days: (next - 1 - now + 1).max(7) as u32,
    }
}

/// "Monday, December 23" for a YYYY-MM-DD day.
fn long_day(day: &str) -> String {
    const LONG: [&str; 7] = [
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
    ];
    let part = |r: std::ops::Range<usize>| day.get(r).and_then(|x| x.parse::<i64>().ok()).unwrap_or(1);
    let n = days_from_civil(part(0..4), part(5..7), part(8..10));
    let m = part(5..7).clamp(1, 12) as usize;
    format!("{}, {} {}", LONG[n.rem_euclid(7) as usize], MONTHS[m - 1], part(8..10))
}

/// One month as a grid of weeks; pick a day to see everything out on it.
#[component]
fn MonthGrid(
    month: ShownMonth,
    today: String,
    items: Vec<Value>,
    loading: bool,
    offset: i64,
    on_move: EventHandler<i64>,
    picked: Option<String>,
    on_pick: EventHandler<Option<String>>,
    can_request: bool,
    on_delete: Callback<String>,
) -> Element {
    let client = use_context::<Client>();
    let mut by_day: Vec<(String, Vec<Value>)> = Vec::new();
    for i in &items {
        let Some(date) = i["releaseDate"].as_str().filter(|d| !d.is_empty()) else {
            continue;
        };
        match by_day.iter_mut().find(|(k, _)| k == date) {
            Some((_, list)) => list.push(i.clone()),
            None => by_day.push((date.to_string(), vec![i.clone()])),
        }
    }
    let games_on = |day: &str| {
        by_day
            .iter()
            .find(|(k, _)| k == day)
            .map(|(_, l)| l.clone())
            .unwrap_or_default()
    };
    // Sunday first.
    let lead = (month.first + 4).rem_euclid(7);
    let mut cells: Vec<Option<String>> = vec![None; lead as usize];
    cells.extend((0..month.len).map(|n| Some(ymd(month.first + n))));
    while !cells.len().is_multiple_of(7) {
        cells.push(None);
    }
    let picked_items = picked.as_deref().map(games_on).unwrap_or_default();
    rsx! {
        section { class: "cal-grid-wrap",
            div { class: "cal-grid-nav",
                button { class: "ghost", disabled: offset <= -MONTH_LIMIT, aria_label: "Previous month", onclick: move |_| on_move.call(offset - 1), "‹" }
                h2 { "{MONTHS[(month.month - 1) as usize]} {month.year}" }
                button { class: "ghost", disabled: offset >= MONTH_LIMIT, aria_label: "Next month", onclick: move |_| on_move.call(offset + 1), "›" }
                if offset != 0 {
                    button { class: "ghost small", onclick: move |_| on_move.call(0), "This month" }
                }
                if loading {
                    span { class: "muted small", "Loading…" }
                }
            }
            div { class: "cal-grid", role: "grid",
                for w in GRID_DOW {
                    div { key: "{w}", class: "cal-grid-dow", role: "columnheader", "{w}" }
                }
                for (n , cell) in cells.into_iter().enumerate() {
                    match cell {
                        None => rsx! { div { key: "blank-{n}", class: "cal-cell blank" } },
                        Some(day) => {
                            let games = games_on(&day);
                            let is_picked = picked.as_deref() == Some(day.as_str());
                            let mut class = String::from("cal-cell");
                            if day == today { class.push_str(" today"); }
                            if is_picked { class.push_str(" picked"); }
                            if !games.is_empty() { class.push_str(" has"); }
                            let label = format!("{}: {} {}", long_day(&day), games.len(), if games.len() == 1 { "release" } else { "releases" });
                            let num = day.get(8..10).map(|d| d.trim_start_matches('0').to_string()).unwrap_or_default();
                            let more = games.len().saturating_sub(MAX_IN_CELL);
                            let target = (!is_picked).then(|| day.clone());
                            rsx! {
                                button { key: "{day}", class: "{class}", aria_pressed: is_picked, aria_label: "{label}", onclick: move |_| on_pick.call(target.clone()),
                                    span { class: "cal-cell-num", "{num}" }
                                    if !games.is_empty() {
                                        span { class: "cal-cell-count", "{games.len()}" }
                                    }
                                    span { class: "cal-cell-games",
                                        for g in games.iter().take(MAX_IN_CELL) {
                                            {
                                                let custom = g["provider"] == "custom";
                                                let owned = !s(g, "libraryId").is_empty();
                                                let image = g["coverUrl"].as_str().or(g["imageUrl"].as_str()).map(|u| client.url(u));
                                                let mut gc = String::from("cal-cell-game");
                                                if custom { gc.push_str(" custom"); }
                                                if owned { gc.push_str(" owned"); }
                                                rsx! {
                                                    span { key: "{s(g, \"provider\")}:{s(g, \"providerId\")}", class: "{gc}",
                                                        match image {
                                                            Some(src) => rsx! { img { src, alt: "", loading: "lazy", referrerpolicy: "no-referrer" } },
                                                            None => rsx! { span { class: "cal-cell-pin", if custom { "★" } } },
                                                        }
                                                        span { class: "cal-cell-name", "{s(g, \"name\")}" }
                                                    }
                                                }
                                            }
                                        }
                                        if more > 0 {
                                            span { class: "cal-cell-more", "+{more} more" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(day) = picked.clone() {
                div { class: "cal-picked",
                    h3 {
                        "{long_day(&day)}"
                        if day == today { " · today" }
                    }
                    if picked_items.is_empty() {
                        p { class: "muted small", "Nothing out this day." }
                    } else {
                        div { class: "cal-games",
                            for i in picked_items {
                                CalendarGame { key: "{s(&i, \"provider\")}:{s(&i, \"providerId\")}", item: i, can_request, on_delete }
                            }
                        }
                    }
                }
            }
            if picked.is_none() && !loading && !by_day.is_empty() {
                p { class: "muted small", "Pick a day to see everything out on it." }
            }
            if !loading && by_day.is_empty() {
                p { class: "muted", "Nothing announced for this month." }
            }
        }
    }
}

#[cfg(test)]
mod month_tests {
    use super::*;

    #[test]
    fn the_grid_asks_for_exactly_the_month_on_screen() {
        let m = shown_month("2026-12-23", 0);
        assert_eq!((m.year, m.month, m.len), (2026, 12, 31));
        assert_eq!(ymd(m.first), "2026-12-01");
        assert_eq!((m.past, m.days), (23, 9));
        let next = shown_month("2026-12-23", 1);
        assert_eq!(
            (next.year, next.month, next.len, next.past, next.days),
            (2027, 1, 31, 0, 40)
        );
        let feb = shown_month("2028-01-31", 1);
        assert_eq!((feb.month, feb.len), (2, 29));
        let back = shown_month("2026-01-05", -1);
        assert_eq!((back.year, back.month, back.past, back.days), (2025, 12, 36, 7));
        // 2026-12-01 is a Tuesday: two blanks before it in a Sunday-first week.
        assert_eq!((m.first + 4).rem_euclid(7), 2);
        assert_eq!(long_day("2026-12-23"), "Wednesday, December 23");
    }
}

/// A date of your own: a launch party, a beta weekend, a sale ending.
#[component]
fn AddEntry(on_added: EventHandler<()>) -> Element {
    let client = use_context::<Client>();
    let mut title = use_signal(String::new);
    let mut date = use_signal(today);
    let mut note = use_signal(String::new);
    let mut url = use_signal(String::new);
    let mut error = use_signal(String::new);
    let submit = move |e: FormEvent| {
        e.prevent_default();
        let client = client.clone();
        let body = json!({ "title": *title.read(), "date": *date.read(), "note": *note.read(), "url": *url.read() });
        spawn(async move {
            match client.send_json("POST", "/api/calendar/entries", Some(&body)).await {
                Ok(_) => on_added.call(()),
                Err(e) => error.set(e.message()),
            }
        });
    };
    rsx! {
        form { class: "panel cal-add", onsubmit: submit,
            div { class: "inline wrap",
                input { placeholder: "What's happening (e.g. Elden Ring DLC launch party)", value: "{title}", style: "flex: 2; min-width: 220px", autofocus: true, oninput: move |e| title.set(e.value()) }
                input { r#type: "date", value: "{date}", aria_label: "Date", oninput: move |e| date.set(e.value()) }
            }
            div { class: "inline wrap",
                input { placeholder: "Note (optional)", value: "{note}", style: "flex: 1; min-width: 200px", oninput: move |e| note.set(e.value()) }
                input { r#type: "url", placeholder: "Link (optional)", value: "{url}", style: "flex: 1; min-width: 200px", oninput: move |e| url.set(e.value()) }
                button { class: "primary", r#type: "submit", disabled: title.read().trim().is_empty() || date.read().is_empty(), "Add" }
            }
            if !error.read().is_empty() {
                p { class: "error small", "{error}" }
            }
        }
    }
}

#[component]
fn CalendarGame(item: Value, can_request: bool, on_delete: Callback<String>) -> Element {
    let client = use_context::<Client>();
    let name = s(&item, "name");
    if item["provider"] == "custom" {
        let id = s(&item, "providerId");
        return rsx! {
            div { class: "cal-game custom",
                span { class: "cal-cover blank cal-pin", aria_hidden: "true", "★" }
                span {
                    strong {
                        match item["url"].as_str() {
                            Some(u) => rsx! { a { href: "{u}", target: "_blank", rel: "noreferrer", "{name}" } },
                            None => rsx! { "{name}" },
                        }
                    }
                    if let Some(n) = item["note"].as_str() {
                        span { class: "muted small", "{n}" }
                    }
                    span { class: "tag", "Custom date" }
                }
                if item["canDelete"] == true {
                    button { class: "ghost small", title: "Remove this date", onclick: move |_| on_delete.call(id.clone()), "Remove" }
                }
            }
        };
    }
    let cover = item["coverUrl"].as_str().is_some();
    let image = item["coverUrl"]
        .as_str()
        .or(item["imageUrl"].as_str())
        .map(|u| client.url(u));
    let meta = [
        item["dateText"].as_str().map(String::from),
        Some(
            strs(&item, "platforms")
                .into_iter()
                .take(4)
                .collect::<Vec<_>>()
                .join(", "),
        )
        .filter(|x| !x.is_empty()),
        Some(strs(&item, "genres").into_iter().take(2).collect::<Vec<_>>().join(", ")).filter(|x| !x.is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let library = s(&item, "libraryId");
    let to = if !library.is_empty() {
        Route::game(&library)
    } else if item["provider"] == "wishlist" {
        let app = s(&item, "url")
            .split("/app/")
            .nth(1)
            .map(|r| r.chars().take_while(|c| c.is_ascii_digit()).collect::<String>())
            .filter(|a| !a.is_empty());
        match app {
            Some(a) => Route::from_path(&format!("/discover/steam/{a}")),
            None => Route::from_path("/wishlist"),
        }
    } else {
        discover_route(&item)
    };
    let link = rsx! {
        Link { to, class: "cal-game",
            match image {
                Some(i) => rsx! { img { src: "{i}", alt: "", loading: "lazy", referrerpolicy: "no-referrer", class: if cover { "cal-cover" } else { "cal-wide" } } },
                None => rsx! { span { class: "cal-cover blank" } },
            }
            span {
                strong { "{name}" }
                span { class: "muted small", "{meta}" }
                if !library.is_empty() {
                    span { class: "tag in-library", "In library" }
                }
                if item["wishlisted"] == true {
                    span { class: "tag wished", "On wishlist" }
                }
            }
        }
    };
    if !can_request || !library.is_empty() {
        return link;
    }
    let game = json!({ "name": name, "url": item["url"], "coverUrl": item["coverUrl"].as_str().or(item["imageUrl"].as_str()), "provider": item["provider"], "providerId": item["providerId"] });
    rsx! {
        div { class: "cal-game-line",
            {link}
            RequestButton { game, small: true }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_releases_by_month_and_day() {
        let items = vec![
            json!({ "name": "A", "releaseDate": "2027-01-05" }),
            json!({ "name": "B", "releaseDate": "2027-01-05" }),
            json!({ "name": "C", "releaseDate": "2027-02-01" }),
            json!({ "name": "D", "releaseDate": null }),
        ];
        let (months, later) = group_by_month(&items);
        assert_eq!(months.len(), 2);
        assert_eq!(months[0].1[0].1.len(), 2);
        assert_eq!(later.len(), 1);
        assert_eq!(listing_date(&json!({ "releaseDate": "2027-03-05" })), "5 Mar 2027");
        assert_eq!(
            listing_date(&json!({ "releaseDate": null, "dateText": "Q1 2027" })),
            "Q1 2027"
        );
        assert_eq!(listing_date(&json!({})), "TBA");
        assert_eq!(dow("2026-12-20"), "Sun");
        assert_eq!(ymd(0), "1970-01-01");
        assert!(same_game("Hollow Knight: Silksong", "hollow knight silksong"));
    }
}

/// The stores on the Free games tab, in order: id, name, what their offers are.
const STORES: [(&str, &str, &str); 5] = [
    (
        "epic",
        "Epic Games Store",
        "A new free game every week. Claim it on Epic while it's free and it's yours to keep.",
    ),
    ("steam", "Steam", "Paid games that are 100% off for a short time."),
    (
        "gog",
        "GOG",
        "Giveaways and 100% off games. GOG games are DRM-free installers.",
    ),
    ("prime", "Prime Gaming", "Free games every month with Amazon Prime."),
    ("itch", "itch.io", "Top-rated free games for Windows and Linux."),
];

/// "Thu, Dec 24" for an ISO time (the web app's `toLocaleDateString` with a short weekday,
/// month and day, in English).
fn weekday_date(iso: &str) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let Some(ms) = parse_iso_ms(iso) else {
        return iso.to_string();
    };
    let days = (ms / 86_400_000.0).floor() as i64;
    let (day, month) = day_month(iso)
        .split_once(' ')
        .map(|(d, m)| (d.to_string(), m.to_string()))
        .unwrap_or_default();
    format!("{}, {month} {day}", DAYS[days.rem_euclid(7) as usize])
}

/// "Free from …", "Free until …", "Always free", or nothing.
fn free_when(g: &Value) -> Option<String> {
    let at = |k: &str| g[k].as_str().filter(|v| !v.is_empty());
    if g["upcoming"] == true
        && let Some(d) = at("startsAt")
    {
        return Some(format!("Free from {}", weekday_date(d)));
    }
    if let Some(d) = at("endsAt") {
        return Some(format!("Free until {}", weekday_date(d)));
    }
    (g["kind"] == "free").then(|| "Always free".to_string())
}

/// Free games to grab from the stores themselves.
#[component]
fn FreeGames(admin: bool) -> Element {
    let client = use_context::<Client>();
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move { client.get_json("/api/discover/free").await.map_err(|e| e.message()) }
        }
    });
    let mut adding = use_signal(|| None::<String>);
    let mut added = use_signal(std::collections::HashMap::<String, String>::new);
    // A Callback is Copy, so each card's button can hold one.
    let add = use_callback(move |url: String| {
        let client = client.clone();
        spawn(async move {
            adding.set(Some(url.clone()));
            let body = json!({ "url": url });
            let note = match client.send_json("POST", "/api/discover/free/itch", Some(&body)).await {
                Ok(_) => "Added to the library".to_string(),
                Err(e) => e.message(),
            };
            added.write().insert(url, note);
            adding.set(None);
        });
    });
    let d = match data.read().clone() {
        None => return rsx! { p { class: "muted", "Checking the stores…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e}" } },
        Some(Ok(d)) => d,
    };
    let itch_connected = d["itchConnected"] == true;
    let games: Vec<Value> = d["games"].as_array().cloned().unwrap_or_default();
    let errors: Vec<Value> = d["errors"].as_array().cloned().unwrap_or_default();
    rsx! {
        div { class: "free-games",
            for (id, name, note) in STORES {
                {
                    let mine: Vec<Value> = games.iter().filter(|g| g["store"] == id).cloned().collect();
                    let err = errors.iter().find(|e| e["store"] == id).map(|e| s(e, "message"));
                    (!mine.is_empty() || err.is_some()).then(|| rsx! {
                        section { key: "{id}", class: "row",
                            div { class: "row-head",
                                h2 { "{name}" }
                                span { class: "muted small", "{note}" }
                            }
                            if let Some(m) = err {
                                p { class: "error small", "Couldn't load {name} right now: {m}" }
                            }
                            if id == "itch" && admin && !itch_connected {
                                p { class: "muted small",
                                    "Add your itch.io API key in "
                                    Link { to: Route::from_path("/settings/services"), "Settings" }
                                    " to put these straight into the library."
                                }
                            }
                            div { class: "free-grid",
                                for g in mine {
                                    {
                                        let url = s(&g, "url");
                                        let upcoming = g["upcoming"] == true;
                                        let image = s(&g, "image");
                                        let when = free_when(&g).unwrap_or_else(|| " ".into());
                                        let label = if upcoming {
                                            "View".to_string()
                                        } else if id == "itch" {
                                            "Download on itch.io".into()
                                        } else if id == "prime" {
                                            "Open Prime Gaming".into()
                                        } else {
                                            format!("Claim on {}", name.replace(" Games Store", ""))
                                        };
                                        let busy = adding.read().is_some() || added.read().contains_key(&url);
                                        let is_adding = adding.read().as_deref() == Some(url.as_str());
                                        let result = added.read().get(&url).cloned();
                                        let u2 = url.clone();
                                        rsx! {
                                            div { key: "{url}", class: if upcoming { "free-card upcoming" } else { "free-card" },
                                                a { href: "{url}", target: "_blank", rel: "noreferrer", class: "free-art",
                                                    if image.is_empty() {
                                                        span { class: "free-art-empty", "{name}" }
                                                    } else {
                                                        img { src: "{image}", alt: "", loading: "lazy" }
                                                    }
                                                }
                                                div { class: "free-body",
                                                    strong { {s(&g, "title")} }
                                                    small { class: "muted", "{when}" }
                                                    div { class: "inline wrap",
                                                        a { class: if upcoming { "button small" } else { "button small primary" }, href: "{url}", target: "_blank", rel: "noreferrer", "{label}" }
                                                        if g["store"] == "itch" && admin && itch_connected {
                                                            button { class: "small", disabled: busy, onclick: move |_| add.call(u2.clone()),
                                                                if is_adding { "Adding…" } else { "Add to library" }
                                                            }
                                                        }
                                                    }
                                                    if let Some(r) = result {
                                                        small { class: if r == "Added to the library" { "muted" } else { "error" }, "{r}" }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    })
                }
            }
            p { class: "muted small", "Only official store offers are listed. Claiming happens on each store with your own account." }
        }
    }
}

#[cfg(test)]
mod free_tests {
    use super::*;

    #[test]
    fn says_when_a_game_is_free() {
        assert_eq!(weekday_date("2026-12-24T16:00:00.000Z"), "Thu, Dec 24");
        let g = json!({ "upcoming": true, "startsAt": "2026-12-26T16:00:00Z", "endsAt": "2027-01-02T16:00:00Z" });
        assert_eq!(free_when(&g).as_deref(), Some("Free from Sat, Dec 26"));
        let g = json!({ "upcoming": false, "endsAt": "2027-01-02T16:00:00Z", "kind": "giveaway" });
        assert_eq!(free_when(&g).as_deref(), Some("Free until Sat, Jan 2"));
        assert_eq!(free_when(&json!({ "kind": "free" })).as_deref(), Some("Always free"));
        assert_eq!(free_when(&json!({ "kind": "giveaway" })), None);
    }
}
