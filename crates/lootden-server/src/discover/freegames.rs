//! Free games to claim, from each store's own public listings: Epic's weekly giveaways, Steam
//! and GOG games that are 100% off, itch.io's top free games and a Prime Gaming link. Claiming
//! happens on the store; itch.io games can also be downloaded into the library with the admin's
//! itch.io key. Port of the TS `news/freegames.ts`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use fancy_regex::Regex;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;

use super::calendar::parse_steam_search;
use crate::metadata::http::{Fetch, Req, Resp};

const TTL: Duration = Duration::from_secs(3 * 3600);
const UA: &str = "Mozilla/5.0 (LootDen)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreeGame {
    pub store: &'static str,
    pub title: String,
    pub url: String,
    pub image: Option<String>,
    /// Limited-time giveaways end; always-free games don't.
    pub ends_at: Option<String>,
    /// Announced but not claimable yet (Epic shows next week's games).
    pub starts_at: Option<String>,
    pub upcoming: bool,
    /// "giveaway": normally paid, free for a while. "free": free to keep any time.
    pub kind: &'static str,
    /// itch.io games LootDen can download straight into the library (needs the itch.io key).
    pub can_add: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoreError {
    pub store: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreeGamesResult {
    pub games: Vec<FreeGame>,
    pub errors: Vec<StoreError>,
    pub itch_connected: bool,
}

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

fn is(re: &Regex, s: &str) -> bool {
    re.is_match(s).unwrap_or(false)
}

fn giveaway(store: &'static str, title: String, url: String, image: Option<String>) -> FreeGame {
    FreeGame {
        store,
        title,
        url,
        image,
        ends_at: None,
        starts_at: None,
        upcoming: false,
        kind: "giveaway",
        can_add: false,
    }
}

/// Prime Gaming has no public list, so it's a link to the monthly page.
fn prime() -> FreeGame {
    giveaway(
        "prime",
        "Prime Gaming: this month's free games".into(),
        "https://gaming.amazon.com/home".into(),
        None,
    )
}

fn s(v: &Value) -> Option<String> {
    v.as_str().map(String::from)
}

/// Epic's weekly free games, current and next, from the store's own promotions feed.
pub fn parse_epic(data: &Value) -> Vec<FreeGame> {
    let empty = Vec::new();
    let elements = data["data"]["Catalog"]["searchStore"]["elements"]
        .as_array()
        .unwrap_or(&empty);
    let free_offer = |list: &Value| -> Option<Value> {
        list.as_array()?
            .iter()
            .flat_map(|p| p["promotionalOffers"].as_array().cloned().unwrap_or_default())
            .find(|o| o["discountSetting"]["discountPercentage"].as_f64() == Some(0.0))
    };
    let mut out = Vec::new();
    for e in elements {
        let now = free_offer(&e["promotions"]["promotionalOffers"]);
        let next = free_offer(&e["promotions"]["upcomingPromotionalOffers"]);
        let Some(offer) = now.as_ref().or(next.as_ref()) else {
            continue;
        };
        // A current offer only counts while the price is really zero.
        let price = &e["price"]["totalPrice"]["discountPrice"];
        if now.is_some() && !price.is_null() && price.as_f64() != Some(0.0) {
            continue;
        }
        let slug_in = |m: &Value| {
            m.as_array()?
                .iter()
                .find_map(|m| m["pageSlug"].as_str().filter(|s| !s.is_empty()).map(String::from))
        };
        let slug = slug_in(&e["catalogNs"]["mappings"])
            .or_else(|| slug_in(&e["offerMappings"]))
            .or_else(|| s(&e["productSlug"]))
            .or_else(|| s(&e["urlSlug"]));
        let img = |t: &str| {
            e["keyImages"]
                .as_array()?
                .iter()
                .find(|k| k["type"] == t)
                .and_then(|k| s(&k["url"]))
        };
        out.push(FreeGame {
            store: "epic",
            title: e["title"].as_str().unwrap_or_default().to_string(),
            url: match slug {
                Some(slug) => format!(
                    "https://store.epicgames.com/en-US/p/{}",
                    slug.strip_suffix("/home").unwrap_or(&slug)
                ),
                None => "https://store.epicgames.com/en-US/free-games".into(),
            },
            image: img("OfferImageWide")
                .or_else(|| img("DieselStoreFrontWide"))
                .or_else(|| img("Thumbnail"))
                .or_else(|| img("OfferImageTall")),
            ends_at: s(&offer["endDate"]),
            starts_at: s(&offer["startDate"]),
            upcoming: now.is_none(),
            kind: "giveaway",
            can_add: false,
        });
    }
    out
}

/// JavaScript's `Number(x)` for the money amounts GOG sends as strings.
fn num(v: &Value, fallback: f64) -> f64 {
    match v {
        Value::Null => fallback,
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(t) if t.trim().is_empty() => 0.0,
        Value::String(t) => t.trim().parse().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// GOG games that are normally paid but free right now (demos and always-free games are left out).
pub fn parse_gog(data: &Value) -> Vec<FreeGame> {
    static DEMO_TAG: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^demo\b"));
    static DEMO: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\bdemo\b"));
    let empty = Vec::new();
    data["products"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .filter(|p| {
            num(&p["price"]["finalMoney"]["amount"], 1.0) == 0.0 && num(&p["price"]["baseMoney"]["amount"], 0.0) > 0.0
        })
        .filter(|p| {
            let title = p["title"].as_str().unwrap_or_default();
            let tagged = p["tags"]
                .as_array()
                .is_some_and(|t| t.iter().any(|t| is(&DEMO_TAG, t.as_str().unwrap_or_default())));
            !tagged && !is(&DEMO, title)
        })
        .map(|p| {
            giveaway(
                "gog",
                p["title"].as_str().unwrap_or_default().to_string(),
                s(&p["storeLink"]).unwrap_or_else(|| {
                    format!(
                        "https://www.gog.com/en/game/{}",
                        p["slug"].as_str().unwrap_or("undefined")
                    )
                }),
                s(&p["coverHorizontal"]),
            )
        })
        .collect()
}

/// itch.io's top-rated free games feed (RSS): games with a Windows or Linux build.
pub fn parse_itch_feed(xml: &str, can_add: bool) -> Vec<FreeGame> {
    static PC: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)windows|linux"));
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return Vec::new();
    };
    let field = |item: roxmltree::Node, name: &str| {
        item.children()
            .find(|c| c.is_element() && c.tag_name().name() == name)
            .map(|c| {
                c.descendants()
                    .filter_map(|d| if d.is_text() { d.text() } else { None })
                    .collect::<String>()
            })
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    };
    doc.descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "item")
        .filter(|i| is(&PC, &field(*i, "title").unwrap_or_default()))
        .take(30)
        .map(|i| FreeGame {
            store: "itch",
            title: field(i, "plainTitle").or_else(|| field(i, "title")).unwrap_or_default(),
            url: field(i, "link").or_else(|| field(i, "guid")).unwrap_or_default(),
            image: field(i, "imageurl"),
            ends_at: None,
            starts_at: None,
            upcoming: false,
            kind: "free",
            can_add,
        })
        .collect()
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ItchUpload {
    pub id: i64,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub demo: Option<bool>,
    /// Older API answers.
    #[serde(default)]
    pub p_windows: Option<bool>,
    #[serde(default)]
    pub p_linux: Option<bool>,
    #[serde(default)]
    pub p_osx: Option<bool>,
    #[serde(default)]
    pub p_android: Option<bool>,
    /// Current API answers: "p_windows", "p_linux", "p_osx", "p_android", "demo".
    #[serde(default)]
    pub traits: Vec<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

impl ItchUpload {
    fn has(&self, t: &str) -> bool {
        let flag = match t {
            "p_windows" => self.p_windows,
            "p_linux" => self.p_linux,
            "p_osx" => self.p_osx,
            "p_android" => self.p_android,
            "demo" => self.demo,
            _ => None,
        };
        flag == Some(true) || self.traits.iter().any(|x| x == t)
    }

    /// The platform the file name hints at, for uploads nobody tagged.
    fn guess(&self) -> Option<&'static str> {
        static WIN: LazyLock<Regex> = LazyLock::new(|| re(r"\.(exe|msi)$|\bwin(dows|32|64)?\b|\bpc\b"));
        static LINUX: LazyLock<Regex> =
            LazyLock::new(|| re(r"\.(appimage|sh|deb|rpm|x86_64)$|\blinux\b|\.tar\.(gz|xz|bz2)$"));
        static MAC: LazyLock<Regex> = LazyLock::new(|| re(r"\b(mac|osx|macos)\b|\.(dmg|pkg)$"));
        static ANDROID: LazyLock<Regex> = LazyLock::new(|| re(r"\.apk$|\bandroid\b"));
        let name = format!("{} {}", self.display_name.as_deref().unwrap_or(""), self.filename).to_lowercase();
        [
            (&*WIN, "win"),
            (&*LINUX, "linux"),
            (&*MAC, "mac"),
            (&*ANDROID, "android"),
        ]
        .into_iter()
        .find(|(r, _)| is(r, &name))
        .map(|(_, p)| p)
    }
}

/// The Windows (else Linux) download among a game's uploads, or why there is none.
pub fn pick_itch_upload(uploads: &[ItchUpload]) -> Result<&ItchUpload, String> {
    const NOT_GAMES: [&str; 9] = [
        "html",
        "soundtrack",
        "book",
        "video",
        "documentation",
        "mod",
        "audio_assets",
        "graphical_assets",
        "sourcecode",
    ];
    static ARCHIVE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\.(zip|7z|rar)$"));
    let files: Vec<&ItchUpload> = uploads
        .iter()
        .filter(|u| !NOT_GAMES.contains(&u.kind.as_deref().unwrap_or("default")))
        .collect();
    let full: Vec<&ItchUpload> = files
        .iter()
        .copied()
        .filter(|u| u.demo != Some(true) && !u.has("demo"))
        .collect();
    let pool = if full.is_empty() { &files } else { &full };
    let other_os = |u: &ItchUpload| u.has("p_osx") || u.has("p_android");
    let untagged: Vec<&ItchUpload> = pool
        .iter()
        .copied()
        .filter(|u| {
            !["p_osx", "p_android", "p_windows", "p_linux"].iter().any(|t| u.has(t))
                && u.guess().is_none()
                && is(&ARCHIVE, &u.filename)
        })
        .collect();
    let pick = pool
        .iter()
        .find(|u| u.has("p_windows"))
        .or_else(|| pool.iter().find(|u| u.has("p_linux")))
        .or_else(|| pool.iter().find(|u| !other_os(u) && u.guess() == Some("win")))
        .or_else(|| pool.iter().find(|u| !other_os(u) && u.guess() == Some("linux")))
        .copied()
        // One untagged archive with no other platform hints is usually the game.
        .or_else(|| if untagged.len() == 1 { Some(untagged[0]) } else { None });
    if let Some(p) = pick {
        return Ok(p);
    }
    if uploads.is_empty() {
        return Err("itch.io gave LootDen no downloads for this game. Paid games, and some pay-what-you-want ones, only list files for accounts that own them; use Download on itch.io and drop the file in the downloads folder".into());
    }
    if uploads.iter().all(|u| u.kind.as_deref() == Some("html")) {
        return Err("This game is browser-only on itch.io; there's nothing to download".into());
    }
    let mut others = Vec::new();
    for u in uploads {
        let o = if u.has("p_osx") || u.guess() == Some("mac") {
            Some("Mac")
        } else if u.has("p_android") || u.guess() == Some("android") {
            Some("Android")
        } else {
            None
        };
        if let Some(o) = o
            && !others.contains(&o)
        {
            others.push(o);
        }
    }
    Err(if others.is_empty() {
        "This game has no Windows or Linux download on itch.io".into()
    } else {
        format!("This game only has {} downloads on itch.io", others.join(" and "))
    })
}

#[derive(Default)]
pub struct FreeGames {
    cache: Mutex<Option<(Instant, FreeGamesResult)>>,
    /// itch.io requests go one at a time with a gap between them; this is when the last went.
    itch_last: tokio::sync::Mutex<Option<Instant>>,
    itch_ids: Mutex<HashMap<String, (String, String)>>,
}

fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .unwrap_or_default()
}

/// The pause between itch.io requests (`GM_ITCH_GAP_MS`, 1 s); none for test fakes.
fn itch_gap(fetch: &dyn Fetch) -> Duration {
    if !fetch.rate_limited() {
        return Duration::ZERO;
    }
    let ms = std::env::var("LOOTDEN_ITCH_GAP_MS")
        .or_else(|_| std::env::var("GM_ITCH_GAP_MS"))
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1000);
    Duration::from_millis(ms)
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&").replace("&#39;", "'").replace("&quot;", "\"")
}

impl FreeGames {
    pub fn reset(&self) {
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub async fn list(&self, fetch: &dyn Fetch, itch_connected: bool) -> FreeGamesResult {
        if let Some((at, r)) = &*self.cache.lock().unwrap_or_else(|e| e.into_inner())
            && at.elapsed() < TTL
        {
            return FreeGamesResult {
                itch_connected,
                ..r.clone()
            };
        }
        let json = |url: String| async move {
            let res = fetch.fetch(Req::get(&url).header("User-Agent", UA)).await?;
            if !res.ok() {
                return Err(format!("{} answered {}", host_of(&url), res.status));
            }
            serde_json::from_slice::<Value>(&res.body).map_err(|e| e.to_string())
        };
        let epic = async {
            json("https://store-site-backend-static.ak.epicgames.com/freeGamesPromotions?locale=en-US&country=US&allowCountries=US".into())
                .await
                .map(|d| parse_epic(&d))
        };
        let steam = async {
            let d = json("https://store.steampowered.com/search/results/?maxprice=free&specials=1&category1=998&count=50&start=0&infinite=1&cc=us&l=english".into()).await?;
            Ok::<_, String>(
                parse_steam_search(d["results_html"].as_str().unwrap_or_default())
                    .into_iter()
                    .map(|x| {
                        giveaway(
                            "steam",
                            x.name,
                            format!("https://store.steampowered.com/app/{}/", x.app_id),
                            Some(format!(
                                "https://cdn.cloudflare.steamstatic.com/steam/apps/{}/header.jpg",
                                x.app_id
                            )),
                        )
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let gog = async {
            json("https://catalog.gog.com/v1/catalog?limit=48&price=between:0,0&discounted=eq:true&order=desc:trending&productType=in:game,pack".into())
                .await
                .map(|d| parse_gog(&d))
        };
        let itch = async {
            let res = self
                .itch_fetch(fetch, Req::get("https://itch.io/games/top-rated/free.xml"))
                .await?;
            if !res.ok() {
                return Err(format!("itch.io answered {}", res.status));
            }
            Ok(parse_itch_feed(&String::from_utf8_lossy(&res.body), true))
        };
        let (epic, steam, gog, itch) = tokio::join!(epic, steam, gog, itch);
        let mut errors = Vec::new();
        let mut take = |store: &'static str, r: Result<Vec<FreeGame>, String>| {
            r.unwrap_or_else(|message| {
                errors.push(StoreError { store, message });
                Vec::new()
            })
        };
        let mut games = take("epic", epic);
        games.extend(take("steam", steam));
        games.extend(take("gog", gog));
        games.push(prime());
        games.extend(take("itch", itch));
        let result = FreeGamesResult {
            games,
            errors,
            itch_connected,
        };
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), result.clone()));
        result
    }

    /// Waits for itch.io's turn: one request at a time, a gap after the last one.
    async fn itch_turn(&self, gap: Duration) -> tokio::sync::MutexGuard<'_, Option<Instant>> {
        let mut last = self.itch_last.lock().await;
        if let Some(at) = *last {
            let wait = (at + gap).saturating_duration_since(Instant::now());
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
        }
        *last = Some(Instant::now());
        last
    }

    /// itch.io rate-limits bursts (429): a 429 is retried after the wait itch.io asks for (or
    /// 2, 4, 8 gaps), three times.
    async fn itch_fetch(&self, fetch: &dyn Fetch, req: Req) -> Result<Resp, String> {
        let gap = itch_gap(fetch);
        let mut attempt = 0;
        loop {
            let res = {
                let _turn = self.itch_turn(gap).await;
                fetch.fetch(req.clone().header("User-Agent", UA)).await?
            };
            if res.status != 429 || attempt >= 3 {
                if res.status == 429 {
                    return Err(
                        "itch.io is limiting how fast LootDen can ask right now. Try again in a minute or two.".into(),
                    );
                }
                return Ok(res);
            }
            let after = res
                .header("retry-after")
                .and_then(|v| v.trim().parse::<f64>().ok())
                .unwrap_or(0.0);
            let wait = if after > 0.0 {
                Duration::from_secs_f64(after)
            } else {
                gap * 2u32.pow(attempt + 1)
            };
            tokio::time::sleep(wait.min(Duration::from_secs(30))).await;
            attempt += 1;
        }
    }

    /// The game's id and title, from its page (or the page's data.json when the page won't load).
    async fn itch_game(&self, fetch: &dyn Fetch, url: &url::Url) -> Result<(String, String), String> {
        if let Some(k) = self
            .itch_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(url.as_str())
        {
            return Ok(k.clone());
        }
        static PATH_A: LazyLock<Regex> = LazyLock::new(|| re(r#"name="itch:path"\s+content="games/(\d+)""#));
        static PATH_B: LazyLock<Regex> = LazyLock::new(|| re(r#"content="games/(\d+)"\s+name="itch:path""#));
        static TITLE: LazyLock<Regex> = LazyLock::new(|| re(r#"<meta property="og:title" content="([^"]+)""#));
        let first = |r: &Regex, s: &str| r.captures(s).ok().flatten().map(|c| c[1].to_string());
        let page = self.itch_fetch(fetch, Req::get(url.as_str())).await;
        let (mut game_id, mut title) = (None, None);
        if let Ok(p) = &page
            && p.ok()
        {
            let html = String::from_utf8_lossy(&p.body);
            game_id = first(&PATH_A, &html).or_else(|| first(&PATH_B, &html));
            title = first(&TITLE, &html);
        }
        if game_id.is_none() {
            let data_url = format!(
                "{}{}/data.json",
                url.origin().ascii_serialization(),
                url.path().trim_end_matches('/')
            );
            if let Ok(d) = self.itch_fetch(fetch, Req::get(data_url)).await
                && d.ok()
                && let Ok(j) = serde_json::from_slice::<Value>(&d.body)
                && let Some(id) = j["id"].as_i64().filter(|id| *id != 0)
            {
                game_id = Some(id.to_string());
                title = title.or_else(|| s(&j["title"]));
            }
        }
        let Some(game_id) = game_id else {
            return Err(match page {
                Err(e) => e,
                Ok(p) if p.ok() => "Couldn't find the game on that page".into(),
                Ok(p) => format!("itch.io answered {}", p.status),
            });
        };
        let found = (
            game_id,
            decode_entities(&title.unwrap_or_else(|| url.path().replace('/', ""))),
        );
        self.itch_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(url.to_string(), found.clone());
        Ok(found)
    }

    /// Downloads a free itch.io game's Windows (or Linux) build into its own folder in the games
    /// folder, with the same API the itch.io app uses and the admin's own key.
    pub async fn add_itch_game(
        &self,
        fetch: &dyn Fetch,
        key: &str,
        page_url: &str,
        games_dir: &Path,
    ) -> Result<PathBuf, String> {
        if key.is_empty() {
            return Err("Add your itch.io API key under Settings, Other services first".into());
        }
        let url = url::Url::parse(page_url).map_err(|_| "Invalid URL".to_string())?;
        let host = url.host_str().unwrap_or_default();
        if !(host == "itch.io" || host.ends_with(".itch.io")) {
            return Err("That isn't an itch.io game page".into());
        }
        let (game_id, title) = self.itch_game(fetch, &url).await?;
        let auth = format!("Bearer {key}");
        let up = self
            .itch_fetch(
                fetch,
                Req::get(format!("https://api.itch.io/games/{game_id}/uploads")).header("Authorization", auth.clone()),
            )
            .await?;
        if !up.ok() {
            return Err(if up.status == 401 || up.status == 403 {
                "itch.io didn't accept the key".into()
            } else {
                format!("itch.io answered {}", up.status)
            });
        }
        let body: Value = serde_json::from_slice(&up.body).map_err(|e| e.to_string())?;
        let uploads: Vec<ItchUpload> = serde_json::from_value(body["uploads"].clone()).unwrap_or_default();
        let pick = pick_itch_upload(&uploads)?.clone();

        let name = lootden_shared::archives::safe_folder_name(&title);
        let folder = games_dir.join(&name);
        if tokio::fs::metadata(&folder).await.is_ok() {
            return Err(format!("{name} is already in the games folder"));
        }
        let temp = games_dir.join(format!(".itch-{game_id}.importing"));
        let _ = tokio::fs::remove_dir_all(&temp).await;
        tokio::fs::create_dir_all(&temp).await.map_err(|e| e.to_string())?;
        let r = async {
            let dl = {
                let _turn = self.itch_turn(itch_gap(fetch)).await;
                fetch
                    .open(
                        Req::get(format!("https://api.itch.io/uploads/{}/download", pick.id))
                            .header("Authorization", auth.clone())
                            .header("User-Agent", UA),
                    )
                    .await?
            };
            if !(200..300).contains(&dl.status) {
                return Err(format!("Download failed with {}", dl.status));
            }
            let file_name = Path::new(&pick.filename)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_else(|| "download".into());
            let mut out = tokio::fs::File::create(temp.join(file_name))
                .await
                .map_err(|e| e.to_string())?;
            let mut body = dl.body;
            while let Some(chunk) = body.next().await {
                out.write_all(&chunk?).await.map_err(|e| e.to_string())?;
            }
            out.flush().await.map_err(|e| e.to_string())?;
            // Closed before the folder is renamed: Windows won't move a folder with an open file.
            drop(out);
            // Remembered so update checks can compare with itch.io's newest upload (hidden from scans).
            let note = serde_json::json!({
                "gameId": game_id.parse::<i64>().unwrap_or(0),
                "uploadId": pick.id,
                "updatedAt": pick.updated_at.clone().unwrap_or_else(crate::scanner::now),
                "url": url.to_string(),
            });
            tokio::fs::write(temp.join(".itch.json"), note.to_string())
                .await
                .map_err(|e| e.to_string())?;
            tokio::fs::rename(&temp, &folder).await.map_err(|e| e.to_string())
        }
        .await;
        if let Err(e) = r {
            let _ = tokio::fs::remove_dir_all(&temp).await;
            return Err(e);
        }
        Ok(folder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_each_stores_free_listings() {
        let epic = json!({"data": {"Catalog": {"searchStore": {"elements": [
            {"title": "Free Now", "catalogNs": {"mappings": [{"pageSlug": "free-now-1a2b"}]},
             "keyImages": [{"type": "OfferImageWide", "url": "https://cdn/epic-wide.jpg"}],
             "price": {"totalPrice": {"discountPrice": 0, "originalPrice": 1999}},
             "promotions": {"promotionalOffers": [{"promotionalOffers": [{"startDate": "2026-10-09T15:00:00.000Z", "endDate": "2026-10-16T15:00:00.000Z", "discountSetting": {"discountPercentage": 0}}]}], "upcomingPromotionalOffers": []}},
            {"title": "Next Week", "productSlug": "next-week",
             "keyImages": [{"type": "Thumbnail", "url": "https://cdn/next.jpg"}],
             "price": {"totalPrice": {"discountPrice": 2499, "originalPrice": 2499}},
             "promotions": {"promotionalOffers": [], "upcomingPromotionalOffers": [{"promotionalOffers": [{"startDate": "2026-10-16T15:00:00.000Z", "endDate": "2026-10-23T15:00:00.000Z", "discountSetting": {"discountPercentage": 0}}]}]}},
            {"title": "Just On Sale", "promotions": {"promotionalOffers": [{"promotionalOffers": [{"startDate": "x", "endDate": "y", "discountSetting": {"discountPercentage": 50}}]}]}}
        ]}}}});
        let e = parse_epic(&epic);
        assert_eq!(
            e.iter()
                .map(|g| (g.title.as_str(), g.upcoming, g.url.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("Free Now", false, "https://store.epicgames.com/en-US/p/free-now-1a2b"),
                ("Next Week", true, "https://store.epicgames.com/en-US/p/next-week"),
            ]
        );
        assert_eq!(e[0].ends_at.as_deref(), Some("2026-10-16T15:00:00.000Z"));
        assert_eq!(e[0].image.as_deref(), Some("https://cdn/epic-wide.jpg"));

        let gog = json!({"products": [
            {"title": "Giveaway Game", "storeLink": "https://www.gog.com/en/game/giveaway", "coverHorizontal": "https://gog/g.png", "tags": [], "price": {"finalMoney": {"amount": "0.00"}, "baseMoney": {"amount": "9.99"}}},
            {"title": "Some Demo", "storeLink": "https://www.gog.com/en/game/demo", "tags": ["Demo (demo)"], "price": {"finalMoney": {"amount": "0.00"}, "baseMoney": {"amount": "0.00"}}}
        ]});
        assert_eq!(
            parse_gog(&gog).iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
            ["Giveaway Game"]
        );

        // Browser-only itch.io games can't be downloaded into the library, so they're left out.
        let itch = parse_itch_feed(ITCH, true);
        assert_eq!(
            itch.iter().map(|g| (g.title.as_str(), g.can_add)).collect::<Vec<_>>(),
            [("Tiny Quest", true)]
        );
        assert_eq!(itch[0].url, "https://maker.itch.io/tiny-quest");
    }

    pub const ITCH: &str = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Top rated free games</title>
<item><title>Tiny Quest [Free] [Adventure] [Windows] [Linux]</title><plainTitle>Tiny Quest</plainTitle><imageurl>https://img.itch.zone/q.png</imageurl><link>https://maker.itch.io/tiny-quest</link></item>
<item><title>Web Toy [Free] [Toy] [HTML5]</title><plainTitle>Web Toy</plainTitle><link>https://maker.itch.io/web-toy</link></item>
</channel></rss>"#;

    fn up(id: i64, filename: &str, traits: &[&str], kind: Option<&str>) -> ItchUpload {
        ItchUpload {
            id,
            filename: filename.into(),
            traits: traits.iter().map(|t| t.to_string()).collect(),
            kind: kind.map(String::from),
            ..Default::default()
        }
    }

    #[test]
    fn finds_itch_downloads_by_traits_or_file_name_and_says_why_not() {
        let id = |u: &[ItchUpload]| pick_itch_upload(u).map(|p| p.id).ok();
        let why = |u: &[ItchUpload]| pick_itch_upload(u).err().unwrap_or_default();
        // The current API lists platforms as traits rather than p_windows flags.
        assert_eq!(
            id(&[
                up(1, "OurLife-mac.zip", &["p_osx"], None),
                up(2, "OurLife-pc.zip", &["p_windows"], Some("default"))
            ]),
            Some(2)
        );
        // Untagged uploads go by name; a demo only counts when there's nothing else.
        assert_eq!(
            id(&[
                up(3, "HoloCure_demo.zip", &["p_windows", "demo"], None),
                up(4, "HoloCure.exe", &[], None)
            ]),
            Some(4)
        );
        assert_eq!(id(&[up(5, "game.zip", &[], None)]), Some(5));
        assert_eq!(id(&[up(6, "Game-Linux.tar.gz", &[], None)]), Some(6));
        assert!(why(&[]).contains("no downloads for this game"));
        assert!(why(&[up(7, "index.zip", &[], Some("html"))]).contains("browser-only"));
        assert!(
            why(&[up(8, "Game.dmg", &["p_osx"], None), up(9, "game.apk", &[], None)])
                .contains("only has Mac and Android")
        );
        // Old-style flags still count.
        let old = ItchUpload {
            id: 10,
            filename: "x.bin".into(),
            p_linux: Some(true),
            ..Default::default()
        };
        assert_eq!(id(&[old]), Some(10));
    }
}
