//! Game requests and the household wishlist: ported from the TS server's
//! test/requests.test.ts and test/wishlist.test.ts. The wishlist test's calendar half
//! (`/api/calendar`) is not ported here: the release calendar is not part of this workstream.

mod family_support;

use family_support::{Fake, SVC, json_resp, make_app, query, text_resp};
use lootden_server::titles::list_title;
use lootden_server::wishlist::{cover_query, parse_list_feed};
use lootden_shared::Role;
use serde_json::{Value, json};

#[tokio::test]
async fn lets_anyone_ask_admins_approve_onto_the_wanted_list_or_decline_and_shows_when_its_ready() {
    let t = make_app(None).await;
    let sam = t.person("sam", Role::User, true).await;
    let ana = t.person("ana", Role::User, false).await;
    let admin = t.person("boss", Role::Admin, false).await;

    let ask = t
        .post(
            "/api/requests",
            &sam.h(),
            json!({ "title": "Hollow Knight", "note": "pleeease" }),
        )
        .await;
    assert_eq!(ask.code(), 200, "kid profiles can ask too: {}", ask.text);
    assert_eq!(ask.json()["status"], "pending");
    assert_eq!(ask.json()["requestedBy"]["name"], "Sam");
    let again = t
        .post("/api/requests", &sam.h(), json!({ "title": "hollow knight" }))
        .await;
    assert_eq!(again.json()["id"], ask.json()["id"], "asking twice is one request");
    t.post("/api/requests", &ana.h(), json!({ "title": "Celeste" })).await;
    assert_eq!(
        t.post("/api/requests", &ana.h(), json!({ "title": " " })).await.code(),
        400
    );

    let titles = |v: Value| -> Vec<String> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| r["title"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        titles(t.get("/api/requests", &sam.h()).await.json()),
        vec!["Hollow Knight"],
        "people see their own"
    );
    assert_eq!(
        t.get("/api/requests", &admin.h())
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        2,
        "admins see everyone's"
    );
    let mut alerts = t
        .sql_strings("SELECT title FROM notifications WHERE kind = 'requests'")
        .await;
    alerts.sort();
    assert_eq!(alerts, vec!["Ana asked for Celeste", "Sam asked for Hollow Knight"]);

    let id = ask.json()["id"].as_i64().unwrap();
    assert_eq!(
        t.post_empty(&format!("/api/requests/{id}/approve"), &sam.h())
            .await
            .code(),
        403
    );
    let ok = t.post_empty(&format!("/api/requests/{id}/approve"), &admin.h()).await;
    assert_eq!(ok.json()["status"], "searching", "{}", ok.text);
    let wishes = t.get("/api/wishlist", SVC).await.json();
    let wish = wishes["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["title"] == "Hollow Knight")
        .unwrap()
        .clone();
    assert_eq!(wish["monitored"], true, "on the wanted list");
    assert_eq!(wish["sources"][0]["name"], "Requested by Sam");
    assert_eq!(
        t.delete(&format!("/api/requests/{id}"), &sam.h()).await.code(),
        400,
        "decided requests stay"
    );

    let celeste = t.get("/api/requests", &ana.h()).await.json()[0].clone();
    let no = t
        .post(
            &format!("/api/requests/{}/decline", celeste["id"]),
            &admin.h(),
            json!({ "reason": "Already on Steam" }),
        )
        .await;
    assert_eq!(no.json()["status"], "declined");
    assert_eq!(no.json()["reason"], "Already on Steam");

    // A game with the title arrives: the request is ready and links to it.
    let portal = t.post("/api/requests", &ana.h(), json!({ "title": "Portal 2" })).await;
    assert_eq!(portal.json()["status"], "ready");
    assert!(portal.json()["libraryId"].as_str().is_some());
    let mine = t.post("/api/requests", &ana.h(), json!({ "title": "Hades" })).await;
    assert_eq!(
        t.delete(&format!("/api/requests/{}", mine.json()["id"]), &ana.h())
            .await
            .code(),
        200,
        "withdrawn while waiting"
    );
}

const RSS: &str = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>New games</title>
<item><title>Hollow Knight: Silksong</title><link>https://store.steampowered.com/app/1030300/Hollow_Knight_Silksong/</link></item>
<item><title>Some.Indie.Game.v1.0.2-GROUP</title><link>https://example.com/some-indie-game</link><enclosure url="https://example.com/a.jpg" type="image/jpeg"/></item>
<item><title>Half-Life 2</title><link>https://example.com/hl2</link></item>
</channel></rss>"#;

const ATOM: &str = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Atom list</title>
<entry><title>Hades II</title><link rel="alternate" href="https://example.com/hades-2"/></entry>
<entry><title>THE HOLLOW KNIGHT: SILKSONG</title><link href="https://example.com/silksong"/></entry>
</feed>"#;

#[test]
fn reads_rss_and_atom_lists() {
    let (title, items) = parse_list_feed(RSS).unwrap();
    assert_eq!(title, "New games");
    let got: Vec<(String, Option<i64>, Option<String>)> = items
        .iter()
        .map(|i| (i.title.clone(), i.steam_app_id, i.image.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("Hollow Knight: Silksong".into(), Some(1030300), None),
            ("Some Indie Game".into(), None, Some("https://example.com/a.jpg".into())),
            ("Half-Life 2".into(), None, None),
        ]
    );
    let (_, atom) = parse_list_feed(ATOM).unwrap();
    let got: Vec<(String, Option<String>)> = atom.iter().map(|i| (i.title.clone(), i.url.clone())).collect();
    assert_eq!(
        got,
        vec![
            ("Hades II".into(), Some("https://example.com/hades-2".into())),
            (
                "THE HOLLOW KNIGHT: SILKSONG".into(),
                Some("https://example.com/silksong".into())
            ),
        ]
    );
    assert_eq!(list_title("Baldurs.Gate.3.v4.1.1-GOG"), "Baldurs Gate 3");
    assert!(
        parse_list_feed("<html></html>")
            .unwrap_err()
            .contains("isn't an RSS or Atom feed")
    );
    assert_eq!(cover_query("Rooted (2027)"), "Rooted");
    assert_eq!(cover_query("Blade Runner 2049"), "Blade Runner 2049");
}

fn names(v: &Value) -> Vec<String> {
    let mut n: Vec<String> = v["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap().to_string())
        .collect();
    n.sort();
    n
}

fn item<'a>(state: &'a Value, title: &str) -> Option<&'a Value> {
    state["items"].as_array().unwrap().iter().find(|i| i["title"] == title)
}

#[tokio::test]
async fn syncs_a_steam_wishlist_and_feeds_without_duplicates_and_remembers_removals() {
    let wishlist = std::sync::Arc::new(std::sync::Mutex::new(
        json!([{ "appid": 1030300 }, { "appid": 1145350 }]),
    ));
    let wl = wishlist.clone();
    let fake = Fake::new(move |u, _| {
        let q = query(u);
        if u.host_str() == Some("steamcommunity.com") {
            return text_resp("<profile><steamID64>76561197960287930</steamID64></profile>");
        }
        if u.path().contains("GetWishlist") {
            assert_eq!(q["steamid"], "76561197960287930");
            return json_resp(json!({ "response": { "items": wl.lock().unwrap().clone() } }));
        }
        if u.path().contains("GetItems") {
            let input: Value = serde_json::from_str(&q["input_json"]).unwrap();
            let items: Vec<Value> = input["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| match i["appid"].as_i64().unwrap() {
                    1030300 => json!({ "appid": 1030300, "name": "Hollow Knight: Silksong", "release": { "steam_release_date": 1772323200 } }),
                    1145350 => json!({ "appid": 1145350, "name": "Hades II", "release": { "is_coming_soon": true, "coming_soon_display": "Q4 2026", "custom_release_date_message": "Q4 2026" } }),
                    _ => Value::Null,
                })
                .collect();
            return json_resp(json!({ "response": { "store_items": items } }));
        }
        match u.as_str() {
            "https://example.com/list.rss" => return text_resp(RSS),
            "https://example.com/list.atom" => return text_resp(ATOM),
            _ => {}
        }
        if u.host_str() == Some("store.steampowered.com") {
            return json_resp(json!({ "results_html": "" }));
        }
        None
    });
    let t = make_app(Some(fake)).await;

    let linked = t
        .put(
            "/api/wishlist/steam",
            SVC,
            json!({ "profile": "https://steamcommunity.com/id/gabe/" }),
        )
        .await;
    assert_eq!(linked.code(), 200, "{}", linked.text);
    let state = linked.json();
    assert_eq!(state["steam"]["count"], 2);
    let mut got: Vec<(String, Value, Value)> = state["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["title"].as_str().unwrap().to_string(),
                i["releaseDate"].clone(),
                i["dateText"].clone(),
            )
        })
        .collect();
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        got,
        vec![
            ("Hades II".into(), Value::Null, json!("Q4 2026")),
            ("Hollow Knight: Silksong".into(), json!("2026-03-01"), Value::Null),
        ]
    );

    // The RSS list repeats Silksong (same Steam app) and the Atom list repeats both by title.
    t.post(
        "/api/wishlist/feeds",
        SVC,
        json!({ "url": "https://example.com/list.rss" }),
    )
    .await;
    let state = t
        .post(
            "/api/wishlist/feeds",
            SVC,
            json!({ "url": "https://example.com/list.atom", "name": "Friends' picks" }),
        )
        .await
        .json();
    assert_eq!(state["items"].as_array().unwrap().len(), 4, "{state}");
    assert_eq!(
        names(item(&state, "Hollow Knight: Silksong").unwrap()),
        vec!["Friends' picks", "New games", "Steam wishlist"]
    );

    // Removed by hand: a sync doesn't bring it back.
    let hl2 = item(&state, "Half-Life 2").unwrap()["id"].clone();
    t.delete(&format!("/api/wishlist/{hl2}"), SVC).await;
    let state = t.post_empty("/api/wishlist/sync", SVC).await.json();
    assert!(item(&state, "Half-Life 2").is_none());

    // Taken off the Steam wishlist: Hades II stays because the Atom list still has it.
    *wishlist.lock().unwrap() = json!([{ "appid": 1030300 }]);
    let state = t.post_empty("/api/wishlist/sync", SVC).await.json();
    assert_eq!(names(item(&state, "Hades II").unwrap()), vec!["Friends' picks"]);

    // Removing a feed removes what only it brought in.
    let rss = state["feeds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == "New games")
        .unwrap()["id"]
        .clone();
    let state = t.delete(&format!("/api/wishlist/feeds/{rss}"), SVC).await.json();
    assert!(item(&state, "Some Indie Game").is_none());

    // Added by hand, and the library knows it.
    let state = t
        .post("/api/wishlist", SVC, json!({ "title": "Portal 2" }))
        .await
        .json();
    assert!(item(&state, "Portal 2").unwrap()["libraryId"].as_str().is_some());

    // Kid profiles see it but can't change it.
    let kid = t.person("sam", Role::User, true).await;
    assert_eq!(t.get("/api/wishlist", &kid.h()).await.code(), 200);
    assert_eq!(
        t.post("/api/wishlist", &kid.h(), json!({ "title": "X" })).await.code(),
        403
    );
    // Monitoring and the six-hourly switch.
    let id = item(&state, "Portal 2").unwrap()["id"].clone();
    let state = t.put(&format!("/api/wishlist/{id}"), SVC, json!({})).await.json();
    assert_eq!(item(&state, "Portal 2").unwrap()["monitored"], true);
    let state = t
        .put("/api/wishlist/steam/auto", SVC, json!({ "autoSync": false }))
        .await
        .json();
    assert_eq!(state["steam"]["autoSync"], false);
}

#[tokio::test]
async fn finds_steam_covers_for_feed_entries_that_came_without_one_and_follows_a_renamed_feed() {
    // A Watchmask Discover feed: titles with the year, the cover as media:thumbnail on newer versions.
    let feed = std::sync::Arc::new(std::sync::Mutex::new(
        r#"<?xml version="1.0"?><rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/"><channel><title>Upcoming games - Watchmask</title>
<item><title>Rooted (2027)</title><link>https://wm.example/details/game/igdb/1/rooted</link></item>
<item><title>Police Officer (2026)</title><link>https://wm.example/details/game/igdb/2/police-officer</link></item>
<item><title>Ski-E-O! Ski Resort Tycoon (2026)</title><link>https://wm.example/details/game/igdb/3/ski</link><media:thumbnail url="https://images.igdb.com/igdb/image/upload/t_cover_big/ski.jpg"/></item>
</channel></rss>"#
            .to_string(),
    ));
    let searches = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (f, s) = (feed.clone(), searches.clone());
    let fake = Fake::new(move |u, _| {
        let q = query(u);
        if u.host_str() == Some("wm.example") {
            return text_resp(&f.lock().unwrap());
        }
        if u.path().contains("GetItems") {
            let input: Value = serde_json::from_str(&q["input_json"]).unwrap();
            assert_eq!(input["data_request"]["include_assets"], true);
            let items: Vec<Value> = input["ids"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|i| match i["appid"].as_i64().unwrap() {
                    2300230 => Some(json!({
                        "appid": 2300230,
                        "assets": { "asset_url_format": "steam/apps/2300230/abc123/${FILENAME}?t=1", "library_capsule": "library_600x900.jpg", "header": "header.jpg" },
                        "release": { "is_coming_soon": true, "coming_soon_display": "Q2 2027" },
                    })),
                    // Ski-E-O has a feed cover but no date: the store's release day fills it in, the cover stays.
                    3100310 => Some(json!({ "appid": 3100310, "name": "Ski-E-O! Ski Resort Tycoon", "release": { "steam_release_date": 1784548800 } })),
                    _ => None,
                })
                .collect();
            return json_resp(json!({ "response": { "store_items": items } }));
        }
        if u.path() == "/api/storesearch/" {
            let term = q["term"].clone();
            s.lock().unwrap().push(term.clone());
            let items = match term.as_str() {
                "Rooted" => json!([{ "id": 2300230, "name": "Rooted", "type": "app" }]),
                // Only a different game by a similar name: no cover is better than the wrong one.
                "Police Officer" => json!([{ "id": 999, "name": "Police Officer Simulator", "type": "app" }]),
                "Ski-E-O! Ski Resort Tycoon" => {
                    json!([{ "id": 3100310, "name": "Ski-E-O! Ski Resort Tycoon", "type": "app" }])
                }
                _ => json!([]),
            };
            return json_resp(json!({ "total": 1, "items": items }));
        }
        None
    });
    let t = make_app(Some(fake)).await;
    let url = "https://wm.example/rss/t/game/upcoming.xml";

    let state = t
        .post("/api/wishlist/feeds", SVC, json!({ "url": url, "name": "Yamtrack" }))
        .await
        .json();
    let rooted = item(&state, "Rooted (2027)").unwrap();
    // The tall library cover from the app's hashed asset path.
    assert_eq!(
        rooted["image"],
        "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/2300230/abc123/library_600x900.jpg?t=1"
    );
    assert_eq!(rooted["steamAppId"], 2300230);
    assert_eq!(item(&state, "Police Officer (2026)").unwrap()["image"], Value::Null);
    let ski = item(&state, "Ski-E-O! Ski Resort Tycoon (2026)").unwrap();
    assert_eq!(
        ski["image"],
        "https://images.igdb.com/igdb/image/upload/t_cover_big/ski.jpg"
    );
    // Feed entries come without dates; the Steam store's release fills them in.
    assert_eq!(rooted["dateText"], "Q2 2027");
    assert_eq!(ski["releaseDate"], "2026-07-20");
    assert_eq!(
        item(&state, "Police Officer (2026)").unwrap()["releaseDate"],
        Value::Null
    );

    // A miss isn't searched again on every sync.
    let before = searches.lock().unwrap().len();
    t.state.sync_wishlist(false).await;
    assert_eq!(searches.lock().unwrap().len(), before);

    // Renaming the feed (adding the same address under a new name) relabels its entries.
    let renamed = feed.lock().unwrap().replace("Upcoming games", "Upcoming");
    *feed.lock().unwrap() = renamed;
    let state = t
        .post("/api/wishlist/feeds", SVC, json!({ "url": url, "name": "Watchmask" }))
        .await
        .json();
    assert_eq!(names(item(&state, "Rooted (2027)").unwrap()), vec!["Watchmask"]);
    assert_eq!(state["feeds"].as_array().unwrap().len(), 1);
}

/// The wishlist's library links come from a title matcher that is cached between requests (it
/// cleans every title in the library, too slow per request on a large library); a change to the
/// library must still show up straight away.
#[tokio::test]
async fn wishlist_links_follow_library_changes_while_the_title_matcher_is_cached() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let linked = |v: &Value, title: &str| -> Option<String> {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["title"] == title)
            .and_then(|i| i["libraryId"].as_str().map(String::from))
    };
    t.post("/api/wishlist", &admin.h(), json!({ "title": "Moonlit Den" }))
        .await;
    let before = t.get("/api/wishlist", &admin.h()).await.json();
    assert_eq!(linked(&before, "Moonlit Den"), None, "not in the library yet");
    assert_eq!(
        linked(&t.get("/api/wishlist", &admin.h()).await.json(), "Moonlit Den"),
        None
    );

    // Renaming a library game to the wished-for title links it on the next read.
    let id = t.game_id("portal").await;
    let r = t
        .patch(
            &format!("/api/games/{id}"),
            &admin.h(),
            json!({ "title": "Moonlit Den" }),
        )
        .await;
    assert_eq!(r.code(), 200, "{}", r.text);
    let after = t.get("/api/wishlist", &admin.h()).await.json();
    assert_eq!(linked(&after, "Moonlit Den").as_deref(), Some(id.as_str()));
}
