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
        self.person_with(username, role, false).await
    }

    /// A kid profile (only kid-safe games, no grown-up features).
    pub async fn kid(&self, username: &str) -> String {
        self.person_with(username, Role::User, true).await
    }

    pub async fn person_with(&self, username: &str, role: Role, kid_mode: bool) -> String {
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
                    kid_mode,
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

/// A small zip, deflated, the way Nexus mods come (the TS tests' `makeZip`).
pub fn make_zip(files: &[(&str, &str)]) -> Vec<u8> {
    use std::io::Write;
    let (mut locals, mut centrals) = (Vec::new(), Vec::new());
    let mut offset = 0u32;
    for (name, text) in files {
        let data = text.as_bytes();
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        let packed = enc.finish().unwrap();
        let crc = crc32fast::hash(data);
        let n = name.as_bytes();
        let mut local = vec![0u8; 30];
        local[0..4].copy_from_slice(&0x0403_4b50u32.to_le_bytes());
        local[4..6].copy_from_slice(&20u16.to_le_bytes());
        local[6..8].copy_from_slice(&0x800u16.to_le_bytes());
        local[8..10].copy_from_slice(&8u16.to_le_bytes());
        local[14..18].copy_from_slice(&crc.to_le_bytes());
        local[18..22].copy_from_slice(&(packed.len() as u32).to_le_bytes());
        local[22..26].copy_from_slice(&(data.len() as u32).to_le_bytes());
        local[26..28].copy_from_slice(&(n.len() as u16).to_le_bytes());
        let mut central = vec![0u8; 46];
        central[0..4].copy_from_slice(&0x0201_4b50u32.to_le_bytes());
        central[4..6].copy_from_slice(&20u16.to_le_bytes());
        central[6..8].copy_from_slice(&20u16.to_le_bytes());
        central[8..10].copy_from_slice(&0x800u16.to_le_bytes());
        central[10..12].copy_from_slice(&8u16.to_le_bytes());
        central[16..20].copy_from_slice(&crc.to_le_bytes());
        central[20..24].copy_from_slice(&(packed.len() as u32).to_le_bytes());
        central[24..28].copy_from_slice(&(data.len() as u32).to_le_bytes());
        central[28..30].copy_from_slice(&(n.len() as u16).to_le_bytes());
        central[42..46].copy_from_slice(&offset.to_le_bytes());
        offset += (30 + n.len() + packed.len()) as u32;
        locals.extend(local);
        locals.extend(n);
        locals.extend(packed);
        centrals.extend(central);
        centrals.extend(n);
    }
    let mut end = vec![0u8; 22];
    end[0..4].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    end[8..10].copy_from_slice(&(files.len() as u16).to_le_bytes());
    end[10..12].copy_from_slice(&(files.len() as u16).to_le_bytes());
    end[12..16].copy_from_slice(&(centrals.len() as u32).to_le_bytes());
    end[16..20].copy_from_slice(&offset.to_le_bytes());
    [locals, centrals, end].concat()
}

/// A fake network answered by a closure (the TS tests' `fetchImpl`).
pub struct FakeNet(
    pub Box<dyn Fn(&lootden_server::metadata::http::Req) -> lootden_server::metadata::http::Resp + Send + Sync>,
);

impl FakeNet {
    pub fn new(
        f: impl Fn(&lootden_server::metadata::http::Req) -> lootden_server::metadata::http::Resp + Send + Sync + 'static,
    ) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self(Box::new(f)))
    }
}

impl lootden_server::metadata::http::Fetch for FakeNet {
    fn fetch(
        &self,
        req: lootden_server::metadata::http::Req,
    ) -> lootden_server::metadata::http::BoxFuture<'_, Result<lootden_server::metadata::http::Resp, String>> {
        let r = (self.0)(&req);
        Box::pin(async move { Ok(r) })
    }
    fn rate_limited(&self) -> bool {
        false
    }
}

/// An answer with a JSON body.
pub fn json_resp(status: u16, body: Value) -> lootden_server::metadata::http::Resp {
    lootden_server::metadata::http::Resp {
        status,
        headers: vec![("content-type".into(), "application/json".into())],
        body: body.to_string().into_bytes(),
    }
}

/// An answer with these bytes and headers.
pub fn raw_resp(
    status: u16,
    headers: &[(&str, &str)],
    body: impl Into<Vec<u8>>,
) -> lootden_server::metadata::http::Resp {
    lootden_server::metadata::http::Resp {
        status,
        headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        body: body.into(),
    }
}

/// A query parameter of a request's URL (all of them for a repeated name).
pub fn params(url: &str, name: &str) -> Vec<String> {
    url::Url::parse(url)
        .map(|u| {
            u.query_pairs()
                .filter(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
                .collect()
        })
        .unwrap_or_default()
}

pub fn param(url: &str, name: &str) -> Option<String> {
    params(url, name).into_iter().next()
}

/// A header of a request, any case.
pub fn req_header<'a>(req: &'a lootden_server::metadata::http::Req, name: &str) -> Option<&'a str> {
    req.headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}
