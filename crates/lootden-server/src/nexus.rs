//! Trending NexusMods mods on a PC game's page. Port of the TS `news/nexus.ts` and the mods
//! routes in `routes/extras.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use fancy_regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};

use crate::auth::Principal;
use crate::http::Admin;
use crate::metadata::http::{Fetch, Req};
use crate::titles::title_key;
use crate::{AppError, AppState};

const DAY: Duration = Duration::from_secs(24 * 3600);
const TRENDING_TTL: Duration = Duration::from_secs(6 * 3600);

#[derive(Debug, Clone, Serialize)]
pub struct NexusMod {
    pub id: i64,
    pub name: String,
    pub summary: String,
    pub picture: Option<String>,
    pub author: String,
    pub endorsements: i64,
    pub url: String,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

/// The title as is, then without an edition suffix, then without its subtitle.
pub fn title_candidates(title: &str) -> Vec<String> {
    static EDITION: LazyLock<Regex> = LazyLock::new(|| {
        re(
            r"(?i)[\s:-]*(?:\(?(?:game of the year|goty|definitive|complete|deluxe|ultimate|gold|enhanced|anniversary|remastered|director'?s cut)(?: edition)?\)?)$",
        )
    });
    static SUBTITLE: LazyLock<Regex> = LazyLock::new(|| re(r"\s*[:\u2013\u2014]\s*|\s+-\s+"));
    let no_edition = EDITION.replace(title, "").into_owned();
    let main = SUBTITLE
        .split(title)
        .next()
        .and_then(|r| r.ok())
        .unwrap_or(title)
        .to_string();
    let mut seen = HashSet::new();
    [title.to_string(), no_edition, main]
        .iter()
        .map(|t| title_key(t))
        .filter(|k| !k.is_empty() && seen.insert(k.clone()))
        .collect()
}

/// A NexusMods game: its name and short name.
type NameDomain = (String, String);

/// Caches of NexusMods' game list and each game's trending mods.
#[derive(Default)]
pub struct Nexus {
    games: Mutex<Option<(Instant, Vec<NameDomain>)>>,
    trending: Mutex<HashMap<String, (Instant, Vec<NexusMod>)>>,
}

async fn call(fetch: &dyn Fetch, key: &str, path: &str) -> Result<Value, String> {
    let res = fetch
        .fetch(
            Req::get(format!("https://api.nexusmods.com/v1/{path}"))
                .header("apikey", key)
                .header("Accept", "application/json")
                .header("Application-Name", "LootDen")
                .timeout(Duration::from_secs(20)),
        )
        .await?;
    if res.status == 401 {
        return Err("NexusMods didn't accept the API key".into());
    }
    if !res.ok() {
        return Err(format!("NexusMods answered {}", res.status));
    }
    serde_json::from_slice(&res.body).map_err(|e| e.to_string())
}

impl Nexus {
    /// Checks the key and names the account it belongs to.
    pub async fn test(&self, fetch: &dyn Fetch, key: &str) -> Result<String, String> {
        if key.is_empty() {
            return Err("Add a NexusMods API key first".into());
        }
        let me = call(fetch, key, "users/validate.json").await?;
        let who = me["name"]
            .as_str()
            .filter(|n| !n.is_empty())
            .map(|n| format!(" (signed in as {n})"))
            .unwrap_or_default();
        Ok(format!(
            "NexusMods key works{who}. Trending mods now show on PC game pages."
        ))
    }

    /// NexusMods' short name for a game ("skyrimspecialedition"), matched on the title. A
    /// library title often carries a subtitle or edition NexusMods leaves off ("The Witcher 3:
    /// Wild Hunt", "Fallout 4 GOTY"), so those are tried too, after the exact title.
    pub async fn domain_for(&self, fetch: &dyn Fetch, key: &str, title: &str) -> Result<Option<String>, String> {
        let cached = self
            .games
            .lock()
            .expect("nexus games")
            .as_ref()
            .filter(|(at, _)| at.elapsed() <= DAY)
            .map(|(_, l)| l.clone());
        let list = match cached {
            Some(l) => l,
            None => {
                let body = call(fetch, key, "games.json").await?;
                let list: Vec<(String, String)> = body
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|g| {
                                (
                                    g["name"].as_str().unwrap_or_default().to_string(),
                                    g["domain_name"].as_str().unwrap_or_default().to_string(),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                *self.games.lock().expect("nexus games") = Some((Instant::now(), list.clone()));
                list
            }
        };
        let mut by_key: HashMap<String, String> = HashMap::new();
        for (name, domain) in list {
            by_key.entry(title_key(&name)).or_insert(domain);
        }
        Ok(title_candidates(title)
            .into_iter()
            .find_map(|k| by_key.get(&k).cloned()))
    }

    pub async fn for_title(
        &self,
        fetch: &dyn Fetch,
        key: &str,
        title: &str,
    ) -> Result<(Option<String>, Vec<NexusMod>), String> {
        if key.is_empty() {
            return Ok((None, Vec::new()));
        }
        let Some(domain) = self.domain_for(fetch, key, title).await? else {
            return Ok((None, Vec::new()));
        };
        if let Some((at, mods)) = self.trending.lock().expect("nexus trending").get(&domain)
            && at.elapsed() < TRENDING_TTL
        {
            return Ok((Some(domain), mods.clone()));
        }
        static BR: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)<br\s*/?>"));
        static TAG: LazyLock<Regex> = LazyLock::new(|| re(r"<[^>]+>"));
        let raw = call(fetch, key, &format!("games/{domain}/mods/trending.json")).await?;
        let mods: Vec<NexusMod> = raw
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|m| {
                m["available"] != json!(false)
                    && m["status"] != "hidden"
                    && m["contains_adult_content"] != json!(true)
                    && m["name"].as_str().is_some_and(|n| !n.is_empty())
            })
            .take(12)
            .map(|m| {
                let id = m["mod_id"].as_i64().unwrap_or(0);
                let summary = BR.replace_all(m["summary"].as_str().unwrap_or_default(), " ");
                let summary = TAG.replace_all(&summary, "");
                NexusMod {
                    id,
                    name: m["name"].as_str().unwrap_or_default().to_string(),
                    // JS slices UTF-16 units; characters are close enough for a preview.
                    summary: summary.chars().take(240).collect(),
                    picture: m["picture_url"].as_str().map(String::from),
                    author: m["author"].as_str().unwrap_or_default().to_string(),
                    endorsements: m["endorsement_count"].as_i64().unwrap_or(0),
                    url: format!("https://www.nexusmods.com/{domain}/mods/{id}"),
                }
            })
            .collect();
        self.trending
            .lock()
            .expect("nexus trending")
            .insert(domain.clone(), (Instant::now(), mods.clone()));
        Ok((Some(domain), mods))
    }
}

// ---- Routes ----------------------------------------------------------------------------------

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/games/{id}/mods", get(mods))
        .route("/api/mods/test", post(test))
}

async fn api_key(state: &AppState) -> Result<String, AppError> {
    state
        .with_db(|c, _| {
            Ok(crate::downloads::settings::load(c)?.nexus["apiKey"]
                .as_str()
                .unwrap_or_default()
                .to_string())
        })
        .await
}

async fn mods(State(state): State<AppState>, p: Principal, Path(id): Path<String>) -> Result<Json<Value>, AppError> {
    let kid = p.kid_mode;
    let game = state
        .with_db(move |c, lib| crate::extras::visible(c, lib, kid, &id))
        .await?;
    let key = api_key(&state).await?;
    if kid || key.is_empty() {
        return Ok(Json(json!({ "configured": false, "domain": null, "mods": [] })));
    }
    let (domain, mods) = state
        .nexus
        .for_title(state.metadata.fetch.as_ref(), &key, &game.title)
        .await
        .map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "configured": true, "domain": domain, "mods": mods })))
}

async fn test(State(state): State<AppState>, _: Admin) -> Result<Json<Value>, AppError> {
    let key = api_key(&state).await?;
    let message = state
        .nexus
        .test(state.metadata.fetch.as_ref(), &key)
        .await
        .map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "ok": true, "message": message })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tries_the_title_then_without_edition_then_without_subtitle() {
        assert_eq!(
            title_candidates("The Witcher 3: Wild Hunt"),
            ["witcher3wildhunt", "witcher3"]
        );
        assert_eq!(
            title_candidates("Fallout 4 Game of the Year Edition"),
            ["fallout4gameoftheyearedition", "fallout4"]
        );
        assert_eq!(title_candidates("Celeste"), ["celeste"]);
    }
}
