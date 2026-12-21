//! Admins' play time settings (components/PlayTime.tsx): per profile limits, bedtime, pausing
//! and bonus time (`PlayLimitsEditor`, opened from Profiles), and the household's time zone and
//! separate saves (`FamilySettingsCard`, under Settings, Library).

use dioxus::prelude::*;
use lootden_client::Client;
use serde_json::{Value, json};

use crate::Select;
use crate::pages::playtime::format_minutes;
use crate::pages::settings::Say;
use crate::settings_ui::{Card, Field, Toggle};

/// The daily limits to pick from; blank is no limit.
const DAY_OPTIONS: [i64; 7] = [30, 45, 60, 90, 120, 180, 240];

fn day_options() -> Vec<(String, String)> {
    let mut o = vec![(String::new(), "No limit".to_string())];
    o.extend(DAY_OPTIONS.iter().map(|m| (m.to_string(), format_minutes(m * 60))));
    o
}

/// The limits with bedtime starting at `from`; a blank start clears bedtime.
fn with_bedtime_from(l: &Value, from: &str) -> Value {
    let mut next = l.clone();
    next["bedtime"] = if from.is_empty() {
        Value::Null
    } else {
        let to = l["bedtime"]["to"].as_str().unwrap_or("07:00");
        json!({ "from": from, "to": to })
    };
    next
}

/// The limits with bedtime ending at `to` (07:00 when blank); nothing without a start.
fn with_bedtime_to(l: &Value, to: &str) -> Value {
    let mut next = l.clone();
    if l["bedtime"].is_object() {
        next["bedtime"]["to"] = json!(if to.is_empty() { "07:00" } else { to });
    } else {
        next["bedtime"] = Value::Null;
    }
    next
}

/// "Today: 40 min played, 20 min left (with 15 min bonus)."
fn today_line(a: &Value) -> String {
    let n = |k: &str| a[k].as_i64().unwrap_or(0);
    let mut s = format!("Today: {} played", format_minutes(n("usedSeconds")));
    if !a["allowedSeconds"].is_null() {
        s += &format!(", {} left", format_minutes(n("remainingSeconds")));
    }
    if n("bonusSeconds") != 0 {
        s += &format!(" (with {} bonus)", format_minutes(n("bonusSeconds")));
    }
    s + "."
}

/// Admins, per profile: daily minutes on school days and weekends, bedtime, closing the game,
/// pausing, and bonus time now.
#[component]
pub fn PlayLimitsEditor(user_id: i64, name: String, say: Say) -> Element {
    let client = use_context::<Client>();
    let mut limits = use_signal(|| None::<Value>);
    let mut allowance = use_signal(|| None::<Value>);
    let mut busy = use_signal(|| false);
    let mut paused = use_signal(|| false);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                match client.get_json(&format!("/api/users/{user_id}/limits")).await {
                    Ok(r) => {
                        limits.set(Some(r["limits"].clone()));
                        allowance.set(Some(r["allowance"].clone()));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                if let Ok(ids) = client.get_json("/api/family/paused").await {
                    paused.set(
                        ids.as_array()
                            .is_some_and(|a| a.iter().any(|i| i.as_i64() == Some(user_id))),
                    );
                }
            });
        }
    });
    let save = use_callback({
        let client = client.clone();
        move |next: Value| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                match client
                    .send_json("PUT", &format!("/api/users/{user_id}/limits"), Some(&next))
                    .await
                {
                    Ok(r) => {
                        limits.set(Some(r["limits"].clone()));
                        allowance.set(Some(r["allowance"].clone()));
                        say.call(("Saved".into(), false));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
                busy.set(false);
            });
        }
    });
    let pause = use_callback({
        let (client, name) = (client.clone(), name.clone());
        move |on: bool| {
            let (client, name) = (client.clone(), name.clone());
            spawn(async move {
                match client
                    .send_json(
                        "PUT",
                        &format!("/api/users/{user_id}/paused"),
                        Some(&json!({ "paused": on })),
                    )
                    .await
                {
                    Ok(r) => {
                        paused.set(r["paused"].as_bool().unwrap_or(on));
                        say.call((
                            if on {
                                format!("Paused {name}'s games")
                            } else {
                                format!("{name} can play again")
                            },
                            false,
                        ));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let give = use_callback({
        let (client, name) = (client.clone(), name.clone());
        move |m: i64| {
            let (client, name) = (client.clone(), name.clone());
            spawn(async move {
                match client
                    .send_json(
                        "POST",
                        &format!("/api/users/{user_id}/bonus"),
                        Some(&json!({ "minutes": m })),
                    )
                    .await
                {
                    Ok(r) => {
                        allowance.set(Some(r["allowance"].clone()));
                        say.call((format!("Gave {name} {m} more minutes today"), false));
                    }
                    Err(e) => say.call((e.message(), true)),
                }
            });
        }
    });
    let Some(l) = limits.read().clone() else {
        return rsx! { p { class: "muted small browser-rules", "Loading…" } };
    };
    let b = *busy.read();
    let a = allowance.read().clone().unwrap_or(Value::Null);
    let minutes = |key: &'static str, label: &'static str| {
        let l = l.clone();
        rsx! {
            Field { label,
                Select {
                    value: l[key].as_i64().map(|m| m.to_string()).unwrap_or_default(),
                    disabled: b,
                    options: day_options(),
                    onchange: move |v: String| {
                        let mut next = l.clone();
                        next[key] = v.parse::<i64>().map(Value::from).unwrap_or(Value::Null);
                        save.call(next);
                    },
                }
            }
        }
    };
    let from = l["bedtime"]["from"].as_str().unwrap_or_default().to_string();
    let to = l["bedtime"]["to"].as_str().unwrap_or_default().to_string();
    let no_bedtime = !l["bedtime"].is_object();
    let (l1, l2, l3) = (l.clone(), l.clone(), l.clone());
    rsx! {
        div { class: "browser-rules play-limits",
            div { class: "inline wrap",
                {minutes("weekdayMinutes", "Monday to Friday")}
                {minutes("weekendMinutes", "Weekends")}
                Field { label: "Bedtime", hint: "No games between these times",
                    span { class: "inline",
                        input {
                            r#type: "time",
                            value: "{from}",
                            disabled: b,
                            aria_label: "Bedtime starts",
                            onchange: move |e| save.call(with_bedtime_from(&l1, &e.value())),
                        }
                        span { class: "muted", "to" }
                        input {
                            r#type: "time",
                            value: "{to}",
                            disabled: b || no_bedtime,
                            aria_label: "Bedtime ends",
                            onchange: move |e| save.call(with_bedtime_to(&l2, &e.value())),
                        }
                    }
                }
            }
            Toggle {
                checked: l["hardStop"] == true,
                disabled: b,
                onchange: move |v: bool| {
                    let mut next = l3.clone();
                    next["hardStop"] = json!(v);
                    save.call(next);
                },
                label: "Close the game when time's up",
                hint: "The LootDen app gives heads-ups at 10, 5 and 1 minute, then a minute to save. Off: only the heads-ups. Emulated games and other stores' games only get the heads-ups.",
            }
            Toggle {
                checked: *paused.read(),
                onchange: move |v: bool| pause.call(v),
                label: "⏸ Pause games now",
                hint: "Closes what's running and keeps games closed until you switch this off (Home Assistant has the same switch).",
            }
            if a["limited"] == true {
                p { class: "muted small",
                    "{today_line(&a)} "
                    span { class: "inline",
                        "Give bonus time:"
                        for m in [15i64, 30, 60] {
                            button { key: "{m}", r#type: "button", class: "ghost small", onclick: move |_| give.call(m), "+{m} min" }
                        }
                    }
                }
            }
        }
    }
}

/// The browser's own time zone, to offer as the household's.
#[cfg(feature = "web")]
fn browser_time_zone() -> Option<String> {
    let f = js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new());
    js_sys::Reflect::get(&f.resolved_options(), &"timeZone".into())
        .ok()
        .and_then(|v| v.as_string())
}

/// The desktop app has no Intl to ask, so it offers none.
#[cfg(not(feature = "web"))]
fn browser_time_zone() -> Option<String> {
    None
}

/// Admins: the household's time zone (days, weeks, bedtimes) and save slots on shared PCs.
#[component]
pub fn FamilySettingsCard(say: Say) -> Element {
    let client = use_context::<Client>();
    let mut s = use_signal(|| None::<Value>);
    let mut tz = use_signal(String::new);
    use_hook({
        let client = client.clone();
        move || {
            spawn(async move {
                if let Ok(x) = client.get_json("/api/family/settings").await {
                    tz.set(x["timeZone"].as_str().unwrap_or_default().to_string());
                    s.set(Some(x));
                }
            });
        }
    });
    let save = use_callback(move |patch: Value| {
        let client = client.clone();
        spawn(async move {
            match client.send_json("PUT", "/api/family/settings", Some(&patch)).await {
                Ok(x) => {
                    tz.set(x["timeZone"].as_str().unwrap_or_default().to_string());
                    s.set(Some(x));
                    say.call(("Saved".into(), false));
                }
                Err(e) => say.call((e.message(), true)),
            }
        });
    });
    let Some(v) = s.read().clone() else {
        return rsx! {};
    };
    let effective = v["effectiveTimeZone"].as_str().unwrap_or_default().to_string();
    let server_tz = if v["timeZone"].as_str().unwrap_or_default().is_empty() {
        " (the server's)"
    } else {
        ""
    };
    let offer = browser_time_zone().filter(|b| !b.is_empty() && *b != effective);
    rsx! {
        Card {
            title: "Family",
            description: "Play time limits and bedtimes are set per profile (Play time, under Profiles). Days, weeks and bedtimes follow this time zone.",
            form {
                class: "inline wrap",
                onsubmit: move |e| {
                    e.prevent_default();
                    let t = tz.read().clone();
                    save.call(json!({ "timeZone": t }));
                },
                Field { label: "Household time zone", hint: format!("In use: {effective}{server_tz}"),
                    input { value: "{tz}", placeholder: "{effective}", oninput: move |e| tz.set(e.value()) }
                }
                button { r#type: "submit", "Save" }
                if let Some(btz) = offer {
                    button {
                        r#type: "button",
                        class: "ghost",
                        onclick: {
                            let btz = btz.clone();
                            move |_| save.call(json!({ "timeZone": btz }))
                        },
                        "Use {btz}"
                    }
                }
            }
            Toggle {
                checked: v["separateSaves"] == true,
                onchange: move |x: bool| save.call(json!({ "separateSaves": x })),
                label: "Separate saves for each profile on shared PCs",
                hint: "Before a game starts, the LootDen app puts the last player's saves aside and brings back yours (games with a save location set). Nobody plays over anyone else's progress.",
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_choices() {
        assert_eq!(day_options()[0], (String::new(), "No limit".to_string()));
        assert_eq!(day_options()[3].1, "1 h");
    }

    #[test]
    fn bedtime_edits() {
        let l = json!({ "bedtime": null, "hardStop": true });
        let set = with_bedtime_from(&l, "20:30");
        assert_eq!(set["bedtime"], json!({ "from": "20:30", "to": "07:00" }));
        assert_eq!(with_bedtime_to(&set, "06:30")["bedtime"]["to"], "06:30");
        assert_eq!(with_bedtime_to(&set, "")["bedtime"]["to"], "07:00");
        assert_eq!(with_bedtime_from(&set, "")["bedtime"], Value::Null);
        assert_eq!(with_bedtime_to(&l, "06:00")["bedtime"], Value::Null);
        assert_eq!(set["hardStop"], true);
    }

    #[test]
    fn today_in_words() {
        let a = json!({ "usedSeconds": 2400, "allowedSeconds": 3600, "remainingSeconds": 1200, "bonusSeconds": 900 });
        assert_eq!(today_line(&a), "Today: 40 min played, 20 min left (with 15 min bonus).");
        let a = json!({ "usedSeconds": 60, "allowedSeconds": null, "bonusSeconds": 0 });
        assert_eq!(today_line(&a), "Today: 1 min played.");
    }
}
