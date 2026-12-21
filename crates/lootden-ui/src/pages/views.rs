//! The Library's Backlog and Stats tabs (components/LibraryViews.tsx): the profile's games by
//! status with "Pick something for me", and the library in numbers and bars, with the play
//! history from pages/playstats.rs. Other stores' numbers aren't here yet.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component, with_query};
use lootden_shared::GameSummary;
use serde_json::Value;

use crate::Route;
use crate::components::{Cover, GameCard, format_bytes, format_playtime};
use crate::layout::use_me;

/// The backlog statuses, in the TS order, with their labels.
pub const BACKLOG: [(&str, &str); 7] = [
    ("backlog", "Backlog"),
    ("playing", "Playing"),
    ("done", "Beaten"),
    ("completed", "Completed 100%"),
    ("shelved", "On hold"),
    ("dropped", "Dropped"),
    ("wishlist", "Want to play"),
];

fn label(status: &str) -> &'static str {
    BACKLOG
        .iter()
        .find(|(s, _)| *s == status)
        .map(|(_, l)| *l)
        .unwrap_or("Backlog")
}

/// The profile's games by status, and "Pick something for me".
#[component]
pub fn Backlog() -> Element {
    let me = use_me();
    let client = use_context::<Client>();
    let mut status = use_signal(|| "backlog");
    let data = use_resource(move || {
        let client = client.clone();
        async move { client.get_json("/api/backlog").await.map_err(|e| e.message()) }
    });
    if me.user.is_none() {
        return rsx! { p { class: "muted", "The backlog belongs to a profile; sign in with a personal account." } };
    }
    let d = match &*data.read() {
        None => return rsx! { p { class: "muted", "Loading…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e}" } },
        Some(Ok(d)) => d.clone(),
    };
    let st = *status.read();
    let games: Vec<GameSummary> = d["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["status"] == st)
        .filter_map(|i| serde_json::from_value(i["game"].clone()).ok())
        .collect();
    let unsorted = d["unsorted"].as_i64().unwrap_or(0);
    rsx! {
        div { class: "backlog",
            Roulette {}
            div { class: "segmented wrap", role: "tablist", aria_label: "Status",
                for (s , l) in BACKLOG {
                    button {
                        key: "{s}",
                        role: "tab",
                        aria_selected: st == s,
                        class: if st == s { "active" },
                        onclick: move |_| status.set(s),
                        "{l} "
                        span { class: "muted", "{d[\"counts\"][s].as_i64().unwrap_or(0)}" }
                    }
                }
            }
            if games.is_empty() {
                p { class: "muted",
                    "Nothing marked {label(st)} yet. Open a game and pick a status under My journal."
                    if st == "backlog" && unsorted > 0 {
                        " {unsorted} PC games haven't been played or sorted; the picker uses those until you add some."
                    }
                }
            } else {
                div { class: "grid",
                    for g in games {
                        GameCard { key: "{g.id}", game: g }
                    }
                }
            }
        }
    }
}

#[component]
fn Roulette() -> Element {
    let client = use_context::<Client>();
    let mut pick = use_signal(|| None::<(GameSummary, String, i64)>);
    let mut controller = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut spinning = use_signal(|| false);
    let spin = move |_| {
        let client = client.clone();
        let path = with_query(
            "/api/backlog/roulette",
            &[
                ("status", "backlog"),
                ("controller", if *controller.read() { "1" } else { "" }),
            ],
        );
        spawn(async move {
            spinning.set(true);
            error.set(String::new());
            // The pick takes at least a moment, so the spin reads as a spin.
            let started = crate::components::now_ms();
            let res = client.get_json(&path).await;
            let left = 450.0 - (crate::components::now_ms() - started);
            if left > 0.0 {
                crate::sleep(left as u32).await;
            }
            match res {
                Ok(r) => {
                    if let Ok(g) = serde_json::from_value::<GameSummary>(r["game"].clone()) {
                        pick.set(Some((
                            g,
                            r["from"].as_str().unwrap_or_default().to_string(),
                            r["poolSize"].as_i64().unwrap_or(0),
                        )));
                    }
                }
                Err(e) => error.set(e.message()),
            }
            spinning.set(false);
        });
    };
    let busy = *spinning.read();
    rsx! {
        section { class: "panel roulette",
            div {
                h2 { "Can't decide?" }
                p { class: "muted small", "A random game from your backlog, or from games nobody here has played yet when the backlog is empty." }
                span { class: "inline wrap",
                    button { class: "primary", disabled: busy, onclick: spin,
                        if busy { "Picking…" } else if pick.read().is_some() { "Spin again" } else { "Pick something for me" }
                    }
                    label { class: "check small",
                        input { r#type: "checkbox", checked: *controller.read(), onchange: move |e| controller.set(e.checked()) }
                        "Controller games only"
                    }
                }
                if !error.read().is_empty() {
                    p { class: "error small", "{error}" }
                }
            }
            if let Some((g, from, pool)) = pick.read().clone() {
                Link { to: Route::game(&g.id), class: if busy { "roulette-pick spinning" } else { "roulette-pick" },
                    Cover { id: g.id.clone(), title: g.title.clone(), cover_url: g.cover_url.clone() }
                    span {
                        strong { "{g.title}" }
                        small { class: "muted",
                            "1 of {pool} "
                            if from == "unplayed" { "unplayed games" } else { "in your backlog" }
                        }
                    }
                }
            }
        }
    }
}

/// One bar of a chart.
#[derive(Clone, PartialEq)]
pub struct Bar {
    pub label: String,
    pub value: f64,
    pub to: Option<Route>,
}

/// Horizontal bars, each scaled to the largest value.
#[component]
pub fn Bars(rows: Vec<Bar>, #[props(default)] unit: &'static str) -> Element {
    let max = rows.iter().map(|r| r.value).fold(1.0, f64::max);
    // "bytes", "time", or a plain count.
    let fmt = |n: f64| match unit {
        "bytes" => format_bytes(n as u64),
        "time" => format_playtime(n as i64),
        _ => (n as i64).to_string(),
    };
    rsx! {
        ul { class: "bars",
            for r in rows {
                li { key: "{r.label}",
                    span { class: "bar-label", title: "{r.label}",
                        match r.to.clone() {
                            Some(to) => rsx! { Link { to, "{r.label}" } },
                            None => rsx! { "{r.label}" },
                        }
                    }
                    span { class: "bar-track",
                        span { class: "bar", style: format!("width: {}%", r.value / max * 100.0) }
                    }
                    span { class: "bar-value", "{fmt(r.value)}" }
                }
            }
        }
    }
}

/// Vertical columns for a time series: (label, value, title).
#[component]
pub fn Columns(rows: Vec<(String, f64, String)>) -> Element {
    let max = rows.iter().map(|r| r.1).fold(1.0, f64::max);
    let aria = rows
        .iter()
        .map(|(_, v, t)| format!("{t}: {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    rsx! {
        div { class: "columns", role: "img", aria_label: "{aria}",
            for (label , value , title) in rows {
                div { key: "{title}", class: "column", title: "{title}: {value}",
                    span { class: "column-value", if value > 0.0 { "{value}" } }
                    span { class: "column-bar", style: format!("height: {}%", value / max * 100.0) }
                    small { "{label}" }
                }
            }
        }
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array().cloned().unwrap_or_default()
}

fn str_of(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// The library in numbers.
#[component]
pub fn Stats() -> Element {
    let client = use_context::<Client>();
    let data = use_resource(move || {
        let client = client.clone();
        async move { client.get_json("/api/stats/library").await.map_err(|e| e.message()) }
    });
    let s = match &*data.read() {
        None => return rsx! { p { class: "muted", "Loading…" } },
        Some(Err(e)) => return rsx! { p { class: "error", "{e}" } },
        Some(Ok(d)) => d.clone(),
    };
    let total_play: f64 = arr(&s, "playtime")
        .iter()
        .map(|p| p["seconds"].as_f64().unwrap_or(0.0))
        .sum();
    let tiles = [
        ("Games", s["gameCount"].to_string()),
        ("On disk", format_bytes(s["totalBytes"].as_u64().unwrap_or(0))),
        (
            "Played",
            if total_play > 0.0 {
                format_playtime(total_play as i64)
            } else {
                "–".into()
            },
        ),
        (
            "Average rating",
            s["averageRating"]
                .as_f64()
                .map(|r| format!("{r}/100"))
                .unwrap_or_else(|| "–".into()),
        ),
        (
            "Controller ready",
            (s["controller"]["full"].as_i64().unwrap_or(0) + s["controller"]["partial"].as_i64().unwrap_or(0))
                .to_string(),
        ),
        ("Family friendly", s["kidSafe"].to_string()),
    ];
    let months: Vec<(String, f64, String)> = arr(&s, "addedByMonth")
        .iter()
        .map(|m| {
            let month = str_of(m, "month");
            let idx: usize = month.get(5..7).and_then(|x| x.parse().ok()).unwrap_or(1);
            (
                MONTHS[idx.clamp(1, 12) - 1].to_string(),
                m["count"].as_f64().unwrap_or(0.0),
                month,
            )
        })
        .collect();
    let platforms: Vec<Bar> = arr(&s, "platforms")
        .iter()
        .map(|p| {
            let id = str_of(p, "id");
            Bar {
                label: str_of(p, "name"),
                value: p["count"].as_f64().unwrap_or(0.0),
                to: Some(if id == "pc" {
                    Route::library(&[])
                } else {
                    Route::from_path(&format!("/emulation/{}", encode_component(&id)))
                }),
            }
        })
        .collect();
    let genres: Vec<Bar> = arr(&s, "genres")
        .iter()
        .map(|g| {
            let name = str_of(g, "name");
            Bar {
                label: name.clone(),
                value: g["count"].as_f64().unwrap_or(0.0),
                to: Some(Route::library(&[("genre", &name)])),
            }
        })
        .collect();
    let years: Vec<(String, f64, String)> = arr(&s, "releaseYears")
        .iter()
        .map(|y| {
            let from = y["from"].as_i64().unwrap_or(0);
            (
                format!("{:02}", from % 100),
                y["count"].as_f64().unwrap_or(0.0),
                format!("{from}–{}", from + 4),
            )
        })
        .collect();
    let game_bars = |k: &str, v: &str| -> Vec<Bar> {
        arr(&s, k)
            .iter()
            .map(|g| Bar {
                label: str_of(g, "title"),
                value: g[v].as_f64().unwrap_or(0.0),
                to: Some(Route::game(&str_of(g, "id"))),
            })
            .collect()
    };
    let most_played = game_bars("mostPlayed", "seconds");
    let biggest = game_bars("biggest", "bytes");
    let playtime: Vec<Bar> = arr(&s, "playtime")
        .iter()
        .map(|p| Bar {
            label: str_of(p, "name"),
            value: p["seconds"].as_f64().unwrap_or(0.0),
            to: None,
        })
        .collect();
    let backlog: Option<Vec<Bar>> = (!s["backlog"].is_null()).then(|| {
        BACKLOG
            .iter()
            .map(|(k, l)| Bar {
                label: l.to_string(),
                value: s["backlog"][k].as_f64().unwrap_or(0.0),
                to: Some(Route::library(&[("tab", "backlog")])),
            })
            .collect()
    });
    rsx! {
        div { class: "stats",
            div { class: "stat-tiles",
                for (label , value) in tiles {
                    div { key: "{label}", class: "stat-tile",
                        small { class: "muted", "{label}" }
                        strong { "{value}" }
                    }
                }
            }
            div { class: "stat-grid",
                section { class: "panel", h2 { "Added in the last year" } Columns { rows: months } }
                section { class: "panel", h2 { "Platforms" } Bars { rows: platforms } }
                section { class: "panel",
                    h2 { "Genres" }
                    if genres.is_empty() {
                        p { class: "muted small", "No genres until metadata is matched." }
                    } else {
                        Bars { rows: genres }
                    }
                }
                section { class: "panel",
                    h2 { "Release years" }
                    if years.is_empty() {
                        p { class: "muted small", "No release years yet." }
                    } else {
                        Columns { rows: years }
                    }
                }
                section { class: "panel",
                    h2 { "Most played" }
                    if most_played.is_empty() {
                        p { class: "muted small", "Play time comes from the desktop app." }
                    } else {
                        Bars { rows: most_played, unit: "time" }
                    }
                }
                section { class: "panel", h2 { "Biggest games" } Bars { rows: biggest, unit: "bytes" } }
                crate::pages::playstats::PlayHistoryStats {}
                if playtime.len() > 1 {
                    section { class: "panel", h2 { "Play time by profile" } Bars { rows: playtime, unit: "time" } }
                }
                if let Some(b) = backlog {
                    section { class: "panel", h2 { "My backlog" } Bars { rows: b } }
                }
            }
        }
    }
}
