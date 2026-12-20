//! Wishlist prices from IsThereAnyDeal (free API key from isthereanydeal.com/apps/my): the
//! cheapest shop right now, the lowest price ever, and an alert when one goes on sale. Port of
//! the TS `integrations/prices.ts`.

use std::collections::HashMap;
use std::time::Duration;

use lootden_shared::integrations::{PriceSettings, WishPrice};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::alerts::AlertMeta;
use crate::metadata::http::Req;
use crate::scanner::now;
use crate::{AppError, AppState};

const KEY: &str = "prices";
const API: &str = "https://api.isthereanydeal.com";
const MASK: &str = "********";

/// Rounds money to cents so float noise never re-sends an alert.
fn cents(n: Option<f64>) -> Option<f64> {
    n.filter(|n| n.is_finite()).map(|n| (n * 100.0).round() / 100.0)
}

/// A price and what it is measured against.
#[derive(Debug, Clone, Copy)]
pub struct Deal {
    pub price: Option<f64>,
    pub cut: i64,
    pub low: Option<f64>,
    pub target: Option<f64>,
}

/// Whether a price is worth an alert: at or under the target, at the lowest ever, or far enough off.
pub fn deal_worth_alert(p: Deal, min_cut: i64, at_low: bool) -> bool {
    let Some(price) = p.price else { return false };
    if p.target.is_some_and(|t| price <= t) {
        return true;
    }
    if at_low && p.cut > 0 && p.low.is_some_and(|l| price <= l) {
        return true;
    }
    min_cut > 0 && p.cut >= min_cut
}

/// `Intl.NumberFormat("en", { style: "currency" })` for the currencies IsThereAnyDeal uses.
pub fn money(amount: f64, currency: &str) -> String {
    let symbol = match currency {
        "USD" => "$",
        "GBP" => "£",
        "EUR" => "€",
        "JPY" => "¥",
        "CAD" => "CA$",
        "AUD" => "A$",
        "NZD" => "NZ$",
        "BRL" => "R$",
        "MXN" => "MX$",
        "INR" => "₹",
        "CNY" => "CN¥",
        "KRW" => "₩",
        "ILS" => "₪",
        "TWD" => "NT$",
        "HKD" => "HK$",
        "PHP" => "₱",
        "VND" => "₫",
        _ => "",
    };
    let digits = if matches!(currency, "JPY" | "KRW" | "VND") {
        0
    } else {
        2
    };
    let abs = format!("{:.*}", digits, amount.abs());
    let (int, frac) = abs.split_once('.').map_or((abs.as_str(), None), |(i, f)| (i, Some(f)));
    let mut grouped = String::new();
    for (i, ch) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    if let Some(f) = frac {
        grouped = format!("{grouped}.{f}");
    }
    let sign = if amount < 0.0 { "-" } else { "" };
    if symbol.is_empty() {
        format!("{sign}{currency}\u{a0}{grouped}")
    } else {
        format!("{sign}{symbol}{grouped}")
    }
}

pub fn settings(c: &Connection) -> rusqlite::Result<PriceSettings> {
    let raw: Option<String> = c
        .query_row("SELECT value FROM settings WHERE key = ?", [KEY], |r| r.get(0))
        .optional()?;
    let v: Value = raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or(Value::Null);
    let d = PriceSettings::default();
    Ok(PriceSettings {
        api_key: v["apiKey"].as_str().map_or(d.api_key, String::from),
        country: v["country"].as_str().map_or(d.country, String::from),
        min_cut: v["minCut"].as_f64().map_or(d.min_cut, |n| n as i64),
        at_low: v["atLow"].as_bool().unwrap_or(d.at_low),
    })
}

/// What the page sees: the key masked.
pub fn view(c: &Connection) -> rusqlite::Result<Value> {
    let s = settings(c)?;
    let has_key = !s.api_key.is_empty();
    Ok(json!({
        "apiKey": if has_key { MASK } else { "" },
        "country": s.country,
        "minCut": s.min_cut,
        "atLow": s.at_low,
        "hasKey": has_key,
    }))
}

/// `Number(x) || 0` for a JSON value.
fn number(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) if s.trim().is_empty() => 0.0,
        Value::String(s) => s.trim().parse().unwrap_or(0.0),
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Null => 0.0,
        _ => 0.0,
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

pub fn save_settings(c: &Connection, patch: &Value) -> rusqlite::Result<()> {
    let cur = settings(c)?;
    let has = |k: &str| patch.get(k).is_some();
    let api_key = if !has("apiKey") || patch["apiKey"] == MASK {
        cur.api_key.clone()
    } else {
        js_string(&patch["apiKey"]).trim().chars().take(100).collect()
    };
    let country = if !has("country") {
        cur.country.clone()
    } else {
        let s = js_string(&patch["country"]);
        if s.len() == 2 && s.chars().all(|c| c.is_ascii_alphabetic()) {
            s.to_ascii_uppercase()
        } else {
            cur.country.clone()
        }
    };
    let min_cut = if !has("minCut") {
        cur.min_cut
    } else {
        let n = number(&patch["minCut"]);
        (if n.is_nan() { 0.0 } else { n }).round().clamp(0.0, 99.0) as i64
    };
    let at_low = if !has("atLow") {
        cur.at_low
    } else {
        truthy(&patch["atLow"])
    };
    if country != cur.country {
        c.execute(
            "UPDATE wish_prices SET price = NULL, regular = NULL, low = NULL, alerted = NULL",
            [],
        )?;
    }
    let next = json!({ "apiKey": api_key, "country": country, "minCut": min_cut, "atLow": at_low });
    c.execute(
        "INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![KEY, next.to_string()],
    )?;
    Ok(())
}

pub fn list(c: &Connection) -> rusqlite::Result<Vec<WishPrice>> {
    let mut st = c.prepare("SELECT * FROM wish_prices")?;
    st.query_map([], |r| {
        let slug: Option<String> = r.get("itad_slug")?;
        Ok(WishPrice {
            wish_id: r.get("wish_id")?,
            price: r.get("price")?,
            regular: r.get("regular")?,
            cut: r.get("cut")?,
            shop: r.get("shop")?,
            url: r.get("url")?,
            currency: r.get("currency")?,
            low: r.get("low")?,
            target: r.get("target")?,
            itad_url: slug.map(|s| {
                let s: String = url::form_urlencoded::byte_serialize(s.as_bytes()).collect();
                format!("https://isthereanydeal.com/game/{}/info/", s.replace('+', "%20"))
            }),
            checked_at: r.get("checked_at")?,
            error: r.get("error")?,
        })
    })?
    .collect()
}

/// The prices state every price route answers with.
pub fn state(c: &Connection, admin: bool) -> rusqlite::Result<Value> {
    let v = view(c)?;
    let has_key = v["hasKey"] == true;
    Ok(json!({
        "enabled": has_key,
        "settings": if admin { v.clone() } else { Value::Null },
        "country": v["country"],
        "prices": if has_key { serde_json::to_value(list(c)?).unwrap_or_default() } else { json!([]) },
    }))
}

pub fn set_target(
    c: &Connection,
    lib: &crate::library::Library,
    wish_id: i64,
    target: Option<f64>,
) -> Result<(), AppError> {
    if !crate::wishlist::list(c, lib)?.iter().any(|w| w.id == wish_id) {
        return Err(AppError::BadRequest("That game isn't on the wishlist".into()));
    }
    let t = target
        .filter(|t| t.is_finite() && *t > 0.0)
        .and_then(|t| cents(Some(t)));
    c.execute(
        "INSERT INTO wish_prices (wish_id, target) VALUES (?, ?) ON CONFLICT(wish_id) DO UPDATE SET target = excluded.target, alerted = NULL",
        params![wish_id, t],
    )?;
    Ok(())
}

async fn call(state: &AppState, key: &str, path_and_query: &str, body: Option<Value>) -> Result<Value, String> {
    let sep = if path_and_query.contains('?') { '&' } else { '?' };
    let k: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
    let url = format!("{API}{path_and_query}{sep}key={k}");
    let req = match body {
        Some(b) => Req::post(url, b.to_string()),
        None => Req::get(url),
    }
    .header("Content-Type", "application/json")
    .timeout(Duration::from_secs(20));
    let res = state.metadata.fetch.fetch(req).await?;
    if res.status == 401 || res.status == 403 {
        return Err("IsThereAnyDeal refused the API key".into());
    }
    if !res.ok() {
        return Err(format!("IsThereAnyDeal answered {}", res.status));
    }
    serde_json::from_slice(&res.body).map_err(|e| e.to_string())
}

fn encode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

/// IsThereAnyDeal's id for a game: by Steam app id when known, else by title.
async fn lookup(
    state: &AppState,
    key: &str,
    title: &str,
    steam_app_id: Option<i64>,
) -> Result<Option<(String, Option<String>)>, String> {
    let q = match steam_app_id {
        Some(id) => format!("appid={id}"),
        None => format!("title={}", encode(title)),
    };
    let mut b = call(state, key, &format!("/games/lookup/v1?{q}"), None).await?;
    if b["found"] != true && steam_app_id.is_some() {
        b = call(state, key, &format!("/games/lookup/v1?title={}", encode(title)), None).await?;
    }
    Ok(match b["game"]["id"].as_str() {
        Some(id) if b["found"] == true && !id.is_empty() => {
            Some((id.to_string(), b["game"]["slug"].as_str().map(String::from)))
        }
        _ => None,
    })
}

/// Checks every wishlist game's price and sends alerts. Returns how many were checked and how
/// many are on sale.
pub async fn check(state: &AppState) -> Result<(usize, usize), String> {
    let (s, items, known) = state
        .with_db(|c, lib| {
            let s = settings(c)?;
            let items: Vec<_> = crate::wishlist::list(c, lib)?
                .into_iter()
                .filter(|w| w.library_id.is_none())
                .collect();
            let mut st = c.prepare("SELECT wish_id, itad_id FROM wish_prices")?;
            let known: HashMap<i64, Option<String>> = st
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok((s, items, known))
        })
        .await
        .map_err(crate::addons::accounts::message)?;
    if s.api_key.is_empty() {
        return Err("Add an IsThereAnyDeal API key first".into());
    }
    // Wishlist ids per IsThereAnyDeal id, in the order first seen.
    let mut order: Vec<String> = Vec::new();
    let mut ids: HashMap<String, Vec<i64>> = HashMap::new();
    for w in &items {
        let itad = match known.get(&w.id).cloned().flatten() {
            Some(id) => id,
            None => {
                let found = match lookup(state, &s.api_key, &w.title, w.steam_app_id).await {
                    Ok(f) => f,
                    Err(e) if e.contains("refused the API key") => return Err(e),
                    Err(_) => continue,
                };
                let (wid, f) = (w.id, found.clone());
                state
                    .with_db(move |c, _| {
                        c.execute(
                            "INSERT INTO wish_prices (wish_id, itad_id, itad_slug, checked_at, error) VALUES (?, ?, ?, ?, ?)
                             ON CONFLICT(wish_id) DO UPDATE SET itad_id = excluded.itad_id, itad_slug = excluded.itad_slug, checked_at = excluded.checked_at, error = excluded.error",
                            params![
                                wid,
                                f.as_ref().map(|f| f.0.clone()),
                                f.as_ref().and_then(|f| f.1.clone()),
                                now(),
                                if f.is_some() { None } else { Some("Not found on IsThereAnyDeal") }
                            ],
                        )?;
                        Ok(())
                    })
                    .await
                    .map_err(crate::addons::accounts::message)?;
                match found {
                    Some((id, _)) => id,
                    None => continue,
                }
            }
        };
        if !ids.contains_key(&itad) {
            order.push(itad.clone());
        }
        ids.entry(itad).or_default().push(w.id);
    }
    let mut on_sale = 0;
    for chunk in order.chunks(100) {
        let path = format!("/games/prices/v3?country={}&nondeals=true&vouchers=false", s.country);
        let answers = call(state, &s.api_key, &path, Some(json!(chunk))).await?;
        for a in answers.as_array().map(Vec::as_slice).unwrap_or_default() {
            let mut deals: Vec<&Value> = a["deals"]
                .as_array()
                .map(|d| d.iter().filter(|d| d["price"]["amount"].as_f64().is_some()).collect())
                .unwrap_or_default();
            // A stable sort, cheapest first, as the TS sort.
            deals.sort_by(|x, y| {
                let (x, y) = (
                    x["price"]["amount"].as_f64().unwrap_or(0.0),
                    y["price"]["amount"].as_f64().unwrap_or(0.0),
                );
                x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
            });
            let best = deals.first().copied().cloned().unwrap_or(Value::Null);
            let Some(wish_ids) = a["id"].as_str().and_then(|id| ids.get(id)) else {
                continue;
            };
            for &wish_id in wish_ids {
                let (s2, best2, low) = (
                    s.clone(),
                    best.clone(),
                    cents(a["historyLow"]["all"]["amount"].as_f64()),
                );
                let alert = state
                    .with_db(move |c, _| {
                        let before: Option<(Option<f64>, Option<f64>)> = c
                            .query_row("SELECT target, alerted FROM wish_prices WHERE wish_id = ?", [wish_id], |r| {
                                Ok((r.get(0)?, r.get(1)?))
                            })
                            .optional()?;
                        let (target, alerted) = before.unwrap_or((None, None));
                        let p = Deal {
                            price: cents(best2["price"]["amount"].as_f64()),
                            cut: best2["cut"].as_f64().unwrap_or(0.0).round() as i64,
                            low,
                            target,
                        };
                        let worth = deal_worth_alert(p, s2.min_cut, s2.at_low);
                        // One alert per drop: again only when it gets cheaper than the price last alerted.
                        let alert = worth && p.price.is_some_and(|pr| alerted.is_none_or(|a| pr < a));
                        let keep = if alert { p.price } else if worth { alerted } else { None };
                        c.execute(
                            "UPDATE wish_prices SET price = ?, regular = ?, cut = ?, shop = ?, url = ?, currency = ?, low = ?, checked_at = ?, error = NULL, alerted = ? WHERE wish_id = ?",
                            params![
                                p.price,
                                cents(best2["regular"]["amount"].as_f64()),
                                p.cut,
                                best2["shop"]["name"].as_str(),
                                best2["url"].as_str(),
                                best2["price"]["currency"].as_str(),
                                p.low,
                                now(),
                                keep,
                                wish_id
                            ],
                        )?;
                        Ok((p, alert))
                    })
                    .await
                    .map_err(crate::addons::accounts::message)?;
                let (p, alert) = alert;
                if p.cut > 0 {
                    on_sale += 1;
                }
                if alert && let Some(price) = p.price {
                    let title = items
                        .iter()
                        .find(|w| w.id == wish_id)
                        .map_or("A wishlist game".to_string(), |w| w.title.clone());
                    let amount = money(price, best["price"]["currency"].as_str().unwrap_or("USD"));
                    let why = if p.target.is_some_and(|t| price <= t) {
                        "at or under your target".to_string()
                    } else if p.low.is_some_and(|l| price <= l) {
                        "its lowest price ever".to_string()
                    } else {
                        format!("{}% off", p.cut)
                    };
                    let shop = best["shop"]["name"].as_str().unwrap_or("a shop");
                    let off = if p.cut != 0 {
                        format!(" ({}% off)", p.cut)
                    } else {
                        String::new()
                    };
                    state
                        .notify(
                            "deals",
                            &format!("{title} is {amount}"),
                            Some(&format!("{why} at {shop}{off}")),
                            Some("/wishlist"),
                            AlertMeta::default(),
                        )
                        .await;
                }
            }
        }
    }
    Ok((order.len(), on_sale))
}

/// The twice-daily check; quiet when there's no key.
pub async fn scheduled(state: &AppState) -> Result<(), String> {
    let has_key = state
        .with_db(|c, _| Ok(!settings(c)?.api_key.is_empty()))
        .await
        .map_err(crate::addons::accounts::message)?;
    if has_key {
        check(state).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decides_when_a_price_is_worth_an_alert() {
        let d = |price, cut, low, target| Deal {
            price,
            cut,
            low,
            target,
        };
        assert!(
            deal_worth_alert(d(Some(10.0), 50, Some(10.0), None), 0, true),
            "lowest ever"
        );
        assert!(!deal_worth_alert(d(Some(20.0), 0, Some(10.0), None), 0, true));
        assert!(
            deal_worth_alert(d(Some(20.0), 0, Some(10.0), Some(25.0)), 0, true),
            "under the target"
        );
        assert!(
            deal_worth_alert(d(Some(20.0), 60, Some(10.0), None), 50, false),
            "far enough off"
        );
        assert!(!deal_worth_alert(d(None, 0, None, Some(5.0)), 0, true));
    }

    #[test]
    fn formats_money_like_intl() {
        assert_eq!(money(9.99, "USD"), "$9.99");
        assert_eq!(money(1234.5, "GBP"), "£1,234.50");
        assert_eq!(money(1500.0, "JPY"), "¥1,500");
        assert_eq!(money(9.99, "SEK"), "SEK\u{a0}9.99");
    }
}
