//! ProtonDB and Steam Deck badges, ported from the TS server's test/integrations.test.ts (the
//! Ludusavi part is in tests/saves.rs).

mod harness;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::http::StatusCode;
use harness::{Options, TestApp, make_library};
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_shared::Role;
use serde_json::json;

#[derive(Default)]
struct Badges(AtomicUsize);

impl Fetch for Badges {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let (status, body) = if req.url.contains("protondb.com") {
            (
                200,
                json!({"tier": "gold", "trendingTier": "platinum", "total": 321, "confidence": "strong"}),
            )
        } else if req.url.contains("ajaxgetdeckappcompatibilityreport") {
            (
                200,
                json!({"success": 1, "results": {"appid": 413150, "resolved_category": 3}}),
            )
        } else {
            (404, json!({}))
        };
        Box::pin(async move {
            Ok(Resp {
                status,
                headers: vec![],
                body: body.to_string().into_bytes(),
            })
        })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn asks_both_once_and_keeps_the_answer() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let fetch = Arc::new(Badges::default());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(fetch.clone()),
            ..Default::default()
        },
    )
    .await;
    let boss = app.person("boss", Role::Admin).await;
    let res = app.get("/api/compat/steam/413150", &boss).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.text());
    let c = res.json();
    assert_eq!(
        c["protondb"],
        json!({"tier": "gold", "trending": "platinum", "reports": 321, "confidence": "strong"})
    );
    assert_eq!(c["deck"], "verified");
    assert_eq!(c["steamAppId"], "413150");
    app.get("/api/compat/steam/413150", &boss).await;
    assert_eq!(
        fetch.0.load(Ordering::SeqCst),
        2,
        "the second look comes from the cache"
    );
    assert_eq!(
        app.get("/api/compat/steam/abc", &boss).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        app.get("/api/compat/steam/413150", "").await.status,
        StatusCode::UNAUTHORIZED
    );
}
