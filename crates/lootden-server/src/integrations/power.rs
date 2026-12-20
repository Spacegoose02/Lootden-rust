//! Power use per gaming PC, from a smart plug that reports watts over MQTT (Shelly, Tasmota,
//! Zigbee2MQTT...). Readings are added up into watt-hours per PC per five minutes, so a play
//! session can be given the energy its PC used while it ran. Port of the TS
//! `integrations/power.ts`.

use std::collections::HashMap;
use std::sync::Mutex;

use rusqlite::{Connection, params};
use serde_json::Value;

use crate::family::{iso, parse_ms};

/// Readings further apart than this aren't joined up: the plug or the broker was away.
const MAX_GAP_MS: i64 = 5 * 60_000;
/// A reading older than this no longer counts as the PC's power draw.
const STALE_MS: i64 = 10 * 60_000;
/// Energy is kept in five-minute slots, so a play session gets close to what its PC really used.
const SLOT_MS: i64 = 5 * 60_000;

/// The slot a time falls in, as YYYY-MM-DDTHH:MM (UTC).
fn slot_of(t: i64) -> String {
    iso(t.div_euclid(SLOT_MS) * SLOT_MS).chars().take(16).collect()
}

/// Each PC's last reading.
#[derive(Default)]
pub struct PowerMeter {
    last: Mutex<HashMap<String, (i64, f64)>>,
}

impl PowerMeter {
    /// A reading from a PC's plug, taken at `now` (ms).
    pub fn record(&self, c: &Connection, device: &str, watts: f64, now: i64) -> rusqlite::Result<()> {
        if !watts.is_finite() || !(0.0..=5000.0).contains(&watts) {
            return Ok(());
        }
        let prev = self
            .last
            .lock()
            .expect("power readings")
            .insert(device.to_string(), (now, watts));
        let Some((at, w)) = prev else { return Ok(()) };
        if now <= at || now - at > MAX_GAP_MS {
            return Ok(());
        }
        // Average of the two readings over the time between them, split at slot boundaries.
        let avg = (w + watts) / 2.0;
        let mut from = at;
        while from < now {
            let next = now.min((from.div_euclid(SLOT_MS) + 1) * SLOT_MS);
            let wh = avg * (next - from) as f64 / 3_600_000.0;
            c.execute(
                "INSERT INTO pc_energy (device, hour, wh) VALUES (?, ?, ?) ON CONFLICT(device, hour) DO UPDATE SET wh = wh + excluded.wh",
                params![device, slot_of(from), wh],
            )?;
            from = next;
        }
        Ok(())
    }

    /// The PC's power draw right now, in watts; None when its plug hasn't reported lately.
    pub fn watts(&self, device: &str, now: i64) -> Option<f64> {
        self.last
            .lock()
            .expect("power readings")
            .get(device)
            .filter(|(at, _)| now - at < STALE_MS)
            .map(|(_, w)| *w)
    }
}

/// Watt-hours the PC used between two times, from the five-minute totals (slots partly inside
/// count in part).
pub fn between(
    c: &Connection,
    device: &str,
    start_iso: &str,
    end_iso: &str,
    now: i64,
) -> rusqlite::Result<Option<f64>> {
    let (Some(start), Some(end)) = (parse_ms(start_iso), parse_ms(end_iso)) else {
        return Ok(None);
    };
    if end <= start {
        return Ok(None);
    }
    let rows: Vec<(String, f64)> = c
        .prepare("SELECT hour, wh FROM pc_energy WHERE device = ? AND hour >= ? AND hour <= ?")?
        .query_map(params![device, slot_of(start), slot_of(end)], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut total = 0.0;
    for (hour, wh) in rows {
        let Some(s0) = parse_ms(&format!("{hour}:00.000Z")) else {
            continue;
        };
        let overlap = end.min(s0 + SLOT_MS) - start.max(s0);
        // Within a slot the energy is taken as spread evenly up to now (the current slot isn't over).
        let span = SLOT_MS.min(1.max(now.min(s0 + SLOT_MS) - s0));
        if overlap > 0 {
            total += wh * (overlap as f64 / span as f64).min(1.0);
        }
    }
    Ok(Some((total * 10.0).round() / 10.0))
}

/// kWh the PC used since a time (today, for Home Assistant's energy sensor).
pub fn kwh_since(c: &Connection, device: &str, since_iso: &str) -> rusqlite::Result<f64> {
    let since = parse_ms(since_iso).map(slot_of).unwrap_or_default();
    let wh: f64 = c.query_row(
        "SELECT COALESCE(SUM(wh), 0) AS wh FROM pc_energy WHERE device = ? AND hour >= ?",
        params![device, since],
        |r| r.get(0),
    )?;
    Ok((wh / 10.0).round() / 100.0)
}

/// Reads watts out of a plug's message: a bare number, or a JSON field such as power or ENERGY.Power.
pub fn read_watts(payload: &str, field: &str) -> Option<f64> {
    let text = payload.trim();
    let number = |s: &str| -> Option<f64> {
        let s = s.trim();
        if s.is_empty() {
            return Some(0.0);
        }
        s.parse::<f64>().ok().filter(|n| n.is_finite())
    };
    if field.is_empty() {
        return number(text);
    }
    let mut v: Option<Value> = Some(serde_json::from_str(text).ok()?);
    for part in field.split('.') {
        v = v.and_then(|v| v.get(part).cloned());
    }
    // `Number(v)`: a missing field is NaN, null is 0.
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => number(&s),
        Value::Null => Some(0.0),
        Value::Bool(b) => Some(f64::from(u8::from(b))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_readings_up_into_energy_per_slot_and_per_play_session() {
        let c = crate::db::open_in_memory().unwrap();
        let meter = PowerMeter::default();
        let mut t = parse_ms("2026-11-01T10:50:00Z").unwrap();
        // 300 W, read every five minutes from 10:50 to 11:10.
        for i in 0..5 {
            meter.record(&c, "Den PC", 300.0, t).unwrap();
            if i < 4 {
                t += 5 * 60_000;
            }
        }
        assert_eq!(meter.watts("Den PC", t), Some(300.0));
        // 300 W average for 20 minutes = 100 Wh.
        assert_eq!(kwh_since(&c, "Den PC", "2026-11-01T00:00:00Z").unwrap(), 0.1);
        t += 50 * 60_000;
        assert_eq!(
            between(&c, "Den PC", "2026-11-01T10:50:00Z", "2026-11-01T11:10:00Z", t).unwrap(),
            Some(100.0)
        );
        assert_eq!(
            between(&c, "Den PC", "2026-11-01T11:00:00Z", "2026-11-01T11:10:00Z", t).unwrap(),
            Some(50.0)
        );
        assert_eq!(meter.watts("Den PC", t), None, "stale after ten minutes");
        t += 60 * 60_000;
        meter.record(&c, "Den PC", 100.0, t).unwrap();
        assert_eq!(
            kwh_since(&c, "Den PC", "2026-11-01T00:00:00Z").unwrap(),
            0.1,
            "a long gap isn't joined up"
        );
        assert_eq!(read_watts("12.5", ""), Some(12.5));
        assert_eq!(read_watts(r#"{"ENERGY":{"Power":61}}"#, "ENERGY.Power"), Some(61.0));
        assert_eq!(read_watts("not json", "power"), None);
    }
}
