//! Play time today (components/PlayTime.tsx `PlayTimeCard`): for someone with limits, how much
//! is left, a ring that empties as it runs out, and a way to ask a grown-up for more. Shown on
//! Home, Profile and Requests. The admin side (answering asks) is in `requests`.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::family::{Allowance, TimeRequest, seconds_left};
use serde_json::{Value, json};

/// "1 h 20 min", "45 min" (api.ts `formatMinutes`): for play time left and limits.
pub fn format_minutes(seconds: i64) -> String {
    let m = (seconds.max(0) as f64 / 60.0).round() as i64;
    if m < 60 {
        format!("{m} min")
    } else if m % 60 != 0 {
        format!("{} h {} min", m / 60, m % 60)
    } else {
        format!("{} h", m / 60)
    }
}

/// The ring's tone and how full it is: out, low (under 15% left) or ok.
fn ring(a: &Allowance) -> (&'static str, f64) {
    let total = a.allowed_seconds.unwrap_or(0);
    let left = a.remaining_seconds.unwrap_or(0);
    let share = if total > 0 {
        (left as f64 / total as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let tone = if !a.can_play {
        "out"
    } else if share < 0.15 {
        "low"
    } else {
        "ok"
    };
    (tone, share)
}

/// The line under the heading: played, bonus and bedtime.
fn summary(a: &Allowance) -> String {
    [
        Some(match a.allowed_seconds {
            Some(allowed) => format!(
                "{} of {} played",
                format_minutes(a.used_seconds),
                format_minutes(allowed)
            ),
            None => format!("{} played", format_minutes(a.used_seconds)),
        }),
        (a.bonus_seconds != 0).then(|| format!("includes {} bonus", format_minutes(a.bonus_seconds))),
        a.bedtime.as_ref().map(|b| format!("bedtime {} to {}", b.from, b.to)),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

/// Today's play time for someone with limits, and a way to ask for more. Nothing when there
/// are no limits.
#[component]
pub fn PlayTimeCard(#[props(default)] compact: bool) -> Element {
    let client = use_context::<Client>();
    let mut reload = use_signal(|| 0u32);
    let data = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            let _ = reload();
            async move {
                let a = client.send_as::<Allowance>("GET", "/api/me/allowance", None).await.ok();
                let mine = client
                    .send_as::<Vec<TimeRequest>>("GET", "/api/time-requests", None)
                    .await
                    .unwrap_or_default();
                (a, mine)
            }
        }
    });
    // The time left goes down while games run, so look again every minute (TS usePolling).
    use_future(move || async move {
        loop {
            crate::sleep(60_000).await;
            reload += 1;
        }
    });
    let mut asking = use_signal(|| false);
    let mut minutes = use_signal(|| 15i64);
    let mut note = use_signal(String::new);
    let mut error = use_signal(String::new);
    let ask = {
        let client = client.clone();
        move || {
            let client = client.clone();
            let n = note.read().trim().to_string();
            let body = json!({ "minutes": *minutes.read(), "note": if n.is_empty() { Value::Null } else { Value::String(n) } });
            spawn(async move {
                error.set(String::new());
                match client.send_json("POST", "/api/time-requests", Some(&body)).await {
                    Ok(_) => {
                        asking.set(false);
                        note.set(String::new());
                        reload += 1;
                    }
                    Err(e) => error.set(e.message()),
                }
            });
        }
    };
    let Some((Some(a), mine)) = data.read().clone() else {
        return rsx! {};
    };
    if !a.limited {
        return rsx! {};
    }
    let pending = mine.iter().find(|r| r.state == "pending" && r.date == a.date).cloned();
    let left = seconds_left(&a);
    let heading = if !a.can_play {
        if a.bedtime_now {
            "Bedtime 🌙".to_string()
        } else {
            "Time's up!".to_string()
        }
    } else if let Some(l) = left {
        format!("{} left", format_minutes(l))
    } else {
        "Play on!".to_string()
    };
    let class = format!(
        "panel playtime-card{}{}",
        if compact { " compact" } else { "" },
        if a.can_play { "" } else { " is-out" }
    );
    let (tone, share) = ring(&a);
    let m = *minutes.read();
    rsx! {
        section { class: "{class}", aria_label: "Play time today", "data-nav-zone": "",
            if a.allowed_seconds.is_some() {
                svg {
                    class: "time-ring time-ring-{tone}",
                    view_box: "0 0 42 42",
                    width: "92",
                    height: "92",
                    "aria-hidden": "true",
                    circle { cx: "21", cy: "21", r: "17", class: "time-ring-track" }
                    circle {
                        cx: "21",
                        cy: "21",
                        r: "17",
                        class: "time-ring-fill",
                        stroke_dasharray: "{share * 106.8} 106.8",
                        transform: "rotate(-90 21 21)",
                    }
                }
            } else {
                span { class: "playtime-moon", aria_hidden: "true", if a.bedtime_now { "🌙" } else { "🕹️" } }
            }
            div { class: "playtime-main",
                p { class: "eyebrow", "Play time today" }
                h2 { "{heading}" }
                p { class: "muted small", "{summary(&a)}" }
                if !a.can_play {
                    if let Some(r) = a.reason.clone() {
                        p { class: "small", "{r}" }
                    }
                }
                if let Some(p) = pending {
                    p { class: "notice small", "Asked for {p.minutes} more minutes. Waiting for a grown-up…" }
                } else if a.bedtime_now {
                } else if *asking.read() {
                    form {
                        class: "inline wrap",
                        onsubmit: {
                            let ask = ask.clone();
                            move |e: FormEvent| {
                                e.prevent_default();
                                ask();
                            }
                        },
                        div { class: "segmented", role: "radiogroup", aria_label: "How many minutes",
                            for n in [15i64, 30, 60] {
                                button {
                                    key: "{n}",
                                    r#type: "button",
                                    role: "radio",
                                    aria_checked: m == n,
                                    class: if m == n { "active" },
                                    onclick: move |_| minutes.set(n),
                                    "+{n} min"
                                }
                            }
                        }
                        input {
                            placeholder: "Why? (optional)",
                            value: "{note}",
                            aria_label: "Why",
                            maxlength: 200,
                            oninput: move |e| note.set(e.value()),
                        }
                        button { class: "primary", "Ask" }
                        button { r#type: "button", class: "ghost", onclick: move |_| asking.set(false), "Cancel" }
                    }
                } else {
                    button { class: "secondary small", onclick: move |_| asking.set(true), "⏱️ Ask for more time" }
                }
                if !error.read().is_empty() {
                    p { class: "error small", "{error}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_read_like_the_web_app() {
        assert_eq!(format_minutes(45 * 60), "45 min");
        assert_eq!(format_minutes(80 * 60), "1 h 20 min");
        assert_eq!(format_minutes(120 * 60), "2 h");
        assert_eq!(format_minutes(-30), "0 min");
        assert_eq!(format_minutes(89), "1 min");
    }

    fn allowance() -> Allowance {
        serde_json::from_value(json!({
            "limited": true, "date": "2026-12-21", "timeZone": "UTC", "usedSeconds": 1800,
            "bonusSeconds": 900, "allowedSeconds": 3600, "remainingSeconds": 1800,
            "bedtime": { "from": "21:00", "to": "07:00" }, "bedtimeNow": false,
            "bedtimeInSeconds": null, "hardStop": false, "canPlay": true, "reason": null
        }))
        .unwrap()
    }

    #[test]
    fn ring_and_summary() {
        let mut a = allowance();
        assert_eq!(ring(&a), ("ok", 0.5));
        assert_eq!(
            summary(&a),
            "30 min of 1 h played · includes 15 min bonus · bedtime 21:00 to 07:00"
        );
        a.remaining_seconds = Some(300);
        assert_eq!(ring(&a).0, "low");
        a.can_play = false;
        assert_eq!(ring(&a).0, "out");
    }
}
