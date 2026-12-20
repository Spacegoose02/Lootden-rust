//! NexusMods, ported from the TS server's test/features.test.ts.

mod harness;

use axum::http::Method;
use harness::{FakeNet, Options, TestApp, json_resp, make_library, req_header};
use lootden_server::nexus::Nexus;
use serde_json::json;

fn path_of(url: &str) -> String {
    url::Url::parse(url).unwrap().path().to_string()
}

#[tokio::test]
async fn lists_trending_nexusmods_mods_without_adult_ones() {
    let net = FakeNet::new(|req| {
        assert_eq!(req_header(req, "apikey"), Some("nx"));
        match path_of(&req.url).as_str() {
            "/v1/games.json" => json_resp(200, json!([{ "name": "The Sims 4", "domain_name": "thesims4" }])),
            "/v1/games/thesims4/mods/trending.json" => json_resp(
                200,
                json!([
                    { "mod_id": 1, "name": "Better UI", "summary": "s", "author": "a", "endorsement_count": 5, "available": true, "status": "published" },
                    { "mod_id": 2, "name": "Spicy", "summary": "s", "author": "a", "endorsement_count": 9, "contains_adult_content": true, "available": true, "status": "published" },
                ]),
            ),
            _ => json_resp(404, json!("nope")),
        }
    });
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(net),
            ..Default::default()
        },
    )
    .await;
    let svc = "Bearer svc";
    let game = app.game(|g| g.title.to_lowercase().contains("sims")).await;
    let off = app.get(&format!("/api/games/{}/mods", game.id), svc).await.json();
    assert_eq!(off, json!({ "configured": false, "domain": null, "mods": [] }));

    app.state
        .with_db(|c, _| {
            lootden_server::downloads::settings::save(c, &json!({ "nexus": { "apiKey": "nx" } }))
                .map_err(lootden_server::AppError::BadRequest)?;
            Ok(())
        })
        .await
        .unwrap();
    let mods = app.get(&format!("/api/games/{}/mods", game.id), svc).await.json();
    assert_eq!(mods["domain"], "thesims4");
    let names: Vec<_> = mods["mods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].clone())
        .collect();
    assert_eq!(names, [json!("Better UI")]);
    assert_eq!(mods["mods"][0]["url"], "https://www.nexusmods.com/thesims4/mods/1");
    assert_eq!(mods["configured"], true);

    // Kid profiles see no mods (and only kid-safe games).
    let kid = app.kid("pip").await;
    let res = app
        .req(Method::GET, &format!("/api/games/{}/mods", game.id))
        .auth(&kid)
        .send()
        .await;
    assert_eq!(res.status, axum::http::StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn matches_nexusmods_games_without_subtitles_or_editions_and_tests_the_key() {
    let net = FakeNet::new(|req| match path_of(&req.url).as_str() {
        "/v1/games.json" => json_resp(
            200,
            json!([
                { "name": "The Witcher 3", "domain_name": "witcher3" },
                { "name": "Fallout 4", "domain_name": "fallout4" },
                { "name": "Skyrim Special Edition", "domain_name": "skyrimspecialedition" },
            ]),
        ),
        "/v1/users/validate.json" => json_resp(200, json!({ "name": "raccoon" })),
        _ => json_resp(404, json!("nope")),
    });
    let nexus = Nexus::default();
    let f = net.as_ref();
    assert_eq!(
        nexus
            .domain_for(f, "nx", "The Witcher 3: Wild Hunt")
            .await
            .unwrap()
            .as_deref(),
        Some("witcher3")
    );
    assert_eq!(
        nexus
            .domain_for(f, "nx", "Fallout 4 Game of the Year Edition")
            .await
            .unwrap()
            .as_deref(),
        Some("fallout4")
    );
    assert_eq!(
        nexus
            .domain_for(f, "nx", "Skyrim Special Edition")
            .await
            .unwrap()
            .as_deref(),
        Some("skyrimspecialedition")
    );
    assert_eq!(nexus.domain_for(f, "nx", "Celeste").await.unwrap(), None);
    assert!(nexus.test(f, "nx").await.unwrap().contains("raccoon"));
    assert!(nexus.test(f, "").await.unwrap_err().contains("Add a NexusMods API key"));
}
