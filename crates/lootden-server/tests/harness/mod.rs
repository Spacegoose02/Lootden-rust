//! A test server like the TS tests' `makeApp(makeLibrary())`: a temporary games folder with the
//! TS helper's library, a temporary data folder, people signed in with API tokens, and calls
//! through `tower::ServiceExt::oneshot`.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::{AppState, Config, app, auth, db, metadata::http::SharedFetch, users};
use lootden_shared::{GameSummary, Role};
use serde_json::Value;
use tower::ServiceExt;

/// The TS test helper's library: a folder game, a split-RAR folder game, a root archive and noise.
pub fn make_library(root: &Path) {
    std::fs::create_dir_all(root.join("The.Sims.4/Data")).unwrap();
    std::fs::write(root.join("The.Sims.4/setup.exe"), "exe").unwrap();
    std::fs::write(root.join("The.Sims.4/Data/assets.bin"), "0123456789").unwrap();
    std::fs::create_dir_all(root.join("Grand Theft Auto V")).unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part1.rar"), "a").unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part2.rar"), "b").unwrap();
    std::fs::write(root.join("Portal_2.7z"), "7z").unwrap();
    std::fs::write(root.join("notes.txt"), "ignored: loose non-archive file").unwrap();
    std::fs::create_dir_all(root.join("Empty Folder")).unwrap();
    std::fs::write(root.join(".DS_Store"), "").unwrap();
}

/// Writes a file, making its folders.
pub fn put(root: &Path, rel: &str, data: impl AsRef<[u8]>) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

pub struct TestApp {
    pub router: Router,
    pub state: AppState,
    pub games: PathBuf,
    pub data: tempfile::TempDir,
}

/// The answer to a call.
pub struct Res {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl Res {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// A request being built: `app.req(Method::GET, "/api/x").auth(&kid).json(body).send().await`.
pub struct Call<'a> {
    app: &'a TestApp,
    req: axum::http::request::Builder,
    body: Vec<u8>,
}

impl Call<'_> {
    pub fn auth(mut self, who: &str) -> Self {
        if !who.is_empty() {
            self.req = self.req.header("authorization", who);
        }
        self
    }
    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.req = self.req.header(k, v);
        self
    }
    pub fn json(mut self, v: Value) -> Self {
        self.req = self.req.header("content-type", "application/json");
        self.body = v.to_string().into_bytes();
        self
    }
    pub fn bytes(mut self, ct: &str, b: impl Into<Vec<u8>>) -> Self {
        self.req = self.req.header("content-type", ct);
        self.body = b.into();
        self
    }
    pub async fn send(self) -> Res {
        let res = self
            .app
            .router
            .clone()
            .oneshot(self.req.body(Body::from(self.body)).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
        Res { status, headers, body }
    }
}

/// Changes made to the config before the server starts.
pub type Configure = Box<dyn FnOnce(&mut Config) + Send>;

#[derive(Default)]
pub struct Options {
    pub fetch: Option<SharedFetch>,
    pub web_dir: Option<PathBuf>,
    pub configure: Option<Configure>,
}

impl TestApp {
    /// A server over `games` (left in place), scanned once.
    pub async fn new(games: &Path, opts: Options) -> Self {
        let data = tempfile::tempdir().unwrap();
        let mut config = Config {
            games_dir: games.to_path_buf(),
            data_dir: data.path().to_path_buf(),
            api_token: "svc".into(),
            metadata_auto: false,
            ..Config::from_lookup(|_| None)
        };
        if let Some(f) = opts.configure {
            f(&mut config);
        }
        let conn = db::open_in_memory().unwrap();
        let state = match opts.fetch {
            Some(f) => AppState::with_fetch(conn, &config, f).unwrap(),
            None => AppState::new(conn, &config).unwrap(),
        };
        state.rescan().await.unwrap();
        Self {
            router: app(state.clone(), opts.web_dir.as_deref()),
            state,
            games: games.to_path_buf(),
            data,
        }
    }

    pub fn req(&self, method: Method, uri: &str) -> Call<'_> {
        Call {
            app: self,
            req: Request::builder().method(method).uri(uri),
            body: Vec::new(),
        }
    }

    pub async fn get(&self, uri: &str, who: &str) -> Res {
        self.req(Method::GET, uri).auth(who).send().await
    }

    /// An account with an API token; answers the Authorization header value.
    pub async fn person(&self, username: &str, role: Role) -> String {
        let mut chars = username.chars();
        let display = chars
            .next()
            .map(|c| c.to_uppercase().collect::<String>() + chars.as_str());
        let u = self
            .state
            .create_user(
                users::NewUser {
                    username: username.into(),
                    display_name: display,
                    role: Some(role),
                    ..Default::default()
                },
                Some("password123".into()),
                false,
            )
            .await
            .unwrap();
        let t = self
            .state
            .with_db(move |c, _| Ok(auth::create_api_token(c, u.id, "t")?))
            .await
            .unwrap();
        format!("Bearer {}", t.token)
    }

    /// Every library entry, as the service token sees them.
    pub async fn games(&self) -> Vec<GameSummary> {
        serde_json::from_value(self.get("/api/games?kind=all", "Bearer svc").await.json()).unwrap()
    }

    pub async fn game(&self, f: impl Fn(&GameSummary) -> bool) -> GameSummary {
        self.games().await.into_iter().find(|g| f(g)).expect("no such game")
    }
}
