//! Wishlist prices, ported from the TS server's test/integrations.test.ts.

mod harness;

use std::sync::{Arc, Mutex};

use axum::http::{Method, StatusCode};
use harness::{FakeNet, Options, TestApp, json_resp, make_library, param};
use lootden_shared::Role;
use serde_json::{Value, json};

#[tokio::test]
async fn checks_isthereanydeal_and_alerts_once_per_drop() {
    let price = Arc::new(Mutex::new(9.99_f64));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let (p2, s2) = (price.clone(), seen.clone());
    let net = FakeNet::new(move |req| {
        let u = url::Url::parse(&req.url).unwrap();
        s2.lock().unwrap().push(u.path().to_string());
        assert_eq!(param(&req.url, "key").as_deref(), Some("itad-key"));
        match u.path() {
            "/games/lookup/v1" => json_resp(
                200,
                json!({ "found": true, "game": { "id": "game-uuid", "slug": "hades", "title": "Hades" } }),
            ),
            "/games/prices/v3" => {
                let body: Value = serde_json::from_slice(req.body.as_deref().unwrap()).unwrap();
                assert_eq!(body, json!(["game-uuid"]));
                let amount = *p2.lock().unwrap();
                json_resp(
                    200,
                    json!([{ "id": "game-uuid", "historyLow": { "all": { "amount": 9.99, "currency": "USD" } }, "deals": [
                        { "shop": { "id": 61, "name": "Steam" }, "price": { "amount": amount, "currency": "USD" }, "regular": { "amount": 24.99 }, "cut": 60, "url": "https://store.steampowered.com/app/1145360" },
                        { "shop": { "name": "GOG" }, "price": { "amount": 24.99, "currency": "USD" }, "regular": { "amount": 24.99 }, "cut": 0, "url": "https://gog.com" }
                    ] }]),
                )
            }
            _ => json_resp(404, json!({})),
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
    let admin = app.person("boss", Role::Admin).await;
    app.state
        .with_db(|c, _| {
            lootden_server::wishlist::add_manual(c, "Hades", None).map_err(lootden_server::AppError::BadRequest)?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(app.get("/api/wishlist/prices", &admin).await.json()["enabled"], false);
    let saved = app
        .req(Method::PUT, "/api/wishlist/prices/settings")
        .auth(&admin)
        .json(json!({ "apiKey": "itad-key", "country": "gb" }))
        .send()
        .await
        .json();
    assert_eq!(saved["settings"]["apiKey"], "********");
    assert_eq!(saved["settings"]["country"], "GB");

    let check = || async {
        app.req(Method::POST, "/api/wishlist/prices/check")
            .auth(&admin)
            .send()
            .await
    };
    let r = check().await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let p = r.json()["prices"][0].clone();
    assert_eq!(p["price"], 9.99);
    assert_eq!(p["shop"], "Steam");
    assert_eq!(p["cut"], 60);
    assert_eq!(p["low"], 9.99);
    assert_eq!(p["itadUrl"], "https://isthereanydeal.com/game/hades/info/");
    let deals = || async {
        let a = app.get("/api/alerts", &admin).await.json();
        a["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["kind"] == "deals")
            .cloned()
            .collect::<Vec<_>>()
    };
    let d = deals().await;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0]["title"], "Hades is $9.99");

    check().await;
    assert_eq!(deals().await.len(), 1, "same price, no second alert");
    *price.lock().unwrap() = 7.49;
    check().await;
    assert_eq!(deals().await.len(), 2, "cheaper again, a new alert");
    assert_eq!(
        seen.lock().unwrap().iter().filter(|x| *x == "/games/lookup/v1").count(),
        1,
        "the lookup is remembered"
    );

    let t = app
        .req(Method::PUT, &format!("/api/wishlist/{}/target", p["wishId"]))
        .auth(&admin)
        .json(json!({ "target": 5 }))
        .send()
        .await
        .json();
    assert_eq!(t["prices"][0]["target"], 5.0);
    let missing = app
        .req(Method::PUT, "/api/wishlist/999/target")
        .auth(&admin)
        .json(json!({ "target": 5 }))
        .send()
        .await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST);
}
