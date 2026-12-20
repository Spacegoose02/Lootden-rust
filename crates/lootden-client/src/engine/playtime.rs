//! Play time limits on the PC (TS `playtime.ts`): heads-ups as today's time or bedtime gets
//! close, time's up, and with a hard stop the game is closed after a minute to save. Also
//! today's allowance worked out offline from the last answer the server gave.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use lootden_shared::family::{Allowance, PlayLimits, ZonedParts, compute_allowance};
use serde::{Deserialize, Serialize};

/// The local date, time of day and weekday (0 = Sunday) of a moment (ms) in a time zone.
pub fn zoned_parts(ms: i64, tz: &str) -> ZonedParts {
    let zone = jiff::tz::db().get(tz).unwrap_or(jiff::tz::TimeZone::UTC);
    let t = jiff::Timestamp::from_millisecond(ms).unwrap_or_else(|_| jiff::Timestamp::now());
    let dt = t.to_zoned(zone).datetime();
    ZonedParts {
        date: format!("{:04}-{:02}-{:02}", dt.year(), dt.month(), dt.day()),
        seconds: i64::from(dt.hour()) * 3600 + i64::from(dt.minute()) * 60 + i64::from(dt.second()),
        weekday: dt.weekday().to_sunday_zero_offset() as u8,
    }
}

fn parse_ms(iso: &str) -> Option<i64> {
    iso.parse::<jiff::Timestamp>().ok().map(|t| t.as_millisecond())
}

/// What the server says about today, as the desktop app keeps it for when it's offline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptAllowance {
    pub allowance: Allowance,
    pub limits: PlayLimits,
    /// When it was fetched, ISO.
    pub at: String,
}

/// Play time recorded on this PC and not yet sent to the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPlay {
    pub seconds: i64,
    pub played_at: String,
}

/// Today's allowance while the server can't be reached: the last one kept, with play time
/// recorded since then added on. A new day starts from nothing, with no bonus time.
pub fn offline_allowance(kept: &KeptAllowance, pending: &[PendingPlay], now_ms: i64) -> Allowance {
    let tz = &kept.allowance.time_zone;
    let today = zoned_parts(now_ms, tz);
    let same_day = kept.allowance.date == today.date;
    let kept_at = parse_ms(&kept.at).unwrap_or(0);
    let since: i64 = pending
        .iter()
        .filter(|p| parse_ms(&p.played_at).is_some_and(|t| t > kept_at && zoned_parts(t, tz).date == today.date))
        .map(|p| p.seconds)
        .sum();
    let used = if same_day { kept.allowance.used_seconds } else { 0 } + since;
    let bonus = if same_day { kept.allowance.bonus_seconds } else { 0 };
    compute_allowance(&kept.limits, used, bonus, &today, tz, 0)
}

/// What the watcher says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayEvent {
    /// A heads-up: minutes left.
    Warn(i64),
    /// Time ran out (or it's bedtime); with a hard stop, the grace in seconds before closing.
    TimeUp(Option<i64>),
    /// Close the game (hard stop only).
    Stop,
}

/// Heads-ups at 10, 5 and 1 minute left.
const WARN_AT: [i64; 3] = [10, 5, 1];

/// The watcher's state, moved on by [`PlayWatch::check`] with the time now. [`watch_play_time`]
/// runs it on a timer; tests drive it by hand.
pub struct PlayWatch {
    started: i64,
    deadline: Option<f64>,
    hard_stop: bool,
    last_refresh: i64,
    refresh_every: i64,
    grace: i64,
    warned: HashSet<i64>,
    up_at: Option<i64>,
    stopped: bool,
    /// A refresh asked for at the last check, taken in at the next one (as TS's promise lands
    /// between timer ticks).
    pending: Option<Option<Allowance>>,
}

impl PlayWatch {
    /// `allowance`: today's when the game started. Times in ms.
    pub fn new(allowance: &Allowance, now: i64, refresh_seconds: i64, grace_seconds: i64) -> Self {
        let mut w = Self {
            started: now,
            deadline: None,
            hard_stop: allowance.hard_stop,
            last_refresh: now,
            refresh_every: refresh_seconds * 1000,
            grace: grace_seconds,
            warned: HashSet::new(),
            up_at: None,
            stopped: false,
            pending: None,
        };
        w.deadline = w.deadline_from(allowance, now);
        w
    }

    /// When play has to end: the allowance doesn't include the session still running.
    fn deadline_from(&self, a: &Allowance, at: i64) -> Option<f64> {
        let elapsed = (at - self.started) as f64 / 1000.0;
        // seconds_left with the running session taken off the remaining time (TS keeps fractions).
        let left = if a.bedtime_now {
            Some(0.0)
        } else {
            [
                a.remaining_seconds.map(|r| r as f64 - elapsed),
                a.bedtime_in_seconds.map(|b| b as f64),
            ]
            .into_iter()
            .flatten()
            .reduce(f64::min)
        };
        left.map(|l| at as f64 + l * 1000.0)
    }

    pub fn stop(&mut self) {
        self.stopped = true;
    }

    /// Checks the time; `refresh` asks the server again when due (None keeps the last answer).
    pub fn check(&mut self, t: i64, refresh: &mut dyn FnMut() -> Option<Allowance>) -> Vec<PlayEvent> {
        let mut out = Vec::new();
        if self.stopped {
            return out;
        }
        if let Some(answer) = self.pending.take().flatten() {
            let next = self.deadline_from(&answer, t);
            self.hard_stop = answer.hard_stop;
            // More time (bonus granted): the heads-ups start over.
            if let Some(d) = self.deadline
                && next.is_none_or(|n| n > d + 30_000.0)
            {
                self.warned.clear();
                self.up_at = None;
            }
            self.deadline = next;
        }
        if t - self.last_refresh >= self.refresh_every {
            self.last_refresh = t;
            self.pending = Some(refresh());
        }
        let Some(deadline) = self.deadline else { return out };
        let left = (deadline - t as f64) / 1000.0;
        if left > 0.0 {
            let due = WARN_AT
                .iter()
                .any(|m| left <= (*m * 60) as f64 && !self.warned.contains(m));
            if due {
                for m in WARN_AT {
                    if left <= (m * 60) as f64 {
                        self.warned.insert(m);
                    }
                }
                out.push(PlayEvent::Warn(((left / 60.0).ceil() as i64).max(1)));
            }
            return out;
        }
        match self.up_at {
            None => {
                self.up_at = Some(t);
                out.push(PlayEvent::TimeUp(self.hard_stop.then_some(self.grace)));
            }
            Some(up) if self.hard_stop && t - up >= self.grace * 1000 => {
                self.stopped = true;
                out.push(PlayEvent::Stop);
            }
            _ => {}
        }
        out
    }
}

/// `GET /api/me/allowance`: today's play time for the person this token belongs to. None on
/// servers from before limits, and for the service token.
pub async fn fetch_allowance(client: &crate::Client) -> Option<Allowance> {
    let res = client.get_url(&client.join("/api/me/allowance")).send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json().await.ok()
}

pub type Refresh = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<Allowance>> + Send>> + Send + Sync>;

/// Watches a running game against today's play time and bedtime, checking every 20 s and asking
/// the server again every 2 minutes. Answers a handle; dropping or aborting it stops watching.
pub fn watch_play_time(
    allowance: Allowance,
    refresh: Refresh,
    on_event: Arc<dyn Fn(PlayEvent) + Send + Sync>,
) -> tokio::task::JoinHandle<()> {
    let now = || jiff::Timestamp::now().as_millisecond();
    tokio::spawn(async move {
        let mut w = PlayWatch::new(&allowance, now(), 120, 60);
        let mut latest: Option<Allowance> = None;
        let mut every = tokio::time::interval(Duration::from_secs(20));
        loop {
            every.tick().await;
            // Ask ahead of the check, so the answer is there when the check wants it.
            if now() - w.last_refresh >= w.refresh_every {
                latest = refresh().await;
            }
            let events = w.check(now(), &mut || latest.take());
            for e in events {
                let stop = e == PlayEvent::Stop;
                on_event(e);
                if stop {
                    return;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lootden_shared::family::clean_limits;
    use serde_json::json;

    fn ms(iso: &str) -> i64 {
        parse_ms(iso).unwrap()
    }

    fn at(limits: &PlayLimits, used: i64, bonus: i64, now: i64) -> Allowance {
        compute_allowance(limits, used, bonus, &zoned_parts(now, "UTC"), "UTC", 0)
    }

    /// Runs the watcher for `seconds`, a check each 20 s, as TS's fake clock does.
    fn advance(
        w: &mut PlayWatch,
        t: &mut i64,
        seconds: i64,
        events: &mut Vec<String>,
        refresh: &mut dyn FnMut(i64) -> Option<Allowance>,
    ) {
        let mut s = 0;
        while s < seconds {
            *t += 20_000;
            let now = *t;
            for e in w.check(now, &mut || refresh(now)) {
                events.push(match e {
                    PlayEvent::Warn(m) => format!("warn {m}"),
                    PlayEvent::TimeUp(g) => format!("up {}", g.map(|x| x.to_string()).unwrap_or("null".into())),
                    PlayEvent::Stop => "stop".into(),
                });
            }
            s += 20;
        }
    }

    fn first(w: &mut PlayWatch, t: i64, events: &mut Vec<String>) {
        for e in w.check(t, &mut || None) {
            if let PlayEvent::Warn(m) = e {
                events.push(format!("warn {m}"));
            }
        }
    }

    #[test]
    fn warns_at_10_5_and_1_minute_then_closes_the_game_a_minute_after_times_up() {
        let limits = clean_limits(&json!({ "weekdayMinutes": 60, "hardStop": true }));
        let mut t = ms("2026-10-28T17:00:00Z");
        let mut w = PlayWatch::new(&at(&limits, 45 * 60, 0, t), t, 120, 60);
        let mut events = Vec::new();
        first(&mut w, t, &mut events);
        advance(&mut w, &mut t, 15 * 60, &mut events, &mut |_| None);
        assert_eq!(events, ["warn 10", "warn 5", "warn 1", "up 60"]);
        advance(&mut w, &mut t, 60, &mut events, &mut |_| None);
        assert_eq!(events[4..], ["stop"]);
    }

    #[test]
    fn starts_over_when_bonus_time_arrives_mid_game_and_only_warns_without_a_hard_stop() {
        let limits = clean_limits(&json!({ "weekdayMinutes": 60, "hardStop": true }));
        let start = ms("2026-10-28T17:00:00Z");
        let mut t = start;
        let mut a = at(&limits, 55 * 60, 0, start);
        a.hard_stop = false;
        let mut w = PlayWatch::new(&a, t, 60, 60);
        let mut events = Vec::new();
        first(&mut w, t, &mut events);
        assert_eq!(events, ["warn 5"]);
        // 30 bonus minutes are granted (the server still counts 55 minutes: the session runs on).
        let mut answer = at(&limits, 55 * 60, 30 * 60, start);
        answer.hard_stop = false;
        let mut refresh = |_| Some(answer.clone());
        advance(&mut w, &mut t, 120, &mut events, &mut refresh);
        assert_eq!(events, ["warn 5"], "about 33 minutes left now");
        advance(&mut w, &mut t, 25 * 60, &mut events, &mut refresh);
        assert_eq!(events, ["warn 5", "warn 10"]);
        advance(&mut w, &mut t, 10 * 60, &mut events, &mut refresh);
        assert_eq!(
            events.iter().filter(|e| e.starts_with("up")).collect::<Vec<_>>(),
            ["up null"]
        );
        assert!(!events.contains(&"stop".to_string()));
    }

    #[test]
    fn closes_the_game_at_bedtime_even_after_asking_the_server_again() {
        let bedtime = clean_limits(&json!({ "bedtime": { "from": "21:00", "to": "07:00" }, "hardStop": true }));
        let mut t = ms("2026-10-28T20:50:00Z");
        let mut w = PlayWatch::new(&at(&bedtime, 0, 0, t), t, 120, 60);
        let mut events = Vec::new();
        first(&mut w, t, &mut events);
        advance(&mut w, &mut t, 15 * 60, &mut events, &mut |now| {
            Some(at(&bedtime, 0, 0, now))
        });
        assert_eq!(events, ["warn 10", "warn 5", "warn 1", "up 60", "stop"]);
    }

    #[test]
    fn works_out_todays_time_offline_from_the_last_answer_and_play_since() {
        let limits = clean_limits(&json!({ "weekdayMinutes": 60, "hardStop": true }));
        let kept = KeptAllowance {
            allowance: at(&limits, 30 * 60, 0, ms("2026-10-28T17:00:00Z")),
            limits,
            at: "2026-10-28T17:00:00.000Z".into(),
        };
        let pending = [
            PendingPlay {
                seconds: 600,
                played_at: "2026-10-28T17:30:00.000Z".into(),
            },
            PendingPlay {
                seconds: 900,
                played_at: "2026-10-28T16:00:00.000Z".into(),
            },
        ];
        assert_eq!(
            offline_allowance(&kept, &pending, ms("2026-10-28T18:00:00Z")).remaining_seconds,
            Some(20 * 60),
            "play before the answer is already in it"
        );
        assert_eq!(
            offline_allowance(&kept, &pending, ms("2026-10-29T10:00:00Z")).remaining_seconds,
            Some(60 * 60),
            "a new day starts over"
        );
    }
}
