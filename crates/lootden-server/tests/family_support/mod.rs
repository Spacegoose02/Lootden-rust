//! The harness the family and social tests share: the TS tests' `makeLibrary`, `makeApp` and
//! `person` helpers, and a fake fetch like theirs.

#![allow(dead_code)]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_server::{AppState, Config, app, db, users};
use lootden_shared::Role;
use serde_json::{Value, json};
use tower::ServiceExt;

/// The TS tests' library (test/helpers.ts `makeLibrary`).
pub fn make_library(root: &Path) {
    std::fs::create_dir_all(root.join("The.Sims.4/Data")).unwrap();
    std::fs::write(root.join("The.Sims.4/setup.exe"), "exe").unwrap();
    std::fs::write(root.join("The.Sims.4/Data/assets.bin"), "0123456789").unwrap();
    std::fs::create_dir_all(root.join("Grand Theft Auto V")).unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part1.rar"), "a").unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part2.rar"), "b").unwrap();
    std::fs::write(root.join("Portal_2.7z"), "7z").unwrap();
    std::fs::write(root.join("notes.txt"), "ignored").unwrap();
    std::fs::create_dir_all(root.join("Empty Folder")).unwrap();
}

pub type Handler = dyn Fn(&reqwest::Url, &Req) -> Option<Resp> + Send + Sync;

/// Answers from a handler (404 when it has nothing) and records every URL.
pub struct Fake {
    pub handler: Box<Handler>,
    pub calls: Mutex<Vec<String>>,
}

impl Fake {
    pub fn new(f: impl Fn(&reqwest::Url, &Req) -> Option<Resp> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            handler: Box::new(f),
            calls: Mutex::new(Vec::new()),
        })
    }
}

impl Fetch for Fake {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        self.calls.lock().unwrap().push(req.url.clone());
        let r = reqwest::Url::parse(&req.url)
            .ok()
            .and_then(|u| (self.handler)(&u, &req))
            .unwrap_or(Resp {
                status: 404,
                headers: vec![],
                body: b"nope".to_vec(),
            });
        Box::pin(async move { Ok(r) })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

pub fn json_resp(v: Value) -> Option<Resp> {
    text_resp(&v.to_string())
}

pub fn text_resp(s: &str) -> Option<Resp> {
    Some(Resp {
        status: 200,
        headers: vec![],
        body: s.as_bytes().to_vec(),
    })
}

/// Query parameters of a URL.
pub fn query(u: &reqwest::Url) -> HashMap<String, String> {
    u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect()
}

pub struct T {
    pub router: Router,
    pub state: AppState,
    _games: tempfile::TempDir,
    _data: tempfile::TempDir,
}

pub struct Res {
    pub status: StatusCode,
    pub text: String,
    pub cookie: Option<String>,
}

impl Res {
    pub fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }

    pub fn code(&self) -> u16 {
        self.status.as_u16()
    }
}

/// An app on the TS tests' library with the service token "svc". Outgoing HTTP goes to `fake`
/// (or fails, like the TS tests' `offlineFetch`).
pub async fn make_app(fake: Option<Arc<Fake>>) -> T {
    make_app_with(fake, |_| {}).await
}

/// Like [`make_app`], with the config changed first (the TS tests' `makeApp(root, config)`).
pub async fn make_app_with(fake: Option<Arc<Fake>>, tweak: impl FnOnce(&mut Config)) -> T {
    let games = tempfile::tempdir().unwrap();
    make_library(games.path());
    let data = tempfile::tempdir().unwrap();
    let mut config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        metadata_auto: false,
        api_token: "svc".into(),
        ..Config::from_lookup(|_| None)
    };
    tweak(&mut config);
    let fetch: Arc<dyn Fetch> = match fake {
        Some(f) => f,
        None => Fake::new(|u, _| panic!("Unexpected network call in test: {u}")),
    };
    make_app_on(games, data, config, fetch).await
}

/// Like [`make_app`], with any fake for outgoing HTTP (one that answers asynchronously, say).
pub async fn make_app_with_fetch(fetch: Arc<dyn Fetch>) -> T {
    let games = tempfile::tempdir().unwrap();
    make_library(games.path());
    let data = tempfile::tempdir().unwrap();
    let config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        metadata_auto: false,
        api_token: "svc".into(),
        ..Config::from_lookup(|_| None)
    };
    make_app_on(games, data, config, fetch).await
}

async fn make_app_on(games: tempfile::TempDir, data: tempfile::TempDir, config: Config, fetch: Arc<dyn Fetch>) -> T {
    let state = AppState::with_fetch(db::open_in_memory().unwrap(), &config, fetch).unwrap();
    state.rescan().await.unwrap();
    T {
        router: app(state.clone(), None),
        state,
        _games: games,
        _data: data,
    }
}

pub const SVC: &[(&str, &str)] = &[("authorization", "Bearer svc")];

impl T {
    pub async fn send(&self, method: Method, uri: &str, headers: &[(&str, &str)], body: Option<Value>) -> Res {
        let mut req = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let addr: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let cookie = res
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|v| {
                v.split(';')
                    .next()
                    .filter(|c| c.starts_with("gm_session=") && c.len() > 11)
                    .map(String::from)
            });
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Res {
            status,
            text: String::from_utf8_lossy(&bytes).into_owned(),
            cookie,
        }
    }

    /// A raw body (an image upload) with its content type.
    pub async fn post_bytes(&self, uri: &str, h: &[(&str, &str)], content_type: &str, body: Vec<u8>) -> Res {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", content_type);
        for (k, v) in h {
            req = req.header(*k, *v);
        }
        let mut req = req.body(Body::from(body)).unwrap();
        let addr: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Res {
            status,
            text: String::from_utf8_lossy(&bytes).into_owned(),
            cookie: None,
        }
    }

    /// A raw PUT body (an upload sent as application/octet-stream).
    pub async fn put_bytes(&self, uri: &str, h: &[(&str, &str)], body: Vec<u8>) -> Res {
        let mut req = Request::builder()
            .method(Method::PUT)
            .uri(uri)
            .header("content-type", "application/octet-stream");
        for (k, v) in h {
            req = req.header(*k, *v);
        }
        let mut req = req.body(Body::from(body)).unwrap();
        let addr: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Res {
            status,
            text: String::from_utf8_lossy(&bytes).into_owned(),
            cookie: None,
        }
    }

    /// A download: its status, Content-Disposition and bytes.
    pub async fn download(&self, uri: &str, h: &[(&str, &str)]) -> (StatusCode, Option<String>, Vec<u8>) {
        let mut req = Request::builder().method(Method::GET).uri(uri);
        for (k, v) in h {
            req = req.header(*k, *v);
        }
        let mut req = req.body(Body::empty()).unwrap();
        let addr: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let cd = res
            .headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, cd, bytes)
    }

    /// A GET that keeps the raw bytes and the content type (images).
    pub async fn get_bytes(&self, uri: &str, h: &[(&str, &str)]) -> (StatusCode, Option<String>, Vec<u8>) {
        let mut req = Request::builder().method(Method::GET).uri(uri);
        for (k, v) in h {
            req = req.header(*k, *v);
        }
        let mut req = req.body(Body::empty()).unwrap();
        let addr: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let ct = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let bytes = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, ct, bytes)
    }

    pub async fn get(&self, uri: &str, h: &[(&str, &str)]) -> Res {
        self.send(Method::GET, uri, h, None).await
    }

    pub async fn post(&self, uri: &str, h: &[(&str, &str)], body: Value) -> Res {
        self.send(Method::POST, uri, h, Some(body)).await
    }

    pub async fn post_empty(&self, uri: &str, h: &[(&str, &str)]) -> Res {
        self.send(Method::POST, uri, h, None).await
    }

    pub async fn put(&self, uri: &str, h: &[(&str, &str)], body: Value) -> Res {
        self.send(Method::PUT, uri, h, Some(body)).await
    }

    pub async fn patch(&self, uri: &str, h: &[(&str, &str)], body: Value) -> Res {
        self.send(Method::PATCH, uri, h, Some(body)).await
    }

    pub async fn delete(&self, uri: &str, h: &[(&str, &str)]) -> Res {
        self.send(Method::DELETE, uri, h, None).await
    }

    /// A person with password "password123" and display name from the username (TS `person`),
    /// signed in: their id and a cookie header value.
    pub async fn person(&self, username: &str, role: Role, kid: bool) -> Person {
        let mut name = username.to_string();
        name[..1].make_ascii_uppercase();
        let new = users::NewUser {
            username: username.into(),
            display_name: Some(name),
            role: Some(role),
            kid_mode: kid,
            ..Default::default()
        };
        let user = self
            .state
            .create_user(new, Some("password123".into()), false)
            .await
            .unwrap();
        let login = self
            .post(
                "/api/auth/login",
                &[],
                json!({ "username": username, "password": "password123" }),
            )
            .await;
        Person {
            id: user.id,
            cookie: login.cookie.expect("signed in"),
        }
    }

    /// The id of the first game whose title contains `needle` (case-insensitive).
    pub async fn game_id(&self, needle: &str) -> String {
        let list = self.get("/api/games?kind=all", SVC).await.json();
        list.as_array()
            .unwrap()
            .iter()
            .find(|g| g["title"].as_str().unwrap().to_lowercase().contains(needle))
            .unwrap_or_else(|| panic!("no game like {needle}"))["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    pub async fn sql(&self, sql: &'static str) {
        self.state.with_db(move |c, _| Ok(c.execute_batch(sql)?)).await.unwrap();
    }

    pub async fn sql_strings(&self, sql: &'static str) -> Vec<String> {
        self.state
            .with_db(move |c, _| {
                let mut stmt = c.prepare(sql)?;
                Ok(stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
            })
            .await
            .unwrap()
    }

    pub async fn kid_safe(&self, id: &str) {
        let r = self
            .patch(&format!("/api/games/{id}"), SVC, json!({ "kidSafe": true }))
            .await;
        assert_eq!(r.code(), 200, "{}", r.text);
    }
}

pub struct Person {
    pub id: i64,
    pub cookie: String,
}

impl Person {
    pub fn h(&self) -> [(&str, &str); 1] {
        [("cookie", self.cookie.as_str())]
    }
}
