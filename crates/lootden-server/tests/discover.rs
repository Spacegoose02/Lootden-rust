//! The release calendar, Discover's lists, game pages and search, and HowLongToBeat: ported from
//! the TS server's test/discover.test.ts (minus the YouTube rows), hltb.test.ts and the calendar
//! half of wishlist.test.ts. The Steam row parser and dates are unit tests in `discover::calendar`.

mod harness;

use std::sync::{Arc, Mutex};

use axum::http::Method;
use harness::{Options, TestApp, make_library};
use lootden_server::discover::hltb::{Hours, HowLongToBeat};
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use serde_json::{Value, json};

const SVC: &str = "Bearer svc";

type Handler = dyn Fn(&Req, &url::Url) -> Option<(u16, Vec<u8>)> + Send + Sync;

/// A fake internet answering from `handle`, recording every URL asked for.
struct Fake {
    handle: Box<Handler>,
    calls: Mutex<Vec<String>>,
}

impl Fake {
    fn new(handle: impl Fn(&Req, &url::Url) -> Option<(u16, Vec<u8>)> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            handle: Box::new(handle),
            calls: Mutex::new(Vec::new()),
        })
    }
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Fetch for Fake {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        let url = url::Url::parse(&req.url).unwrap();
        self.calls.lock().unwrap().push(format!("{} {}", req.method, req.url));
        let (status, body) = (self.handle)(&req, &url).unwrap_or((404, b"nope".to_vec()));
        Box::pin(async move {
            Ok(Resp {
                status,
                headers: vec![],
                body,
            })
        })
    }
    fn rate_limited(&self) -> bool {
        false
    }
}

fn ok(v: Value) -> Option<(u16, Vec<u8>)> {
    Some((200, v.to_string().into_bytes()))
}

fn header<'a>(req: &'a Req, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

// ---- HowLongToBeat ---------------------------------------------------------------------------

fn rows() -> Value {
    json!([
        { "game_id": 10270, "game_name": "The Witcher 3: Wild Hunt", "comp_main": 51.5 * 3600.0, "comp_plus": 103 * 3600, "comp_100": 173.2 * 3600.0, "comp_all_count": 9000 },
        { "game_id": 1, "game_name": "The Witcher 3: Wild Hunt - Blood and Wine", "comp_main": 3600 },
    ])
}

/// A fake howlongtobeat.com whose search lives at `path`.
fn site(path: &'static str, script: &'static str, hp: bool) -> Arc<Fake> {
    Fake::new(move |req, url| match url.path() {
        "/" => Some((
            200,
            br#"<script src="/_next/static/chunks/pages/_app-abc.js"></script>"#.to_vec(),
        )),
        "/_next/static/chunks/pages/_app-abc.js" => Some((200, script.as_bytes().to_vec())),
        p if p == format!("{path}/init") => ok(if hp {
            json!({ "token": "tok", "hpKey": "ign_x", "hpVal": "v1" })
        } else {
            json!({ "token": "tok" })
        }),
        p if p == path && req.method == "POST" => {
            if header(req, "x-auth-token") != Some("tok") {
                return Some((403, b"no".to_vec()));
            }
            let body: Value = serde_json::from_slice(req.body.as_deref().unwrap_or(b"{}")).unwrap();
            if hp {
                assert_eq!(body["ign_x"], "v1");
            }
            ok(json!({ "data": rows() }))
        }
        _ => None,
    })
}

#[tokio::test]
async fn hltb_reads_times_for_the_matching_title_from_a_discovered_endpoint() {
    let f = site("/api/lookup", r#"fetch("/api/lookup",{method:"POST",body:x})"#, false);
    let t = HowLongToBeat::default()
        .for_title(f.as_ref(), "The Witcher 3: Wild Hunt")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::to_value(&t).unwrap(),
        json!({ "main": 51.5, "normally": 103, "completely": 173, "count": 9000, "url": "https://howlongtobeat.com/game/10270" })
    );
    assert!(
        f.calls()
            .contains(&"POST https://howlongtobeat.com/api/lookup".to_string())
    );
}

#[tokio::test]
async fn hltb_falls_back_to_the_known_endpoints_and_echoes_the_honeypot_pair() {
    let f = site("/api/s", "", true);
    let t = HowLongToBeat::default()
        .for_title(f.as_ref(), "The Witcher 3: Wild Hunt")
        .await
        .unwrap();
    assert_eq!(t.unwrap().main, Some(Hours(51.5)));
}

#[tokio::test]
async fn hltb_returns_nothing_for_an_unknown_title_and_fails_when_the_site_is_down() {
    let f = site("/api/search/site", "", false);
    assert_eq!(
        HowLongToBeat::default().for_title(f.as_ref(), "Witcher").await.unwrap(),
        None
    );
    let down = Fake::new(|_, _| Some((503, b"down".to_vec())));
    assert!(
        HowLongToBeat::default()
            .for_title(down.as_ref(), "Celeste")
            .await
            .is_err()
    );
}

#[tokio::test]
async fn time_to_beat_comes_from_hltb_and_can_be_turned_off() {
    let root = tempfile::tempdir().unwrap();
    harness::put(root.path(), "The Witcher 3 Wild Hunt/witcher3.exe", "exe");
    let f = site("/api/search/site", "", false);
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f.clone()),
            ..Default::default()
        },
    )
    .await;
    let g = app.game(|g| g.title.starts_with("The Witcher")).await;
    let url = format!("/api/games/{}/time-to-beat", g.id);
    let t = app.get(&url, SVC).await.json();
    assert_eq!(t["source"], "hltb");
    assert_eq!(t["main"], json!(51.5));
    assert_eq!(t["url"], "https://howlongtobeat.com/game/10270");
    // Off, and no IGDB keys: no answer.
    app.state
        .with_db(|c, _| {
            c.execute(
                "INSERT INTO settings (key, value) VALUES ('connectors', '{\"hltb\":{\"enabled\":false}}')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(app.get(&url, SVC).await.json(), Value::Null);
}

// ---- The calendar and Discover -----------------------------------------------------------------

const STEAM_HTML: &str = concat!(
    r#"<a href="https://store.steampowered.com/app/2644100/Allogloom/?snr=1" data-ds-appid="2644100" class="search_result_row">"#,
    r#"<span class="title">Allogloom</span><div class="search_released responsive_secondrow">Oct 13, 2026</div></a>"#,
    r#"<a href="https://store.steampowered.com/app/555/Portal_2/" data-ds-appid="555"><span class="title">Portal 2</span>"#,
    "<div class=\"search_released responsive_secondrow\">\n  Q1 2027 </div></a>"
);

#[tokio::test]
async fn calendar_falls_back_to_steam_without_keys_and_links_library_games() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let f = Fake::new(|_, url| {
        (url.path() == "/search/results/")
            .then(|| (200, json!({ "results_html": STEAM_HTML }).to_string().into_bytes()))
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f.clone()),
            ..Default::default()
        },
    )
    .await;
    let cal = app.get("/api/calendar", SVC).await.json();
    assert_eq!(cal["source"], "Steam");
    assert_eq!(cal["items"][0]["name"], "Allogloom");
    assert_eq!(cal["items"][0]["releaseDate"], "2026-10-13");
    assert_eq!(cal["items"][1]["dateText"], "Q1 2027");
    let portal = app.game(|g| g.title.to_lowercase().contains("portal")).await;
    assert_eq!(cal["items"][1]["libraryId"], json!(portal.id));
    app.get("/api/calendar", SVC).await;
    assert_eq!(f.calls().len(), 1, "second request is served from cache");

    // Kids look through the calendar to ask for games, but don't add dates.
    let kid = app.kid("kiddo").await;
    assert_eq!(app.get("/api/calendar", &kid).await.status, 200);
    let party = app
        .req(Method::POST, "/api/calendar/entries")
        .auth(&kid)
        .json(json!({ "title": "Party", "date": "2027-01-01" }))
        .send()
        .await;
    assert_eq!(party.status, 403);
}

fn short_date(secs_ago: u64) -> (String, String) {
    let t = std::time::SystemTime::now() - std::time::Duration::from_secs(secs_ago);
    let iso = lootden_server::scanner::iso_time(t);
    let (y, m, d) = (&iso[..4], &iso[5..7], &iso[8..10]);
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mon = MONTHS[m.parse::<usize>().unwrap() - 1];
    (
        format!("{mon} {}, {y}", d.trim_start_matches('0')),
        iso[..10].to_string(),
    )
}

#[tokio::test]
async fn discover_lists_recent_releases_and_shows_a_games_details_from_steam() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let (recent_text, _) = short_date(10 * 86_400);
    let rows = format!(
        r#"<a href="https://store.steampowered.com/app/10/New_Hit/"><span class="title">New Hit</span><div class="search_released responsive_secondrow">{recent_text}</div></a><a href="https://store.steampowered.com/app/570/Dota_2/"><span class="title">Dota 2</span><div class="search_released responsive_secondrow">Jul 9, 2013</div></a>"#
    );
    let f = Fake::new(move |_, url| {
        let appids = url
            .query_pairs()
            .find(|(k, _)| k == "appids")
            .map(|(_, v)| v.into_owned());
        match url.path() {
            "/search/results/" => ok(json!({ "results_html": rows })),
            "/api/appdetails" if appids.as_deref() == Some("20") => ok(json!({ "20": { "success": true, "data": {
                "name": "Gore Fest", "steam_appid": 20, "required_age": 18, "short_description": "Not for kids." } } })),
            "/api/appdetails" => ok(json!({ "10": { "success": true, "data": {
                "name": "New Hit", "steam_appid": 10, "short_description": "A <b>great</b> game.",
                "release_date": { "date": recent_text },
                "screenshots": [{ "path_full": "https://cdn/1.jpg" }, { "path_full": "https://cdn/2.jpg" }],
                "genres": [{ "description": "Action" }], "developers": ["Studio"], "metacritic": { "score": 88 },
                "movies": [{ "name": "Teaser", "mp4": { "max": "https://cdn/teaser.mp4" } },
                           { "name": "Launch Trailer", "thumbnail": "https://cdn/t.jpg", "mp4": { "max": "https://cdn/launch.mp4" } }],
            } } })),
            _ => None,
        }
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f),
            ..Default::default()
        },
    )
    .await;
    let d = app.get("/api/discover", SVC).await.json();
    let names: Vec<&str> = d["recent"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["New Hit"], "old evergreen games are left out");

    let info = app.get("/api/discover/game/steam/10", SVC).await.json();
    assert_eq!(info["summary"], "A great game.");
    assert_eq!(
        info["trailer"],
        json!({ "url": "https://cdn/launch.mp4", "poster": "https://cdn/t.jpg" })
    );
    assert_eq!(info["screenshots"].as_array().unwrap().len(), 2);
    assert_eq!(info["rating"], 88);
    assert_eq!(info["developers"], json!(["Studio"]));
    assert_eq!(app.get("/api/discover/game/bogus/10", SVC).await.status, 404);

    // Kid profiles browse Discover to ask for games, but not pages rated for older players.
    let kid = app.kid("kiddo").await;
    assert_eq!(app.get("/api/discover", &kid).await.status, 200);
    assert_eq!(app.get("/api/discover/game/steam/10", &kid).await.status, 200);
    assert_eq!(app.get("/api/discover/game/steam/20", SVC).await.status, 200);
    assert_eq!(app.get("/api/discover/game/steam/20", &kid).await.status, 403);
}

#[tokio::test]
async fn discover_search_says_so_when_no_source_answers() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    // Only Steam is set up (no keys), and it answers 500.
    let f = Fake::new(|_, _| Some((500, b"broken".to_vec())));
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f),
            ..Default::default()
        },
    )
    .await;
    let res = app.get("/api/discover/search?q=grand%20theft%20auto", SVC).await;
    assert_eq!(res.status, 502, "{}", res.text());
    let error = res.json()["error"].as_str().unwrap().to_string();
    assert!(error.starts_with("No game source answered: steam ("), "{error}");
    assert_eq!(app.get("/api/discover/search?q=", SVC).await.json(), json!([]));
}

#[tokio::test]
async fn calendar_shows_custom_entries_past_ones_and_wishlist_dates() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let f = Fake::new(|_, url| {
        (url.path() == "/search/results/").then(|| (200, json!({ "results_html": "" }).to_string().into_bytes()))
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f),
            ..Default::default()
        },
    )
    .await;
    let (_, two_months_ago) = short_date(60 * 86_400);
    app.state
        .with_db(move |c, _| {
            c.execute(
                "INSERT INTO wishlist (title, title_key, release_date, added_at) VALUES ('Hollow Knight: Silksong', 'hollowknightsilksong', ?, '2026-01-01T00:00:00.000Z')",
                [two_months_ago],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let (_, today) = short_date(0);
    let (_, last_week) = short_date(7 * 86_400);
    for (title, date) in [("LAN party", today), ("Beta weekend", last_week)] {
        let r = app
            .req(Method::POST, "/api/calendar/entries")
            .auth(SVC)
            .json(json!({ "title": title, "date": date, "note": "Bring snacks" }))
            .send()
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
    }
    let custom = |v: &Value| -> Vec<String> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["provider"] == "custom")
            .map(|i| i["name"].as_str().unwrap().to_string())
            .collect()
    };
    let upcoming = app.get("/api/calendar?days=30", SVC).await.json();
    assert_eq!(custom(&upcoming), ["LAN party"]);
    let with_past = app.get("/api/calendar?days=30&past=30", SVC).await.json();
    assert_eq!(custom(&with_past), ["Beta weekend", "LAN party"]);
    let year = app.get("/api/calendar?days=30&past=365", SVC).await.json();
    assert!(
        year["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["provider"] == "wishlist" && i["name"] == "Hollow Knight: Silksong")
    );
    let party = upcoming["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "LAN party")
        .unwrap()
        .clone();
    assert_eq!(party["note"], "Bring snacks");
    assert_eq!(party["canDelete"], true);
    let bad = app
        .req(Method::POST, "/api/calendar/entries")
        .auth(SVC)
        .json(json!({ "title": "Bad", "date": "2027-02-30" }))
        .send()
        .await;
    assert_eq!(bad.status, 400);
    let id = party["providerId"].as_str().unwrap();
    let del = app
        .req(Method::DELETE, &format!("/api/calendar/entries/{id}"))
        .auth(SVC)
        .send()
        .await;
    assert_eq!(del.status, 200);
    let again = app
        .req(Method::DELETE, &format!("/api/calendar/entries/{id}"))
        .auth(SVC)
        .send()
        .await;
    assert_eq!(again.status, 404);
}

#[tokio::test]
async fn game_updates_come_from_steam_news_when_the_game_is_on_steam() {
    let root = tempfile::tempdir().unwrap();
    harness::put(root.path(), "Portal 2/portal2.exe", "exe");
    harness::put(root.path(), "Homebrew Thing/thing.exe", "exe");
    let f = Fake::new(|_, url| match url.path() {
        "/ISteamNews/GetNewsForApp/v2/" if url.query().unwrap_or("").contains("appid=620") => ok(json!({
            "appnews": { "newsitems": [
                { "title": "Patch 1.2", "url": "https://steam/1", "contents": "[b]Fixed[/b] things",
                  "feed_type": 1, "date": 1_700_000_000, "tags": ["patchnotes"] },
                { "title": "Press piece", "url": "https://press", "contents": "x", "feed_type": 0,
                  "feedname": "pcgamer", "date": 1_700_000_000 }
            ]}
        })),
        _ => None,
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f.clone()),
            ..Default::default()
        },
    )
    .await;
    let portal = app.game(|g| g.title == "Portal 2").await;
    let other = app.game(|g| g.title == "Homebrew Thing").await;
    let id = portal.id.clone();
    app.state
        .with_db(move |c, _| {
            c.execute(
                "INSERT INTO metadata (game_id, provider, provider_id, name, steam_app_id, locked, fetched_at) \
                 VALUES (?1, 'steam', '620', 'Portal 2', '620', 0, '2020-01-01T00:00:00Z')",
                [id],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let none = app.get(&format!("/api/games/{}/updates", other.id), SVC).await.json();
    assert_eq!(none, json!({ "source": null, "items": [] }));

    let u = app.get(&format!("/api/games/{}/updates", portal.id), SVC).await.json();
    assert_eq!(u["source"], "Steam");
    let items = u["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{u}");
    assert_eq!(items[0]["title"], "Patch 1.2");
    assert_eq!(items[0]["patchNotes"], true);
    assert!(u.get("error").is_none());
}

// ---- Videos and free games --------------------------------------------------------------------

const YT_FEED: &str = r#"<?xml version="1.0"?><feed xmlns:yt="http://www.youtube.com/xml/schemas/2015" xmlns:media="http://search.yahoo.com/mrss/" xmlns="http://www.w3.org/2005/Atom">
<title>IGN</title><author><name>IGN</name></author>
<entry><yt:videoId>abc123</yt:videoId><title>Big Game - Official Trailer</title><author><name>IGN</name></author><published>2026-10-12T15:00:00+00:00</published>
<media:group><media:thumbnail url="https://i1.ytimg.com/vi/abc123/hqdefault.jpg" width="480" height="360"/></media:group></entry>
<entry><yt:videoId>short1</yt:videoId><title>Wow #shorts</title><published>2026-10-12T16:00:00+00:00</published></entry>
</feed>"#;

#[tokio::test]
async fn video_rows_seed_trailer_channels_resolve_handles_and_serve_rows() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let f = Fake::new(|_, url| match url.path() {
        "/@SkillUp" => Some((
            200,
            br#"<link rel="canonical" href="https://www.youtube.com/channel/UCZ7AeeVbyslLM_8-nVy2B8Q">"#.to_vec(),
        )),
        "/feeds/videos.xml" => {
            let skill = url.query().unwrap_or_default().contains("channel_id=UCZ7");
            let feed = if skill {
                YT_FEED.replacen("<title>IGN</title>", "<title>Skill Up</title>", 1)
            } else {
                YT_FEED.to_string()
            };
            Some((200, feed.into_bytes()))
        }
        _ => None,
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f.clone()),
            ..Default::default()
        },
    )
    .await;
    let groups = app.get("/api/videos/groups", SVC).await.json();
    assert_eq!(groups[0]["title"], "Game Trailers");
    assert_eq!(groups[0]["channels"].as_array().unwrap().len(), 3);
    assert_eq!(groups[1]["title"], "Reviews and Guides");

    let mut input: Vec<Value> = groups
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            let ids: Vec<Value> = g["channels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["id"].clone())
                .collect();
            json!({ "id": g["id"], "title": g["title"], "intervalMinutes": g["intervalMinutes"], "channels": ids })
        })
        .collect();
    input.push(json!({ "title": "Game Reviews", "channels": ["@SkillUp"] }));
    let saved = app
        .req(Method::PUT, "/api/videos/groups")
        .auth(SVC)
        .json(json!({ "groups": input }))
        .send()
        .await;
    assert_eq!(saved.status, 200, "{}", saved.text());
    assert_eq!(
        saved.json()[2]["channels"],
        json!([{ "id": "UCZ7AeeVbyslLM_8-nVy2B8Q", "name": "Skill Up" }])
    );
    let bad = app
        .req(Method::PUT, "/api/videos/groups")
        .auth(SVC)
        .json(json!({ "groups": [{ "title": "X", "channels": ["not a channel"] }] }))
        .send()
        .await;
    assert_eq!(bad.status, 400);

    let rows = app.get("/api/videos", SVC).await.json();
    assert_eq!(rows["groups"].as_array().unwrap().len(), 3);
    assert_eq!(rows["groups"][1]["videos"][0]["title"], "Big Game - Official Trailer");

    // Kids don't get the YouTube rows.
    let kid = app.kid("kiddo").await;
    assert_eq!(app.get("/api/videos", &kid).await.status, 403);
}

const EPIC: &str = r#"{"data":{"Catalog":{"searchStore":{"elements":[{"title":"Free Now","catalogNs":{"mappings":[{"pageSlug":"free-now-1a2b"}]},"price":{"totalPrice":{"discountPrice":0}},"promotions":{"promotionalOffers":[{"promotionalOffers":[{"startDate":"2026-10-09T15:00:00.000Z","endDate":"2026-10-16T15:00:00.000Z","discountSetting":{"discountPercentage":0}}]}]}}]}}}}"#;
const GOG: &str = r#"{"products":[{"title":"Giveaway Game","storeLink":"https://www.gog.com/en/game/giveaway","tags":[],"price":{"finalMoney":{"amount":"0.00"},"baseMoney":{"amount":"9.99"}}}]}"#;
const ITCH: &str = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Top rated free games</title>
<item><title>Tiny Quest [Free] [Adventure] [Windows] [Linux]</title><plainTitle>Tiny Quest</plainTitle><link>https://maker.itch.io/tiny-quest</link></item>
</channel></rss>"#;

async fn set_itch_key(app: &TestApp, key: &'static str) {
    app.state
        .with_db(move |c, _| {
            c.execute(
                "INSERT INTO settings (key, value) VALUES ('connectors', ?1) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [json!({ "itch": { "apiKey": key } }).to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn free_games_are_listed_and_an_itch_game_downloads_into_the_library() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let f = Fake::new(|req, url| {
        let host = url.host_str().unwrap_or_default();
        if host.contains("epicgames") {
            return Some((200, EPIC.into()));
        }
        if host == "catalog.gog.com" {
            return Some((200, GOG.into()));
        }
        if host == "store.steampowered.com" {
            return ok(json!({ "results_html": "" }));
        }
        match url.as_str() {
            "https://itch.io/games/top-rated/free.xml" => return Some((200, ITCH.into())),
            "https://maker.itch.io/tiny-quest" => {
                return Some((
                    200,
                    br#"<meta property="og:title" content="Tiny Quest"><meta name="itch:path" content="games/4242">"#
                        .to_vec(),
                ));
            }
            _ => {}
        }
        match url.path() {
            "/games/4242/uploads" => {
                assert_eq!(header(req, "authorization"), Some("Bearer itch-key"));
                ok(json!({ "uploads": [
                    { "id": 7, "filename": "TinyQuest-mac.zip", "p_osx": true, "type": "default" },
                    { "id": 8, "filename": "TinyQuest-win.zip", "p_windows": true, "type": "default" }
                ]}))
            }
            "/uploads/8/download" => Some((200, b"zip bytes".to_vec())),
            _ => None,
        }
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f.clone()),
            ..Default::default()
        },
    )
    .await;
    let free = app.get("/api/discover/free", SVC).await.json();
    let mut stores: Vec<String> = Vec::new();
    for g in free["games"].as_array().unwrap() {
        let s = g["store"].as_str().unwrap().to_string();
        if !stores.contains(&s) {
            stores.push(s);
        }
    }
    assert_eq!(stores, ["epic", "gog", "prime", "itch"]);
    assert_eq!(free["itchConnected"], false);
    assert_eq!(free["errors"], json!([]));

    let add = || {
        app.req(Method::POST, "/api/discover/free/itch")
            .auth(SVC)
            .json(json!({ "url": "https://maker.itch.io/tiny-quest" }))
    };
    let no_key = add().send().await;
    assert_eq!(no_key.status, 400);
    assert!(no_key.json()["error"].as_str().unwrap().contains("itch.io API key"));
    set_itch_key(&app, "itch-key").await;
    let added = add().send().await;
    assert_eq!(added.status, 200, "{}", added.text());
    let mut files: Vec<String> = std::fs::read_dir(root.path().join("Tiny Quest"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files, [".itch.json", "TinyQuest-win.zip"]);
    assert_eq!(app.games().await.iter().filter(|g| g.title == "Tiny Quest").count(), 1);
    // The cached list now says itch.io is connected.
    assert_eq!(app.get("/api/discover/free", SVC).await.json()["itchConnected"], true);
}

#[tokio::test]
async fn itch_requests_retry_when_rate_limited_then_explain() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let limited = Arc::new(Mutex::new(2));
    let l = limited.clone();
    let f = Fake::new(move |_, url| {
        if url.host_str() == Some("fan.itch.io") {
            let mut n = l.lock().unwrap();
            if *n > 0 {
                *n -= 1;
                return Some((429, b"slow down".to_vec()));
            }
            return Some((
                200,
                br#"<meta property="og:title" content="Holo Fan"><meta name="itch:path" content="games/77">"#.to_vec(),
            ));
        }
        match url.path() {
            "/games/77/uploads" => {
                ok(json!({ "uploads": [{ "id": 1, "filename": "HoloFan.zip", "traits": ["p_windows"] }] }))
            }
            "/uploads/1/download" => Some((200, b"zip".to_vec())),
            p if p.starts_with("/games/78/") => Some((429, b"no".to_vec())),
            _ if url.host_str() == Some("other.itch.io") => {
                Some((200, br#"<meta name="itch:path" content="games/78">"#.to_vec()))
            }
            _ => None,
        }
    });
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(f.clone()),
            ..Default::default()
        },
    )
    .await;
    set_itch_key(&app, "k").await;
    let res = app
        .req(Method::POST, "/api/discover/free/itch")
        .auth(SVC)
        .json(json!({ "url": "https://fan.itch.io/holo" }))
        .send()
        .await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert_eq!(f.calls().len(), 5);
    let stuck = app
        .req(Method::POST, "/api/discover/free/itch")
        .auth(SVC)
        .json(json!({ "url": "https://other.itch.io/game" }))
        .send()
        .await;
    assert!(
        stuck.json()["error"]
            .as_str()
            .unwrap()
            .contains("Try again in a minute")
    );
}
