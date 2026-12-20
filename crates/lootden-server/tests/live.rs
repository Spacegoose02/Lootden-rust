//! Live events: ported from the TS server's test/live.test.ts.

mod family_support;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request};
use family_support::make_app;
use http_body_util::BodyExt;
use lootden_shared::Role;
use tower::ServiceExt;

/// Opens /api/events and collects the event names it sends for `wait`.
async fn listen(
    t: &family_support::T,
    headers: &[(&str, &str)],
    wait: Duration,
) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    let mut req = Request::builder().method(Method::GET).uri("/api/events");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let mut req = req.body(Body::empty()).unwrap();
    req.extensions_mut().insert(axum::extract::ConnectInfo(
        "127.0.0.1:5000".parse::<std::net::SocketAddr>().unwrap(),
    ));
    let res = t.router.clone().oneshot(req).await.unwrap();
    let ct = res
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let mut body = res.into_body();
    let task = tokio::spawn(async move {
        let mut text = String::new();
        let end = tokio::time::Instant::now() + wait;
        while let Ok(Some(Ok(frame))) = tokio::time::timeout_at(end, body.frame()).await {
            if let Some(d) = frame.data_ref() {
                text.push_str(&String::from_utf8_lossy(d));
            }
        }
        text.lines()
            .filter_map(|l| l.strip_prefix("event: ").map(String::from))
            .collect()
    });
    (ct, task)
}

#[tokio::test]
async fn needs_a_sign_in() {
    let t = make_app(None).await;
    assert_eq!(t.get("/api/events", &[]).await.code(), 401);
}

#[tokio::test]
async fn tells_pages_about_library_changes_and_only_admins_about_alerts_and_downloads() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let sam = t.person("sam", Role::User, false).await;
    let wait = Duration::from_millis(3000);
    let (ct, a) = listen(&t, &admin.h(), wait).await;
    let (_, s) = listen(&t, &sam.h(), wait).await;
    assert_eq!(ct, "text/event-stream; charset=utf-8");

    t.state.rescan().await.unwrap();
    t.state.notify("test", "Hello", None, None, Default::default()).await;
    t.state.tell_pages("downloads", true);

    let mut a = a.await.unwrap();
    a.sort();
    assert_eq!(a, ["alerts", "downloads", "library"]);
    assert_eq!(s.await.unwrap(), ["library"]);
}
