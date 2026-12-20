//! The retro sources with web APIs: ports of screenscraper.ts and thegamesdb.ts.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use lootden_shared::AgeRating;
use serde_json::Value;

use super::http::{Fetch, HttpError, RateLimiter, Req, limited_json, query};
use super::types::{Candidate, ProviderResult, RomHints, System};

// ---- ScreenScraper ------------------------------------------------------------------------

// Free accounts get one thread and a few requests a second; stay well under it.
static SS_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(1200));
const SOFTNAME: &str = "LootDen";
/// Query parameters that carry credentials; kept out of stored URLs so they never reach a browser.
const AUTH_PARAMS: [&str; 5] = ["devid", "devpassword", "softname", "ssid", "sspassword"];
const REGIONS: [&str; 6] = ["us", "wor", "eu", "ss", "uk", "jp"];
const COVER_TYPES: [&str; 2] = ["box-2D", "box-2D-front"];
const SHOT_TYPES: [&str; 3] = ["ss", "sstitle", "fanart"];
/// Discs are too big to hash on every lookup; cartridge ROMs are small.
pub const MAX_HASH_BYTES: u64 = 128 * 1024 * 1024;

fn ss_system(id: &str) -> Option<u32> {
    Some(match id {
        "pc" => 138,
        "nes" => 3,
        "snes" => 4,
        "n64" => 14,
        "gb" => 9,
        "gbc" => 10,
        "gba" => 12,
        "nds" => 15,
        "gamecube" => 13,
        "wii" => 16,
        "genesis" => 1,
        "saturn" => 22,
        "dreamcast" => 23,
        "ps1" => 57,
        "ps2" => 58,
        "ps3" => 59,
        "psp" => 61,
        "xbox" => 32,
        "switch" => 225,
        _ => return None,
    })
}

fn rank(r: Option<&str>) -> usize {
    REGIONS.iter().position(|x| Some(*x) == r).unwrap_or(REGIONS.len())
}

/// The item for the best region (stable for ties, like Array.sort).
fn by_region(items: &[Value]) -> Option<&Value> {
    items
        .iter()
        .enumerate()
        .min_by_key(|(i, v)| (rank(v["region"].as_str()), *i))
        .map(|(_, v)| v)
}

fn english(items: &Value) -> Option<String> {
    let arr = items.as_array()?;
    let t = arr
        .iter()
        .find(|t| t["langue"].as_str() == Some("en"))
        .or(arr.first())?;
    t["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

pub fn is_screenscraper_url(url: &str) -> bool {
    let host = url
        .split_once("://")
        .map(|(_, r)| r.split(['/', '?', ':']).next().unwrap_or(""))
        .unwrap_or("");
    host == "screenscraper.fr" || host.ends_with(".screenscraper.fr")
}

/// Removes the developer and account passwords ScreenScraper puts in its image links.
pub fn strip_auth(url: &str) -> String {
    let Some((base, q)) = url.split_once('?') else {
        return url.into();
    };
    let kept: Vec<&str> = q
        .split('&')
        .filter(|p| !p.is_empty() && !AUTH_PARAMS.contains(&p.split('=').next().unwrap_or("").to_lowercase().as_str()))
        .collect();
    if kept.is_empty() {
        base.into()
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

#[derive(Debug, Clone, Default)]
pub struct SsCreds {
    pub dev_id: String,
    pub dev_password: String,
    pub username: String,
    pub password: String,
}

/// ScreenScraper.fr: retro box art, screenshots and descriptions, by ROM checksum or by name.
pub struct ScreenScraper {
    creds: SsCreds,
    /// Games already downloaded this run, so a search then fetch costs one request.
    seen: Mutex<HashMap<String, Value>>,
}

impl ScreenScraper {
    pub fn new(creds: SsCreds) -> Self {
        Self {
            creds,
            seen: Mutex::new(HashMap::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        !self.creds.dev_id.is_empty() && !self.creds.dev_password.is_empty()
    }

    fn auth(&self) -> Vec<(&str, &str)> {
        let mut a = vec![
            ("devid", self.creds.dev_id.as_str()),
            ("devpassword", self.creds.dev_password.as_str()),
            ("softname", SOFTNAME),
            ("output", "json"),
        ];
        if !self.creds.username.is_empty() {
            a.push(("ssid", self.creds.username.as_str()));
            a.push(("sspassword", self.creds.password.as_str()));
        }
        a
    }

    async fn get(&self, f: &dyn Fetch, endpoint: &str, params: &[(&str, &str)]) -> Result<Option<Value>, HttpError> {
        let mut all = self.auth();
        all.extend_from_slice(params);
        let url = format!("https://api.screenscraper.fr/api2/{endpoint}?{}", query(&all));
        match limited_json(f, &SS_LIMIT, Req::get(url)).await {
            Ok(v) => Ok(Some(v)),
            // Not found is a 404 with a French sentence; anything else means a real problem.
            Err(e) if e.status == 404 => Ok(None),
            Err(e) if e.status != 0 => Err(HttpError {
                status: e.status,
                message: explain(e.status),
            }),
            Err(e) => Err(e),
        }
    }

    /// Adds the credentials back to a ScreenScraper image address, for the server's own download.
    pub fn authorize(&self, url: &str) -> String {
        if !is_screenscraper_url(url) {
            return url.into();
        }
        let extra: Vec<(&str, &str)> = self.auth().into_iter().filter(|(k, _)| *k != "output").collect();
        let clean = strip_auth(url);
        format!(
            "{clean}{}{}",
            if clean.contains('?') { '&' } else { '?' },
            query(&extra)
        )
    }

    fn remember(&self, g: &Value) {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        if seen.len() > 500 {
            seen.clear();
        }
        if let Some(id) = g["id"].as_str() {
            seen.insert(id.into(), g.clone());
        }
    }

    fn media(&self, g: &Value, types: &[&str]) -> Vec<String> {
        let medias: Vec<Value> = g["medias"].as_array().cloned().unwrap_or_default();
        types
            .iter()
            .filter_map(|t| {
                let of: Vec<Value> = medias
                    .iter()
                    .filter(|m| m["type"].as_str() == Some(t) && m["url"].as_str().is_some_and(|u| !u.is_empty()))
                    .cloned()
                    .collect();
                by_region(&of).and_then(|m| m["url"].as_str()).map(strip_auth)
            })
            .collect()
    }

    fn candidate(&self, g: &Value, exact: bool) -> Candidate {
        let dates = g["dates"].as_array().cloned().unwrap_or_default();
        let date = by_region(&dates).and_then(|d| d["text"].as_str());
        let names = g["noms"].as_array().cloned().unwrap_or_default();
        Candidate {
            provider: "screenscraper".into(),
            provider_id: g["id"].as_str().unwrap_or("").into(),
            name: by_region(&names)
                .and_then(|n| n["text"].as_str())
                .unwrap_or("Unknown")
                .into(),
            year: date
                .and_then(|d| d.get(..4))
                .and_then(|y| y.parse().ok())
                .filter(|y| *y != 0),
            cover_url: self.media(g, &COVER_TYPES).into_iter().next(),
            exact,
        }
    }

    pub async fn search(
        &self,
        f: &dyn Fetch,
        q: &str,
        system: Option<System>,
        rom: Option<&RomHints>,
    ) -> Result<Vec<Candidate>, HttpError> {
        let systemeid = ss_system(system.map(|s| s.id).unwrap_or("pc"))
            .map(|s| s.to_string())
            .unwrap_or_default();
        if let Some(rom) = rom {
            let md5 = rom_md5(rom).await;
            let size = rom.size.to_string();
            let mut params = vec![
                ("romtype", "rom"),
                ("romnom", rom.file_name.as_str()),
                ("romtaille", size.as_str()),
            ];
            if !systemeid.is_empty() {
                params.push(("systemeid", &systemeid));
            }
            if let Some(m) = &md5 {
                params.push(("md5", m));
            }
            if let Some(r) = self.get(f, "jeuInfos.php", &params).await? {
                let jeu = &r["response"]["jeu"];
                if jeu["id"].as_str().is_some() {
                    self.remember(jeu);
                    return Ok(vec![self.candidate(jeu, md5.is_some())]);
                }
            }
        }
        let mut params = vec![("recherche", q)];
        if !systemeid.is_empty() {
            params.push(("systemeid", &systemeid));
        }
        let Some(r) = self.get(f, "jeuRecherche.php", &params).await? else {
            return Ok(Vec::new());
        };
        Ok(r["response"]["jeux"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|g| g["id"].as_str().is_some())
            .take(15)
            .map(|g| {
                self.remember(g);
                self.candidate(g, false)
            })
            .collect())
    }

    pub async fn fetch(&self, f: &dyn Fetch, id: &str) -> Result<Option<ProviderResult>, HttpError> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let known = self.seen.lock().unwrap_or_else(|e| e.into_inner()).get(id).cloned();
        let jeu = match known {
            Some(j) => j,
            None => match self.get(f, "jeuInfos.php", &[("gameid", id)]).await? {
                Some(r) => r["response"]["jeu"].clone(),
                None => Value::Null,
            },
        };
        if jeu["id"].as_str().is_none() {
            return Ok(None);
        }
        let c = self.candidate(&jeu, false);
        let dates = jeu["dates"].as_array().cloned().unwrap_or_default();
        let date = by_region(&dates).and_then(|d| d["text"].as_str()).map(String::from);
        let note: f64 = jeu["note"]["text"].as_str().and_then(|n| n.parse().ok()).unwrap_or(0.0);
        let names = |k: &str| -> Vec<String> {
            jeu[k]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| english(&x["noms"]))
                .collect()
        };
        let valid_date = date.filter(|d| {
            let b = d.as_bytes();
            (b.len() == 4 && b.iter().all(u8::is_ascii_digit))
                || (b.len() == 10
                    && b[4] == b'-'
                    && b[7] == b'-'
                    && d.replace('-', "").bytes().all(|x| x.is_ascii_digit()))
        });
        Ok(Some(ProviderResult {
            provider: "screenscraper".into(),
            provider_id: c.provider_id,
            name: c.name,
            summary: english(&jeu["synopsis"]),
            cover_url: c.cover_url,
            screenshots: self.media(&jeu, &SHOT_TYPES),
            genres: names("genres"),
            themes: Vec::new(),
            game_modes: names("modes"),
            release_date: valid_date,
            // Notes are out of 20.
            rating: (note > 0.0).then_some(note * 5.0),
            age_ratings: jeu["classifications"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| {
                    let t = x["type"].as_str()?;
                    let text = x["text"].as_str().filter(|s| !s.is_empty())?;
                    ["ESRB", "PEGI", "CERO", "USK", "ACB"]
                        .iter()
                        .any(|o| o.eq_ignore_ascii_case(t))
                        .then(|| AgeRating {
                            organization: t.to_uppercase(),
                            rating: text.into(),
                        })
                })
                .collect(),
            controller_support: None,
            steam_app_id: None,
        }))
    }
}

fn explain(status: u16) -> String {
    match status {
        401 | 403 => "ScreenScraper refused the login: check the developer ID, developer password and account".into(),
        423 => "ScreenScraper is offline at the moment".into(),
        426 => "ScreenScraper has blocked this app version".into(),
        429 | 430 => "ScreenScraper's quota is used up for today; it resets at midnight (France)".into(),
        s => format!("ScreenScraper answered {s}"),
    }
}

/// MD5 of a ROM file, or None for big files (discs) and unreadable ones.
async fn rom_md5(rom: &RomHints) -> Option<String> {
    if rom.size > MAX_HASH_BYTES {
        return None;
    }
    let path = rom.path.clone();
    tokio::task::spawn_blocking(move || {
        use md5::Digest;
        use std::io::Read;
        let mut file = std::fs::File::open(path).ok()?;
        let mut h = md5::Md5::new();
        let mut buf = vec![0u8; 1 << 20];
        loop {
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
    })
    .await
    .ok()
    .flatten()
}

// ---- TheGamesDB ---------------------------------------------------------------------------

// Keys come with a monthly allowance; matching uses two or three requests per game.
static TGDB_LIMIT: LazyLock<RateLimiter> = LazyLock::new(|| RateLimiter::new(500));

fn tgdb_platform(id: &str) -> Option<u32> {
    Some(match id {
        "pc" => 1,
        "nes" => 7,
        "snes" => 6,
        "n64" => 3,
        "gb" => 4,
        "gbc" => 41,
        "gba" => 5,
        "nds" => 8,
        "gamecube" => 2,
        "wii" => 9,
        "genesis" => 18,
        "saturn" => 17,
        "dreamcast" => 16,
        "ps1" => 10,
        "ps2" => 11,
        "ps3" => 12,
        "psp" => 13,
        "xbox" => 14,
        "android" => 4916,
        "switch" => 4971,
        _ => return None,
    })
}

/// TheGamesDB.net: community box art and descriptions, strong on consoles.
pub struct TheGamesDb {
    key: String,
    genres: tokio::sync::Mutex<Option<HashMap<i64, String>>>,
}

impl TheGamesDb {
    pub fn new(key: &str) -> Self {
        Self {
            key: key.into(),
            genres: tokio::sync::Mutex::new(None),
        }
    }

    pub fn enabled(&self) -> bool {
        !self.key.is_empty()
    }

    async fn get(&self, f: &dyn Fetch, path: &str, params: &[(&str, &str)]) -> Result<Value, HttpError> {
        let mut all = vec![("apikey", self.key.as_str())];
        all.extend_from_slice(params);
        limited_json(
            f,
            &TGDB_LIMIT,
            Req::get(format!("https://api.thegamesdb.net/v1{path}?{}", query(&all))),
        )
        .await
    }

    fn front(r: &Value, id: i64, size: &str) -> Option<String> {
        let box_ = &r["include"]["boxart"];
        let img = box_["data"][id.to_string()]
            .as_array()?
            .iter()
            .find(|i| i["type"].as_str() == Some("boxart") && i["side"].as_str() == Some("front"))?;
        let base = box_["base_url"][size]
            .as_str()
            .or(box_["base_url"]["original"].as_str())?;
        Some(format!("{base}{}", img["filename"].as_str()?))
    }

    pub async fn search(&self, f: &dyn Fetch, q: &str, system: Option<System>) -> Result<Vec<Candidate>, HttpError> {
        let platform = tgdb_platform(system.map(|s| s.id).unwrap_or("pc")).map(|p| p.to_string());
        let mut params = vec![("name", q), ("include", "boxart")];
        if let Some(p) = &platform {
            params.push(("filter[platform]", p));
        }
        let r = self.get(f, "/Games/ByGameName", &params).await?;
        Ok(r["data"]["games"]
            .as_array()
            .into_iter()
            .flatten()
            .take(15)
            .filter_map(|g| {
                let id = g["id"].as_i64()?;
                Some(Candidate {
                    provider: "thegamesdb".into(),
                    provider_id: id.to_string(),
                    name: g["game_title"].as_str()?.into(),
                    year: g["release_date"]
                        .as_str()
                        .and_then(|d| d.get(..4)?.parse().ok())
                        .filter(|y| *y != 0),
                    cover_url: Self::front(&r, id, "medium"),
                    exact: false,
                })
            })
            .collect())
    }

    async fn genre_names(&self, f: &dyn Fetch) -> Result<HashMap<i64, String>, HttpError> {
        let mut g = self.genres.lock().await;
        if g.is_none() {
            let r = self.get(f, "/Genres", &[]).await?;
            *g = Some(
                r["data"]["genres"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(_, v)| Some((v["id"].as_i64()?, v["name"].as_str()?.to_string())))
                    .collect(),
            );
        }
        Ok(g.clone().unwrap_or_default())
    }

    pub async fn fetch(&self, f: &dyn Fetch, id: &str) -> Result<Option<ProviderResult>, HttpError> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Ok(None);
        }
        let r = self
            .get(
                f,
                "/Games/ByGameID",
                &[
                    ("id", id),
                    ("fields", "players,genres,overview,rating,coop"),
                    ("include", "boxart"),
                ],
            )
            .await?;
        let g = &r["data"]["games"][0];
        let Some(gid) = g["id"].as_i64() else { return Ok(None) };
        let names = self.genre_names(f).await.unwrap_or_default();
        let shots = self
            .get(
                f,
                "/Games/Images",
                &[("games_id", id), ("filter[type]", "screenshot,fanart")],
            )
            .await
            .ok();
        let base = shots
            .as_ref()
            .and_then(|s| s["data"]["base_url"]["original"].as_str())
            .unwrap_or("")
            .to_string();
        let images: Vec<Value> = shots
            .as_ref()
            .and_then(|s| s["data"]["images"][id].as_array().cloned())
            .unwrap_or_default();
        let of = |t: &'static str| images.iter().filter(move |i| i["type"].as_str() == Some(t)).cloned();
        let screenshots = of("screenshot")
            .chain(of("fanart"))
            .take(8)
            .filter_map(|i| i["filename"].as_str().map(|f| format!("{base}{f}")))
            .collect();
        // "E - Everyone" -> E
        let esrb = g["rating"].as_str().and_then(|r| r.split(" - ").next()).map(str::trim);
        let age_ratings = match esrb {
            Some(e) if !e.is_empty() && e != "Not Rated" => vec![AgeRating {
                organization: "ESRB".into(),
                rating: e.into(),
            }],
            _ => Vec::new(),
        };
        let players = g["players"].as_i64();
        let modes = [
            match players {
                Some(p) if p > 1 => Some("Multiplayer"),
                Some(1) => Some("Single player"),
                _ => None,
            },
            (g["coop"].as_str() == Some("Yes")).then_some("Co-op"),
        ];
        let release = g["release_date"].as_str().filter(|d| {
            let b = d.as_bytes();
            b.len() == 10 && b[4] == b'-' && b[7] == b'-'
        });
        Ok(Some(ProviderResult {
            provider: "thegamesdb".into(),
            provider_id: gid.to_string(),
            name: g["game_title"].as_str().unwrap_or("").into(),
            summary: g["overview"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            cover_url: Self::front(&r, gid, "original"),
            screenshots,
            genres: g["genres"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_i64().and_then(|x| names.get(&x).cloned()))
                .collect(),
            themes: Vec::new(),
            game_modes: modes.into_iter().flatten().map(String::from).collect(),
            release_date: release.map(String::from),
            rating: None,
            age_ratings,
            controller_support: None,
            steam_app_id: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_credentials_out_of_stored_links() {
        let u = "https://neoclone.screenscraper.fr/api2/mediaJeu.php?devid=x&devpassword=y&softname=z&ssid=me&sspassword=pw&systemeid=1&media=box-2D";
        assert_eq!(
            strip_auth(u),
            "https://neoclone.screenscraper.fr/api2/mediaJeu.php?systemeid=1&media=box-2D"
        );
        assert!(is_screenscraper_url(u));
        assert!(!is_screenscraper_url("https://evil.example/?screenscraper.fr"));
        let s = ScreenScraper::new(SsCreds {
            dev_id: "d".into(),
            dev_password: "p".into(),
            ..Default::default()
        });
        assert_eq!(
            s.authorize("https://x.screenscraper.fr/m.php?a=1"),
            "https://x.screenscraper.fr/m.php?a=1&devid=d&devpassword=p&softname=LootDen"
        );
        assert_eq!(
            s.authorize("https://other.example/a.jpg"),
            "https://other.example/a.jpg"
        );
    }
}
