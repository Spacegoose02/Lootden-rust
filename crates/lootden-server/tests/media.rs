//! Manuals (PDFs in a game's files, or uploaded) and trailer previews, ported from the TS
//! server's test/media.test.ts.

mod harness;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use harness::{Options, TestApp, make_library, put};
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_shared::Role;
use serde_json::json;

#[derive(Default)]
struct Steam {
    calls: Mutex<Vec<String>>,
}

impl Fetch for Steam {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        let r = if req.url.starts_with("https://store.steampowered.com/api/appdetails") {
            self.calls.lock().unwrap().push(req.url.clone());
            let body = json!({"1222670": {"success": true, "data": {"name": "The Sims 4", "movies": [
                {"name": "Teaser"},
                {"name": "Launch Trailer", "thumbnail": "https://cdn/t.jpg", "mp4": {"max": "https://cdn/launch.mp4"}},
            ]}}});
            Ok(Resp {
                status: 200,
                headers: vec![],
                body: body.to_string().into_bytes(),
            })
        } else {
            Err(format!("Unexpected network call in test: {}", req.url))
        };
        Box::pin(async move { r })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn lists_pdfs_that_came_with_a_game_serves_them_inline_and_takes_an_uploaded_manual() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    put(root.path(), "The.Sims.4/Manual.pdf", "%PDF-1.4 sims manual");
    let steam = Arc::new(Steam::default());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(steam.clone()),
            ..Default::default()
        },
    )
    .await;
    let admin = app.person("mom", Role::Admin).await;
    let kid = app.kid("kit").await;
    let sims = app.game(|g| g.title.contains("Sims")).await;
    let manuals = format!("/api/games/{}/manuals", sims.id);

    let list = app.get(&manuals, &admin).await;
    assert_eq!(list.status, StatusCode::OK, "{}", list.text());
    let names: Vec<(String, bool)> = list
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|m| (m["name"].as_str().unwrap().into(), m["uploaded"].as_bool().unwrap()))
        .collect();
    assert_eq!(names, [("Manual".to_string(), false)]);
    let pdf = app.get(list.json()[0]["url"].as_str().unwrap(), &admin).await;
    assert_eq!(pdf.status, StatusCode::OK);
    assert_eq!(pdf.header("content-type"), Some("application/pdf"));
    assert!(pdf.header("content-disposition").unwrap().starts_with("inline"));
    assert!(pdf.text().contains("sims manual"));

    // Kids can't reach games that aren't known to be kid-safe.
    assert_eq!(app.get(&manuals, &kid).await.status, StatusCode::NOT_FOUND);

    // Uploads: admins only, and only real PDFs.
    let url = format!("/api/games/{}/manual", sims.id);
    let upload = |who: &str, body: &str| {
        app.req(Method::PUT, &url)
            .auth(who)
            .bytes("application/pdf", body.as_bytes().to_vec())
            .send()
    };
    assert_eq!(upload(&admin, "not a pdf").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(upload(&kid, "%PDF-1.7 x").await.status, StatusCode::FORBIDDEN);
    assert_eq!(upload(&admin, "%PDF-1.7 scanned").await.status, StatusCode::OK);
    let after = app.get(&manuals, &admin).await.json();
    assert_eq!(after.as_array().unwrap().len(), 2);
    assert_eq!(after[0]["uploaded"], true);
    assert!(
        app.get(after[0]["url"].as_str().unwrap(), &admin)
            .await
            .text()
            .contains("scanned")
    );
    app.req(Method::DELETE, &url).auth(&admin).send().await;
    assert_eq!(app.get(&manuals, &admin).await.json().as_array().unwrap().len(), 1);

    // Trailer preview from Steam, picking the launch trailer, asked for once.
    let id = sims.id.clone();
    app.state
        .with_db(move |c, _| {
            c.execute(
                "INSERT INTO metadata (game_id, provider, provider_id, name, steam_app_id, locked, fetched_at) \
                 VALUES (?1, 'steam', '1222670', 'The Sims 4', '1222670', 0, '2020-01-01T00:00:00Z')",
                [id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let preview = format!("/api/games/{}/preview", sims.id);
    let p1 = app.get(&preview, &admin).await;
    assert_eq!(p1.status, StatusCode::OK, "{}", p1.text());
    assert_eq!(
        p1.json()["trailer"],
        json!({"url": "https://cdn/launch.mp4", "poster": "https://cdn/t.jpg"})
    );
    app.get(&preview, &admin).await;
    assert_eq!(steam.calls.lock().unwrap().len(), 1, "remembered");

    // A game with no metadata has no preview, and no network call.
    let portal = app.game(|g| g.title.contains("Portal")).await;
    let p = app
        .get(&format!("/api/games/{}/preview", portal.id), &admin)
        .await
        .json();
    assert_eq!(p["trailer"], serde_json::Value::Null);
    assert_eq!(steam.calls.lock().unwrap().len(), 1);
}
