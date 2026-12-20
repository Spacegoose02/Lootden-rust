//! The add-ons that read a store's own web API: Steam, GOG, Epic, Xbox (OpenXBL), itch.io,
//! RetroAchievements and a JSON list. Ports of the TS `addons/*.ts` of the same names.

use std::sync::LazyLock;

use fancy_regex::Regex;
use lootden_shared::addons::{FieldLink, SignIn};
use serde_json::Value;

use super::types::{AddonCtx, AddonInfo, LibraryAddon, OwnedGame, field, json_of, text};
use crate::http::uri_component;
use crate::metadata::http::{BoxFuture, Fetch, Req, form_encode, query};

fn re(src: &str) -> Regex {
    Regex::new(src).expect("valid regex")
}

fn link(url: &str, label: &str) -> Option<FieldLink> {
    Some(FieldLink {
        url: url.into(),
        label: label.into(),
    })
}

fn iso_secs(secs: i64) -> String {
    crate::scanner::iso_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs.max(0) as u64))
}

// ---- Steam -------------------------------------------------------------------------------

const UA: &str = "Mozilla/5.0 (LootDen)";

/// A Steam profile link, custom URL name or 17-digit id as the 17-digit id.
pub async fn resolve_steam_id(input: &str, f: &dyn Fetch) -> Result<String, String> {
    static DIRECT: LazyLock<Regex> = LazyLock::new(|| re(r"(?:profiles/)?(7656\d{13})$"));
    static VANITY: LazyLock<Regex> = LazyLock::new(|| re(r"steamcommunity\.com/id/([^/?#]+)"));
    static NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^[\w-]{2,32}$"));
    static ID64: LazyLock<Regex> = LazyLock::new(|| re(r"<steamID64>(\d{17})</steamID64>"));
    let r = input.trim().trim_end_matches('/');
    if let Ok(Some(c)) = DIRECT.captures(r) {
        return Ok(c[1].to_string());
    }
    let vanity = match VANITY.captures(r) {
        Ok(Some(c)) => c[1].to_string(),
        _ if NAME.is_match(r).unwrap_or(false) => r.to_string(),
        _ => return Err("Paste your Steam profile link, custom URL name or 17-digit Steam ID".into()),
    };
    let res = f
        .fetch(
            Req::get(format!(
                "https://steamcommunity.com/id/{}/?xml=1",
                uri_component(&vanity)
            ))
            .header("User-Agent", UA),
        )
        .await?;
    if !res.ok() {
        return Err(format!("Steam answered {}", res.status));
    }
    let body = String::from_utf8_lossy(&res.body);
    match ID64.captures(&body) {
        Ok(Some(c)) => Ok(c[1].to_string()),
        _ => Err(format!("No Steam profile called \"{vanity}\"")),
    }
}

pub struct Steam(AddonInfo);

pub fn steam() -> Steam {
    Steam(AddonInfo {
        id: "steam",
        name: "Steam",
        description: "Your Steam games and play time. Sign in with Steam, or paste your profile link; your profile's Game details must be Public. Needs a free Steam Web API key unless an admin set one for everyone.",
        homepage: Some("https://steamcommunity.com/dev/apikey"),
        fields: vec![
            lootden_shared::addons::AddonField {
                required: true,
                placeholder: Some("https://steamcommunity.com/id/yourname".into()),
                help: Some("Your profile link, custom URL name or 17-digit Steam ID".into()),
                ..field("steamId", "Steam profile")
            },
            lootden_shared::addons::AddonField {
                required: true,
                secret: true,
                shared: true,
                help: Some("From steamcommunity.com/dev/apikey (any domain name works)".into()),
                ..field("apiKey", "Steam Web API key")
            },
        ],
        sign_in: Some(SignIn {
            label: "Sign in with Steam".into(),
            start: "/api/addons/steam/signin".into(),
        }),
    })
}

impl LibraryAddon for Steam {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            let steam_id = resolve_steam_id(ctx.get("steamId"), ctx.fetch.as_ref()).await?;
            let url = format!(
                "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?{}",
                query(&[
                    ("key", ctx.get("apiKey")),
                    ("steamid", &steam_id),
                    ("include_appinfo", "1"),
                    ("include_played_free_games", "1"),
                ])
            );
            let res = ctx.send(Req::get(url)).await?;
            if res.status == 401 || res.status == 403 {
                return Err("Steam refused the API key; check it at steamcommunity.com/dev/apikey".into());
            }
            if !res.ok() {
                return Err(format!("Steam answered {}", res.status));
            }
            let body = json_of(&res);
            // A private profile (or private game details) comes back as an empty response.
            let Some(games) = body["response"]["games"].as_array() else {
                return Err(
                    "Steam listed no games. In Steam, Edit Profile, Privacy Settings, set Game details to Public"
                        .into(),
                );
            };
            Ok(games
                .iter()
                .filter_map(|g| {
                    let name = g["name"].as_str().filter(|n| !n.is_empty())?;
                    let id = g["appid"].as_i64()?.to_string();
                    let minutes = g["playtime_forever"].as_i64().unwrap_or(0);
                    let last = g["rtime_last_played"].as_i64().unwrap_or(0);
                    Some(OwnedGame {
                        title: name.into(),
                        cover_url: Some(crate::images::steam_cover(&id)),
                        store_url: Some(format!("https://store.steampowered.com/app/{id}")),
                        playtime_seconds: (minutes != 0).then_some(minutes * 60),
                        last_played_at: (last != 0).then(|| iso_secs(last)),
                        external_id: id,
                        launch_url: None,
                    })
                })
                .collect())
        })
    }

    fn launch_url(&self, app_id: &str) -> Option<String> {
        Some(format!("steam://rungameid/{app_id}"))
    }
}

// ---- A JSON list -------------------------------------------------------------------------

/// A games list at an address you choose: for stores without an add-on yet, or a list exported
/// from another launcher. Accepts a JSON array, or `{ "games": [...] }`.
pub struct JsonList(AddonInfo);

pub fn json_list() -> JsonList {
    JsonList(AddonInfo {
        id: "json-list",
        name: "Other library",
        description: "Any other store or launcher: a JSON list of your games at an address you choose.",
        homepage: None,
        fields: vec![
            lootden_shared::addons::AddonField {
                placeholder: Some("https://example.com/my-games.json".into()),
                required: true,
                help: Some("A JSON array of games, each with at least a title".into()),
                ..field("url", "List address")
            },
            lootden_shared::addons::AddonField {
                secret: true,
                help: Some("Sent as a Bearer token".into()),
                ..field("token", "Access token (optional)")
            },
        ],
        sign_in: None,
    })
}

impl LibraryAddon for JsonList {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            let url = url::Url::parse(ctx.get("url")).map_err(|_| "Invalid URL".to_string())?;
            if !matches!(url.scheme(), "https" | "http") {
                return Err("The list address must start with http:// or https://".into());
            }
            let mut req = Req::get(url.as_str());
            if !ctx.get("token").is_empty() {
                req = req.header("Authorization", format!("Bearer {}", ctx.get("token")));
            }
            let res = ctx.send(req).await?;
            if !res.ok() {
                return Err(format!("The list address answered {}", res.status));
            }
            let body: Value = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
            let items = match &body {
                Value::Array(a) => a.clone(),
                _ => match body.get("games") {
                    Some(Value::Array(a)) => a.clone(),
                    _ => return Err("The list isn't a JSON array of games".into()),
                },
            };
            let mut out = Vec::new();
            for raw in &items {
                let Some(title) = text(&raw["title"]).or_else(|| text(&raw["name"])) else {
                    continue;
                };
                let id = match raw.get("id") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(s)) => s.trim().to_string(),
                    Some(v) => crate::stardewmods::js_string(v).trim().to_string(),
                };
                let minutes = match &raw["playtimeMinutes"] {
                    Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
                    Value::String(s) => s.trim().parse().unwrap_or(f64::NAN),
                    _ => f64::NAN,
                };
                out.push(OwnedGame {
                    external_id: if id.is_empty() { title.clone() } else { id },
                    cover_url: text(&raw["cover"]),
                    store_url: text(&raw["url"]),
                    launch_url: text(&raw["launch"]),
                    playtime_seconds: (minutes.is_finite() && minutes > 0.0).then(|| (minutes * 60.0).round() as i64),
                    last_played_at: text(&raw["lastPlayed"]),
                    title,
                });
            }
            Ok(out)
        })
    }
}

// ---- itch.io ------------------------------------------------------------------------------

pub struct Itch(AddonInfo);

pub fn itch() -> Itch {
    Itch(AddonInfo {
        id: "itch",
        name: "itch.io",
        description: "Games you bought or claimed on itch.io, including bundles.",
        homepage: Some("https://itch.io/user/settings/api-keys"),
        fields: vec![lootden_shared::addons::AddonField {
            required: true,
            secret: true,
            link: link("https://itch.io/user/settings/api-keys", "Make a key"),
            help: Some("Generate a new API key and paste it here".into()),
            ..field("apiKey", "itch.io API key")
        }],
        sign_in: None,
    })
}

impl LibraryAddon for Itch {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            static INVALID: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)invalid key"));
            let mut out = Vec::new();
            let mut seen: Vec<i64> = Vec::new();
            for page in 1..=200 {
                let url = format!(
                    "https://itch.io/api/1/{}/my-owned-keys?page={page}",
                    uri_component(ctx.get("apiKey"))
                );
                let res = ctx.send(Req::get(url)).await?;
                let body = json_of(&res);
                if let Some(first) = body["errors"].as_array().and_then(|e| e.first()) {
                    let msg = first.as_str().unwrap_or_default();
                    return Err(if INVALID.is_match(msg).unwrap_or(false) {
                        "itch.io refused the API key; make a new one in your itch.io settings".into()
                    } else {
                        msg.into()
                    });
                }
                if !res.ok() {
                    return Err(format!("itch.io answered {}", res.status));
                }
                let keys = body["owned_keys"].as_array().cloned().unwrap_or_default();
                for k in &keys {
                    let g = &k["game"];
                    let (Some(id), Some(title)) = (g["id"].as_i64(), g["title"].as_str().filter(|t| !t.is_empty()))
                    else {
                        continue;
                    };
                    // Soundtracks, comics, tools and assets are on itch.io too; games only.
                    let class = g["classification"].as_str().unwrap_or("");
                    if seen.contains(&id) || (!class.is_empty() && class != "game") {
                        continue;
                    }
                    seen.push(id);
                    out.push(OwnedGame {
                        external_id: id.to_string(),
                        title: title.into(),
                        cover_url: g["cover_url"].as_str().map(String::from),
                        store_url: g["url"].as_str().map(String::from),
                        launch_url: Some(format!("itch://games/{id}")),
                        ..Default::default()
                    });
                }
                if keys.is_empty() || (keys.len() as i64) < body["per_page"].as_i64().unwrap_or(50) {
                    break;
                }
            }
            Ok(out)
        })
    }
}

// ---- RetroAchievements ---------------------------------------------------------------------

pub const RA_API: &str = "https://retroachievements.org/API";

/// Achievements for console games played in emulators. Connecting lists no store games.
pub struct RetroAchievements(AddonInfo);

pub fn retro_achievements() -> RetroAchievements {
    RetroAchievements(AddonInfo {
        id: "retroachievements",
        name: "RetroAchievements",
        description: "Achievements for console games you play in emulators (sign in to RetroAchievements in RetroArch, DuckStation or PCSX2 too). Adds no games to the library, only their achievements.",
        homepage: Some("https://retroachievements.org/settings"),
        fields: vec![
            lootden_shared::addons::AddonField {
                required: true,
                placeholder: Some("YourName".into()),
                ..field("username", "RetroAchievements user name")
            },
            lootden_shared::addons::AddonField {
                required: true,
                secret: true,
                link: link("https://retroachievements.org/settings", "Find it under Settings, Keys"),
                help: Some("Your personal Web API key from retroachievements.org, Settings, Keys".into()),
                ..field("apiKey", "Web API key")
            },
        ],
        sign_in: None,
    })
}

impl LibraryAddon for RetroAchievements {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            // Only checks the account works: RetroAchievements games aren't games to start.
            let url = format!(
                "{RA_API}/API_GetUserProfile.php?{}",
                query(&[("u", ctx.get("username")), ("y", ctx.get("apiKey"))])
            );
            let res = ctx.send(Req::get(url)).await?;
            if res.status == 401 || res.status == 403 {
                return Err("RetroAchievements refused the key; copy it again from Settings, Keys".into());
            }
            if !res.ok() {
                return Err(format!("RetroAchievements answered {}", res.status));
            }
            if text(&json_of(&res)["User"]).is_none() && !json_of(&res)["User"].is_number() {
                return Err("RetroAchievements doesn't know that user name".into());
            }
            Ok(vec![])
        })
    }
}

// ---- Xbox (OpenXBL) ------------------------------------------------------------------------

/// OpenXBL's API. It moved from xbl.io/api to api.xbl.io; the old address can answer with an empty history.
pub const OPENXBL_API: &str = "https://api.xbl.io";
const LEGACY_XBL: &str = "https://xbl.io/api";

fn titles_of(body: &Value) -> Vec<Value> {
    let arr = |v: &Value| v.as_array().cloned();
    arr(body)
        .or_else(|| arr(&body["titles"]))
        .or_else(|| arr(&body["content"]))
        .or_else(|| arr(&body["content"]["titles"]))
        .or_else(|| arr(&body["data"]["titles"]))
        .unwrap_or_default()
}

/// The games an account has played, from OpenXBL's title history, the old address as a fallback.
pub async fn open_xbl_titles(api_key: &str, f: &dyn Fetch) -> Result<Vec<Value>, String> {
    let mut first_error: Option<String> = None;
    for url in [
        format!("{OPENXBL_API}/v2/titles"),
        format!("{LEGACY_XBL}/v2/player/titleHistory"),
    ] {
        let req = Req::get(url)
            .header("X-Authorization", api_key)
            .header("Accept", "application/json")
            .header("Accept-Language", "en-US");
        let res = match f.fetch(req).await {
            Ok(r) => r,
            Err(_) => {
                first_error.get_or_insert_with(|| "Couldn't reach OpenXBL".into());
                continue;
            }
        };
        if res.status == 401 || res.status == 403 {
            return Err("OpenXBL refused the key; copy it again from xbl.io".into());
        }
        if res.status == 429 {
            return Err("OpenXBL's hourly limit was reached; try again later".into());
        }
        if !res.ok() {
            first_error.get_or_insert_with(|| format!("OpenXBL answered {}", res.status));
            continue;
        }
        let titles = titles_of(&json_of(&res));
        if !titles.is_empty() {
            return Ok(titles);
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(vec![]),
    }
}

pub struct Xbox(AddonInfo);

pub fn xbox() -> Xbox {
    Xbox(AddonInfo {
        id: "xbox",
        name: "Xbox",
        description: "Games your Xbox account has played on console or PC, through a free OpenXBL key.",
        homepage: Some("https://xbl.io/"),
        fields: vec![lootden_shared::addons::AddonField {
            required: true,
            secret: true,
            link: link("https://xbl.io/", "Get a key at xbl.io"),
            help: Some("Sign in there with your Microsoft account, then copy the personal API key".into()),
            ..field("apiKey", "OpenXBL API key")
        }],
        sign_in: None,
    })
}

impl LibraryAddon for Xbox {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            let titles = open_xbl_titles(ctx.get("apiKey"), ctx.fetch.as_ref()).await?;
            let mut out = Vec::new();
            for t in titles {
                let (Some(id), Some(name)) = (text(&t["titleId"]), text(&t["name"])) else {
                    continue;
                };
                // Apps (Netflix, the Xbox app itself) are in the history too.
                let kind = t["type"].as_str().unwrap_or("");
                if !kind.is_empty() && kind != "Game" {
                    continue;
                }
                let bing = text(&t["bingId"]);
                let on_pc = t["devices"].as_array().is_some_and(|d| d.iter().any(|x| x == "PC"));
                out.push(OwnedGame {
                    external_id: id,
                    title: name,
                    cover_url: text(&t["displayImage"]).map(|u| match u.strip_prefix("http:") {
                        Some(rest) => format!("https:{rest}"),
                        None => u,
                    }),
                    store_url: bing.as_ref().map(|b| format!("https://www.xbox.com/games/store/x/{b}")),
                    launch_url: bing.filter(|_| on_pc).map(|b| format!("msxbox://game/?productId={b}")),
                    last_played_at: text(&t["titleHistory"]["lastTimePlayed"]),
                    ..Default::default()
                });
            }
            Ok(out)
        })
    }
}

// ---- GOG -----------------------------------------------------------------------------------

// GOG has no public API for libraries. These are the GOG Galaxy client's public credentials,
// the same ones Heroic, Playnite and lgogdownloader sign in with.
const GOG_CLIENT_ID: &str = "46899977096215655";
const GOG_CLIENT_SECRET: &str = "9d85c43b1482497dbbce61f6e4aa173a433796eeae2ca8c5f6129f2dc4de46d9";
const GOG_REDIRECT: &str = "https://embed.gog.com/on_login_success?origin=client";

pub fn gog_login_url() -> String {
    format!(
        "https://auth.gog.com/auth?client_id={GOG_CLIENT_ID}&redirect_uri={}&response_type=code&layout=client2",
        uri_component(GOG_REDIRECT)
    )
}

/// The code from what was pasted: the code itself, or the whole address GOG ended on.
pub fn gog_code(input: &str) -> String {
    let t = input.trim();
    match url::Url::parse(t) {
        Ok(u) => u
            .query_pairs()
            .find(|(k, _)| k == "code")
            .map(|(_, v)| v.into_owned())
            .unwrap_or_else(|| t.into()),
        Err(_) => t.into(),
    }
}

pub struct Gog(AddonInfo);

pub fn gog() -> Gog {
    Gog(AddonInfo {
        id: "gog",
        name: "GOG",
        description: "Your GOG games. Sign in once on GOG's page; LootDen keeps the sign-in fresh after that.",
        homepage: Some("https://www.gog.com/"),
        fields: vec![lootden_shared::addons::AddonField {
            one_time: true,
            secret: true,
            link: Some(FieldLink { url: gog_login_url(), label: "Sign in to GOG".into() }),
            help: Some("Sign in, then paste the address the page ends on (or just the code after code=). Only needed the first time.".into()),
            ..field("code", "GOG sign-in code")
        }],
        sign_in: None,
    })
}

/// Saves the refresh token and answers the access token; None when the store refused.
async fn oauth(ctx: &AddonCtx, req: Req) -> Result<Option<String>, String> {
    let res = ctx.send(req).await?;
    let body = json_of(&res);
    let (Some(access), Some(refresh)) = (text(&body["access_token"]), text(&body["refresh_token"])) else {
        return Ok(None);
    };
    if !res.ok() {
        return Ok(None);
    }
    ctx.save(
        [
            ("code".to_string(), String::new()),
            ("refreshToken".to_string(), refresh),
        ]
        .into_iter()
        .collect(),
    );
    Ok(Some(access))
}

impl LibraryAddon for Gog {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            let token = |params: Vec<(&str, String)>| {
                let mut all: Vec<(&str, String)> = vec![
                    ("client_id", GOG_CLIENT_ID.into()),
                    ("client_secret", GOG_CLIENT_SECRET.into()),
                ];
                all.extend(params);
                let pairs: Vec<(&str, &str)> = all.iter().map(|(k, v)| (*k, v.as_str())).collect();
                Req::get(format!("https://auth.gog.com/token?{}", query(&pairs)))
            };
            let access = if !ctx.get("code").is_empty() {
                let req = token(vec![
                    ("grant_type", "authorization_code".into()),
                    ("code", gog_code(ctx.get("code"))),
                    ("redirect_uri", GOG_REDIRECT.into()),
                ]);
                oauth(ctx, req).await?.ok_or(
                    "GOG didn't accept that code. Codes work once and only for a few minutes; sign in again and paste the new one",
                )?
            } else if !ctx.get("refreshToken").is_empty() {
                let req = token(vec![
                    ("grant_type", "refresh_token".into()),
                    ("refresh_token", ctx.get("refreshToken").into()),
                ]);
                oauth(ctx, req)
                    .await?
                    .ok_or("GOG signed LootDen out. Use Sign in to GOG again and paste the new code")?
            } else {
                return Err("Use Sign in to GOG, then paste the code".into());
            };
            let mut out = Vec::new();
            let (mut page, mut pages) = (1, 1);
            while page <= pages && page <= 50 {
                let url =
                    format!("https://embed.gog.com/account/getFilteredProducts?mediaType=1&sortBy=title&page={page}");
                let res = ctx
                    .send(Req::get(url).header("Authorization", format!("Bearer {access}")))
                    .await?;
                if !res.ok() {
                    return Err(format!("GOG answered {}", res.status));
                }
                let body: Value = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
                pages = body["totalPages"].as_i64().unwrap_or(1);
                for p in body["products"].as_array().into_iter().flatten() {
                    let (Some(title), Some(id)) = (p["title"].as_str().filter(|t| !t.is_empty()), p["id"].as_i64())
                    else {
                        continue;
                    };
                    if p["isGame"] == Value::Bool(false) {
                        continue;
                    }
                    // GOG's product images are a base address; a size suffix picks the variant.
                    let cover = p["image"].as_str().filter(|s| !s.is_empty()).map(|i| {
                        let bare = i
                            .strip_prefix("https:")
                            .or_else(|| i.strip_prefix("http:"))
                            .unwrap_or(i);
                        format!("https:{bare}_392.jpg")
                    });
                    let store = p["url"].as_str().filter(|s| !s.is_empty()).map(|u| {
                        let path = u
                            .strip_prefix("https://www.gog.com")
                            .or_else(|| u.strip_prefix("http://www.gog.com"))
                            .unwrap_or(u);
                        format!("https://www.gog.com{}{path}", if u.starts_with('/') { "" } else { "/" })
                    });
                    out.push(OwnedGame {
                        external_id: id.to_string(),
                        title: title.into(),
                        cover_url: cover,
                        store_url: store,
                        ..Default::default()
                    });
                }
                page += 1;
            }
            Ok(out)
        })
    }

    fn launch_url(&self, id: &str) -> Option<String> {
        Some(format!("goggalaxy://openGameView/{id}"))
    }
}

// ---- Epic Games ----------------------------------------------------------------------------

// Epic has no public library API. These are the Epic Games Launcher's public credentials, the
// same ones Legendary and Heroic sign in with.
const EPIC_BASIC: &str = "MzRhMDJjZjhmNDQxNGUyOWIxNTkyMTg3NmRhMzZmOWE6ZGFhZmJjY2M3Mzc3NDUwMzlkZmZlNTNkOTRmYzc2Y2Y=";
const EPIC_OAUTH: &str = "https://account-public-service-prod03.ol.epicgames.com/account/api/oauth/token";
const EPIC_LIBRARY: &str = "https://library-service.live.use1a.on.epicgames.com/library/api/public/items";
const EPIC_CATALOG: &str = "https://catalog-public-service-prod06.ol.epicgames.com/catalog/api/shared/namespace";
pub const EPIC_LOGIN_URL: &str = "https://www.epicgames.com/id/login?redirectUrl=https%3A%2F%2Fwww.epicgames.com%2Fid%2Fapi%2Fredirect%3FclientId%3D34a02cf8f4414e29b15921876da36f9a%26responseType%3Dcode";

/// The code from what was pasted: the code, or the JSON Epic's redirect page shows.
pub fn epic_code(input: &str) -> String {
    let t = input.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t)
        && let Some(c) = v["authorizationCode"].as_str().filter(|c| !c.is_empty())
    {
        return c.into();
    }
    let t = t.strip_prefix('"').unwrap_or(t);
    t.strip_suffix('"').unwrap_or(t).into()
}

pub struct Epic(AddonInfo);

pub fn epic() -> Epic {
    Epic(AddonInfo {
        id: "epic",
        name: "Epic Games",
        description: "Your Epic Games Store games, including the free ones you claimed. Sign in once on Epic's page; LootDen keeps the sign-in fresh after that.",
        homepage: Some("https://store.epicgames.com/"),
        fields: vec![lootden_shared::addons::AddonField {
            one_time: true,
            secret: true,
            link: link(EPIC_LOGIN_URL, "Sign in to Epic"),
            help: Some("Sign in; the page then shows a short text with \"authorizationCode\". Paste all of it (or just the code). Only needed the first time.".into()),
            ..field("code", "Epic sign-in code")
        }],
        sign_in: None,
    })
}

impl LibraryAddon for Epic {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            let token = |params: Vec<(&str, String)>| {
                let mut body: Vec<String> = params
                    .iter()
                    .map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v)))
                    .collect();
                body.push("token_type=eg1".into());
                Req::post(EPIC_OAUTH, body.join("&"))
                    .header("Authorization", format!("Basic {EPIC_BASIC}"))
                    .header("Content-Type", "application/x-www-form-urlencoded")
            };
            let access = if !ctx.get("code").is_empty() {
                let req = token(vec![
                    ("grant_type", "authorization_code".into()),
                    ("code", epic_code(ctx.get("code"))),
                ]);
                oauth(ctx, req).await?.ok_or(
                    "Epic didn't accept that code. Codes work once and only for a few minutes; sign in again and paste the new one",
                )?
            } else if !ctx.get("refreshToken").is_empty() {
                let req = token(vec![
                    ("grant_type", "refresh_token".into()),
                    ("refresh_token", ctx.get("refreshToken").into()),
                ]);
                oauth(ctx, req)
                    .await?
                    .ok_or("Epic signed LootDen out. Use Sign in to Epic again and paste the new code")?
            } else {
                return Err("Use Sign in to Epic, then paste the code".into());
            };
            let auth = format!("Bearer {access}");
            let mut records: Vec<Value> = Vec::new();
            let mut cursor: Option<String> = None;
            for _ in 0..50 {
                let mut q = vec![("includeMetadata", "true")];
                if let Some(c) = &cursor {
                    q.push(("cursor", c));
                }
                let res = ctx
                    .send(Req::get(format!("{EPIC_LIBRARY}?{}", query(&q))).header("Authorization", auth.clone()))
                    .await?;
                if !res.ok() {
                    return Err(format!("Epic's library answered {}", res.status));
                }
                let body: Value = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
                records.extend(body["records"].as_array().cloned().unwrap_or_default());
                cursor = text(&body["responseMetadata"]["nextCursor"]);
                if cursor.is_none() {
                    break;
                }
            }
            // Unreal Engine marketplace assets live in the "ue" namespace; private sandboxes are test builds.
            let mut by_namespace: Vec<(String, Vec<Value>)> = Vec::new();
            for r in records {
                let ns = r["namespace"].as_str().unwrap_or("").to_string();
                if ns == "ue" || r["sandboxType"] == "PRIVATE" || r["appName"].as_str().unwrap_or("").is_empty() {
                    continue;
                }
                match by_namespace.iter_mut().find(|(n, _)| *n == ns) {
                    Some((_, v)) => v.push(r),
                    None => by_namespace.push((ns, vec![r])),
                }
            }
            let mut out = Vec::new();
            for (ns, recs) in by_namespace {
                let mut q: Vec<(&str, &str)> = recs
                    .iter()
                    .map(|r| ("id", r["catalogItemId"].as_str().unwrap_or("")))
                    .collect();
                q.extend([("includeDLCDetails", "true"), ("country", "US"), ("locale", "en")]);
                let url = format!("{EPIC_CATALOG}/{}/bulk/items?{}", uri_component(&ns), query(&q));
                let res = ctx.send(Req::get(url).header("Authorization", auth.clone())).await?;
                let items = if res.ok() { json_of(&res) } else { Value::Null };
                for r in &recs {
                    let item = &items[r["catalogItemId"].as_str().unwrap_or("")];
                    let Some(title) = item["title"].as_str().filter(|t| !t.is_empty()) else {
                        continue;
                    };
                    // Add-ons and DLC point at their main game; only the games themselves are listed.
                    let extra = item["categories"]
                        .as_array()
                        .is_some_and(|c| c.iter().any(|c| c["path"] == "addons" || c["path"] == "digitalextras"));
                    if !item["mainGameItem"].is_null() || extra {
                        continue;
                    }
                    let image = |kind: &str| {
                        item["keyImages"]
                            .as_array()
                            .and_then(|k| k.iter().find(|i| i["type"] == kind))
                            .and_then(|i| i["url"].as_str().map(String::from))
                    };
                    let slug = item["customAttributes"]["com.epicgames.app.productSlug"]["value"].as_str();
                    let app = r["appName"].as_str().unwrap_or("");
                    out.push(OwnedGame {
                        external_id: app.into(),
                        title: title.into(),
                        cover_url: image("DieselGameBoxTall")
                            .or_else(|| image("OfferImageTall"))
                            .or_else(|| image("Thumbnail"))
                            .or_else(|| image("DieselGameBox")),
                        store_url: slug
                            .filter(|s| !s.is_empty())
                            .map(|s| format!("https://store.epicgames.com/p/{}", s.strip_suffix("/home").unwrap_or(s))),
                        launch_url: Some(format!(
                            "com.epicgames.launcher://apps/{}?action=launch&silent=true",
                            uri_component(&format!("{ns}:{}:{app}", r["catalogItemId"].as_str().unwrap_or("")))
                        )),
                        ..Default::default()
                    });
                }
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_pasted_sign_in_codes() {
        assert_eq!(
            gog_code("https://embed.gog.com/on_login_success?origin=client&code=abc"),
            "abc"
        );
        assert_eq!(gog_code(" abc "), "abc");
        assert_eq!(epic_code(r#"{"redirectUrl":"x","authorizationCode":"e1"}"#), "e1");
        assert_eq!(epic_code("\"e2\""), "e2");
        assert_eq!(
            EPIC_BASIC,
            "MzRhMDJjZjhmNDQxNGUyOWIxNTkyMTg3NmRhMzZmOWE6ZGFhZmJjY2M3Mzc3NDUwMzlkZmZlNTNkOTRmYzc2Y2Y="
        );
    }
}
