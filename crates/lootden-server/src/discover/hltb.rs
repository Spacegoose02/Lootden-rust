//! Time to beat: HowLongToBeat first (what most players quote), then IGDB's player-submitted
//! times. A port of `metadata/hltb.ts` and `metadata/time-to-beat.ts`.
//!
//! HowLongToBeat has no public API. Its site searches through a POST endpoint that moves every
//! few months (/api/find, /api/s, /api/search/site ...) and wants a token from "<endpoint>/init"
//! first. So the endpoint is read from the site's own scripts, the known ones are tried after it,
//! and any failure just means no HowLongToBeat times (the caller falls back to IGDB).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use fancy_regex::Regex;
use serde::{Serialize, Serializer};
use serde_json::{Value, json};

use crate::metadata::Sources;
use crate::metadata::http::{Fetch, Req};
use crate::titles::title_key;

const BASE: &str = "https://howlongtobeat.com";
const UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0 Safari/537.36";
const KNOWN: [&str; 3] = ["/api/search/site", "/api/s", "/api/find"];
const DAY: Duration = Duration::from_secs(24 * 3600);
const TIMEOUT: Duration = Duration::from_secs(15);

/// Hours as JavaScript writes the number: 103, not 103.0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hours(pub f64);

impl Serialize for Hours {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if self.0.fract() == 0.0 && self.0.abs() < 1e15 {
            s.serialize_i64(self.0 as i64)
        } else {
            s.serialize_f64(self.0)
        }
    }
}

/// Seconds to hours, rounded to the half hour; nothing for zero or missing.
fn hours(seconds: Option<f64>) -> Option<Hours> {
    seconds
        .filter(|s| *s != 0.0 && !s.is_nan())
        .map(|s| Hours((s / 3600.0 * 2.0).round() / 2.0))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HltbTimes {
    pub main: Option<Hours>,
    pub normally: Option<Hours>,
    pub completely: Option<Hours>,
    pub count: i64,
    pub url: String,
}

/// `GET /api/games/:id/time-to-beat`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TimeToBeat {
    pub main: Option<Hours>,
    pub normally: Option<Hours>,
    pub completely: Option<Hours>,
    pub count: i64,
    /// "hltb" or "igdb".
    pub source: &'static str,
    /// The game's HowLongToBeat page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

/// The POST endpoints the site's scripts call, e.g. fetch("/api/search/site", { method: "POST" ... }).
pub fn search_paths_in(script: &str) -> Vec<String> {
    static CALL: LazyLock<Regex> = LazyLock::new(|| {
        re(r#"fetch\(\s*["'`](/api/[\w/]+?)(?:/?["'`]|\$\{|/["'`]\.concat)[\s\S]{0,300}?method:\s*["']POST["']"#)
    });
    CALL.captures_iter(script)
        .filter_map(|c| c.ok()?.get(1).map(|m| m.as_str().trim_end_matches('/').to_string()))
        .filter(|p| !p.ends_with("/init"))
        .collect()
}

#[derive(Debug, Clone)]
struct Session {
    path: String,
    token: String,
    /// Older versions of the site also wanted a "honeypot" key and value echoed back.
    hp: Option<(String, String)>,
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    discovered: Option<(Instant, Vec<String>)>,
    cache: HashMap<String, (Instant, Option<HltbTimes>)>,
}

/// The HowLongToBeat client: its search session, the endpoints found and a day's answers.
#[derive(Default)]
pub struct HowLongToBeat {
    state: Mutex<State>,
}

fn headers(req: Req) -> Req {
    req.header("User-Agent", UA)
        .header("Referer", format!("{BASE}/"))
        .header("Origin", BASE)
        .timeout(TIMEOUT)
}

async fn text(f: &dyn Fetch, url: &str) -> Result<String, String> {
    let r = f.fetch(headers(Req::get(url))).await?;
    if !r.ok() {
        return Err(format!("HowLongToBeat answered {}", r.status));
    }
    Ok(String::from_utf8_lossy(&r.body).into_owned())
}

fn absolute(src: &str) -> String {
    url::Url::parse(BASE)
        .and_then(|b| b.join(src))
        .map(|u| u.to_string())
        .unwrap_or_else(|_| src.to_string())
}

impl HowLongToBeat {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Search endpoints, newest guess first: what the site's scripts use today, then the known ones.
    async fn paths(&self, f: &dyn Fetch) -> Vec<String> {
        if let Some((at, paths)) = self.state().discovered.as_ref()
            && at.elapsed() < DAY
        {
            return paths.clone();
        }
        let mut found: Vec<String> = Vec::new();
        // On failure the known endpoints below still get a try.
        if let Ok(html) = text(f, &format!("{BASE}/")).await {
            static SCRIPT: LazyLock<Regex> = LazyLock::new(|| re(r#"src="([^"]*/_next/static/chunks/[^"]+\.js)""#));
            let mut scripts: Vec<String> = Vec::new();
            for c in SCRIPT.captures_iter(&html).flatten() {
                let s = c[1].to_string();
                if !scripts.contains(&s) {
                    scripts.push(s);
                }
            }
            for src in scripts {
                let js = text(f, &absolute(&src)).await.unwrap_or_default();
                found.extend(search_paths_in(&js));
                if !found.is_empty() {
                    break;
                }
            }
        }
        let mut paths: Vec<String> = Vec::new();
        for p in found.into_iter().chain(KNOWN.iter().map(|s| s.to_string())) {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        self.state().discovered = Some((Instant::now(), paths.clone()));
        paths
    }

    async fn open(&self, f: &dyn Fetch, path: &str) -> Result<Session, String> {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let r = f.fetch(headers(Req::get(format!("{BASE}{path}/init?t={t}")))).await?;
        if !r.ok() {
            return Err(format!("HowLongToBeat answered {}", r.status));
        }
        let json: Value = serde_json::from_slice(&r.body).map_err(|e| e.to_string())?;
        let token = json["token"].as_str().ok_or("HowLongToBeat sent no search token")?;
        let obj = json.as_object().cloned().unwrap_or_default();
        let find = |pat: &str| {
            obj.iter()
                .find(|(k, _)| k.to_lowercase().contains(pat))
                .and_then(|(_, v)| v.as_str().map(String::from))
        };
        Ok(Session {
            path: path.into(),
            token: token.into(),
            hp: find("key").zip(find("val")),
        })
    }

    async fn post(&self, f: &dyn Fetch, s: &Session, title: &str) -> Result<Vec<Value>, String> {
        let mut body = json!({
            "searchType": "games",
            "searchTerms": title.split_whitespace().collect::<Vec<_>>(),
            "searchPage": 1,
            "size": 20,
            "searchOptions": {
                "games": { "userId": 0, "platform": "", "sortCategory": "popular", "rangeCategory": "main", "rangeTime": { "min": 0, "max": 0 }, "gameplay": { "perspective": "", "flow": "", "genre": "", "difficulty": "" }, "rangeYear": { "max": "", "min": "" }, "modifier": "" },
                "users": { "sortCategory": "postcount" },
                "lists": { "sortCategory": "follows" },
                "filter": "",
                "sort": 0,
                "randomizer": 0,
            },
            "useCache": true,
        });
        let mut req = headers(Req::post(format!("{BASE}{}", s.path), Vec::new()))
            .header("Content-Type", "application/json")
            .header("Accept", "*/*")
            .header("x-auth-token", s.token.clone());
        if let Some((k, v)) = &s.hp {
            body[k.as_str()] = Value::String(v.clone());
            req = req.header("x-hp-key", k.clone()).header("x-hp-val", v.clone());
        }
        req.body = Some(body.to_string().into_bytes());
        let r = f.fetch(req).await?;
        if !r.ok() {
            return Err(format!("HowLongToBeat answered {}", r.status));
        }
        let json: Value = serde_json::from_slice(&r.body).map_err(|e| e.to_string())?;
        json["data"]
            .as_array()
            .cloned()
            .ok_or_else(|| "HowLongToBeat sent an unexpected answer".into())
    }

    /// Search with the current session; on failure open a new one, trying each endpoint once.
    async fn search(&self, f: &dyn Fetch, title: &str) -> Result<Vec<Value>, String> {
        let current = self.state().session.clone();
        if let Some(s) = current {
            match self.post(f, &s, title).await {
                Ok(rows) => return Ok(rows),
                Err(_) => self.state().session = None,
            }
        }
        let mut last = "HowLongToBeat search isn't reachable".to_string();
        for path in self.paths(f).await {
            let tried = async {
                let s = self.open(f, &path).await?;
                let rows = self.post(f, &s, title).await?;
                Ok::<_, String>((s, rows))
            }
            .await;
            match tried {
                Ok((s, rows)) => {
                    self.state().session = Some(s);
                    return Ok(rows);
                }
                Err(e) => last = e,
            }
        }
        // Look at the site's scripts again next time.
        self.state().discovered = None;
        Err(last)
    }

    /// Times for a title: an exact title match, else the top result when it starts the same way.
    pub async fn for_title(&self, f: &dyn Fetch, title: &str) -> Result<Option<HltbTimes>, String> {
        let key = title_key(title);
        if let Some((at, v)) = self.state().cache.get(&key)
            && at.elapsed() < DAY
        {
            return Ok(v.clone());
        }
        let cleaned: String = title
            .chars()
            .map(|c| if matches!(c, '™' | '®' | '©' | ':') { ' ' } else { c })
            .collect();
        let rows = self.search(f, cleaned.trim()).await?;
        let name_key = |r: &Value, k: &str| r[k].as_str().filter(|s| !s.is_empty()).map(title_key);
        let exact = rows.iter().find(|r| {
            name_key(r, "game_name").as_deref() == Some(&key) || name_key(r, "game_alias").as_deref() == Some(&key)
        });
        // "Hades II" isn't "Hades": only the top result, and only when the titles nearly agree.
        let top = rows.first().and_then(|r| name_key(r, "game_name"));
        let close = top.as_ref().is_some_and(|top| {
            let (a, b) = (top.chars().count(), key.chars().count());
            !top.is_empty()
                && (top.starts_with(&key) || key.starts_with(top.as_str()))
                && a.min(b) as f64 / a.max(b) as f64 >= 0.75
        });
        let best = exact.or(if close { rows.first() } else { None });
        let num = |r: &Value, k: &str| r[k].as_f64();
        let value = best.map(|b| HltbTimes {
            main: hours(num(b, "comp_main")),
            normally: hours(num(b, "comp_plus")),
            completely: hours(num(b, "comp_100")),
            count: b["comp_all_count"]
                .as_i64()
                .or_else(|| b["count_comp"].as_i64())
                .unwrap_or(0),
            url: format!("{BASE}/game/{}", b["game_id"]),
        });
        self.state().cache.insert(key, (Instant::now(), value.clone()));
        Ok(value)
    }
}

/// IGDB's player-submitted times, cached per game for the server's life.
#[derive(Default)]
pub struct IgdbTimes {
    cache: Mutex<HashMap<String, Option<TimeToBeat>>>,
}

impl IgdbTimes {
    async fn lookup(
        &self,
        sources: &Sources,
        f: &dyn Fetch,
        provider_id: Option<&str>,
        title: &str,
    ) -> Result<Option<TimeToBeat>, String> {
        if !sources.igdb.enabled() {
            return Ok(None);
        }
        let key = provider_id
            .map(String::from)
            .unwrap_or_else(|| format!("t:{}", title.to_lowercase()));
        if let Some(hit) = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Ok(hit.clone());
        }
        let mut id = provider_id
            .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .map(String::from);
        if id.is_none() {
            let found = sources
                .igdb
                .post(
                    f,
                    "games",
                    &format!("search \"{}\"; fields id; limit 1;", title.replace('"', "")),
                )
                .await
                .map_err(|e| e.to_string())?;
            id = found.first().and_then(|g| g["id"].as_i64()).map(|i| i.to_string());
        }
        let rows = match &id {
            Some(id) => sources
                .igdb
                .post(
                    f,
                    "game_time_to_beats",
                    &format!("fields hastily,normally,completely,count; where game_id = {id};"),
                )
                .await
                .map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        let result = rows.first().map(|r| TimeToBeat {
            main: hours(r["hastily"].as_f64()),
            normally: hours(r["normally"].as_f64()),
            completely: hours(r["completely"].as_f64()),
            count: r["count"].as_i64().unwrap_or(0),
            source: "igdb",
            url: None,
        });
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, result.clone());
        Ok(result)
    }
}

/// HowLongToBeat when it's on and has times, else IGDB.
pub async fn time_to_beat(
    hltb: &HowLongToBeat,
    igdb: &IgdbTimes,
    use_hltb: bool,
    sources: &Sources,
    f: &dyn Fetch,
    provider_id: Option<&str>,
    title: &str,
) -> Result<Option<TimeToBeat>, String> {
    if use_hltb
        && let Ok(Some(t)) = hltb.for_title(f, title).await
        && (t.main.is_some() || t.normally.is_some() || t.completely.is_some())
    {
        return Ok(Some(TimeToBeat {
            main: t.main,
            normally: t.normally,
            completely: t.completely,
            count: t.count,
            source: "hltb",
            url: Some(t.url),
        }));
    }
    igdb.lookup(sources, f, provider_id, title).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_search_endpoint_in_the_sites_scripts() {
        let js = r#"a=fetch("/api/search/site/init?t=".concat(n),{method:"GET"});b=fetch("/api/search/site",{method:"POST",headers:h,body:JSON.stringify(q)})"#;
        assert_eq!(search_paths_in(js), ["/api/search/site"]);
        assert_eq!(
            search_paths_in(r#"fetch("/api/s/".concat(k),{method:"POST"})"#),
            ["/api/s"]
        );
    }

    #[test]
    fn hours_round_to_the_half_hour_and_read_like_javascript() {
        assert_eq!(hours(Some(51.5 * 3600.0)), Some(Hours(51.5)));
        assert_eq!(hours(Some(173.2 * 3600.0)), Some(Hours(173.0)));
        assert_eq!(hours(Some(0.0)), None);
        assert_eq!(serde_json::to_string(&Hours(103.0)).unwrap(), "103");
        assert_eq!(serde_json::to_string(&Hours(51.5)).unwrap(), "51.5");
    }
}
