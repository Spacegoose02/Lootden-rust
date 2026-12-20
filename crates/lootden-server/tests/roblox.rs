//! Roblox games an admin adds for the family, ported from the TS server's test/roblox.test.ts
//! (the link parsing tests are beside the code in lootden-shared).

mod harness;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use harness::{FakeNet, Options, TestApp, json_resp, make_library, raw_resp};
use lootden_server::roblox::poster::{Posters, image_type};
use lootden_shared::Role;
use lootden_shared::roblox::RobloxGame;
use serde_json::{Value, json};

fn icon_png() -> Vec<u8> {
    [&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a][..], b"icon"].concat()
}

fn shot_jpeg() -> Vec<u8> {
    [&[0xff, 0xd8, 0xff, 0xe0][..], b"shot"].concat()
}

/// Roblox's public APIs, as far as these tests need them: one experience, place 920587237 (start
/// place) and 111 (a sub-place).
fn roblox() -> Arc<FakeNet> {
    FakeNet::new(|req| {
        let u = url::Url::parse(&req.url).unwrap();
        let (host, path) = (u.host_str().unwrap_or(""), u.path());
        if host == "apis.roblox.com" && path.starts_with("/universes/v1/places/") {
            let place = path.split('/').nth(4).unwrap_or("");
            if place == "920587237" || place == "111" {
                return json_resp(200, json!({ "universeId": 383310974 }));
            }
            return json_resp(404, json!({}));
        }
        if host == "games.roblox.com" {
            return json_resp(
                200,
                json!({ "data": [{ "id": 383310974, "rootPlaceId": 920587237, "name": "Adopt Me!", "description": "Raise pets",
                    "creator": { "name": "Uplift Games", "type": "Group" }, "maxPlayers": 48, "genre": "Town and City" }] }),
            );
        }
        if host == "thumbnails.roblox.com" && path.ends_with("/icons") {
            return json_resp(
                200,
                json!({ "data": [{ "targetId": 383310974, "state": "Completed", "imageUrl": "https://tr.rbxcdn.com/icon.png" }] }),
            );
        }
        if host == "thumbnails.roblox.com" {
            return json_resp(
                200,
                json!({ "data": [{ "universeId": 383310974, "thumbnails": [{ "imageUrl": "https://tr.rbxcdn.com/shot.png" }] }] }),
            );
        }
        // Roblox's image servers don't always say image/*: the bytes decide.
        if host == "tr.rbxcdn.com" {
            let body = if path == "/icon.png" { icon_png() } else { shot_jpeg() };
            return raw_resp(200, &[("content-type", "binary/octet-stream")], body);
        }
        if path.ends_with("/get-age-recommendation") {
            let sent: Value = serde_json::from_slice(req.body.as_deref().unwrap_or_default()).unwrap();
            assert_eq!(sent, json!({ "universeId": "383310974" }));
            return json_resp(
                200,
                json!({ "ageRecommendationDetails": { "ageRecommendationSummary": { "ageRecommendation": { "displayName": "Ages 9+", "minimumAge": 9 } } } }),
            );
        }
        panic!("Unexpected network call in test: {}", req.url);
    })
}

async fn app() -> (TestApp, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(roblox()),
            ..Default::default()
        },
    )
    .await;
    (app, root)
}

async fn id_of(app: &TestApp, who: &str) -> i64 {
    app.get("/api/me", who).await.json()["user"]["id"].as_i64().unwrap()
}

#[tokio::test]
async fn lets_an_admin_add_a_game_by_link_and_shows_it_only_to_the_profiles_they_picked() {
    let (app, _root) = app().await;
    let admin = app.person("mum", Role::Admin).await;
    let kid = app.kid("sam").await;
    let other = app.kid("max").await;
    let kid_id = id_of(&app, &kid).await;

    // A link to one of the experience's other places still adds the experience and plays its start place.
    let added = app
        .req(Method::POST, "/api/roblox")
        .auth(&admin)
        .json(json!({ "input": "https://www.roblox.com/games/111/sub-place", "userIds": [kid_id, 9999] }))
        .send()
        .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text());
    let g = added.json();
    assert_eq!(g["universeId"], "383310974");
    assert_eq!(g["placeId"], "920587237");
    assert_eq!(g["name"], "Adopt Me!");
    assert_eq!(g["creator"], "Uplift Games");
    assert_eq!(g["iconUrl"], "https://tr.rbxcdn.com/icon.png");
    assert_eq!(g["thumbnailUrl"], "https://tr.rbxcdn.com/shot.png");
    assert_eq!(g["ageRating"], "Ages 9+");
    assert_eq!(g["userIds"], json!([kid_id]), "ids that aren't profiles are dropped");

    // The picked kid sees it with their other stores' games; the other kid doesn't.
    let mine = app.get("/api/store-games", &kid).await.json();
    assert_eq!(mine.as_array().unwrap().len(), 1);
    assert_eq!(mine[0]["addon"], "roblox");
    assert_eq!(mine[0]["store"], "Roblox");
    assert_eq!(mine[0]["launchUrl"], "roblox://experiences/start?placeId=920587237");
    assert_eq!(mine[0]["storeUrl"], "https://www.roblox.com/games/920587237");
    assert_eq!(
        app.get("/api/store-games?addon=roblox", &kid)
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1,
        "the Roblox filter"
    );
    assert_eq!(app.get("/api/store-games?addon=steam", &kid).await.json(), json!([]));
    assert_eq!(app.get("/api/store-games", &other).await.json(), json!([]));

    // Its page comes from Roblox, not a title search, and only for people it's shown to.
    let page = app.get("/api/store-games/roblox/383310974", &kid).await.json();
    assert_eq!(page["info"]["summary"], "Raise pets");
    assert_eq!(page["info"]["developers"], json!(["Uplift Games"]));
    assert_eq!(
        page["info"]["ageRatings"],
        json!([{ "organization": "Roblox", "rating": "Ages 9+" }])
    );
    assert_eq!(page["backgroundUrl"], "https://tr.rbxcdn.com/shot.png");
    assert_eq!(
        app.get("/api/store-games/roblox/383310974", &other).await.status,
        StatusCode::NOT_FOUND
    );

    // The cover is a portrait poster with Roblox's square icon and wide screenshot inside it.
    let cover_url = mine[0]["coverUrl"].as_str().unwrap().to_string();
    let (prefix, v) = cover_url.split_once("?v=").unwrap();
    assert_eq!(prefix, "/api/store-games/roblox/383310974/cover");
    assert!(v.len() == 10 && v.bytes().all(|b| b.is_ascii_hexdigit()), "{cover_url}");
    assert_eq!(page["coverUrl"], mine[0]["coverUrl"]);
    let cover = app.get(&cover_url, &kid).await;
    assert_eq!(cover.status, StatusCode::OK);
    assert!(cover.header("content-type").unwrap().starts_with("image/svg+xml"));
    let svg = cover.text();
    assert!(svg.contains("viewBox=\"0 0 600 900\""));
    assert!(
        svg.contains(&format!(
            "href=\"data:image/png;base64,{}\"",
            STANDARD.encode(icon_png())
        )),
        "the icon, inlined"
    );
    assert!(
        svg.contains(&format!(
            "href=\"data:image/jpeg;base64,{}\"",
            STANDARD.encode(shot_jpeg())
        )),
        "the screenshot, inlined"
    );
    assert!(cover.header("cache-control").unwrap().contains("max-age=604800"));
    assert!(svg.contains(">Adopt Me!<"));
    assert!(!svg.contains("rbxcdn.com"), "nothing for the browser to fetch");
    assert_eq!(app.get(&cover_url, &other).await.status, StatusCode::NOT_FOUND);
    let bg = app.get("/api/store-games/roblox/383310974/background", &kid).await;
    assert_eq!(bg.header("location"), Some("https://tr.rbxcdn.com/shot.png"));

    // An admin's own cover replaces the poster for everyone who sees the game; removing it brings the poster back.
    let png = [icon_png(), b"custom".to_vec()].concat();
    let by_kid = app
        .req(Method::PUT, "/api/roblox/383310974/cover")
        .auth(&kid)
        .bytes("image/png", png.clone())
        .send()
        .await;
    assert_eq!(by_kid.status, StatusCode::FORBIDDEN);
    let text = app
        .req(Method::PUT, "/api/roblox/383310974/cover")
        .auth(&admin)
        .bytes("text/plain", "nope")
        .send()
        .await;
    assert_eq!(text.status, StatusCode::BAD_REQUEST);
    let up = app
        .req(Method::PUT, "/api/roblox/383310974/cover")
        .auth(&admin)
        .bytes("image/png", png.clone())
        .send()
        .await;
    assert_eq!(up.status, StatusCode::OK, "{}", up.text());
    assert!(up.json()["customCover"].is_string());
    let after = app.get("/api/store-games", &kid).await.json()[0].clone();
    assert_ne!(
        after["coverUrl"], mine[0]["coverUrl"],
        "a new address, so browsers drop the poster"
    );
    let own = app.get(after["coverUrl"].as_str().unwrap(), &kid).await;
    assert_eq!(own.header("content-type"), Some("image/png"));
    assert_eq!(own.body, png);
    let cleared = app
        .req(Method::DELETE, "/api/roblox/383310974/cover")
        .auth(&admin)
        .send()
        .await
        .json();
    assert_eq!(cleared["customCover"], Value::Null);
    let again = app.get("/api/store-games", &kid).await.json()[0]["coverUrl"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        app.get(&again, &kid)
            .await
            .header("content-type")
            .unwrap()
            .contains("svg")
    );
    let rename = app
        .req(Method::PUT, "/api/store-games/roblox/383310974")
        .auth(&kid)
        .json(json!({ "title": "Mine" }))
        .send()
        .await;
    assert_eq!(rename.status, StatusCode::BAD_REQUEST, "nothing to rematch");

    // Everyone, then removed.
    let all = app
        .req(Method::PUT, "/api/roblox/383310974")
        .auth(&admin)
        .json(json!({ "everyone": true }))
        .send()
        .await;
    assert_eq!(all.json()["everyone"], true);
    assert_eq!(
        app.get("/api/store-games", &other)
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    app.req(Method::DELETE, "/api/roblox/383310974")
        .auth(&admin)
        .send()
        .await;
    assert_eq!(app.get("/api/store-games", &kid).await.json(), json!([]));
}

#[tokio::test]
async fn is_admins_only_and_says_when_a_place_doesnt_exist() {
    let (app, _root) = app().await;
    let admin = app.person("dad", Role::Admin).await;
    let kid = app.kid("ash").await;
    let post = |who: &str, input: &str| {
        app.req(Method::POST, "/api/roblox")
            .auth(who)
            .json(json!({ "input": input }))
            .send()
    };
    assert_eq!(post(&kid, "920587237").await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get("/api/roblox", &kid).await.status, StatusCode::FORBIDDEN);
    let missing = post(&admin, "5").await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
    assert!(
        missing.json()["error"]
            .as_str()
            .unwrap()
            .contains("no game with that place ID"),
        "{}",
        missing.text()
    );
    let junk = post(&admin, "Adopt Me").await;
    assert!(
        junk.json()["error"]
            .as_str()
            .unwrap()
            .contains("Paste a Roblox game link")
    );
    let looked = app
        .req(Method::POST, "/api/roblox/lookup")
        .auth(&admin)
        .json(json!({ "input": "920587237" }))
        .send()
        .await
        .json();
    assert_eq!(looked["name"], "Adopt Me!");
    assert_eq!(
        app.get("/api/roblox", &admin).await.json(),
        json!([]),
        "looking up doesn't add"
    );
}

fn game(icon: Option<&str>) -> RobloxGame {
    RobloxGame {
        universe_id: "2".into(),
        place_id: "3".into(),
        name: "Test".into(),
        description: None,
        creator: None,
        icon_url: icon.map(String::from),
        thumbnail_url: Some("https://t1.rbxcdn.com/shot.png".into()),
        age_rating: None,
        genre: None,
        max_players: None,
        custom_cover: None,
        everyone: true,
        user_ids: vec![],
        added_at: String::new(),
        refreshed_at: String::new(),
    }
}

#[tokio::test]
async fn posters_only_fetch_from_robloxs_image_servers() {
    let fetched = Arc::new(Mutex::new(Vec::<String>::new()));
    let f = fetched.clone();
    let net = FakeNet::new(move |req| {
        f.lock().unwrap().push(req.url.clone());
        raw_resp(200, &[("content-type", "image/png")], icon_png())
    });
    let out = Posters::default()
        .poster(net.as_ref(), &game(Some("https://evil.example/icon.png")))
        .await;
    assert_eq!(
        *fetched.lock().unwrap(),
        vec!["https://t1.rbxcdn.com/shot.png".to_string()]
    );
    assert!(out.pictures);
    assert_eq!(
        out.svg.matches("data:image/png").count(),
        2,
        "the screenshot (href and xlink:href); no icon"
    );

    // An error page instead of a picture: no pictures, so the route falls back.
    let broken = FakeNet::new(|_| raw_resp(200, &[("content-type", "image/png")], "<html>denied</html>"));
    let p = Posters::default()
        .poster(broken.as_ref(), &game(Some("https://tr.rbxcdn.com/a.png")))
        .await;
    assert!(!p.pictures);
    assert_eq!(image_type(b"RIFF0000WEBPVP8 "), Some("image/webp"));
}
