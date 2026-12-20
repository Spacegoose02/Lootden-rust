//! Serving the built web UI (app.ts's static files and not-found handler).

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use lootden_server::{AppState, Config, app, db};
use tower::ServiceExt;

async fn get(
    router: &axum::Router,
    uri: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, axum::http::HeaderMap, String) {
    let mut req = Request::builder().uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let res = router.clone().oneshot(req.body(Body::empty()).unwrap()).await.unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let body = res.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn serves_the_web_ui_with_its_policy_and_caching() {
    let games = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let web = tempfile::tempdir().unwrap();
    std::fs::write(
        web.path().join("index.html"),
        "<!DOCTYPE html><html><head><script>window.x = 1;</script></head><body><div id=\"main\"></div><script type=\"module\" src=\"/wasm/app.js\"></script></body></html>",
    )
    .unwrap();
    std::fs::create_dir_all(web.path().join("assets")).unwrap();
    std::fs::write(web.path().join("assets/styles-abc123.css"), "body{}").unwrap();
    std::fs::write(web.path().join("assets/styles-abc123.css.gz"), [0x1f, 0x8b]).unwrap();
    std::fs::create_dir_all(web.path().join("wasm")).unwrap();
    std::fs::write(web.path().join("wasm/app.js"), "export default 1").unwrap();
    let config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    let state = AppState::new(db::open_in_memory().unwrap(), &config).unwrap();
    let router = app(state, Some(web.path()));

    // The app's own addresses load the page, with the policy allowing its one inline script.
    for path in ["/", "/library?tab=all", "/games/abc", "/settings/themes"] {
        let (status, h, body) = get(&router, path, &[]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert!(body.contains("id=\"main\""), "{path}");
        let csp = h.get("content-security-policy").unwrap().to_str().unwrap();
        assert!(csp.contains("'wasm-unsafe-eval'") && csp.contains("'sha256-"), "{csp}");
        assert!(!csp.contains("'unsafe-eval'"));
    }
    // Hashed assets are cached for good; the app's script is not.
    let (status, h, body) = get(&router, "/assets/styles-abc123.css", &[]).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "body{}"));
    assert_eq!(h[header::CACHE_CONTROL], "public, max-age=31536000, immutable");
    assert!(h.get("content-security-policy").is_none());
    let (_, h, _) = get(&router, "/assets/styles-abc123.css", &[("accept-encoding", "gzip")]).await;
    assert_eq!(h[header::CONTENT_ENCODING], "gzip");
    let (status, h, _) = get(&router, "/wasm/app.js", &[]).await;
    assert_eq!(status, StatusCode::OK);
    assert!(h.get(header::CACHE_CONTROL).is_none());
    // The API still answers JSON, also for unknown routes, and needs sign-in.
    let (status, _, body) = get(&router, "/api/nope", &[]).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    let (status, _, _) = get(&router, "/api/health", &[]).await;
    assert_eq!(status, StatusCode::OK);
}
