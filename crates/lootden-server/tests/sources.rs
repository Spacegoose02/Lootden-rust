//! Release sources: ported from the TS server's test/sources.test.ts.

mod family_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use family_support::{Fake, SVC, json_resp, make_app, text_resp};
use lootden_server::metadata::http::Resp;
use lootden_server::sources::adapters::{SourceConfig, iso_date, latest, parse_feed};
use lootden_server::sources::client::{ClientOptions, Resolver, SourceClient};
use serde_json::{Value, json};

fn dns(ips: &'static [&'static str]) -> Resolver {
    Arc::new(move |_| Box::pin(async move { ips.iter().map(|s| s.to_string()).collect() }))
}

fn opts(host: &str, per_hour: usize, private: bool) -> ClientOptions {
    ClientOptions {
        hosts: vec![host.into()],
        per_minute: 60,
        per_hour,
        allow_private: private,
    }
}

fn config(base: &str, key: &str) -> SourceConfig {
    SourceConfig {
        enabled: true,
        base_url: base.into(),
        api_key: key.into(),
        per_minute: 60,
        per_hour: 1000,
        extra_hosts: vec![],
        on_my_network: false,
        display_name: String::new(),
    }
}

#[tokio::test]
async fn only_calls_allowed_public_hosts_also_after_redirects() {
    let fake = Fake::new(|u, _| {
        if u.path().ends_with("/hop") {
            return Some(Resp {
                status: 302,
                headers: vec![("location".into(), "https://evil.example/x".into())],
                body: vec![],
            });
        }
        json_resp(json!({ "ok": true }))
    });
    let client = SourceClient::new(
        "Test",
        opts("feed.example", 100, false),
        fake.clone(),
        dns(&["93.184.216.34"]),
    );
    assert_eq!(
        client.json("https://feed.example/a", &[]).await.unwrap(),
        json!({ "ok": true })
    );
    assert!(
        client
            .get("https://other.example/a", &[])
            .await
            .unwrap_err()
            .contains("isn't allowed to call other.example")
    );
    assert!(
        client
            .get("https://feed.example/hop", &[])
            .await
            .unwrap_err()
            .contains("isn't allowed to call evil.example")
    );
    assert!(
        client
            .get("file:///etc/passwd", &[])
            .await
            .unwrap_err()
            .contains("only http and https")
    );
    assert_eq!(
        *fake.calls.lock().unwrap(),
        ["https://feed.example/a", "https://feed.example/hop"]
    );

    let lan = SourceClient::new(
        "Home",
        opts("nas.lan", 100, false),
        fake.clone(),
        dns(&["192.168.1.20"]),
    );
    assert!(
        lan.get("http://nas.lan/feed", &[])
            .await
            .unwrap_err()
            .contains("private network")
    );
    let allowed = SourceClient::new("Home", opts("nas.lan", 100, true), fake.clone(), dns(&["192.168.1.20"]));
    assert_eq!(allowed.get("http://nas.lan/feed", &[]).await.unwrap().status, 200);
}

#[tokio::test]
async fn waits_after_a_429_and_keeps_to_the_hourly_cap() {
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let fake = Fake::new(move |_, _| {
        if n2.fetch_add(1, Ordering::SeqCst) == 0 {
            return Some(Resp {
                status: 429,
                headers: vec![("retry-after".into(), "0".into())],
                body: b"slow".to_vec(),
            });
        }
        json_resp(json!([]))
    });
    let client = SourceClient::new("Test", opts("feed.example", 3, false), fake, dns(&["93.184.216.34"]));
    assert_eq!(client.get("https://feed.example/a", &[]).await.unwrap().status, 200);
    assert_eq!(n.load(Ordering::SeqCst), 2, "retried once after the 429");
    client.get("https://feed.example/b", &[]).await.unwrap();
    assert!(
        client
            .get("https://feed.example/c", &[])
            .await
            .unwrap_err()
            .contains("used its 3 requests for this hour")
    );
    assert_eq!(client.used_this_hour(), 3);
}

#[tokio::test]
async fn reads_json_feed_pages_rss_dates_itch_and_gog_listings() {
    assert_eq!(iso_date("2024.03.21").as_deref(), Some("2024-03-21"));
    assert_eq!(iso_date("Thu, 21 Mar 2024 10:00:00 GMT").as_deref(), Some("2024-03-21"));

    let fake = Fake::new(|u, req| {
        assert!(
            req.headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v == "Bearer k")
        );
        match u.query() {
            None => json_resp(json!({
                "items": [{ "id": 1, "title": "Tiny Quest", "date_published": "2026-10-01T10:00:00Z", "url": "https://x/1", "details": { "Store": "Mine" } }],
                "next_url": "https://feed.example/list.json?page=2",
            })),
            Some(_) => json_resp(
                json!({ "items": [{ "id": 2, "title": "Big Quest", "date": "2026-09-30", "platform": "PC" }] }),
            ),
        }
    });
    let client = SourceClient::new("JSON", opts("feed.example", 100, false), fake, dns(&["93.184.216.34"]));
    let items = latest("json-feed", &client, &config("https://feed.example/list.json", "k"))
        .await
        .unwrap();
    let got: Vec<(String, Option<String>, Option<String>)> = items
        .iter()
        .map(|i| (i.title.clone(), i.date.clone(), i.platform.clone()))
        .collect();
    assert_eq!(
        got,
        [
            ("Tiny Quest".into(), Some("2026-10-01".into()), None),
            ("Big Quest".into(), Some("2026-09-30".into()), Some("pc".into()))
        ]
    );
    assert_eq!(items[0].details.as_ref().unwrap()["Store"], "Mine");

    let rss = "<rss><channel><item><title>Tiny Quest [Free] [Windows]</title><link>https://maker.itch.io/tiny</link><pubDate>Mon, 12 Oct 2026 09:00:00 GMT</pubDate></item></channel></rss>";
    assert_eq!(parse_feed(rss, "x").unwrap()[0].date.as_deref(), Some("2026-10-12"));
    let itch = SourceClient::new(
        "itch",
        opts("itch.io", 100, false),
        Fake::new(move |_, _| text_resp(rss)),
        dns(&["93.184.216.34"]),
    );
    let it = latest("itch-new", &itch, &config("https://itch.io/feed/new.xml", ""))
        .await
        .unwrap();
    assert_eq!(
        (it[0].title.as_str(), it[0].platform.as_deref()),
        ("Tiny Quest", Some("pc"))
    );

    let gog = SourceClient::new(
        "GOG",
        opts("catalog.gog.com", 100, false),
        Fake::new(|_, _| {
            json_resp(
                json!({ "products": [{ "id": 9, "title": "Dredge", "slug": "dredge", "releaseDate": "2023.03.30" }] }),
            )
        }),
        dns(&["93.184.216.34"]),
    );
    let g = latest("gog-new", &gog, &config("https://catalog.gog.com", ""))
        .await
        .unwrap();
    assert_eq!(
        (g[0].title.as_str(), g[0].date.as_deref(), g[0].url.as_deref()),
        ("Dredge", Some("2023-03-30"), Some("https://www.gog.com/en/game/dredge"))
    );
}

#[tokio::test]
async fn saves_settings_lists_releases_on_discover_and_alerts_for_wishlist_games() {
    let call = Arc::new(AtomicUsize::new(0));
    let c2 = call.clone();
    let t = make_app(Some(Fake::new(move |u, _| {
        if u.host_str() != Some("nas.lan") {
            return None;
        }
        let n = c2.fetch_add(1, Ordering::SeqCst);
        json_resp(if n == 0 {
            json!({ "items": [{ "id": "a", "title": "Celeste", "date": "2026-10-12" }, { "id": "b", "title": "Something Else" }] })
        } else {
            json!({ "items": [{ "id": "a", "title": "Celeste" }] })
        })
    })))
    .await;
    t.post("/api/wishlist", SVC, json!({ "title": "Celeste" })).await;

    let bad = t.put("/api/sources/json-feed", SVC, json!({ "enabled": true })).await;
    assert!(bad.json()["error"].as_str().unwrap().contains("needs an address"));
    let saved = t
        .put("/api/sources/json-feed", SVC, json!({ "enabled": true, "baseUrl": "http://nas.lan/releases.json", "apiKey": "secret", "onMyNetwork": true }))
        .await
        .json();
    assert_eq!(saved["config"]["apiKey"], "********");
    t.put("/api/sources/json-feed", SVC, saved["config"].clone()).await;
    let stored = t.sql_strings("SELECT value FROM settings WHERE key = 'sources'").await;
    assert!(stored[0].contains("\"apiKey\":\"secret\""), "the mask keeps the key");

    let test = t.post("/api/sources/json-feed/test", SVC, json!({})).await.json();
    assert_eq!(test["message"], "Listed 2 releases");
    let alerts = t.get("/api/alerts", SVC).await.json();
    let found: Vec<&Value> = alerts["alerts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["kind"] == "sources")
        .collect();
    assert_eq!(found.len(), 1);
    assert!(
        found[0]["title"]
            .as_str()
            .unwrap()
            .contains("Celeste showed up in JSON feed")
    );

    t.state.sources_run().await;
    let alerts = t.get("/api/alerts", SVC).await.json();
    assert_eq!(
        alerts["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "sources")
            .count(),
        1,
        "only once per release"
    );
    let latest = t.get("/api/sources/latest", SVC).await.json();
    let mut titles: Vec<&str> = latest
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["title"].as_str().unwrap())
        .collect();
    titles.sort();
    assert_eq!(titles, ["Celeste", "Something Else"]);
    assert_eq!(latest[0]["sourceName"], "JSON feed (example)");
    assert_eq!(
        t.get("/api/sources/for?title=celeste", SVC)
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A name of your own shows wherever the source does; blank goes back to the default.
    let named = t
        .put(
            "/api/sources/json-feed",
            SVC,
            json!({ "displayName": "  NAS releases  " }),
        )
        .await
        .json();
    assert_eq!(named["name"], "NAS releases");
    assert_eq!(named["defaultName"], "JSON feed (example)");
    assert_eq!(named["nameable"], true);
    assert!(
        t.get("/api/sources/latest", SVC)
            .await
            .json()
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["sourceName"] == "NAS releases")
    );
    let gog = t
        .put("/api/sources/gog-new", SVC, json!({ "displayName": "Mine" }))
        .await
        .json();
    assert_eq!(gog["name"], "GOG new releases", "only feed sources take a name");
    assert_eq!(gog["nameable"], false);
    t.put("/api/sources/json-feed", SVC, json!({ "displayName": "" })).await;
    assert_eq!(
        t.get("/api/sources/latest", SVC).await.json()[0]["sourceName"],
        "JSON feed (example)"
    );

    // Switched off: nothing on Discover.
    t.put("/api/sources/json-feed", SVC, json!({ "enabled": false })).await;
    assert_eq!(t.get("/api/sources/latest", SVC).await.json(), json!([]));
}

#[tokio::test]
async fn keeps_a_sources_download_links_and_starts_one_from_discover() {
    let links = Arc::new(std::sync::Mutex::new(vec![
        "https://www.mediafire.com/file/k/Linked.Game.rar/file".to_string(),
    ]));
    let l2 = links.clone();
    let t = make_app(Some(Fake::new(move |u, _| {
        if u.host_str() != Some("nas.lan") {
            return None;
        }
        let uris = l2.lock().unwrap().clone();
        json_resp(json!({ "items": [
            { "id": "l", "title": "Linked Game", "downloads": [{ "title": "Linked.Game", "uris": uris, "fileSize": "2 GB" }] },
            { "id": "n", "title": "No Links" },
        ] }))
    })))
    .await;
    t.put(
        "/api/sources/json-feed",
        SVC,
        json!({ "enabled": true, "baseUrl": "http://nas.lan/releases.json", "onMyNetwork": true }),
    )
    .await;
    t.post("/api/sources/json-feed/test", SVC, json!({})).await;

    let latest = t.get("/api/sources/latest", SVC).await.json();
    let find = |title: &str| {
        latest
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["title"] == title)
            .unwrap()
            .clone()
    };
    let (linked, none) = (find("Linked Game"), find("No Links"));
    assert_eq!(
        linked["downloads"],
        json!([{ "title": "Linked.Game", "uris": ["https://www.mediafire.com/file/k/Linked.Game.rar/file"], "size": "2 GB" }])
    );
    assert!(none.get("downloads").is_none());

    // A release seen before picks up its current links on the next refresh.
    *links.lock().unwrap() = vec![
        "magnet:?xt=urn:btih:abc".into(),
        "https://www.mediafire.com/file/k/Linked.Game.rar/file".into(),
    ];
    t.state.source_refresh("json-feed").await.unwrap();
    let again = t.get("/api/sources/latest", SVC).await.json();
    let l = again
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["title"] == "Linked Game")
        .unwrap()
        .clone();
    assert_eq!(l["downloads"][0]["uris"][0], "magnet:?xt=urn:btih:abc");

    let id = linked["id"].as_str().unwrap();
    let no = t.post("/api/sources/download", SVC, json!({ "id": none["id"] })).await;
    assert_eq!(no.code(), 400);
    assert!(no.json()["error"].as_str().unwrap().contains("no download links"));
    assert_eq!(
        t.post("/api/sources/download", SVC, json!({ "id": "nope" }))
            .await
            .code(),
        404
    );
    let forged = t
        .post(
            "/api/sources/download",
            SVC,
            json!({ "id": id, "uri": "https://evil.example/a.rar" }),
        )
        .await;
    assert!(
        forged.json()["error"]
            .as_str()
            .unwrap()
            .contains("isn't one this release lists")
    );
    // No torrent client set up, so the magnet can't be chosen.
    let magnet = t
        .post(
            "/api/sources/download",
            SVC,
            json!({ "id": id, "uri": "magnet:?xt=urn:btih:abc" }),
        )
        .await;
    assert!(magnet.json()["error"].as_str().unwrap().contains("torrent client"));

    let started = t.post("/api/sources/download", SVC, json!({ "id": id })).await;
    assert_eq!(started.code(), 200, "{}", started.text);
    assert_eq!(started.json()["via"], "direct");
    assert_eq!(started.json()["package"]["name"], "Linked Game");
}
