//! News feeds: ported from the TS server's test/news.test.ts (the parser half is a unit test in
//! `newsfeeds.rs`).

mod family_support;

use family_support::{Fake, SVC, make_app, text_resp};
use serde_json::json;

const RSS: &str = r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Game News</title>
<item><title>Patch &amp; notes</title><link>https://news.example/a</link><pubDate>Mon, 12 Oct 2026 10:00:00 GMT</pubDate><description>Big update</description></item>
<item><title>Older</title><link>https://news.example/b</link><pubDate>Sun, 11 Oct 2026 10:00:00 GMT</pubDate></item>
</channel></rss>"#;

const ATOM: &str = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Atom Games</title>
<entry><title>Newest</title><link rel="alternate" href="https://atom.example/1"/><updated>2026-10-12T12:00:00Z</updated><summary>Hello</summary></entry></feed>"#;

#[tokio::test]
async fn lets_admins_add_feeds_and_merges_them_newest_first() {
    let fake = Fake::new(|u, _| {
        let s = u.as_str();
        if s.contains("rss") {
            text_resp(RSS)
        } else if s.contains("atom") {
            text_resp(ATOM)
        } else {
            text_resp("<html>nope</html>")
        }
    });
    let t = make_app(Some(fake)).await;
    let page = t
        .post("/api/news/feeds", SVC, json!({ "url": "https://x.example/page" }))
        .await;
    assert_eq!(page.code(), 400);
    assert!(
        page.json()["error"]
            .as_str()
            .unwrap()
            .starts_with("Could not add feed: ")
    );
    let rss = t
        .post("/api/news/feeds", SVC, json!({ "url": "https://x.example/rss" }))
        .await;
    assert_eq!(rss.json()["title"], "Game News", "{}", rss.text);
    t.post(
        "/api/news/feeds",
        SVC,
        json!({ "url": "https://x.example/atom", "title": "Mine" }),
    )
    .await;
    let news = t.get("/api/news", SVC).await.json();
    let titles: Vec<&str> = news["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Newest", "Patch & notes", "Older"]);
    assert_eq!(news["items"][0]["feedTitle"], "Mine");
    assert_eq!(news["errors"], json!([]));

    let feeds = t.get("/api/news/feeds", SVC).await.json();
    assert_eq!(feeds.as_array().unwrap().len(), 2);
    let id = feeds[0]["id"].as_str().unwrap();
    assert_eq!(
        t.delete(&format!("/api/news/feeds/{id}"), SVC).await.json(),
        json!({ "ok": true })
    );
    let left = t.get("/api/news", SVC).await.json();
    assert_eq!(left["items"].as_array().unwrap().len(), 1);
}
