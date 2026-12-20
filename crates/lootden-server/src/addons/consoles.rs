//! Humble Bundle, PlayStation and Xbox console add-ons. Ports of the TS `addons/humble.ts`,
//! `playstation.ts` and `xbox-console.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use fancy_regex::Regex;
use lootden_shared::addons::{AddonField, FieldLink, XBOX_CONSOLE_ADDON, is_xbox_console_id, xbox_remote_play_url};
use serde_json::Value;

use super::stores::open_xbl_titles;
use super::types::{AddonCtx, AddonInfo, LibraryAddon, OwnedGame, field, json_of, text};
use crate::http::uri_component;
use crate::metadata::http::{BoxFuture, Req, query};

fn re(src: &str) -> Regex {
    Regex::new(src).expect("valid regex")
}

fn link(url: &str, label: &str) -> Option<FieldLink> {
    Some(FieldLink {
        url: url.into(),
        label: label.into(),
    })
}

/// A title without ™, ® and ©.
fn plain_title(s: &str) -> String {
    s.replace(['™', '®', '©'], "").trim().to_string()
}

/// One pair of surrounding double quotes off, as `.replace(/^"|"$/g, "")` does.
fn unquote(s: &str) -> String {
    let s = s.strip_prefix('"').unwrap_or(s);
    s.strip_suffix('"').unwrap_or(s).to_string()
}

// ---- Humble Bundle -------------------------------------------------------------------------

const HUMBLE: &str = "https://www.humblebundle.com";

/// The cookie's value from what was pasted: the value, "_simpleauth_sess=…" or a whole Cookie header.
pub fn humble_session(input: &str) -> String {
    static SESS: LazyLock<Regex> = LazyLock::new(|| re(r#"_simpleauth_sess=("?)([^";\s]+)\1"#));
    let t = input.trim();
    match SESS.captures(t) {
        Ok(Some(c)) => unquote(&c[2]),
        _ => unquote(t),
    }
}

/// The games (not books, music or software keys) in Humble orders: their DRM-free downloads.
pub fn humble_games(orders: &[Value]) -> Vec<OwnedGame> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for o in orders {
        for s in o["subproducts"].as_array().into_iter().flatten() {
            let (Some(machine), Some(human)) = (s["machine_name"].as_str(), s["human_name"].as_str()) else {
                continue;
            };
            if machine.is_empty() || human.is_empty() {
                continue;
            }
            let for_pc = s["downloads"].as_array().into_iter().flatten().any(|d| {
                // String(undefined) is "undefined", which isn't a platform either.
                matches!(d["platform"].as_str(), Some("windows" | "mac" | "linux"))
            });
            if !for_pc || !seen.insert(machine.to_string()) {
                continue;
            }
            let key = o["gamekey"].as_str().filter(|k| !k.is_empty());
            out.push(OwnedGame {
                external_id: machine.into(),
                title: plain_title(human),
                cover_url: s["icon"].as_str().map(String::from),
                store_url: Some(match key {
                    Some(k) => format!("{HUMBLE}/downloads?key={}", uri_component(k)),
                    None => format!("{HUMBLE}/home/library"),
                }),
                ..Default::default()
            });
        }
    }
    out
}

/// Humble has no public API, so it signs in with the website's session cookie, like the
/// community backup tools do. Keys for other stores show up under those stores once redeemed.
pub struct Humble(AddonInfo);

pub fn humble() -> Humble {
    Humble(AddonInfo {
        id: "humble",
        name: "Humble Bundle",
        description: "The DRM-free games in your Humble Bundle library. Humble has no sign-in for apps, so this uses your website session cookie.",
        homepage: Some("https://www.humblebundle.com/home/library"),
        fields: vec![AddonField {
            required: true,
            secret: true,
            link: link("https://www.humblebundle.com/login", "Sign in to Humble"),
            help: Some("Signed in to humblebundle.com, open the browser's developer tools (F12), Storage or Application, Cookies, and copy the value of _simpleauth_sess. It lasts about two years unless you sign out.".into()),
            ..field("session", "Session cookie (_simpleauth_sess)")
        }],
        sign_in: None,
    })
}

impl LibraryAddon for Humble {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            let cookie = format!("_simpleauth_sess=\"{}\"", humble_session(ctx.get("session")));
            let get = |url: String| {
                Req::get(url)
                    .header("Cookie", cookie.clone())
                    .header("X-Requested-With", "XMLHttpRequest")
                    .header("Accept", "application/json")
            };
            let res = ctx.send(get(format!("{HUMBLE}/api/v1/user/order?ajax=true"))).await?;
            if res.status == 401 || res.status == 403 {
                return Err(
                    "Humble didn't accept the session cookie; sign in on humblebundle.com and copy it again".into(),
                );
            }
            if !res.ok() {
                return Err(format!("Humble answered {}", res.status));
            }
            let keys: Vec<String> = serde_json::from_slice::<Value>(&res.body)
                .map_err(|e| e.to_string())?
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| o["gamekey"].as_str().filter(|k| !k.is_empty()).map(String::from))
                .collect();
            let mut orders: Vec<Value> = Vec::new();
            for chunk in keys.chunks(40) {
                let mut pairs = vec![("all_tpkds", "false")];
                pairs.extend(chunk.iter().map(|k| ("gamekeys", k.as_str())));
                let r = ctx
                    .send(get(format!("{HUMBLE}/api/v1/orders?{}", query(&pairs))))
                    .await?;
                if r.ok() {
                    let body: Value = serde_json::from_slice(&r.body).map_err(|e| e.to_string())?;
                    if let Some(map) = body.as_object() {
                        orders.extend(map.values().cloned());
                    }
                    continue;
                }
                // Older accounts: one order at a time.
                for k in chunk {
                    let one = ctx
                        .send(get(format!("{HUMBLE}/api/v1/order/{}?ajax=true", uri_component(k))))
                        .await?;
                    if one.ok() {
                        orders.push(serde_json::from_slice(&one.body).map_err(|e| e.to_string())?);
                    }
                }
            }
            Ok(humble_games(&orders))
        })
    }
}

// ---- PlayStation ---------------------------------------------------------------------------

// The PlayStation App's public sign-in, the one community PSN libraries (psn-api, PSNAWP) use.
const PSN_AUTH: &str = "https://ca.account.sony.com/api/authz/v3/oauth";
const PSN_CLIENT_ID: &str = "09515159-7237-4370-9b40-3806e67c0891";
const PSN_BASIC: &str = "MDk1MTUxNTktNzIzNy00MzcwLTliNDAtMzgwNmU2N2MwODkxOnVjUGprYTV0bnRCMktxc1A=";
const PSN_REDIRECT: &str = "com.scee.psxandroid.scecompcall://redirect";
const PSN_SCOPE: &str = "psn:mobile.v2.core psn:clientapp";
const PSN_TITLES: &str = "https://m.np.playstation.com/api/gamelist/v2/users/me/titles";

/// "PT12H3M4.5S" in seconds.
pub fn iso_duration_seconds(d: Option<&str>) -> Option<i64> {
    static DUR: LazyLock<Regex> = LazyLock::new(|| re(r"^P(?:(\d+)D)?T?(?:(\d+)H)?(?:(\d+)M)?(?:([\d.]+)S)?$"));
    let c = DUR.captures(d.unwrap_or("")).ok()??;
    let n = |i: usize| c.get(i).map_or(Some(0.0), |m| m.as_str().parse::<f64>().ok());
    let s = n(1)? * 86400.0 + n(2)? * 3600.0 + n(3)? * 60.0 + n(4)?;
    (s > 0.0).then(|| s.round() as i64)
}

/// The npsso from what was pasted: the code, or the JSON Sony's page shows.
pub fn npsso_of(input: &str) -> String {
    let t = input.trim();
    if let Ok(v) = serde_json::from_str::<Value>(t)
        && let Some(n) = v["npsso"].as_str().filter(|n| !n.is_empty())
    {
        return n.to_string();
    }
    unquote(t)
}

pub fn psn_games(titles: &[Value]) -> Vec<OwnedGame> {
    let mut order: Vec<String> = Vec::new();
    let mut out: BTreeMap<String, OwnedGame> = BTreeMap::new();
    for t in titles {
        let (Some(title_id), Some(name)) = (t["titleId"].as_str(), t["name"].as_str()) else {
            continue;
        };
        if title_id.is_empty() || name.is_empty() {
            continue;
        }
        // A game on PS4 and PS5 is one concept; their play time adds up.
        let concept = t["concept"]["id"]
            .as_f64()
            .filter(|c| *c != 0.0)
            .map(lootden_shared::stardewmods::js_number_text);
        let id = concept
            .as_ref()
            .map_or_else(|| title_id.to_string(), |c| format!("concept-{c}"));
        let mut g = OwnedGame {
            external_id: id.clone(),
            title: plain_title(name),
            cover_url: t["imageUrl"].as_str().map(String::from),
            store_url: concept
                .as_ref()
                .map(|c| format!("https://store.playstation.com/concept/{c}")),
            playtime_seconds: iso_duration_seconds(t["playDuration"].as_str()),
            last_played_at: t["lastPlayedDateTime"].as_str().map(String::from),
            ..Default::default()
        };
        if let Some(had) = out.get(&id) {
            let sum = had.playtime_seconds.unwrap_or(0) + g.playtime_seconds.unwrap_or(0);
            g.playtime_seconds = (sum != 0).then_some(sum);
            if had.last_played_at.as_deref().unwrap_or("") > g.last_played_at.as_deref().unwrap_or("") {
                g.last_played_at = had.last_played_at.clone();
            }
        } else {
            order.push(id.clone());
        }
        out.insert(id, g);
    }
    order.into_iter().filter_map(|id| out.remove(&id)).collect()
}

pub struct PlayStation(AddonInfo);

pub fn playstation() -> PlayStation {
    PlayStation(AddonInfo {
        id: "playstation",
        name: "PlayStation",
        description: "The PS4 and PS5 games you've played, with play time. Sign in on Sony's site once and paste the code it shows; LootDen keeps the sign-in fresh for about two months.",
        homepage: Some("https://www.playstation.com/"),
        fields: vec![AddonField {
            one_time: true,
            secret: true,
            link: link("https://ca.account.sony.com/api/v1/ssocookie", "Get the code from Sony"),
            help: Some("Sign in at playstation.com first, then open the link: it shows {\"npsso\":\"…\"}. Paste all of it. Only needed the first time, or when PlayStation signs LootDen out.".into()),
            ..field("npsso", "PlayStation npsso code")
        }],
        sign_in: None,
    })
}

impl PlayStation {
    async fn token(ctx: &AddonCtx, params: &[(&str, &str)]) -> Result<Option<String>, String> {
        let mut pairs = params.to_vec();
        pairs.push(("token_format", "jwt"));
        let req = Req::post(format!("{PSN_AUTH}/token"), query(&pairs))
            .header("Authorization", format!("Basic {PSN_BASIC}"))
            .header("Content-Type", "application/x-www-form-urlencoded");
        let res = ctx.send(req).await?;
        let body = json_of(&res);
        let Some(access) = text(&body["access_token"]).filter(|_| res.ok()) else {
            return Ok(None);
        };
        let refresh = text(&body["refresh_token"]).unwrap_or_else(|| ctx.get("refreshToken").to_string());
        ctx.save(
            [
                ("npsso".to_string(), String::new()),
                ("refreshToken".to_string(), refresh),
            ]
            .into_iter()
            .collect(),
        );
        Ok(Some(access))
    }
}

impl LibraryAddon for PlayStation {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            static CODE: LazyLock<Regex> = LazyLock::new(|| re(r"[?&]code=([^&]+)"));
            let access = if !ctx.get("npsso").is_empty() {
                let q = query(&[
                    ("access_type", "offline"),
                    ("client_id", PSN_CLIENT_ID),
                    ("redirect_uri", PSN_REDIRECT),
                    ("response_type", "code"),
                    ("scope", PSN_SCOPE),
                ]);
                let req = Req::get(format!("{PSN_AUTH}/authorize?{q}"))
                    .header("Cookie", format!("npsso={}", npsso_of(ctx.get("npsso"))))
                    .no_redirects();
                let res = ctx.send(req).await?;
                let location = res.header("location").unwrap_or("").to_string();
                let code = match CODE.captures(&location) {
                    Ok(Some(c)) => crate::http::decoded_path(&c[1]),
                    _ => {
                        return Err("PlayStation didn't accept that code. Sign in at playstation.com, open the code link again and paste what it shows".into());
                    }
                };
                Self::token(
                    ctx,
                    &[
                        ("code", &code),
                        ("redirect_uri", PSN_REDIRECT),
                        ("grant_type", "authorization_code"),
                    ],
                )
                .await?
                .ok_or("PlayStation's sign-in failed; get a new code and try again")?
            } else if !ctx.get("refreshToken").is_empty() {
                Self::token(ctx, &[("refresh_token", ctx.get("refreshToken")), ("grant_type", "refresh_token"), ("scope", PSN_SCOPE)])
                    .await?
                    .ok_or("PlayStation signed LootDen out (it does after about two months). Get a new code from Sony and paste it")?
            } else {
                return Err("Paste the code from Sony's page first".into());
            };
            let mut titles: Vec<Value> = Vec::new();
            let mut offset = 0i64;
            for _ in 0..20 {
                let off = offset.to_string();
                let q = query(&[
                    ("categories", "ps4_game,ps5_native_game"),
                    ("limit", "200"),
                    ("offset", &off),
                ]);
                let res = ctx
                    .send(Req::get(format!("{PSN_TITLES}?{q}")).header("Authorization", format!("Bearer {access}")))
                    .await?;
                if !res.ok() {
                    return Err(format!("PlayStation's game list answered {}", res.status));
                }
                let body: Value = serde_json::from_slice(&res.body).map_err(|e| e.to_string())?;
                let page = body["titles"].as_array().cloned().unwrap_or_default();
                let empty = page.is_empty();
                titles.extend(page);
                match body["nextOffset"].as_i64() {
                    Some(next) if !empty => offset = next,
                    _ => break,
                }
            }
            Ok(psn_games(&titles))
        })
    }
}

// ---- Xbox console --------------------------------------------------------------------------

/// Xbox consoles, as Xbox Live's title history names the devices a game was played on
/// ("XboxSeries", "XboxOne", "Xbox360"; older records use the code names).
fn is_console(device: &str) -> bool {
    static CONSOLE: LazyLock<Regex> =
        LazyLock::new(|| re(r"^(xbox(?!app|pc)|scarlett|durango|xenon|anaconda|lockhart)"));
    let squashed: String = device
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .collect();
    CONSOLE.is_match(&squashed).unwrap_or(false)
}

/// The games the account has played on an Xbox console, each with a Play remotely link that
/// streams it from the console itself. LootDen can't ask a console what it has installed
/// (Microsoft's console API needs the Xbox app's own sign-in), so the play history is the
/// closest a key can get.
pub struct XboxConsole(AddonInfo);

pub fn xbox_console() -> XboxConsole {
    XboxConsole(AddonInfo {
        id: XBOX_CONSOLE_ADDON,
        name: "Xbox console",
        description: "Games you've played on your Xbox, with Play remotely to stream them from the console itself. Needs the same free OpenXBL key as the Xbox add-on.",
        homepage: Some("https://www.xbox.com/consoles/remote-play"),
        fields: vec![
            AddonField {
                required: true,
                secret: true,
                link: link("https://xbl.io/", "Get a key at xbl.io"),
                help: Some("Sign in there with your Microsoft account, then copy the personal API key (the same one the Xbox add-on uses)".into()),
                ..field("apiKey", "OpenXBL API key")
            },
            AddonField {
                placeholder: Some("F4001A2B3C4D5E6F".into()),
                help: Some("The 16-character id in the address bar when you start remote play on xbox.com/play/consoles. With it, Play remotely goes straight to your console; without it, to the console list.".into()),
                ..field("consoleId", "Console id (optional)")
            },
        ],
        sign_in: None,
    })
}

impl LibraryAddon for XboxConsole {
    fn info(&self) -> &AddonInfo {
        &self.0
    }

    fn games<'a>(&'a self, ctx: &'a AddonCtx) -> BoxFuture<'a, Result<Vec<OwnedGame>, String>> {
        Box::pin(async move {
            let console_id = ctx.get("consoleId").trim();
            if !console_id.is_empty() && !is_xbox_console_id(console_id) {
                return Err("That console id isn't 16 characters of 0-9 and A-F. Start remote play on xbox.com/play/consoles and copy the id from the address bar, or leave it empty".into());
            }
            let titles = open_xbl_titles(ctx.get("apiKey"), ctx.fetch.as_ref()).await?;
            let link = xbox_remote_play_url(Some(console_id).filter(|c| !c.is_empty()));
            let games: Vec<&Value> = titles
                .iter()
                .filter(|t| {
                    let kind = t["type"].as_str().unwrap_or("");
                    text(&t["titleId"]).is_some() && text(&t["name"]).is_some() && (kind.is_empty() || kind == "Game")
                })
                .collect();
            let devices = |t: &Value| -> Vec<String> {
                t["devices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|d| d.as_str().map(String::from))
                    .collect()
            };
            let mut out = Vec::new();
            for t in &games {
                // Apps and games only played on a PC or phone are in the history too. A title with
                // no device list is kept: there's no telling where it was played.
                let d = devices(t);
                if !d.is_empty() && !d.iter().any(|x| is_console(x)) {
                    continue;
                }
                out.push(OwnedGame {
                    external_id: text(&t["titleId"]).unwrap_or_default(),
                    title: t["name"].as_str().unwrap_or("").to_string(),
                    cover_url: text(&t["displayImage"]).map(|u| match u.strip_prefix("http:") {
                        Some(rest) => format!("https:{rest}"),
                        None => u,
                    }),
                    store_url: text(&t["bingId"]).map(|b| format!("https://www.xbox.com/games/store/x/{b}")),
                    // Remote play opens on whatever the console shows; Microsoft took launching a
                    // title by id out of the protocol in 2019.
                    launch_url: Some(link.clone()),
                    last_played_at: text(&t["titleHistory"]["lastTimePlayed"]),
                    ..Default::default()
                });
            }
            // An empty list syncs as "0 games" with no clue why; say what OpenXBL sent instead.
            if titles.is_empty() {
                return Err("OpenXBL sent an empty game history for this key. Check the key is from the Microsoft account you play on (xbl.io shows the gamertag), and that your Xbox privacy settings (account.xbox.com/settings, Privacy) let others see your game and app history".into());
            }
            if out.is_empty() {
                let mut seen: Vec<String> = Vec::new();
                for t in &games {
                    for d in devices(t) {
                        if !seen.contains(&d) {
                            seen.push(d);
                        }
                    }
                }
                let seen = if seen.is_empty() {
                    "none".to_string()
                } else {
                    seen.join(", ")
                };
                return Err(format!(
                    "OpenXBL lists {} games for this account, but none played on an Xbox (devices it named: {seen})",
                    games.len()
                ));
            }
            Ok(out)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// integrations.test.ts, "Humble and PlayStation add-ons".
    #[test]
    fn lists_humbles_drm_free_games_not_books() {
        assert_eq!(
            humble_session("_simpleauth_sess=\"abc|123|def\"; other=1"),
            "abc|123|def"
        );
        assert_eq!(humble_session("plain"), "plain");
        let games = humble_games(&[
            json!({ "gamekey": "K1", "subproducts": [
                { "machine_name": "celeste", "human_name": "Celeste™", "icon": "https://i/c.png", "downloads": [{ "platform": "windows" }] },
                { "machine_name": "book", "human_name": "A Book", "downloads": [{ "platform": "ebook" }] }
            ] }),
            json!({ "gamekey": "K2", "subproducts": [{ "machine_name": "celeste", "human_name": "Celeste", "downloads": [{ "platform": "linux" }] }] }),
        ]);
        assert_eq!(
            games,
            vec![OwnedGame {
                external_id: "celeste".into(),
                title: "Celeste".into(),
                cover_url: Some("https://i/c.png".into()),
                store_url: Some("https://www.humblebundle.com/downloads?key=K1".into()),
                ..Default::default()
            }]
        );
    }

    #[test]
    fn reads_playstations_played_list_with_play_time() {
        assert_eq!(iso_duration_seconds(Some("PT12H3M4S")), Some(43384));
        assert_eq!(npsso_of("{\"npsso\":\"abc\"}"), "abc");
        let g = psn_games(&[
            json!({ "titleId": "PPSA01", "name": "Astro Bot", "category": "ps5_native_game", "playDuration": "PT2H", "lastPlayedDateTime": "2026-10-01T00:00:00Z", "concept": { "id": 9 } }),
            json!({ "titleId": "CUSA01", "name": "Astro Bot", "category": "ps4_game", "playDuration": "PT1H", "lastPlayedDateTime": "2026-09-01T00:00:00Z", "concept": { "id": 9 } }),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].playtime_seconds, Some(3 * 3600));
        assert_eq!(g[0].last_played_at.as_deref(), Some("2026-10-01T00:00:00Z"));
        assert_eq!(g[0].external_id, "concept-9");
    }

    #[test]
    fn reads_pasted_values() {
        assert_eq!(humble_session("abc"), "abc");
        assert_eq!(humble_session("foo=1; _simpleauth_sess=\"xyz|1\"; bar=2"), "xyz|1");
        assert_eq!(npsso_of("{\"npsso\":\"code1\"}"), "code1");
        assert_eq!(npsso_of(" \"code2\" "), "code2");
        assert_eq!(iso_duration_seconds(Some("PT12H3M4.5S")), Some(12 * 3600 + 3 * 60 + 5));
        assert_eq!(iso_duration_seconds(Some("P1DT1H")), Some(90000));
        assert_eq!(iso_duration_seconds(Some("PT0S")), None);
        assert_eq!(iso_duration_seconds(None), None);
        assert!(is_console("Xbox Series") && is_console("Scarlett") && !is_console("XboxApp") && !is_console("PC"));
    }
}
