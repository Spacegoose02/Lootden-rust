//! Library, Family (components/Family.tsx `FamilyRecap`): the household's leaderboard, the
//! weekly recap, week by week, and the achievement hunters board (Achievements.tsx
//! `FamilyAchievementBoard`). Not here yet: the shareable picture of the week and players'
//! holo cards.

use dioxus::prelude::*;
use lootden_client::{Client, encode_component, with_query};
use serde_json::Value;

use crate::Route;
use crate::components::{format_playtime, parse_iso_ms};
use crate::layout::use_me;

const MEDALS: [&str; 3] = ["🥇", "🥈", "🥉"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn short_day(d: &str) -> String {
    let m: usize = d.get(5..7).and_then(|x| x.parse().ok()).unwrap_or(1);
    let day: u32 = d.get(8..10).and_then(|x| x.parse().ok()).unwrap_or(1);
    format!("{day} {}", MONTHS[m.clamp(1, 12) - 1])
}

fn weekday(d: &str) -> &'static str {
    let days = parse_iso_ms(&format!("{d}T12:00:00Z"))
        .map(|ms| (ms / 86_400_000.0).floor() as i64)
        .unwrap_or(0);
    WEEKDAYS[(days + 4).rem_euclid(7) as usize]
}

/// "15 Dec to 21 Dec".
pub fn range(r: &Value) -> String {
    format!("{} to {}", short_day(&s(r, "from")), short_day(&s(r, "to")))
}

#[component]
pub fn FamilyRecap() -> Element {
    let me = use_me();
    let kid = me.user.as_ref().is_some_and(|u| u.kid_mode);
    let client = use_context::<Client>();
    let mut weeks_ago = use_signal(|| 0u32);
    let recap = use_resource(move || {
        let client = client.clone();
        let w = *weeks_ago.read();
        async move {
            let n = w.to_string();
            client
                .get_json(&with_query(
                    "/api/family/recap",
                    &[("weeksAgo", if w == 0 { "" } else { n.as_str() })],
                ))
                .await
                .map_err(|e| e.message())
        }
    });
    let w = *weeks_ago.read();
    let heading = match w {
        0 => "This week in the Den".to_string(),
        1 => "Last week in the Den".to_string(),
        n => format!("{n} weeks ago"),
    };
    let (r, error) = match &*recap.read() {
        Some(Ok(v)) => (Some(v.clone()), None),
        Some(Err(e)) => (None, Some(e.clone())),
        None => (None, None),
    };
    let players = r
        .as_ref()
        .and_then(|r| r["players"].as_array().cloned())
        .unwrap_or_default();
    let best = players
        .iter()
        .map(|p| p["seconds"].as_f64().unwrap_or(0.0))
        .fold(0.0, f64::max);
    rsx! {
        div { class: "family-recap",
            section { class: "panel recap-hero",
                div {
                    p { class: "eyebrow", {r.as_ref().map(range).unwrap_or_else(|| "…".into())} }
                    h2 { "{heading}" }
                    if let Some(r) = &r {
                        p { class: "recap-facts",
                            span {
                                strong { "{format_playtime(r[\"totalSeconds\"].as_i64().unwrap_or(0))}" }
                                " played"
                            }
                            if !r["topGame"].is_null() {
                                span {
                                    "Top game: "
                                    strong {
                                        match r["topGame"]["id"].as_str() {
                                            Some(id) => rsx! { Link { to: Route::game(id), "{s(&r[\"topGame\"], \"title\")}" } },
                                            None => rsx! { "{s(&r[\"topGame\"], \"title\")}" },
                                        }
                                    }
                                    if r["topGame"]["players"].as_i64().unwrap_or(0) > 1 {
                                        " ({r[\"topGame\"][\"players\"]} players)"
                                    }
                                }
                            }
                            if let Some(d) = r["busiestDay"]["date"].as_str() {
                                span {
                                    "Busiest day: "
                                    strong { "{weekday(d)}" }
                                }
                            }
                        }
                    }
                }
                div { class: "inline",
                    button { class: "ghost", aria_label: "Week before", onclick: move |_| weeks_ago += 1, "◀" }
                    button { class: "ghost", disabled: w == 0, aria_label: "Week after", onclick: move |_| weeks_ago -= 1, "▶" }
                }
            }
            if let Some(e) = error {
                p { class: "error", "{e}" }
            }
            if r.is_none() {
                p { class: "muted", "Loading…" }
            } else {
                ol { class: "leaderboard panel", "data-nav-zone": "",
                    for (i , p) in players.into_iter().enumerate() {
                        PlayerRow { key: "{p[\"userId\"]}", p, rank: i, best }
                    }
                }
            }
            p { class: "muted small",
                "Play time counts games started from the LootDen app. "
                if !kid { "Kids see the leaderboard too, without the names of grown-up games." }
            }
            FamilyAchievementBoard {}
        }
    }
}

#[component]
fn PlayerRow(p: Value, rank: usize, best: f64) -> Element {
    let client = use_context::<Client>();
    let secs = p["seconds"].as_f64().unwrap_or(0.0);
    let n = |k: &str| p[k].as_i64().unwrap_or(0);
    let plural = |n: i64| if n == 1 { "" } else { "s" };
    let stats = [
        (n("games") > 0).then(|| format!("{} game{}", n("games"), plural(n("games")))),
        (n("finished") > 0).then(|| format!("{} finished", n("finished"))),
        (n("badges") > 0).then(|| format!("{} badge{}", n("badges"), plural(n("badges")))),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let medal = if secs > 0.0 {
        MEDALS
            .get(rank)
            .map(|m| m.to_string())
            .unwrap_or_else(|| (rank + 1).to_string())
    } else {
        "·".into()
    };
    let top = p["topGame"].clone();
    rsx! {
        li { class: if rank == 0 && secs > 0.0 { "leader leader-top" } else { "leader" },
            span { class: "leader-rank", "{medal}" }
            span { class: "leader-who",
                img { src: client.url(&format!("/api/avatars/{}.svg", encode_component(&s(&p, "avatar")))), alt: "", width: 44, height: 44, class: "avatar" }
                span {
                    strong { "{s(&p, \"name\")}" }
                    small { class: "muted", "LV {p[\"level\"]} {s(&p, \"rank\")}" }
                }
            }
            span { class: "leader-bar", aria_hidden: "true",
                span { style: format!("width: {}%", if best > 0.0 { secs / best * 100.0 } else { 0.0 }) }
            }
            span { class: "leader-stats small",
                strong { "{format_playtime(secs as i64)}" }
                span { class: "muted", if stats.is_empty() { "Nothing yet" } else { "{stats}" } }
                if !top.is_null() {
                    match top["id"].as_str() {
                        Some(id) => rsx! { Link { to: Route::game(id), "{s(&top, \"title\")}" } },
                        None => rsx! { span { class: "muted", "{s(&top, \"title\")}" } },
                    }
                }
            }
        }
    }
}

/// Who has unlocked the most store achievements in the family.
#[component]
fn FamilyAchievementBoard() -> Element {
    let client = use_context::<Client>();
    let rows = use_resource(move || {
        let client = client.clone();
        async move {
            client
                .get_json("/api/family/achievements")
                .await
                .ok()
                .and_then(|v| v.as_array().cloned())
                .unwrap_or_default()
        }
    });
    let rows = rows.read().clone().unwrap_or_default();
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "panel",
            h2 { "Achievement hunters" }
            ol { class: "leaderboard",
                for (i , r) in rows.into_iter().enumerate() {
                    li { key: "{r[\"userId\"]}",
                        span { {MEDALS.get(i).map(|m| m.to_string()).unwrap_or_else(|| format!("{}.", i + 1))} }
                        " "
                        strong { "{s(&r, \"name\")}" }
                        " "
                        span { class: "muted small",
                            {
                                let perfect = r["perfect"].as_i64().unwrap_or(0);
                                format!(
                                    "{} unlocked{}",
                                    crate::pages::gamepanels::thousands(r["unlocked"].as_i64().unwrap_or(0)),
                                    if perfect > 0 { format!(" · {perfect} perfect") } else { String::new() }
                                )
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
    #[test]
    fn reads_the_week() {
        let r = serde_json::json!({ "from": "2026-12-14", "to": "2026-12-20" });
        assert_eq!(super::range(&r), "14 Dec to 20 Dec");
        assert_eq!(super::weekday("2026-12-20"), "Sunday");
    }
}
