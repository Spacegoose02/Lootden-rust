//! Resuming downloads safely, ported from the TS client's test/downloader.test.ts: a .part file
//! is resumed only when the server still has the same version of the file (If-Range).

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use lootden_client::Client;
use lootden_client::engine::downloader::{Download, download_file};

#[derive(Default)]
struct Served {
    body: String,
    etag: String,
    /// (Range, If-Range) of each request.
    requests: Vec<(Option<String>, Option<String>)>,
}

type Shared = Arc<Mutex<Served>>;

/// A file server that honours Range and If-Range like LootDen's, serving whatever `body` is now.
async fn file(State(s): State<Shared>, headers: HeaderMap) -> Response {
    let get = |h: header::HeaderName| headers.get(h).and_then(|v| v.to_str().ok()).map(String::from);
    let (range, if_range) = (get(header::RANGE), get(header::IF_RANGE));
    let mut s = s.lock().unwrap();
    s.requests.push((range.clone(), if_range.clone()));
    let start = range
        .as_deref()
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.strip_suffix('-'))
        .and_then(|r| r.parse::<usize>().ok());
    if let Some(start) = start
        && if_range.as_deref().is_none_or(|t| t == s.etag)
    {
        let len = s.body.len();
        return (
            StatusCode::PARTIAL_CONTENT,
            [
                (header::ETAG, s.etag.clone()),
                (header::CONTENT_RANGE, format!("bytes {start}-{}/{len}", len - 1)),
            ],
            s.body[start..].to_string(),
        )
            .into_response();
    }
    ([(header::ETAG, s.etag.clone())], s.body.clone()).into_response()
}

async fn serve(state: Shared) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = Router::new().route("/f", axum::routing::get(file)).with_state(state);
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://{addr}")
}

fn set(state: &Shared, body: &str, etag: &str) {
    let mut s = state.lock().unwrap();
    s.body = body.into();
    s.etag = etag.into();
    s.requests.clear();
}

#[tokio::test]
async fn resumes_only_the_same_version_and_keeps_the_etag_while_it_runs() {
    let state = Shared::default();
    let base = serve(state.clone()).await;
    let client = Client::new(&base);
    let work = tempfile::tempdir().unwrap();
    let url = format!("{base}/f");
    let run = |dest: std::path::PathBuf| {
        let (client, url) = (client.clone(), url.clone());
        async move {
            let mut seen = None::<String>;
            let etag = format!("{}.part.etag", dest.display());
            let done = download_file(
                &Download {
                    client: &client,
                    url,
                    dest: &dest,
                    expected_size: 10,
                    signal: None,
                    limiter: None,
                },
                &mut |_, _| {
                    if seen.is_none() {
                        seen = std::fs::read_to_string(&etag).ok();
                    }
                },
            )
            .await
            .unwrap();
            (done, seen)
        }
    };

    // A .part of the same version resumes, sending If-Range with the ETag it saved.
    let same = work.path().join("same.bin");
    set(&state, "AAAAABBBBB", "\"v1\"");
    std::fs::write(work.path().join("same.bin.part"), "AAAAA").unwrap();
    std::fs::write(work.path().join("same.bin.part.etag"), "\"v1\"").unwrap();
    assert!(run(same.clone()).await.0);
    assert_eq!(
        state.lock().unwrap().requests,
        vec![(Some("bytes=5-".into()), Some("\"v1\"".into()))]
    );
    assert_eq!(std::fs::read_to_string(&same).unwrap(), "AAAAABBBBB");
    assert!(
        !work.path().join("same.bin.part.etag").exists(),
        "the saved ETag is cleaned up"
    );

    // A file replaced since the .part was made starts over instead of being spliced.
    let replaced = work.path().join("replaced.bin");
    std::fs::write(work.path().join("replaced.bin.part"), "AAAAA").unwrap();
    std::fs::write(work.path().join("replaced.bin.part.etag"), "\"v1\"").unwrap();
    set(&state, "CCCCCDDDDD", "\"v2\"");
    assert!(run(replaced.clone()).await.0);
    assert_eq!(
        std::fs::read_to_string(&replaced).unwrap(),
        "CCCCCDDDDD",
        "the new file whole, not AAAAA + DDDDD"
    );

    // A fresh download saves its ETag while it runs, so an interrupted one can resume safely.
    let fresh = work.path().join("fresh.bin");
    set(&state, "EEEEEFFFFF", "\"v3\"");
    let (done, seen) = run(fresh.clone()).await;
    assert!(done);
    assert_eq!(seen.as_deref(), Some("\"v3\""));
    assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "EEEEEFFFFF");
}
