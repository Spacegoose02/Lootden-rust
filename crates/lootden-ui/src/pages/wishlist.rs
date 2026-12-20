//! Wishlist (pages/Wishlist.tsx): games the household wants (the Steam wishlist, list feeds and
//! anything added by hand), filters, when each comes out, and for admins the wanted line
//! (watch, last search, Search now, Grab). Others can request a game from here.
//!
//! Not here yet: price tracking (its route isn't ported) and the "All results" search window.

use dioxus::prelude::*;
use lootden_client::Client;
use serde_json::{Value, json};

use crate::Route;
use crate::components::{day_month, format_bytes, now_ms, parse_iso_ms};
use crate::layout::{is_admin, use_me};

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// Today as YYYY-MM-DD (UTC).
fn today() -> String {
    let days = (now_ms() / 86_400_000.0).floor() as i64;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// When it comes out (Wishlist.tsx `when`): "out" once the release day has passed (or the
/// title's year is over), with a label.
pub fn when(w: &Value, today: &str) -> Option<(bool, String)> {
    if let Some(date) = w["releaseDate"].as_str() {
        let label = format!("{} {}", day_month(date), date.get(..4).unwrap_or_default());
        return Some(if date > today {
            (false, format!("Out {label}"))
        } else {
            (true, format!("Released {label}"))
        });
    }
    if let Some(t) = w["dateText"].as_str().filter(|t| !t.is_empty()) {
        return Some((false, t.to_string()));
    }
    // List feeds name the year in the title, "Rooted (2027)", until the store has a date.
    let title = s(w, "title");
    let t = title.trim_end();
    let year: i64 = t
        .strip_suffix(')')
        .and_then(|x| x.rsplit_once('('))
        .and_then(|(_, y)| (y.len() == 4).then(|| y.parse().ok()).flatten())?;
    let now: i64 = today.get(..4)?.parse().ok()?;
    Some(if year < now {
        (true, format!("Released {year}"))
    } else if year == now {
        (false, "Coming soon".into())
    } else {
        (false, format!("Coming {year}"))
    })
}

/// "just now", "3 h ago", "2 d ago".
fn since(iso: &str) -> String {
    let h = parse_iso_ms(iso).map(|t| (now_ms() - t) / 3_600_000.0).unwrap_or(0.0);
    if h < 1.0 {
        "just now".into()
    } else if h < 24.0 {
        format!("{} h ago", h.round())
    } else {
        format!("{} d ago", (h / 24.0).round())
    }
}

/// Which items a tab shows.
pub fn filtered(items: &[Value], filter: &str, today: &str) -> Vec<Value> {
    let owned = |i: &Value| !i["libraryId"].is_null();
    let mut out: Vec<Value> = items
        .iter()
        .filter(|i| match filter {
            "missing" => !owned(i),
            "wanted" => i["monitored"] == true && !owned(i),
            "owned" => owned(i),
            "out" => !owned(i) && when(i, today).is_some_and(|w| w.0),
            "upcoming" => match i["releaseDate"].as_str() {
                Some(d) => d > today,
                None => when(i, today).is_some_and(|w| !w.0),
            },
            _ => true,
        })
        .cloned()
        .collect();
    if filter == "wanted" {
        out.sort_by_key(|i| i["found"].is_null());
    }
    if filter == "upcoming" {
        out.sort_by(|a, b| {
            a["releaseDate"]
                .as_str()
                .unwrap_or("9999")
                .cmp(b["releaseDate"].as_str().unwrap_or("9999"))
        });
    }
    out
}

type Run = Callback<(&'static str, String, Option<Value>, String)>;

#[component]
pub fn Wishlist() -> Element {
    let me = use_me();
    let admin = is_admin(&me);
    let kid = me.user.as_ref().is_some_and(|u| u.kid_mode);
    let client = use_context::<Client>();
    let mut data = use_signal(|| None::<Value>);
    let mut msg = use_signal(|| None::<(String, bool)>);
    let mut busy = use_signal(|| false);
    let mut filter = use_signal(|| "all".to_string());
    let mut title = use_signal(String::new);
    let requested = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move {
                client
                    .get_json("/api/requests")
                    .await
                    .ok()
                    .and_then(|v| v.as_array().cloned())
                    .unwrap_or_default()
            }
        }
    });
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json("/api/wishlist").await {
                    Ok(v) => data.set(Some(v)),
                    Err(e) => msg.set(Some((e.message(), true))),
                }
            });
        }
    });
    // Every wishlist change answers the whole list.
    let run: Run = use_callback({
        let client = client.clone();
        move |(method, path, body, done): (&'static str, String, Option<Value>, String)| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                msg.set(None);
                match client.send_json(method, &path, body.as_ref()).await {
                    Ok(v) => {
                        if v["items"].is_array() {
                            data.set(Some(v));
                        }
                        if !done.is_empty() {
                            msg.set(Some((done, false)));
                        }
                    }
                    Err(e) => msg.set(Some((e.message(), true))),
                }
                busy.set(false);
            });
        }
    });
    let b = *busy.read();
    let d = data.read().clone();
    let items: Vec<Value> = d
        .as_ref()
        .and_then(|d| d["items"].as_array().cloned())
        .unwrap_or_default();
    let no_sources = d.as_ref().is_some_and(|d| {
        d["steam"]["steamId"].as_str().unwrap_or("").is_empty() && d["feeds"].as_array().is_none_or(|f| f.is_empty())
    });
    let today = today();
    let f = filter.read().clone();
    let shown = filtered(&items, &f, &today);
    let count = |k: &str| filtered(&items, k, &today).len();
    let mut tabs: Vec<(&str, String)> = vec![("all", format!("All {}", items.len()))];
    if admin {
        tabs.push(("wanted", format!("Wanted {}", count("wanted"))));
    }
    tabs.extend([
        ("missing", format!("Not in library {}", count("missing"))),
        ("owned", format!("In library {}", count("owned"))),
        ("out", format!("Out now {}", count("out"))),
        ("upcoming", "Coming out".to_string()),
    ]);
    let asked: Vec<String> = requested
        .read()
        .clone()
        .unwrap_or_default()
        .iter()
        .filter(|r| r["status"] != "declined")
        .map(|r| norm(&s(r, "title")))
        .collect();
    rsx! {
        div { class: "wishlist",
            div { class: "inline", style: "justify-content: space-between",
                h1 { "Wishlist" }
                span { class: "inline",
                    if admin {
                        Link { class: "button", to: Route::Settings { section: "steam".into() }, "Steam ID & feeds" }
                    }
                    if !kid {
                        button {
                            class: "primary",
                            disabled: b || no_sources,
                            onclick: move |_| run.call(("POST", "/api/wishlist/sync".into(), None, "Synced".into())),
                            if b { "Working…" } else { "Sync now" }
                        }
                    }
                }
            }
            if d.is_some() && admin && no_sources {
                p { class: "notice",
                    "Add your Steam ID in "
                    Link { to: Route::Settings { section: "steam".into() }, "Settings, Steam & wishlist" }
                    " to bring in your Steam wishlist, or add list feeds there."
                }
            }
            if d.is_some() && !admin && !kid && no_sources {
                p { class: "muted", "An admin can link a Steam wishlist or add list feeds here. You can add games by hand below." }
            }
            if !admin {
                p { class: "muted small", "See something you'd like to play? Request it, and an admin can add it to the library." }
            }
            if !kid {
                form {
                    class: "panel inline",
                    onsubmit: move |e| {
                        e.prevent_default();
                        let t = title.read().trim().to_string();
                        if t.is_empty() {
                            return;
                        }
                        title.set(String::new());
                        run.call(("POST", "/api/wishlist".into(), Some(json!({ "title": t })), format!("Added {t}")));
                    },
                    input { placeholder: "Add a game by name", value: "{title}", style: "flex: 1", oninput: move |e| title.set(e.value()) }
                    button { r#type: "submit", disabled: b || title.read().trim().is_empty(), "Add" }
                }
            }
            if let Some((text, err)) = msg.read().clone() {
                p { class: if err { "error" } else { "notice" }, "{text}" }
            }
            if d.is_some() {
                div { class: "segmented", role: "tablist", aria_label: "Show",
                    for (id , label) in tabs {
                        button {
                            key: "{id}",
                            role: "tab",
                            aria_selected: f == id,
                            class: if f == id { "active" },
                            onclick: move |_| filter.set(id.to_string()),
                            "{label}"
                        }
                    }
                }
            }
            if d.is_none() && msg.read().is_none() {
                p { class: "muted", "Loading…" }
            }
            if d.is_some() && shown.is_empty() {
                p { class: "muted", if items.is_empty() { "Your wishlist is empty." } else { "Nothing here with this filter." } }
            }
            div { class: "wish-grid",
                for w in shown {
                    WishCard {
                        key: "{w[\"id\"]}",
                        asked: asked.contains(&norm(&s(&w, "title"))),
                        w,
                        admin,
                        kid,
                        busy: b,
                        today: today.clone(),
                        run,
                    }
                }
            }
        }
    }
}

/// Titles compared without case or punctuation (Requests.tsx `sameGame`).
fn norm(t: &str) -> String {
    t.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

#[component]
fn WishCard(w: Value, admin: bool, kid: bool, busy: bool, today: String, asked: bool, run: Run) -> Element {
    let client = use_context::<Client>();
    let mut broken = use_signal(|| false);
    let mut just_asked = use_signal(|| false);
    let id = w["id"].as_i64().unwrap_or(0);
    let title = s(&w, "title");
    let library = s(&w, "libraryId");
    let owned = !library.is_empty();
    let link = if owned {
        Route::game(&library)
    } else if let Some(app) = w["steamAppId"].as_i64() {
        Route::from_path(&format!("/discover/steam/{app}"))
    } else {
        Route::from_path("/discover")
    };
    let initial: String = title.chars().take(1).collect();
    let release = when(&w, &today);
    let sources = w["sources"].as_array().cloned().unwrap_or_default();
    let request = {
        let client = client.clone();
        let body = json!({ "title": title, "url": w["url"], "image": w["image"], "steamAppId": w["steamAppId"] });
        move |_| {
            let client = client.clone();
            let body = body.clone();
            spawn(async move {
                if client.send_json("POST", "/api/requests", Some(&body)).await.is_ok() {
                    just_asked.set(true);
                }
            });
        }
    };
    rsx! {
        div { class: if owned { "wish-card owned" } else { "wish-card" },
            Link { to: link, class: "wish-art",
                match w["image"].as_str().filter(|_| !*broken.read()) {
                    Some(img) => rsx! { img { src: client.url(img), alt: "", loading: "lazy", referrerpolicy: "no-referrer", onerror: move |_| broken.set(true) } },
                    None => rsx! { span { class: "wish-blank", "{initial}" } },
                }
                if owned {
                    span { class: "tag in-library", "✓ In library" }
                }
            }
            div { class: "wish-body",
                strong { "{title}" }
                if let Some((out, label)) = release {
                    if out && !owned {
                        span { class: "inline",
                            span { class: "badge small out-now", title: "{label}", "Out now" }
                            small { class: "muted", "{label}" }
                        }
                    } else {
                        small { class: "muted", "{label}" }
                    }
                }
                span { class: "inline wrap",
                    for src in sources {
                        span { class: "badge small source-{s(&src, \"kind\")}", "{s(&src, \"name\")}" }
                    }
                }
                if owned {
                    Link { class: "button small primary wish-owned", to: Route::game(&library), title: "This game is already in the LootDen library", "✓ In library · Open game" }
                }
                if admin && !owned {
                    WantedLine { w: w.clone(), busy, run }
                }
                span { class: "inline wrap wish-actions",
                    if let Some(u) = w["url"].as_str() {
                        a { class: "button small", href: "{u}", target: "_blank", rel: "noreferrer",
                            if w["steamAppId"].is_null() { "Open link" } else { "Steam page" }
                        }
                    }
                    if !admin && !owned {
                        if asked || *just_asked.read() {
                            Link { class: "button secondary small", to: Route::from_path("/requests"), "✓ Requested" }
                        } else {
                            button { class: "secondary small", onclick: request, "Request it" }
                        }
                    }
                    if !kid {
                        button {
                            class: "ghost small",
                            disabled: busy,
                            title: "Removed games stay off when syncing",
                            onclick: move |_| run.call(("DELETE", format!("/api/wishlist/{id}"), None, String::new())),
                            "Remove"
                        }
                    }
                }
            }
        }
    }
}

/// Admin: whether the game is watched, what the last search found, and Search / Grab.
#[component]
fn WantedLine(w: Value, busy: bool, run: Run) -> Element {
    let id = w["id"].as_i64().unwrap_or(0);
    let monitored = w["monitored"] == true;
    let found = w["found"].clone();
    let title = s(&w, "title");
    let found_title = s(&found, "title");
    let downloading = !w["downloadId"].is_null();
    let seeds = if found["protocol"] == "torrent" {
        found["seeders"]
            .as_i64()
            .map(|n| format!(" · {n} seeds"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    rsx! {
        div { class: if monitored { "wanted-line" } else { "wanted-line off" },
            label { class: "check small", title: "Watched games are searched automatically when auto-search is on",
                input {
                    r#type: "checkbox",
                    checked: monitored,
                    disabled: busy,
                    onchange: move |e| run.call(("PUT", format!("/api/wishlist/{id}"), Some(json!({ "monitored": e.checked() })), String::new())),
                }
                "Watch"
            }
            if downloading {
                small { class: "good", "Downloading" }
            } else if !found.is_null() {
                span { class: "found", title: "{found_title}",
                    small { class: "found-title", strong { "Found:" } " {found_title}" }
                    small { class: "muted", "{s(&found, \"indexer\")} · {format_bytes(found[\"sizeBytes\"].as_u64().unwrap_or(0))}{seeds}" }
                }
            } else {
                small { class: "muted",
                    match w["searchedAt"].as_str() {
                        Some(at) => format!("Nothing allowed found {}", since(at)),
                        None => "Not searched yet".to_string(),
                    }
                }
            }
            span { class: "inline",
                button {
                    class: "small ghost",
                    disabled: busy,
                    onclick: move |_| run.call(("POST", format!("/api/wishlist/{id}/search"), None, format!("Searched for {title}"))),
                    "Search now"
                }
                if !found.is_null() && !downloading {
                    button {
                        class: "small primary",
                        disabled: busy,
                        onclick: move |_| run.call(("POST", format!("/api/wishlist/{id}/grab"), None, format!("Sent {found_title} to the download client"))),
                        "Grab"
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
    fn says_when_a_game_comes_out() {
        let t = "2026-12-20";
        assert_eq!(
            when(&json!({ "title": "X", "releaseDate": "2027-03-05" }), t),
            Some((false, "Out 5 Mar 2027".into()))
        );
        assert_eq!(
            when(&json!({ "title": "X", "releaseDate": "2025-01-02" }), t),
            Some((true, "Released 2 Jan 2025".into()))
        );
        assert_eq!(
            when(&json!({ "title": "X", "dateText": "Q3 2027" }), t),
            Some((false, "Q3 2027".into()))
        );
        assert_eq!(
            when(&json!({ "title": "Rooted (2027)" }), t),
            Some((false, "Coming 2027".into()))
        );
        assert_eq!(
            when(&json!({ "title": "Old (2024)" }), t),
            Some((true, "Released 2024".into()))
        );
        assert_eq!(when(&json!({ "title": "Plain" }), t), None);
        let items = vec![
            json!({ "title": "A", "libraryId": "g1", "monitored": false }),
            json!({ "title": "B", "libraryId": null, "monitored": true, "found": null }),
        ];
        assert_eq!(filtered(&items, "owned", t).len(), 1);
        assert_eq!(filtered(&items, "wanted", t).len(), 1);
        assert_eq!(today().len(), 10);
        assert_eq!(norm("Hollow Knight: Silksong!"), "hollowknightsilksong");
    }
}
