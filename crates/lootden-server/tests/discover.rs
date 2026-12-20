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
