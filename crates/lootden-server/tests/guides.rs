//! Guides and quick links on a game's page, ported from the TS server's test/guides.test.ts.

mod harness;

use axum::http::{Method, StatusCode};
use harness::{Options, Res, TestApp, make_library};
use lootden_server::guides::clean_guide_url;
use lootden_shared::Role;
use serde_json::{Value, json};

async fn list(app: &TestApp, who: &str, game: &str) -> Res {
    app.get(&format!("/api/games/{game}/guides"), who).await
}

async fn add(app: &TestApp, who: &str, payload: Value, game: &str) -> Res {
    app.req(Method::POST, &format!("/api/games/{game}/guides"))
        .auth(who)
        .json(payload)
        .send()
        .await
}

async fn patch(app: &TestApp, who: &str, guide: i64, payload: Value) -> Res {
    app.req(Method::PATCH, &format!("/api/guides/{guide}"))
        .auth(who)
        .json(payload)
        .send()
        .await
}

async fn del(app: &TestApp, who: &str, guide: i64) -> Res {
    app.req(Method::DELETE, &format!("/api/guides/{guide}"))
        .auth(who)
        .send()
        .await
}

#[tokio::test]
async fn keeps_shared_guides_for_everyone_and_private_ones_per_profile() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(root.path(), Options::default()).await;
    let mom = app.person("mom", Role::Admin).await;
    let dad = app.person("dad", Role::User).await;
    let kid = app.kid("kit").await;
    let sims = app.game(|g| g.title.contains("Sims")).await.id;
    let portal = app.game(|g| g.title.contains("Portal")).await.id;
    let set = app
        .req(Method::PATCH, &format!("/api/games/{portal}"))
        .auth(&mom)
        .json(json!({ "kidSafe": true }))
        .send()
        .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.text());

    assert_eq!(list(&app, &dad, &sims).await.json(), json!([]));

    // A shared link from an admin, named after its site when no title is given.
    let wiki = add(
        &app,
        &mom,
        json!({ "url": "www.pcgamingwiki.com/wiki/The_Sims_4", "shared": true }),
        &sims,
    )
    .await;
    assert_eq!(wiki.status, StatusCode::CREATED, "{}", wiki.text());
    let wiki = wiki.json();
    assert_eq!(wiki["title"], "pcgamingwiki.com");
    assert_eq!(wiki["url"], "https://www.pcgamingwiki.com/wiki/The_Sims_4");
    assert_eq!(wiki["shared"], true);
    assert_eq!(wiki["gameId"], json!(sims));
    assert!(wiki["createdAt"].is_string() && wiki["updatedAt"].is_string());
    let wiki_id = wiki["id"].as_i64().unwrap();

    // Only admins add guides for everyone; anyone adds their own.
    assert_eq!(
        add(
            &app,
            &dad,
            json!({ "title": "Cheats", "body": "motherlode", "shared": true }),
            &sims
        )
        .await
        .status,
        StatusCode::FORBIDDEN
    );
    let mine = add(
        &app,
        &dad,
        json!({ "title": "Cheats", "body": "Ctrl+Shift+C, then motherlode" }),
        &sims,
    )
    .await;
    assert_eq!(mine.status, StatusCode::CREATED, "{}", mine.text());
    let mine_id = mine.json()["id"].as_i64().unwrap();

    let summary = |v: Value| -> Vec<(String, bool, bool)> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|g| {
                (
                    g["title"].as_str().unwrap().to_string(),
                    g["shared"].as_bool().unwrap(),
                    g["canEdit"].as_bool().unwrap(),
                )
            })
            .collect()
    };
    assert_eq!(
        summary(list(&app, &dad, &sims).await.json()),
        vec![
            ("pcgamingwiki.com".to_string(), true, false),
            ("Cheats".to_string(), false, true)
        ]
    );
    // Mom sees the shared one (and can edit it) but not dad's own.
    assert_eq!(
        summary(list(&app, &mom, &sims).await.json()),
        vec![("pcgamingwiki.com".to_string(), true, true)]
    );

    // Editing: owners their own, admins the shared ones; someone else's own is "not found".
    assert_eq!(
        patch(&app, &dad, wiki_id, json!({ "title": "Wiki" })).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        patch(&app, &mom, mine_id, json!({ "title": "Mine now" })).await.status,
        StatusCode::NOT_FOUND
    );
    let renamed = patch(
        &app,
        &mom,
        wiki_id,
        json!({ "title": "PCGamingWiki", "body": "Fixes for the launcher" }),
    )
    .await;
    assert_eq!(renamed.status, StatusCode::OK, "{}", renamed.text());
    let renamed = renamed.json();
    assert_eq!(renamed["title"], "PCGamingWiki");
    assert_eq!(renamed["url"], "https://www.pcgamingwiki.com/wiki/The_Sims_4");
    assert_eq!(renamed["body"], "Fixes for the launcher");
    assert_eq!(
        patch(&app, &dad, mine_id, json!({ "url": null, "body": "" }))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    // Bad input.
    assert_eq!(
        add(&app, &dad, json!({ "title": "Nothing" }), &sims).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        add(&app, &dad, json!({ "title": "x", "url": "javascript:alert(1)" }), &sims)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        add(&app, &dad, json!({ "body": "no title, no link" }), &sims)
            .await
            .status,
        StatusCode::BAD_REQUEST
    );

    // Kids reach guides on kid-safe games only, and can keep their own there.
    assert_eq!(list(&app, &kid, &sims).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        add(&app, &kid, json!({ "title": "Mine", "body": "x" }), &sims)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        add(
            &app,
            &kid,
            json!({ "title": "Level 3", "body": "Use the blue portal" }),
            &portal
        )
        .await
        .status,
        StatusCode::CREATED
    );
    assert_eq!(list(&app, &kid, &portal).await.json().as_array().unwrap().len(), 1);
    assert_eq!(list(&app, &dad, &portal).await.json().as_array().unwrap().len(), 0);

    // Deleting.
    assert_eq!(del(&app, &dad, wiki_id).await.status, StatusCode::FORBIDDEN);
    assert_eq!(del(&app, &mom, mine_id).await.status, StatusCode::NOT_FOUND);
    let gone = del(&app, &dad, mine_id).await;
    assert_eq!(gone.status, StatusCode::OK);
    assert_eq!(gone.json(), json!({ "ok": true }));
    assert_eq!(del(&app, &mom, wiki_id).await.status, StatusCode::OK);
    assert_eq!(list(&app, &dad, &sims).await.json(), json!([]));
    assert_eq!(del(&app, &mom, 9999).await.status, StatusCode::NOT_FOUND);
}

#[test]
fn only_stores_web_addresses() {
    assert_eq!(
        clean_guide_url("youtube.com/watch?v=abc").unwrap(),
        "https://youtube.com/watch?v=abc"
    );
    assert_eq!(
        clean_guide_url(" http://192.168.1.5:8000/guide.html ").unwrap(),
        "http://192.168.1.5:8000/guide.html"
    );
    assert!(clean_guide_url("file:///C:/guide.pdf").is_err());
    assert!(clean_guide_url("javascript:alert(1)").is_err());
    assert!(clean_guide_url("not a url at all").is_err());
}
