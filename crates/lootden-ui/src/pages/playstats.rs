//! The Stats tab's play history (LibraryViews.tsx `PlayHistoryStats`): when and what this person
//! played lately, or everyone for an admin who asks, from the desktop app's play sessions.

use dioxus::prelude::*;
use lootden_client::{Client, with_query};
use serde_json::Value;

use crate::Route;
use crate::components::{format_playtime, parse_iso_ms};
use crate::layout::{is_admin, use_me};
use crate::pages::views::{Bar, Bars, Columns};

/// "350 Wh", "1.2 kWh" (api.ts `formatEnergy`).
pub fn format_energy(wh: f64) -> String {
    if wh >= 1000.0 {
        // Halves round up, as toFixed does.
        format!("{:.1} kWh", (wh / 100.0).round() / 10.0)
    } else {
        format!("{} Wh", wh.round())
    }
}

/// Hours to one decimal, as the columns show them.
pub fn hours(seconds: f64) -> f64 {
    (seconds / 3600.0 * 10.0).round() / 10.0
}

const NARROW: [&str; 7] = ["S", "M", "T", "W", "T", "F", "S"];
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Days since 1970 for a YYYY-MM-DD date.
fn day_number(day: &str) -> Option<i64> {
    parse_iso_ms(&format!("{day}T12:00:00Z")).map(|ms| (ms / 86_400_000.0).floor() as i64)
}

/// The per-day columns: one a day, or one a week past 60 days so they stay readable.
/// `per_day` is (YYYY-MM-DD, seconds), already in the viewer's days.
pub fn day_columns(per_day: &[(String, f64)]) -> (Vec<(String, f64, String)>, bool) {
    let weekly = per_day.len() > 60;
    let step = if weekly { 7 } else { 1 };
    let cols = per_day
        .chunks(step)
        .map(|chunk| {
            let day = &chunk[0].0;
            let date: u32 = day.get(8..10).and_then(|x| x.parse().ok()).unwrap_or(1);
            let label = if weekly {
                let m: usize = day.get(5..7).and_then(|x| x.parse().ok()).unwrap_or(1);
                format!("{date} {}", MONTHS[m.clamp(1, 12) - 1])
            } else if per_day.len() > 14 {
                date.to_string()
            } else {
                day_number(day)
                    .map(|d| NARROW[(d + 4).rem_euclid(7) as usize].to_string())
                    .unwrap_or_default()
            };
            let title = if weekly { format!("Week of {day}") } else { day.clone() };
            (label, hours(chunk.iter().map(|x| x.1).sum()), title)
        })
        .collect();
    (cols, weekly)
}

/// "Mon 5 Dec, 19:30" for a time `offset_min` minutes ahead of UTC.
pub fn session_when(ms: f64, offset_min: i64) -> String {
    let t = (ms / 1000.0).floor() as i64 + offset_min * 60;
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!(
        "{} {d} {}, {:02}:{:02}",
        DAYS[(days + 4).rem_euclid(7) as usize],
        MONTHS[(m - 1) as usize],
        secs / 3600,
        secs % 3600 / 60
    )
}

/// Minutes this device's clock is ahead of UTC at `ms` (the browser knows; natively UTC).
fn local_offset(ms: f64) -> i64 {
    #[cfg(feature = "web")]
    {
        -(js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms)).get_timezone_offset() as i64)
    }
    #[cfg(not(feature = "web"))]
    {
        let _ = ms;
        0
    }
}

/// The browser's time zone, so days split where the viewer's do. The desktop app doesn't send
/// one and the server uses its own, which is the household's in practice.
fn time_zone() -> Option<String> {
    #[cfg(feature = "web")]
    {
        let f = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new());
        js_sys::Reflect::get(&f.resolved_options(), &"timeZone".into())
            .ok()
            .and_then(|v| v.as_string())
    }
    #[cfg(not(feature = "web"))]
    {
        None
    }
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

fn n(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

fn list(v: &Value, k: &str) -> Vec<Value> {
    v[k].as_array().cloned().unwrap_or_default()
}

/// Panels for the Stats grid; nothing until the history arrives.
#[component]
pub fn PlayHistoryStats() -> Element {
    let me = use_me();
    let client = use_context::<Client>();
    let mut days = use_signal(|| 30u32);
    let mut everyone = use_signal(|| false);
    let data = use_resource(move || {
        let client = client.clone();
        let d = days().to_string();
        let all = everyone();
        async move {
            let tz = time_zone().unwrap_or_default();
            let path = with_query(
                "/api/me/play-history",
                &[("days", &d), ("everyone", if all { "1" } else { "" }), ("tz", &tz)],
            );
            client.get_json(&path).await.ok()
        }
    });
    let Some(h) = data.read().clone().flatten() else {
        return rsx! {};
    };
    let per_day: Vec<(String, f64)> = list(&h, "perDay")
        .iter()
        .map(|d| (s(d, "day"), n(d, "seconds")))
        .collect();
    let (columns, weekly) = day_columns(&per_day);
    let sessions = h["sessionCount"].as_i64().unwrap_or(0);
    let energy = h["totalWh"]
        .as_f64()
        .map(|w| format!(", ⚡ {} of power", format_energy(w)))
        .unwrap_or_default();
    let weekdays: Vec<Bar> = list(&h, "perWeekday")
        .iter()
        .map(|d| Bar {
            label: s(d, "day"),
            value: n(d, "seconds"),
            to: None,
        })
        .collect();
    let per_hour = list(&h, "perHour");
    let by_hour: Vec<(String, f64, String)> = per_hour
        .chunks(2)
        .map(|pair| {
            let hour = pair[0]["hour"].as_i64().unwrap_or(0);
            let secs: f64 = pair.iter().map(|x| n(x, "seconds")).sum();
            (hour.to_string(), hours(secs), format!("{hour}:00–{}:00", hour + 2))
        })
        .collect();
    let genres: Vec<Bar> = list(&h, "genres")
        .iter()
        .map(|g| {
            let name = s(g, "name");
            Bar {
                to: Some(Route::library(&[("genre", &name)])),
                label: name,
                value: n(g, "seconds"),
            }
        })
        .collect();
    let devices: Vec<Bar> = list(&h, "devices")
        .iter()
        .map(|d| Bar {
            label: match d["wh"].as_f64() {
                Some(w) => format!("{} (⚡ {})", s(d, "name"), format_energy(w)),
                None => s(d, "name"),
            },
            value: n(d, "seconds"),
            to: None,
        })
        .collect();
    let recent: Vec<Value> = list(&h, "recent").into_iter().take(10).collect();
    let d = days();
    rsx! {
        section { class: "panel play-history wide",
            div { class: "inline wrap",
                h2 { "Play time, last {d} days" }
                select {
                    aria_label: "How far back",
                    onchange: move |e| days.set(e.value().parse().unwrap_or(30)),
                    for (v , l) in [(7u32, "7 days"), (30, "30 days"), (90, "90 days"), (365, "A year")] {
                        option { key: "{v}", value: "{v}", selected: d == v, "{l}" }
                    }
                }
                if is_admin(&me) {
                    label { class: "check small",
                        input { r#type: "checkbox", checked: everyone(), onchange: move |e| everyone.set(e.checked()) }
                        " Everyone"
                    }
                }
            }
            p { class: "muted small",
                "{format_playtime(h[\"totalSeconds\"].as_i64().unwrap_or(0))} in {sessions} session"
                if sessions != 1 { "s" }
                "{energy} (hours per "
                if weekly { "week" } else { "day" }
                " below)."
            }
            Columns { rows: columns }
        }
        section { class: "panel",
            h2 { "When you play" }
            Bars { rows: weekdays, unit: "time" }
            Columns { rows: by_hour }
        }
        if !genres.is_empty() {
            section { class: "panel",
                h2 { "Play time by genre" }
                Bars { rows: genres, unit: "time" }
            }
        }
        if devices.len() > 1 {
            section { class: "panel",
                h2 { "Play time by PC" }
                Bars { rows: devices, unit: "time" }
            }
        }
        if !recent.is_empty() {
            section { class: "panel",
                h2 { "Latest sessions" }
                ul { class: "session-list",
                    for r in recent {
                        {
                            let id = s(&r, "gameId");
                            let title = s(&r, "title");
                            let started = s(&r, "startedAt");
                            let when = parse_iso_ms(&started)
                                .map(|ms| session_when(ms, local_offset(ms)))
                                .unwrap_or_default();
                            let device = r["device"].as_str().filter(|d| !d.is_empty()).map(|d| format!(" · {d}")).unwrap_or_default();
                            let secs = r["seconds"].as_i64().unwrap_or(0);
                            // Roblox and other stores' games have no page here.
                            let linked = !(id.starts_with("roblox:") || id.starts_with("store:"));
                            rsx! {
                                li { key: "{id}-{started}",
                                    if linked {
                                        Link { to: Route::game(&id), "{title}" }
                                    } else {
                                        "{title}"
                                    }
                                    " "
                                    small { class: "muted", "{when} · {format_playtime(secs)}{device}" }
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
    fn formats_energy() {
        assert_eq!(format_energy(350.4), "350 Wh");
        assert_eq!(format_energy(1250.0), "1.3 kWh");
        assert_eq!(hours(5400.0), 1.5);
    }

    #[test]
    fn groups_days_into_columns() {
        let week: Vec<(String, f64)> = (14..=20).map(|d| (format!("2026-12-{d}"), 3600.0)).collect();
        let (cols, weekly) = day_columns(&week);
        assert!(!weekly);
        // 14 December 2026 is a Monday.
        assert_eq!(cols[0], ("M".to_string(), 1.0, "2026-12-14".to_string()));
        let month: Vec<(String, f64)> = (1..=30).map(|d| (format!("2026-11-{d:02}"), 0.0)).collect();
        assert_eq!(day_columns(&month).0[4].0, "5");
        let quarter: Vec<(String, f64)> = (0..90)
            .map(|i| (format!("2026-{:02}-01", 1 + i % 12), 1800.0))
            .collect();
        let (cols, weekly) = day_columns(&quarter);
        assert!(weekly);
        assert_eq!(cols.len(), 13);
        assert_eq!(cols[0], ("1 Jan".to_string(), 3.5, "Week of 2026-01-01".to_string()));
    }

    #[test]
    fn says_when_a_session_started() {
        let ms = parse_iso_ms("2026-12-14T18:30:00Z").unwrap();
        assert_eq!(session_when(ms, 0), "Mon 14 Dec, 18:30");
        assert_eq!(session_when(ms, 330), "Tue 15 Dec, 00:00");
    }
}
