//! Each person's marks on games and smart shelf rules: port of the parts of
//! packages/shared/src/organize.ts the server's shelves need.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::GameSummary;
use crate::family::js_number;

/// One person's own marks on a game: favourite, hidden, tags and custom fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameMarks {
    pub favourite: bool,
    pub hidden: bool,
    pub tags: Vec<String>,
    pub fields: BTreeMap<String, String>,
}

pub const MAX_TAGS: usize = 30;
pub const MAX_FIELDS: usize = 30;

/// A tag as typed: trimmed, one line, up to 40 characters (UTF-16 units, as JS slices).
pub fn clean_tag(t: &Value) -> String {
    let s = match t {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let s: String = s.chars().map(|c| if (c as u32) < 0x20 { ' ' } else { c }).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    slice_utf16(&s, 40)
}

/// The first `n` UTF-16 units of `s`, like JS `slice(0, n)` (a split surrogate pair is dropped).
pub fn slice_utf16(s: &str, n: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for c in s.chars() {
        used += c.len_utf16();
        if used > n {
            break;
        }
        out.push(c);
    }
    out
}

pub fn clean_tags(input: &Value) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for t in input.as_array().into_iter().flatten().map(clean_tag) {
        if t.is_empty() || !seen.insert(t.to_lowercase()) {
            continue;
        }
        out.push(t);
    }
    out.truncate(MAX_TAGS);
    out
}

/// A value as JavaScript's `String(v ?? "")` writes it.
fn js_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) => a
            .iter()
            .map(|x| if x.is_null() { String::new() } else { js_string(x) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// Custom fields as typed: names cleaned like tags, values one trimmed line of up to 500.
pub fn clean_fields(input: &Value) -> Vec<(String, String)> {
    let Some(o) = input.as_object() else { return Vec::new() };
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in o {
        let key = clean_tag(&Value::String(k.clone()));
        if key.is_empty() {
            continue;
        }
        let val = slice_utf16(js_string(v).replace('\0', "").trim(), 500);
        match out.iter_mut().find(|(x, _)| *x == key) {
            Some(slot) => slot.1 = val,
            None => out.push((key, val)),
        }
    }
    out
}

/// Applies a patch (`favourite`, `hidden`, `tags` replacing all, `addTags`, `removeTags`,
/// `fields` where an empty value removes the field) to marks (shared `applyMarks`).
pub fn apply_marks(cur: &GameMarks, patch: &Value) -> Result<GameMarks, String> {
    let mut tags = match patch.get("tags") {
        Some(t) if !t.is_null() => clean_tags(t),
        _ => cur.tags.clone(),
    };
    if let Some(add) = patch.get("addTags").filter(|v| !v.is_null()) {
        let mut all: Vec<Value> = tags.iter().cloned().map(Value::String).collect();
        all.extend(add.as_array().cloned().unwrap_or_default());
        tags = clean_tags(&Value::Array(all));
    }
    if let Some(remove) = patch.get("removeTags").filter(|v| !v.is_null()) {
        let drop: Vec<String> = clean_tags(remove).iter().map(|t| t.to_lowercase()).collect();
        tags.retain(|t| !drop.contains(&t.to_lowercase()));
    }
    let mut fields = cur.fields.clone();
    for (k, v) in clean_fields(patch.get("fields").unwrap_or(&Value::Null)) {
        if v.is_empty() {
            fields.remove(&k);
        } else {
            fields.insert(k, v);
        }
    }
    if fields.len() > MAX_FIELDS {
        return Err(format!("At most {MAX_FIELDS} custom fields per game"));
    }
    Ok(GameMarks {
        favourite: patch.get("favourite").and_then(Value::as_bool).unwrap_or(cur.favourite),
        hidden: patch.get("hidden").and_then(Value::as_bool).unwrap_or(cur.hidden),
        tags,
        fields,
    })
}

/// A smart shelf's rules: the shelf fills itself with every library game that matches all of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmartRules {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genres: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub statuses: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favourite: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub played: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub together: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kid_safe: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controller: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_rating: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_year: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_year: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_days: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
}

/// JS `Math.round` (halves round up).
fn js_round(n: f64) -> f64 {
    (n + 0.5).floor()
}

/// Rules from the shelf editor, checked; None when nothing is set (an ordinary shelf). The
/// field order matches the TS object's, so stored JSON is the same.
pub fn clean_smart_rules(input: &Value) -> Option<SmartRules> {
    let r = input.as_object()?;
    let get = |k: &str| r.get(k).cloned().unwrap_or(Value::Null);
    let num = |k: &str| r.get(k).and_then(js_number);
    let list = |k: &str| {
        let v = get(k);
        if v.is_array() { clean_tags(&v) } else { Vec::new() }
    };
    let year = |k: &str| {
        num(k)
            .filter(|n| n.fract() == 0.0 && (1970.0..=2100.0).contains(n))
            .map(|n| n as i64)
    };
    let mut out = SmartRules::default();
    let mut any = false;
    if !list("genres").is_empty() {
        out.genres = Some(list("genres"));
        any = true;
    }
    if let Some(p) = r.get("platform").and_then(Value::as_str)
        && !p.is_empty()
        && p.len() <= 30
        && p.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        out.platform = Some(p.into());
        any = true;
    }
    if !list("statuses").is_empty() {
        out.statuses = Some(list("statuses"));
        any = true;
    }
    if !list("tags").is_empty() {
        out.tags = Some(list("tags"));
        any = true;
    }
    for (k, slot) in [
        ("favourite", &mut out.favourite),
        ("played", &mut out.played),
        ("installed", &mut out.installed),
        ("together", &mut out.together),
        ("kidSafe", &mut out.kid_safe),
    ] {
        if let Some(b) = r.get(k).and_then(Value::as_bool) {
            *slot = Some(b);
            any = true;
        }
    }
    if let Some(c) = r
        .get("controller")
        .and_then(Value::as_str)
        .filter(|c| *c == "any" || *c == "full")
    {
        out.controller = Some(c.into());
        any = true;
    }
    let raw_rating = get("minRating");
    if !raw_rating.is_null()
        && raw_rating.as_str() != Some("")
        && let Some(n) = num("minRating").filter(|n| n.is_finite() && *n > 0.0)
    {
        out.min_rating = Some((js_round(n) as i64).min(100));
        any = true;
    }
    if let Some(y) = year("fromYear") {
        out.from_year = Some(y);
        any = true;
    }
    if let Some(y) = year("toYear") {
        out.to_year = Some(y);
        any = true;
    }
    if let Some(n) = num("addedDays").filter(|n| *n > 0.0) {
        out.added_days = Some((js_round(n) as i64).min(3650));
        any = true;
    }
    let search = clean_tag(&get("search"));
    if !search.is_empty() {
        out.search = Some(search);
        any = true;
    }
    let sort = match get("sort") {
        Value::String(s) => s,
        v => v.to_string(),
    };
    if ["title", "added", "rating", "release", "random"].contains(&sort.as_str()) {
        out.sort = Some(sort);
    }
    if let Some(n) = num("limit").filter(|n| *n > 0.0) {
        out.limit = Some((js_round(n) as i64).min(500));
    }
    any.then_some(out)
}

/// What smart rules need to know about the person looking.
pub trait RuleContext {
    fn status(&self, game_id: &str) -> Option<String>;
    fn marks(&self, game_id: &str) -> GameMarks;
    fn played(&self, game_id: &str) -> bool;
    fn installed(&self, game_id: &str) -> bool;
    /// Milliseconds since 1970.
    fn now_ms(&self) -> i64;
}

/// Milliseconds since 1970 of an ISO time ("2026-10-28T18:30:00.000Z"), or None.
pub fn parse_iso_ms(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 10 {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d) = (n(0..4)?, n(5..7)?, n(8..10)?);
    let (h, mi, sec) = if b.len() >= 19 {
        (n(11..13)?, n(14..16)?, n(17..19)?)
    } else {
        (0, 0, 0)
    };
    let ms = if b.len() >= 23 && b[19] == b'.' {
        n(20..23).unwrap_or(0)
    } else {
        0
    };
    // Days from civil (Howard Hinnant's algorithm).
    let (yy, m) = if mo <= 2 { (y - 1, mo + 9) } else { (y, mo - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy - era * 400;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1000 + ms)
}

pub fn matches_rules(g: &GameSummary, r: &SmartRules, ctx: &dyn RuleContext) -> bool {
    let lc = |s: &str| s.to_lowercase();
    if let Some(gs) = &r.genres
        && !gs.iter().any(|x| g.genres.iter().any(|y| lc(y) == lc(x)))
    {
        return false;
    }
    if r.platform.as_ref().is_some_and(|p| *p != g.platform) {
        return false;
    }
    if let Some(st) = &r.statuses
        && !st.contains(&ctx.status(&g.id).unwrap_or_else(|| "none".into()))
    {
        return false;
    }
    let m = ctx.marks(&g.id);
    if let Some(tags) = &r.tags
        && !tags.iter().all(|t| m.tags.iter().any(|x| lc(x) == lc(t)))
    {
        return false;
    }
    if r.favourite.is_some_and(|f| f != m.favourite)
        || r.played.is_some_and(|p| p != ctx.played(&g.id))
        || r.installed.is_some_and(|i| i != ctx.installed(&g.id))
        || r.together.is_some_and(|t| t != !g.together.is_empty())
    {
        return false;
    }
    let cs = g.controller_support.map(|c| c.as_str());
    match r.controller.as_deref() {
        Some("full") if cs != Some("full") => return false,
        Some("any") if cs != Some("full") && cs != Some("partial") => return false,
        _ => {}
    }
    if r.kid_safe == Some(true) && g.kid_safe != Some(true) {
        return false;
    }
    if r.min_rating.is_some_and(|m| g.rating.unwrap_or(-1) < m) {
        return false;
    }
    let year = g.release_year.map(i64::from);
    if r.from_year.is_some_and(|f| year.unwrap_or(0) < f) || r.to_year.is_some_and(|t| year.unwrap_or(9999) > t) {
        return false;
    }
    if let Some(days) = r.added_days {
        // `Date.parse` of a bad date is NaN, and NaN < x is false: the game stays.
        if parse_iso_ms(&g.added_at).is_some_and(|added| added < ctx.now_ms() - days * 86_400_000) {
            return false;
        }
    }
    r.search.as_ref().is_none_or(|s| lc(&g.title).contains(&lc(s)))
}

/// The release date as a sort key (TS `releaseSortKey`).
pub fn release_sort_key(g: &GameSummary) -> String {
    g.release_date
        .clone()
        .filter(|d| !d.is_empty())
        .or_else(|| g.release_year.map(|y| y.to_string()))
        .unwrap_or_default()
}

/// The games a smart shelf shows, sorted and capped. Hidden games stay out.
pub fn smart_shelf_games(games: &[GameSummary], r: &SmartRules, ctx: &dyn RuleContext) -> Vec<GameSummary> {
    let mut out: Vec<GameSummary> = games
        .iter()
        .filter(|g| g.kind == crate::PackageKind::Game && !ctx.marks(&g.id).hidden && matches_rules(g, r, ctx))
        .cloned()
        .collect();
    let cmp = crate::collate::locale_compare;
    match r.sort.as_deref() {
        Some("added") => out.sort_by(|a, b| cmp(&b.added_at, &a.added_at)),
        Some("rating") => out.sort_by_key(|g| std::cmp::Reverse(g.rating.unwrap_or(-1))),
        Some("release") => out.sort_by(|a, b| cmp(&release_sort_key(b), &release_sort_key(a))),
        Some("random") => {
            // Same order all day, so the shelf doesn't jump around on every visit.
            let day = iso_day(ctx.now_ms());
            let h = |s: &str| {
                format!("{s}{day}")
                    .encode_utf16()
                    .fold(7u32, |n, c| n.wrapping_mul(31).wrapping_add(u32::from(c)))
            };
            out.sort_by_key(|g| h(&g.id));
        }
        _ => out.sort_by(|a, b| cmp(&a.title, &b.title)),
    }
    if let Some(l) = r.limit {
        out.truncate(l.max(0) as usize);
    }
    out
}

/// YYYY-MM-DD (UTC) of a time in milliseconds since 1970.
pub fn iso_day(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dates_round_trip() {
        let ms = parse_iso_ms("2026-10-28T18:30:00.250Z").unwrap();
        assert_eq!(ms, 1_793_212_200_250);
        assert_eq!(iso_day(ms), "2026-10-28");
        assert_eq!(iso_day(0), "1970-01-01");
    }

    #[test]
    fn cleans_rules() {
        assert_eq!(
            clean_smart_rules(&json!({ "sort": "title" })),
            None,
            "a sort alone isn't a smart shelf"
        );
        let r = clean_smart_rules(
            &json!({ "genres": ["RPG", "rpg", " "], "minRating": "80.4", "limit": 0, "fromYear": 1960 }),
        )
        .unwrap();
        assert_eq!(r.genres, Some(vec!["RPG".to_string()]));
        assert_eq!(r.min_rating, Some(80));
        assert_eq!(r.from_year, None);
        assert_eq!(r.limit, None);
    }
}
