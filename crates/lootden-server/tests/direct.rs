//! The Download Manager (file-host links): ported from the TS server's test/direct.test.ts.
//! Link parsing and names are unit tests in `direct` and `direct::hosts`.

mod harness;

use std::sync::{Arc, Mutex};

use axum::http::Method;
use base64::Engine;
use harness::{Options, TestApp, make_library};
use lootden_server::direct::hosts::resolve_link;
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use serde_json::{Value, json};

const SVC: &str = "Bearer svc";

// Real RAR volumes start with this signature; the downloader checks it.
const PART1: &[u8] = b"Rar!\x1a\x07\x01\x00first-part-bytes";
const PART2: &[u8] = b"Rar!\x1a\x07\x01\x00second-part";

/// Fake MediaFire, Datanodes and Pixeldrain behind one fetch.
#[derive(Default)]
struct Hosts {
    calls: Mutex<Vec<String>>,
}

fn header<'a>(req: &'a Req, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

fn html(body: &str) -> Resp {
    Resp {
        status: 200,
        headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
        body: body.as_bytes().to_vec(),
    }
}

/// A file, honouring `Range: bytes=N-` like a real host.
fn file(req: &Req, body: &[u8], name: Option<&str>) -> Resp {
    let from: usize = header(req, "range")
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.trim_end_matches('-').split('-').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let mut headers = vec![
        ("content-type".to_string(), "application/octet-stream".to_string()),
        ("content-length".to_string(), (body.len() - from).to_string()),
    ];
    if from > 0 {
        headers.push((
            "content-range".into(),
            format!("bytes {from}-{}/{}", body.len() - 1, body.len()),
        ));
    }
    if let Some(n) = name {
        headers.push(("content-disposition".into(), format!("attachment; filename=\"{n}\"")));
    }
    Resp {
        status: if from > 0 { 206 } else { 200 },
        headers,
        body: body[from..].to_vec(),
    }
}

impl Fetch for Hosts {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        self.calls.lock().unwrap().push(format!("{} {}", req.method, req.url));
        let url = url::Url::parse(&req.url).unwrap();
        let host = url.host_str().unwrap_or_default().to_string();
        let r = (|| {
            if host == "www.mediafire.com" {
                if url.path().contains("gone") {
                    return Resp {
                        status: 404,
                        headers: vec![],
                        body: b"nope".to_vec(),
                    };
                }
                let direct = "https://download2391.mediafire.com/abc/xyz/Cool.Game.part1.rar";
                let other = base64::engine::general_purpose::STANDARD.encode("https://x");
                return html(&format!(
                    "<div class=\"filename\">Cool.Game.part1.rar</div><a class=\"input popsok\" aria-label=\"Download file\" href=\"{direct}\" id=\"downloadButton\" rel=\"nofollow\">Download (0.01MB)</a><a id=\"other\" data-scrambled-url=\"{other}\"></a>"
                ));
            }
            if host == "download2391.mediafire.com" {
                return file(&req, PART1, None);
            }
            if host == "datanodes.to" && req.method == "POST" {
                let body = String::from_utf8(req.body.clone().unwrap_or_default()).unwrap();
                let form: Vec<(String, String)> = url::form_urlencoded::parse(body.as_bytes()).into_owned().collect();
                let get = |k: &str| form.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
                assert_eq!(get("op").as_deref(), Some("download2"));
                assert_eq!(get("id").as_deref(), Some("k3j2h1"));
                return Resp {
                    status: 302,
                    headers: vec![(
                        "location".into(),
                        "https://dl.datanodes.to/d/k3j2h1/Cool.Game.part2.rar".into(),
                    )],
                    body: vec![],
                };
            }
            if host == "dl.datanodes.to" {
                return file(&req, PART2, None);
            }
            if host == "pixeldrain.com" && url.path().ends_with("/info") {
                return Resp {
                    status: 200,
                    headers: vec![("content-type".into(), "application/json".into())],
                    body: json!({ "name": "readme.txt", "size": 3 }).to_string().into_bytes(),
                };
            }
            match host.as_str() {
                "pixeldrain.com" => file(&req, b"hey", Some("readme.txt")),
                "files.example.com" => file(&req, b"direct", Some("Direct.zip")),
                "empty.example.com" => file(&req, b"", Some("Empty.Game.rar")),
                "errors.example.com" => file(&req, b"Sorry, quota exceeded", Some("Quota.Game.rar")),
                "blog.example.com" => html("<p>Just a page</p>"),
                _ => panic!("Unexpected {} {}", req.method, req.url),
            }
        })();
        Box::pin(async move { Ok(r) })
    }
    fn rate_limited(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn resolves_mediafire_datanodes_pixeldrain_and_plain_links() {
    let f = Hosts::default();
    let mf = resolve_link("https://www.mediafire.com/file/abc123/Cool.Game.part1.rar/file", &f)
        .await
        .unwrap();
    assert_eq!(mf.host, "MediaFire");
    assert_eq!(mf.url, "https://download2391.mediafire.com/abc/xyz/Cool.Game.part1.rar");
    assert_eq!(mf.file_name.as_deref(), Some("Cool.Game.part1.rar"));
    let dn = resolve_link("https://datanodes.to/k3j2h1/Cool.Game.part2.rar", &f)
        .await
        .unwrap();
    assert_eq!(dn.host, "Datanodes");
    assert_eq!(dn.url, "https://dl.datanodes.to/d/k3j2h1/Cool.Game.part2.rar");
    assert_eq!(dn.file_name.as_deref(), Some("Cool.Game.part2.rar"));
    let px = resolve_link("https://pixeldrain.com/u/AbC12", &f).await.unwrap();
    assert_eq!(px.url, "https://pixeldrain.com/api/file/AbC12?download");
    assert_eq!(px.file_name.as_deref(), Some("readme.txt"));
    let plain = resolve_link("https://files.example.com/get?id=5", &f).await.unwrap();
    assert_eq!(plain.host, "Direct link");
    assert_eq!(plain.file_name.as_deref(), Some("Direct.zip"));
    let err = |r: Result<_, String>| r.err().unwrap_or_default();
    assert!(err(resolve_link("https://blog.example.com/post", &f).await).contains("web page, not a file"));
    assert!(err(resolve_link("https://gofile.io/d/abc", &f).await).contains("Gofile needs an account"));
    assert!(err(resolve_link("https://www.mediafire.com/file/gone/x/file", &f).await).contains("doesn't exist"));
}

async fn app(root: &std::path::Path) -> TestApp {
    TestApp::new(
        root,
        Options {
            fetch: Some(Arc::new(Hosts::default())),
            ..Default::default()
        },
    )
    .await
}

#[tokio::test]
async fn downloads_every_link_of_a_game_and_imports_it() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = app(root.path()).await;
    // Plain import (no unpacking): the files go in as they are.
    let put = app
        .req(Method::PUT, "/api/connectors")
        .auth(SVC)
        .json(json!({ "import": { "tidy": { "stripJunk": false, "extract": false, "repack": "folder" } } }))
        .send()
        .await;
    assert_eq!(put.status, 200, "{}", put.text());

    let links = "https://www.mediafire.com/file/abc123/Cool.Game.part1.rar/file\nhttps://datanodes.to/k3j2h1/Cool.Game.part2.rar";
    let check = app
        .req(Method::POST, "/api/direct/check")
        .auth(SVC)
        .json(json!({ "links": format!("{links}\nhttps://gofile.io/d/zz") }))
        .send()
        .await;
    assert_eq!(check.status, 200);
    let checked: Vec<(String, bool)> = check
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["host"].as_str().unwrap().to_string(), c["ok"].as_bool().unwrap()))
        .collect();
    assert_eq!(
        checked,
        [
            ("MediaFire".into(), true),
            ("Datanodes".into(), true),
            ("Gofile".into(), false)
        ]
    );

    let res = app
        .req(Method::POST, "/api/direct")
        .auth(SVC)
        .json(json!({ "links": links }))
        .send()
        .await;
    assert_eq!(res.status, 200, "{}", res.text());
    let added = res.json();
    assert_eq!(added["name"], "Cool.Game");
    app.state.direct_idle().await;

    let list = app.get("/api/direct", SVC).await.json();
    assert!(list["hosts"].as_array().unwrap().contains(&json!("Datanodes")));
    let pkg = &list["packages"][0];
    assert_eq!(pkg["status"], "imported", "{pkg}");
    let files = pkg["files"].as_array().unwrap();
    assert_eq!(
        files.iter().map(|f| f["status"].clone()).collect::<Vec<_>>(),
        [json!("done"), json!("done")]
    );
    assert_eq!(
        files.iter().map(|f| f["receivedBytes"].clone()).collect::<Vec<_>>(),
        [json!(PART1.len()), json!(PART2.len())]
    );
    let imported = std::path::PathBuf::from(pkg["importedPath"].as_str().unwrap());
    assert_eq!(imported.file_name().unwrap(), "Cool.Game");
    let mut names: Vec<String> = std::fs::read_dir(&imported)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["Cool.Game.part1.rar", "Cool.Game.part2.rar"]);
    assert_eq!(std::fs::read(imported.join("Cool.Game.part2.rar")).unwrap(), PART2);
    // The staging folder is gone and the game is in the library.
    assert_eq!(
        std::fs::read_dir(root.path().join(".lootden-direct")).unwrap().count(),
        0
    );
    assert!(
        app.games().await.iter().any(|g| g.title.contains("Cool Game")),
        "the game shows up in the library"
    );

    let removed = app
        .req(Method::POST, &format!("/api/direct/{}", added["id"]))
        .auth(SVC)
        .json(json!({ "action": "remove" }))
        .send()
        .await;
    assert_eq!(removed.status, 200);
    assert_eq!(app.get("/api/direct", SVC).await.json()["packages"], json!([]));

    // Non-admins can't use it, and actions are checked.
    let player = app.person("player", lootden_shared::Role::User).await;
    assert_eq!(app.get("/api/direct", &player).await.status, 403);
    let wrong = app
        .req(Method::POST, "/api/direct/1")
        .auth(SVC)
        .json(json!({ "action": "explode" }))
        .send()
        .await;
    assert_eq!(wrong.status, 400);
}

#[tokio::test]
async fn marks_a_game_failed_when_a_link_breaks_and_retries_it() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = app(root.path()).await;
    let res = app
        .req(Method::POST, "/api/direct")
        .auth(SVC)
        .json(json!({ "links": "https://www.mediafire.com/file/gone/x/file", "name": "Broken Game" }))
        .send()
        .await;
    app.state.direct_idle().await;
    let id = res.json()["id"].as_i64().unwrap();
    let pkg = app.state.direct_get(id).await.unwrap().unwrap();
    assert_eq!(pkg.status, "failed");
    assert!(pkg.error.unwrap_or_default().contains("doesn't exist"));
    assert_eq!(pkg.files[0].status, "failed");
    let retry = app
        .req(Method::POST, &format!("/api/direct/{id}"))
        .auth(SVC)
        .json(json!({ "action": "retry" }))
        .send()
        .await;
    assert_eq!(retry.status, 200);
    app.state.direct_idle().await;
    assert_eq!(app.state.direct_get(id).await.unwrap().unwrap().status, "failed");
    // An alert says so.
    let alerts: Value = app.get("/api/alerts", SVC).await.json();
    assert!(alerts.to_string().contains("Couldn't download Broken Game"), "{alerts}");
}

#[tokio::test]
async fn fails_a_download_that_came_back_empty_or_isnt_really_an_archive() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = app(root.path()).await;
    let before = app.games().await.len();
    let add = |links: &str, name: &str| {
        app.req(Method::POST, "/api/direct")
            .auth(SVC)
            .json(json!({ "links": links, "name": name }))
    };
    let empty = add("https://empty.example.com/get?id=1", "Empty Game")
        .send()
        .await
        .json();
    let quota = add("https://errors.example.com/get?id=2", "Quota Game")
        .send()
        .await
        .json();
    app.state.direct_idle().await;
    let a = app
        .state
        .direct_get(empty["id"].as_i64().unwrap())
        .await
        .unwrap()
        .unwrap();
    let b = app
        .state
        .direct_get(quota["id"].as_i64().unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.status, "failed");
    assert!(
        a.error
            .clone()
            .unwrap_or_default()
            .contains("Empty.Game.rar is empty (0 bytes)"),
        "{:?}",
        a.error
    );
    assert_eq!(b.status, "failed");
    assert!(
        b.error.clone().unwrap_or_default().contains("isn't a RAR archive"),
        "{:?}",
        b.error
    );
    assert_eq!(app.games().await.len(), before, "nothing broken reached the library");
    // A retry downloads the file again instead of resuming the bad one.
    app.state.direct_control(a.id, "retry").await.unwrap();
    app.state.direct_idle().await;
    let again = app.state.direct_get(a.id).await.unwrap().unwrap();
    assert_eq!(again.status, "failed");
    assert!(again.error.unwrap_or_default().contains("is empty"));
}

#[tokio::test]
async fn a_file_host_link_sent_to_downloads_goes_to_the_download_manager() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = app(root.path()).await;
    let res = app
        .req(Method::POST, "/api/downloads/link")
        .auth(SVC)
        .json(json!({ "url": "https://pixeldrain.com/u/AbC12", "title": " Readme Game " }))
        .send()
        .await;
    assert_eq!(res.status, 200, "{}", res.text());
    assert_eq!(
        res.json(),
        json!({ "kind": "direct", "title": "Readme Game", "to": "the Download Manager" })
    );
    app.state.direct_idle().await;
    let list = app.get("/api/direct", SVC).await.json();
    assert_eq!(list["packages"][0]["name"], "Readme Game");
}
