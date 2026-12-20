//! Download connectors, ported from the TS server's test/downloads.test.ts, against the same
//! fake qBittorrent, SABnzbd and Prowlarr (answered through a fake `Fetch`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::downloads::manager::{FsOps, folder_import_id};
use lootden_server::downloads::settings::TidyOptions;
use lootden_server::downloads::tidy::{self, find_seven_zip, incomplete_download, tidy_download};
use lootden_server::downloads::torrent::{magnet_hash, torrent_info_hash};
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_server::{AppState, Config, app, auth, db, users};
use serde_json::{Value, json};
use tower::ServiceExt;

const MAGNET_B: &str = "magnet:?xt=urn:btih:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb&dn=Cool+Game";
const TORRENT: &[u8] = b"d8:announce3:url4:infod6:lengthi10e4:name4:Cool12:piece lengthi16384e6:pieces0:ee";

fn decode(s: &str) -> String {
    let s = s.replace('+', " ");
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn pairs(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| p.split_once('=').unwrap_or((p, "")))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

struct Url {
    host: String,
    path: String,
    q: Vec<(String, String)>,
}

impl Url {
    fn get(&self, k: &str) -> Option<&str> {
        self.q.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str())
    }
}

fn parse(url: &str) -> Url {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (hp, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = hp
        .split_once('/')
        .map(|(h, p)| (h.to_string(), format!("/{p}")))
        .unwrap_or((hp.into(), "/".into()));
    Url {
        host,
        path,
        q: pairs(query),
    }
}

/// Form fields of a urlencoded or multipart body: (name, value, file name).
fn form(req: &Req) -> Vec<(String, Vec<u8>, Option<String>)> {
    let body = req.body.clone().unwrap_or_default();
    let ct = req
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    if let Some(b) = ct.split("boundary=").nth(1) {
        let sep = format!("--{b}");
        let text = body;
        let mut out = Vec::new();
        let mut parts: Vec<&[u8]> = Vec::new();
        let mut start = 0;
        let sepb = sep.as_bytes();
        let mut i = 0;
        while i + sepb.len() <= text.len() {
            if &text[i..i + sepb.len()] == sepb {
                if i > start {
                    parts.push(&text[start..i]);
                }
                i += sepb.len();
                start = i;
            } else {
                i += 1;
            }
        }
        for p in parts {
            let Some(split) = p.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&p[..split]).into_owned();
            let mut value = p[split + 4..].to_vec();
            if value.ends_with(b"\r\n") {
                value.truncate(value.len() - 2);
            }
            let name = head
                .split("name=\"")
                .nth(1)
                .and_then(|r| r.split('"').next())
                .unwrap_or("")
                .to_string();
            let file = head
                .split("filename=\"")
                .nth(1)
                .and_then(|r| r.split('"').next())
                .map(String::from);
            out.push((name, value, file));
        }
        return out;
    }
    pairs(&String::from_utf8_lossy(&body))
        .into_iter()
        .map(|(k, v)| (k, v.into_bytes(), None))
        .collect()
}

fn field(f: &[(String, Vec<u8>, Option<String>)], k: &str) -> Option<String> {
    f.iter()
        .find(|(n, _, _)| n == k)
        .map(|(_, v, _)| String::from_utf8_lossy(v).into_owned())
}

#[derive(Default)]
struct Services {
    torrents: Vec<Value>,
    sab_queue: Vec<Value>,
    sab_history: Vec<Value>,
    added: Vec<String>,
    qb_drops: bool,
}

/// Fake qBittorrent, SABnzbd and Prowlarr behind one fetch.
struct Fake(Arc<Mutex<Services>>);

fn resp(status: u16, body: impl Into<Vec<u8>>, headers: &[(&str, &str)]) -> Resp {
    Resp {
        status,
        headers: headers.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        body: body.into(),
    }
}

fn json_r(v: Value) -> Resp {
    resp(200, v.to_string(), &[("content-type", "application/json")])
}

impl Fetch for Fake {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        let r = self.answer(&req);
        Box::pin(async move { Ok(r) })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

impl Fake {
    fn answer(&self, req: &Req) -> Resp {
        let url = parse(&req.url);
        let f = form(req);
        let header = |k: &str| {
            req.headers
                .iter()
                .find(|(a, _)| a.eq_ignore_ascii_case(k))
                .map(|(_, v)| v.clone())
        };
        let mut s = self.0.lock().unwrap();
        if url.host == "qbit:8080" {
            if url.path == "/api/v2/auth/login" {
                return if field(&f, "password").as_deref() == Some("adminpass") {
                    resp(200, "Ok.", &[("set-cookie", "SID=abc; HttpOnly; path=/")])
                } else {
                    resp(200, "Fails.", &[])
                };
            }
            if header("Cookie").as_deref() != Some("SID=abc") {
                return resp(403, "Forbidden", &[]);
            }
            match url.path.as_str() {
                "/api/v2/app/version" => return resp(200, "v5.1.0", &[]),
                "/api/v2/torrents/createCategory" => return resp(200, "", &[]),
                "/api/v2/torrents/add" => {
                    let urls = field(&f, "urls");
                    let file = f.iter().find(|(n, _, _)| n == "torrents").cloned();
                    let what = urls.clone().unwrap_or_else(|| {
                        format!("file:{}", file.as_ref().and_then(|x| x.2.clone()).unwrap_or_default())
                    });
                    s.added.push(format!(
                        "qbit:{what}|{}|{}",
                        field(&f, "category").unwrap_or_default(),
                        field(&f, "tags").unwrap_or_default()
                    ));
                    // Like the real thing: "Ok." for any link, but one it can't fetch is dropped quietly.
                    let hash = urls
                        .as_deref()
                        .and_then(|u| u.split("btih:").nth(1).map(|h| h.chars().take(40).collect::<String>()))
                        .filter(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                        .or_else(|| file.and_then(|x| torrent_info_hash(&x.1).ok()));
                    if let Some(h) = hash
                        && !s.qb_drops
                    {
                        s.torrents.push(json!({ "hash": h, "name": "Cool Game", "size": 100, "progress": 0.4, "dlspeed": 5000, "eta": 60, "state": "downloading",
                            "category": field(&f, "category"), "tags": field(&f, "tags"), "content_path": "/data/torrents/games/Cool Game" }));
                    }
                    return resp(200, "Ok.", &[]);
                }
                "/api/v2/torrents/info" => {
                    let list: Vec<Value> = match url.get("hashes") {
                        Some(h) => s
                            .torrents
                            .iter()
                            .filter(|t| h.split('|').any(|x| t["hash"] == x))
                            .cloned()
                            .collect(),
                        None => s.torrents.clone(),
                    };
                    return json_r(json!(list));
                }
                "/api/v2/torrents/stop" => {
                    s.torrents[0]["state"] = json!("stoppedDL");
                    return resp(200, "", &[]);
                }
                "/api/v2/torrents/delete" => return resp(200, "", &[]),
                _ => return resp(404, "not found", &[]),
            }
        }
        if url.host == "sab:8080" {
            if url.get("apikey") != Some("sabkey") {
                return json_r(json!({ "error": "API Key Incorrect" }));
            }
            let mode = url.get("mode").unwrap_or("");
            if mode == "version" {
                return json_r(json!({ "version": "4.4.0" }));
            }
            if mode == "addurl" {
                s.added.push(format!(
                    "sab:{}|{}",
                    url.get("name").unwrap_or(""),
                    url.get("cat").unwrap_or("")
                ));
                s.sab_queue.push(json!({ "nzo_id": "SABnzbd_nzo_1", "filename": "Usenet Game", "mb": "200", "mbleft": "100", "percentage": "50", "status": "Downloading", "timeleft": "0:01:40", "cat": "games" }));
                return json_r(json!({ "status": true, "nzo_ids": ["SABnzbd_nzo_1"] }));
            }
            let cat = url.get("cat").or(url.get("category")).map(String::from);
            if mode == "queue" {
                let slots: Vec<Value> = s
                    .sab_queue
                    .iter()
                    .filter(|j| cat.as_ref().is_none_or(|c| j["cat"] == c.as_str()))
                    .cloned()
                    .collect();
                return json_r(json!({ "queue": { "slots": slots, "kbpersec": "1024", "paused": false } }));
            }
            if mode == "history" {
                let slots: Vec<Value> = s
                    .sab_history
                    .iter()
                    .filter(|j| cat.as_ref().is_none_or(|c| j["category"] == c.as_str()))
                    .cloned()
                    .collect();
                return json_r(json!({ "history": { "slots": slots } }));
            }
        }
        // Prowlarr's own download links: a redirect to a magnet, a .torrent file, or a login page.
        if url.host == "prowlarr:9696" && url.path == "/2/download" {
            return match url.get("kind") {
                Some("magnet") => resp(302, "", &[("location", MAGNET_B)]),
                Some("file") => resp(
                    200,
                    TORRENT,
                    &[("content-disposition", "attachment; filename=\"Cool Game.torrent\"")],
                ),
                _ => resp(
                    200,
                    "<!DOCTYPE html><html>Please log in</html>",
                    &[("content-type", "text/html")],
                ),
            };
        }
        if url.host == "prowlarr:9696" {
            if header("X-Api-Key").as_deref() != Some("pkey") {
                return resp(401, "{}", &[]);
            }
            if url.path == "/api/v1/system/status" {
                return json_r(json!({ "version": "1.30.0" }));
            }
            if url.path == "/api/v1/search" {
                let cats: Vec<&str> = url
                    .q
                    .iter()
                    .filter(|(k, _)| k == "categories")
                    .map(|(_, v)| v.as_str())
                    .collect();
                assert_eq!(cats, ["4000"]);
                return json_r(json!([
                    { "guid": "a", "title": "Cool Game-GOG", "size": 100, "indexer": "Some Tracker", "protocol": "torrent", "magnetUrl": "magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "seeders": 3 },
                    { "guid": "b", "title": "Cool Game NZB", "size": 120, "indexer": "Some Indexer", "protocol": "usenet", "downloadUrl": "http://prowlarr:9696/1/download?apikey=x" },
                    { "guid": "c", "title": "Popular Copy", "size": 100, "indexer": "Other", "protocol": "torrent", "magnetUrl": "magnet:?xt=urn:btih:dddddddddddddddddddddddddddddddddddddddd", "seeders": 99 }
                ]));
            }
        }
        resp(404, "not found", &[])
    }
}

fn settings() -> Value {
    json!({
        "qbittorrent": { "url": "http://qbit:8080/", "username": "admin", "password": "adminpass", "category": "games", "savePath": "" },
        "sabnzbd": { "url": "http://sab:8080", "apiKey": "sabkey", "category": "games" },
        "prowlarr": { "url": "http://prowlarr:9696", "apiKey": "pkey", "categories": [4000] },
        "import": { "mode": "copy", "pathMappings": [] }
    })
}

fn with_import(import: Value) -> Value {
    let mut s = settings();
    s["import"] = import;
    s
}

/// test/helpers.ts `makeLibrary`.
fn make_library(root: &Path) {
    std::fs::create_dir_all(root.join("The.Sims.4/Data")).unwrap();
    std::fs::write(root.join("The.Sims.4/setup.exe"), "exe").unwrap();
    std::fs::write(root.join("The.Sims.4/Data/assets.bin"), "0123456789").unwrap();
    std::fs::create_dir_all(root.join("Grand Theft Auto V")).unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part1.rar"), "a").unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part2.rar"), "b").unwrap();
    std::fs::write(root.join("Portal_2.7z"), "7z").unwrap();
}

struct T {
    router: Router,
    state: AppState,
    svc: Arc<Mutex<Services>>,
    games: tempfile::TempDir,
    downloads: tempfile::TempDir,
    _data: tempfile::TempDir,
}

async fn make_app() -> T {
    let (games, data, downloads) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    make_library(games.path());
    let config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        api_token: "svc".into(),
        metadata_auto: false,
        torrent_verify_ms: 5,
        ..Config::from_lookup(|_| None)
    };
    let svc: Arc<Mutex<Services>> = Default::default();
    let state = AppState::with_fetch(db::open_in_memory().unwrap(), &config, Arc::new(Fake(svc.clone()))).unwrap();
    state.rescan().await.unwrap();
    T {
        router: app(state.clone(), None),
        state,
        svc,
        games,
        downloads,
        _data: data,
    }
}

impl T {
    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        self.call_as(method, uri, body, "Bearer svc").await
    }

    async fn call_as(&self, method: Method, uri: &str, body: Option<Value>, auth: &str) -> (StatusCode, Value) {
        let req = Request::builder().method(method).uri(uri).header("authorization", auth);
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let b = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn put_settings(&self, s: Value) -> Value {
        let (status, v) = self.call(Method::PUT, "/api/connectors", Some(s)).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        v
    }

    async fn list(&self) -> Value {
        // The list starts a background import; tests call reconcile themselves.
        self.state.download_list().await.unwrap()
    }

    async fn library_has(&self, search: &str) -> usize {
        self.state.rescan().await.unwrap();
        self.call(Method::GET, &format!("/api/games?search={search}"), None)
            .await
            .1
            .as_array()
            .unwrap()
            .len()
    }

    fn svc(&self) -> std::sync::MutexGuard<'_, Services> {
        self.svc.lock().unwrap()
    }

    fn dl(&self, p: &str) -> PathBuf {
        self.downloads.path().join(p)
    }

    async fn status_of(&self, id: i64) -> (String, Option<String>, Option<String>) {
        let r = self.state.download_get(id).await.unwrap();
        (r.status, r.error, r.imported_path)
    }
}

/// Makes a file or folder look an hour old.
fn set_old(p: &Path) {
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let mut o = std::fs::File::options();
    o.write(true);
    #[cfg(windows)]
    {
        // A folder opens only with FILE_FLAG_BACKUP_SEMANTICS.
        use std::os::windows::fs::OpenOptionsExt;
        o.custom_flags(0x0200_0000);
    }
    #[cfg(unix)]
    if p.is_dir() {
        o.write(false).read(true);
    }
    let f = o.open(p).unwrap();
    f.set_modified(old).unwrap();
}

#[tokio::test]
async fn saves_settings_with_secrets_masked_and_tests_each_service() {
    let t = make_app().await;
    let saved = t.put_settings(settings()).await;
    assert_eq!(saved["qbittorrent"]["password"], "********");
    assert_eq!(saved["qbittorrent"]["url"], "http://qbit:8080");
    // Sending the mask back keeps the real secret.
    t.put_settings(json!({ "qbittorrent": saved["qbittorrent"].clone() }))
        .await;
    for (name, expected) in [
        ("qbittorrent", "qBittorrent v5.1.0"),
        ("sabnzbd", "SABnzbd 4.4.0"),
        ("prowlarr", "Prowlarr 1.30.0"),
    ] {
        let (status, r) = t
            .call(Method::POST, &format!("/api/connectors/{name}/test"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{name}: {r}");
        assert_eq!(r["message"], expected, "{name} test");
    }
    assert_eq!(
        t.call(Method::POST, "/api/connectors/nope/test", None).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn searches_prowlarr_sends_torrents_to_qbittorrent_and_copies_finished_ones_in() {
    let t = make_app().await;
    let src = t.dl("torrents/games/Cool Game");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("cool.exe"), "game").unwrap();
    let torrents = t.dl("torrents").to_string_lossy().into_owned();
    t.put_settings(with_import(
        json!({ "mode": "copy", "pathMappings": [{ "from": "/data/torrents", "to": torrents }] }),
    ))
    .await;

    let (_, results) = t.call(Method::GET, "/api/downloads/search?q=cool%20game", None).await;
    let guids: Vec<&str> = results
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["guid"].as_str().unwrap())
        .collect();
    assert_eq!(guids, ["c", "a", "b"], "most seeders first");
    let best: Vec<&Value> = results
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["best"] == true)
        .collect();
    assert_eq!(best[0]["guid"], "c", "the rules pick the best allowed release");
    let (status, grab) = t
        .call(
            Method::POST,
            "/api/downloads",
            Some(json!({ "url": results[1]["downloadUrl"], "title": results[1]["title"], "protocol": "torrent" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{grab}");
    assert_eq!(
        t.svc().added,
        ["qbit:magnet:?xt=urn:btih:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa|games|gm-1"]
    );

    let list = t.list().await;
    assert_eq!(list["downloads"][0]["live"]["progress"], 0.4);
    assert_eq!(list["downloads"][0]["live"]["state"], "downloading");
    let id = list["downloads"][0]["id"].as_i64().unwrap();
    let (status, _) = t
        .call(
            Method::POST,
            &format!("/api/downloads/{id}"),
            Some(json!({ "action": "pause" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(t.svc().torrents[0]["state"], "stoppedDL");

    // Finished, but the files at the path are a sliver of what qBittorrent has: not imported yet.
    {
        let mut s = t.svc();
        s.torrents[0]["progress"] = json!(1);
        s.torrents[0]["state"] = json!("stalledUP");
        s.torrents[0]["size"] = json!(4000);
    }
    t.state.reconcile().await.unwrap();
    let (status, error, _) = t.status_of(id).await;
    assert_eq!(status, "downloading");
    assert!(
        error
            .unwrap_or_default()
            .contains("Waiting for the whole download: 4 B of 3.9 KB")
    );
    assert_eq!(t.library_has("cool").await, 0);

    t.svc().torrents[0]["size"] = json!(4);
    t.state.reconcile().await.unwrap();
    let (status, error, _) = t.status_of(id).await;
    assert_eq!(status, "imported", "{error:?}");
    assert_eq!(t.library_has("cool").await, 1, "game appears in the library");
    assert!(
        src.join("cool.exe").exists(),
        "copy mode leaves the seeding files in place"
    );
}

#[tokio::test]
async fn doesnt_import_a_download_twice() {
    let t = make_app().await;
    let folder = t.dl("moved/games");
    for name in ["Moved Game", "Folder Game"] {
        std::fs::create_dir_all(folder.join(name)).unwrap();
        std::fs::write(folder.join(name).join(format!("{name}.exe")), "game").unwrap();
        set_old(&folder.join(name).join(format!("{name}.exe")));
        set_old(&folder.join(name));
    }
    let f = folder.to_string_lossy().into_owned();
    t.put_settings(with_import(json!({ "mode": "move", "folder": f, "autoImportFolder": true, "pathMappings": [{ "from": "/data/torrents/games", "to": f }] }))).await;
    let (_, results) = t.call(Method::GET, "/api/downloads/search?q=cool%20game", None).await;
    t.call(
        Method::POST,
        "/api/downloads",
        Some(json!({ "url": results[1]["downloadUrl"], "title": "Moved Game", "protocol": "torrent" })),
    )
    .await;
    {
        let mut s = t.svc();
        let tr = &mut s.torrents[0];
        tr["name"] = json!("Moved Game");
        tr["content_path"] = json!("/data/torrents/games/Moved Game");
        tr["progress"] = json!(1);
        tr["state"] = json!("stalledUP");
        tr["size"] = json!(4);
    }
    t.state.reconcile().await.unwrap();
    let list = t.list().await;
    assert_eq!(list["downloads"][0]["status"], "imported", "{}", list["downloads"][0]);
    assert_eq!(list["downloads"][0]["error"], Value::Null);
    let imports: Vec<String> = t
        .state
        .with_db(|c, _| {
            Ok(c.prepare("SELECT name, status FROM folder_imports ORDER BY name")?
                .query_map([], |r| {
                    Ok(format!("{}:{}", r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
        .unwrap();
    assert_eq!(imports, ["Folder Game:imported", "Moved Game:imported"]);
    assert_eq!(t.library_has("moved%20game").await, 1);
    assert_eq!(t.library_has("folder%20game").await, 1);

    // A download whose files were already moved by a folder import is imported, not failed.
    let id = list["downloads"][0]["id"].as_i64().unwrap();
    t.state
        .with_db(move |c, _| {
            c.execute("UPDATE downloads SET status = 'downloading', error = 'Finished download not found' WHERE id = ?", [id])?;
            c.execute("INSERT INTO folder_imports (name, status, target, error, at) VALUES ('Moved Game', 'imported', '/games/Moved Game', NULL, '2026-01-01') ON CONFLICT(name) DO UPDATE SET status = 'imported', target = excluded.target", [])?;
            Ok(())
        })
        .await
        .unwrap();
    t.svc().torrents[0]["state"] = json!("missingFiles");
    t.state.reconcile().await.unwrap();
    assert_eq!(
        t.status_of(id).await,
        ("imported".into(), None, Some("/games/Moved Game".into()))
    );
}

#[tokio::test]
async fn hands_qbittorrent_a_magnet_or_torrent_file_and_says_so_when_it_drops_one() {
    let t = make_app().await;
    t.put_settings(settings()).await;
    let grab = |kind: &'static str| {
        let t = &t;
        async move {
            t.call(Method::POST, "/api/downloads", Some(json!({ "url": format!("http://prowlarr:9696/2/download?kind={kind}&apikey=x"), "title": format!("Cool Game ({kind})"), "protocol": "torrent" })))
                .await
        }
    };
    let (status, via_magnet) = grab("magnet").await;
    assert_eq!(status, StatusCode::OK, "{via_magnet}");
    assert_eq!(
        t.svc().added.last().unwrap(),
        &format!("qbit:{MAGNET_B}|games|gm-{}", via_magnet["id"])
    );
    assert_eq!(magnet_hash(MAGNET_B), Some("b".repeat(40)));
    let (status, via_file) = grab("file").await;
    assert_eq!(status, StatusCode::OK, "{via_file}");
    assert_eq!(
        t.svc().added.last().unwrap(),
        &format!("qbit:file:Cool Game.torrent|games|gm-{}", via_file["id"])
    );
    let list = t.list().await;
    assert_eq!(
        list["downloads"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| !d["live"].is_null())
            .count(),
        2,
        "both show live progress"
    );

    let (status, page) = grab("html").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        page["error"]
            .as_str()
            .unwrap()
            .contains("web page instead of a torrent")
    );

    t.svc().qb_drops = true;
    let (status, dropped) = t
        .call(Method::POST, "/api/downloads", Some(json!({ "url": "magnet:?xt=urn:btih:cccccccccccccccccccccccccccccccccccccccc", "title": "Dropped", "protocol": "torrent" })))
        .await;
    t.svc().qb_drops = false;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(dropped["error"].as_str().unwrap().contains("never added the torrent"));
    let after = t.list().await;
    let d = after["downloads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "Dropped")
        .unwrap();
    assert_eq!(d["status"], "failed", "the failure stays visible in the queue");
}

#[tokio::test]
async fn sends_usenet_to_sabnzbd_then_unpacks_cleans_and_rezips() {
    let Some(seven) = find_seven_zip() else {
        eprintln!("7-Zip isn't installed here; skipping");
        return;
    };
    let t = make_app().await;
    let src = t.dl("complete/Usenet.Game.v1.2-GROUP");
    let inner = t.dl("inner/Usenet Game");
    std::fs::create_dir_all(inner.join("bin")).unwrap();
    std::fs::write(inner.join("bin/game.exe"), "exe").unwrap();
    std::fs::write(inner.join("Visit SITE-GAMES.COM.url"), "[InternetShortcut]").unwrap();
    std::fs::create_dir_all(&src).unwrap();
    let st = std::process::Command::new(&seven.path)
        .args(["a", "-t7z"])
        .arg(src.join("data.7z"))
        .arg(&inner)
        .output()
        .unwrap();
    assert!(st.status.success());
    std::fs::write(src.join("Read Me.txt"), "thanks for downloading").unwrap();
    std::fs::write(src.join("release.nfo"), "nfo").unwrap();
    std::fs::create_dir_all(src.join("_INSTALL TUTORIAL")).unwrap();
    std::fs::write(src.join("_INSTALL TUTORIAL/step1.png"), "png").unwrap();
    t.put_settings(with_import(json!({ "mode": "move", "pathMappings": [] })))
        .await;

    let (_, grab) = t
        .call(Method::POST, "/api/downloads", Some(json!({ "url": "http://prowlarr:9696/1/download?apikey=x", "title": "Usenet.Game.v1.2-GROUP", "protocol": "usenet" })))
        .await;
    assert_eq!(grab["externalId"], "SABnzbd_nzo_1");
    {
        let mut s = t.svc();
        s.sab_queue.clear();
        s.sab_history.push(json!({ "nzo_id": "SABnzbd_nzo_1", "name": "Usenet.Game.v1.2-GROUP", "bytes": 200, "status": "Completed", "storage": src.to_string_lossy(), "category": "games" }));
    }
    t.state.reconcile().await.unwrap();
    let (status, error, path) = t.status_of(1).await;
    assert_eq!(status, "imported", "{error:?}");
    let path = PathBuf::from(path.unwrap());
    assert_eq!(path.file_name().unwrap(), "Usenet Game v1.2.zip");
    let listing = std::process::Command::new(&seven.path)
        .args(["l", "-ba", "-slt"])
        .arg(&path)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&listing.stdout);
    let mut names: Vec<String> = text
        .lines()
        .filter_map(|l| l.strip_prefix("Path = "))
        .map(|p| p.replace('\\', "/"))
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["bin", "bin/game.exe"],
        "junk is gone and the wrapper folder is unwrapped"
    );
    assert_eq!(t.library_has("usenet").await, 1);
    let staging: Vec<_> = std::fs::read_dir(t.games.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".import"))
        .collect();
    assert!(staging.is_empty(), "no staging folder left behind");
    assert!(!src.exists(), "move mode removes the source");
}

#[tokio::test]
async fn follows_a_sabnzbd_job_under_another_category_and_gives_up_on_a_lost_one() {
    let t = make_app().await;
    t.put_settings(settings()).await;
    let (_, grab) = t
        .call(Method::POST, "/api/downloads", Some(json!({ "url": "http://prowlarr:9696/1/download?apikey=x", "title": "Usenet Game", "protocol": "usenet" })))
        .await;
    {
        let mut s = t.svc();
        // SABnzbd has no "games" category, so the job went under its default one.
        s.sab_queue[0]["cat"] = json!("*");
        s.sab_queue.push(json!({ "nzo_id": "SABnzbd_nzo_tv", "filename": "Some Show", "mb": "10", "mbleft": "10", "percentage": "0", "status": "Queued", "timeleft": "0:00:00", "cat": "tv" }));
        s.sab_queue.push(json!({ "nzo_id": "SABnzbd_nzo_fetch", "filename": "Fetching One", "mb": "0", "mbleft": "0", "percentage": "0", "status": "Fetching", "timeleft": "", "cat": "games" }));
    }
    let list = t.list().await;
    let mine = list["downloads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == grab["id"])
        .unwrap();
    assert_eq!(
        mine["live"]["state"], "downloading",
        "matched by nzo id outside our category"
    );
    assert_eq!(mine["live"]["downloadSpeed"], 1024 * 1024);
    let others: Vec<String> = list["other"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| format!("{}:{}", o["name"].as_str().unwrap(), o["state"].as_str().unwrap()))
        .collect();
    assert_eq!(
        others,
        ["Fetching One:downloading"],
        "other categories' jobs stay out of the list"
    );

    // An older job SABnzbd has no trace of anymore stops waiting and says why.
    let three_days =
        lootden_server::scanner::iso_time(std::time::SystemTime::now() - std::time::Duration::from_secs(3 * 86_400));
    t.state
        .with_db(move |c, _| {
            c.execute("INSERT INTO downloads (client, name, external_id, source_url, added_at, status) VALUES ('sabnzbd', 'Old Game', 'SABnzbd_nzo_gone', 'http://x', ?, 'downloading')", [three_days])?;
            Ok(())
        })
        .await
        .unwrap();
    t.state.reconcile().await.unwrap();
    let list = t.list().await;
    let old = list["downloads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "Old Game")
        .unwrap();
    assert_eq!(old["status"], "failed");
    assert!(
        old["error"]
            .as_str()
            .unwrap()
            .contains("SABnzbd no longer has this download")
    );
    let fresh = list["downloads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == grab["id"])
        .unwrap();
    assert_eq!(fresh["status"], "downloading", "the fresh one is left alone");
}

#[tokio::test]
async fn is_admin_only_and_rejects_odd_urls() {
    let t = make_app().await;
    let u = t
        .state
        .create_user(
            users::NewUser {
                username: "plain".into(),
                ..Default::default()
            },
            Some("password1".into()),
            false,
        )
        .await
        .unwrap();
    let tok = t
        .state
        .with_db(move |c, _| Ok(auth::create_api_token(c, u.id, "t")?))
        .await
        .unwrap()
        .token;
    assert_eq!(
        t.call_as(Method::GET, "/api/downloads", None, &format!("Bearer {tok}"))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, _) = t
        .call(
            Method::POST,
            "/api/downloads",
            Some(json!({ "url": "file:///etc/passwd", "title": "x", "protocol": "torrent" })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn links_from_the_desktop_browser_go_to_the_right_client() {
    let t = make_app().await;
    t.put_settings(settings()).await;
    let send = |b: Value| t.call(Method::POST, "/api/downloads/link", Some(b));
    let (status, magnet) = send(json!({ "url": MAGNET_B })).await;
    assert_eq!(status, StatusCode::OK, "{magnet}");
    assert_eq!(
        magnet,
        json!({ "kind": "torrent", "title": "Cool Game", "to": "the torrent client" })
    );
    assert!(
        t.svc()
            .added
            .iter()
            .any(|a| a.starts_with(&format!("qbit:{MAGNET_B}|"))),
        "the magnet went to qBittorrent"
    );
    let (_, nzb) = send(json!({ "url": "https://indexer.example/get/123.nzb?apikey=x" })).await;
    assert_eq!(nzb["to"], "SABnzbd");
    // File-host links go to the Download Manager.
    let (status, file) = send(json!({ "url": "https://pixeldrain.com/u/abc123" })).await;
    assert_eq!(status, StatusCode::OK, "{file}");
    assert_eq!(file["to"], "the Download Manager");
    let listed = t.state.direct_list().await.unwrap();
    assert_eq!(listed[0].files[0].url, "https://pixeldrain.com/u/abc123");
    assert_eq!(
        send(json!({ "url": "ftp://example.com/game.zip" })).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(json!({ "url": "magnet:?dn=no-hash" })).await.0,
        StatusCode::BAD_REQUEST
    );
}

// ---- download tidy rules -------------------------------------------------------------------

fn opts(repack: &str) -> TidyOptions {
    TidyOptions {
        strip_junk: true,
        extract: true,
        repack: repack.into(),
        installers: None,
    }
}

const RAR: &str = "Rar!\x1a\x07\x01\x00rar bytes";

#[test]
fn keeps_a_download_as_a_folder_when_an_archive_couldnt_be_unpacked() {
    let tmp = tempfile::tempdir().unwrap();
    let staging = tmp.path().join(".import-1");
    let games = tmp.path().join("games");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::create_dir_all(&games).unwrap();
    std::fs::write(staging.join("Update.Game.v1.0.to.v1.1.rar"), RAR).unwrap();
    // A 7-Zip without the RAR decoder, as some Linux packages ship it.
    let seven = find_seven_zip().map(|mut s| {
        s.rar = false;
        s
    });
    let report = tidy_download(
        &staging,
        "Update.Game.v1.0.to.v1.1.rar",
        &games,
        &opts("zip"),
        seven.as_ref(),
        &|_| {},
        None,
    )
    .unwrap();
    assert!(
        !report.target.to_string_lossy().ends_with(".zip"),
        "{}",
        report.target.display()
    );
    assert_eq!(
        std::fs::read_to_string(report.target.join("Update.Game.v1.0.to.v1.1.rar")).unwrap(),
        RAR
    );
}

/// Stands in for innoextract: unpacks {app} and {tmp} like a GOG installer, or fails like a non-Inno one.
fn fake_innoextract(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        let p = dir.join("innoextract.cmd");
        std::fs::write(
            &p,
            "@echo off\r\nset out=\r\nset setup=\r\n:loop\r\nif \"%~1\"==\"\" goto done\r\nif \"%~1\"==\"--output-dir\" (set \"out=%~2\" & shift)\r\nset \"setup=%~1\"\r\nshift\r\ngoto loop\r\n:done\r\necho %setup% | findstr /i nsis >nul && (echo Not a supported Inno Setup installer 1>&2 & exit /b 1)\r\nmkdir \"%out%\\app\\bin\" 2>nul\r\nmkdir \"%out%\\tmp\" 2>nul\r\necho game> \"%out%\\app\\bin\\Game.exe\"\r\necho helper> \"%out%\\tmp\\isxdl.dll\"\r\nexit /b 0\r\n",
        )
        .unwrap();
        p
    } else {
        let p = dir.join("innoextract");
        std::fs::write(
            &p,
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$prev\" = \"--output-dir\" ] && out=\"$a\"; prev=\"$a\"; setup=\"$a\"; done\ncase \"$setup\" in *nsis*) echo \"Not a supported Inno Setup installer\" >&2; exit 1;; esac\nmkdir -p \"$out/app/bin\" \"$out/tmp\" && echo game > \"$out/app/bin/Game.exe\" && echo helper > \"$out/tmp/isxdl.dll\"\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        p
    }
}

#[test]
fn installs_an_inno_setup_installer_on_the_server_and_keeps_other_installers() {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().join("work");
    let games = tmp.path().join("games");
    let bin_dir = tmp.path().join("bin");
    for d in [&work, &games, &bin_dir] {
        std::fs::create_dir_all(d).unwrap();
    }
    let fake = fake_innoextract(&bin_dir);
    let stage = |n: u32, setup: &str| {
        let staging = work.join(format!(".import-{n}"));
        std::fs::create_dir_all(staging.join("Game")).unwrap();
        std::fs::write(staging.join("Game").join(setup), "MZ").unwrap();
        std::fs::write(staging.join("Game").join(setup.replace(".exe", "-1.bin")), "data").unwrap();
        staging
    };
    let o = opts("folder");
    let report = tidy_download(
        &stage(3, "setup_game_1.2_(1234).exe"),
        "Game.v1.2-GOG",
        &games,
        &o,
        None,
        &|_| {},
        Some(&fake),
    )
    .unwrap();
    assert_eq!(report.target.file_name().unwrap(), "Game v1.2");
    let installed: Vec<String> = tidy::walk(&report.target)
        .unwrap()
        .iter()
        .map(|e| {
            e.path
                .strip_prefix(&report.target)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    assert_eq!(installed, ["bin", "bin/Game.exe"]);
    assert_eq!(
        std::fs::read_dir(&work).unwrap().count(),
        0,
        "the work folders are gone"
    );

    let kept = tidy_download(
        &stage(4, "setup_nsis.exe"),
        "Other.v2",
        &games,
        &o,
        None,
        &|_| {},
        Some(&fake),
    )
    .unwrap();
    assert!(kept.target.join("setup_nsis.exe").exists());
    assert!(kept.warnings.join(" ").contains("only Inno Setup"));

    // FitGirl: an Inno Setup wrapper whose game is in fg-*.bin parts only its own setup unpacks.
    let fitgirl = work.join(".import-6");
    let fg = fitgirl.join("Astro Bot [FitGirl Repack]");
    std::fs::create_dir_all(fg.join("MD5")).unwrap();
    std::fs::write(fg.join("setup.exe"), "MZ").unwrap();
    for part in ["fg-01.bin", "fg-02.bin", "fg-optional-bonus.bin"] {
        std::fs::write(fg.join(part), "x".repeat(4096)).unwrap();
    }
    std::fs::write(fg.join("MD5/fitgirl-bins.md5"), "sums").unwrap();
    let repack = tidy_download(
        &fitgirl,
        "Astro Bot [FitGirl Repack]",
        &games,
        &o,
        None,
        &|_| {},
        Some(&fake),
    )
    .unwrap();
    let mut names: Vec<String> = std::fs::read_dir(&repack.target)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["MD5", "fg-01.bin", "fg-02.bin", "fg-optional-bonus.bin", "setup.exe"]
    );
    assert!(repack.warnings.join(" ").contains("not repacks"));

    // Any other installer whose unpacked files are far smaller than its data is the same story.
    let wrapper = stage(7, "setup_wrapper.exe");
    std::fs::write(wrapper.join("Game/data1.cab"), "x".repeat(8192)).unwrap();
    let wrapped = tidy_download(&wrapper, "Wrapper.v1", &games, &o, None, &|_| {}, Some(&fake)).unwrap();
    assert!(
        wrapped.target.join("data1.cab").exists(),
        "the installer and its data are kept for a PC"
    );

    let off = TidyOptions {
        installers: Some(false),
        ..o
    };
    let skipped = tidy_download(
        &stage(5, "setup_game_1.2_(1234).exe"),
        "Third.v3",
        &games,
        &off,
        None,
        &|_| {},
        Some(&fake),
    )
    .unwrap();
    assert!(skipped.target.join("setup_game_1.2_(1234).exe").exists());
}

#[test]
fn refuses_a_download_still_coming_down_or_missing_parts() {
    let tmp = tempfile::tempdir().unwrap();
    let games = tmp.path().join("games");
    std::fs::create_dir_all(&games).unwrap();
    let cases: [(&[&str], &str); 3] = [
        (
            &["Astro.Bot.part1.rar", "Astro.Bot.part2.rar.!qB"],
            "Astro.Bot.part2.rar.!qB is still downloading",
        ),
        (
            &["Astro.Bot.part1.rar", "Astro.Bot.part3.rar"],
            "missing Astro.Bot.part2.rar",
        ),
        (&["Astro.Bot.part4.rar"], "missing 3 parts (Astro.Bot.part1.rar"),
    ];
    for (names, want) in cases {
        let staging = tmp.path().join(".import-7");
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(staging.join("Astro Bot")).unwrap();
        for n in names {
            std::fs::write(staging.join("Astro Bot").join(n), RAR).unwrap();
        }
        let e = tidy_download(&staging, "Astro Bot", &games, &opts("folder"), None, &|_| {}, None).unwrap_err();
        assert!(e.contains(want), "{e}");
    }
    assert_eq!(
        std::fs::read_dir(&games).unwrap().count(),
        0,
        "nothing reached the games folder"
    );
    let whole = tmp.path().join("whole");
    std::fs::create_dir_all(&whole).unwrap();
    std::fs::write(whole.join("Game.part1.rar"), RAR).unwrap();
    std::fs::write(whole.join("Game.part2.rar"), RAR).unwrap();
    assert_eq!(incomplete_download(&whole), None);
}

#[test]
fn refuses_to_import_an_empty_or_fake_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let games = tmp.path().join("games");
    std::fs::create_dir_all(&games).unwrap();
    let seven = find_seven_zip();
    for (file, body, want) in [
        (
            "EA SPORTS College Football 27_1.0.141.rar",
            "",
            vec!["is empty (0 bytes)"],
        ),
        (
            "Game.part1.rar",
            "<html>File not found</html>",
            vec!["isn't a RAR archive"],
        ),
        (
            "Game.7z",
            "not a 7z",
            vec!["couldn't be unpacked", "isn't a 7z archive"],
        ),
    ] {
        let staging = tmp.path().join(".import-2");
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join(file), body).unwrap();
        let e = tidy_download(&staging, file, &games, &opts("zip"), seven.as_ref(), &|_| {}, None).unwrap_err();
        assert!(want.iter().any(|w| e.contains(w)), "{file}: {e}");
    }
    assert_eq!(
        std::fs::read_dir(&games).unwrap().count(),
        0,
        "nothing reached the games folder"
    );
}

// ---- importing from a downloads folder on another mount ---------------------------------------

async fn folder_setup(name: &str) -> (T, PathBuf) {
    let t = make_app().await;
    let folder = t.dl(name);
    std::fs::create_dir_all(&folder).unwrap();
    t.put_settings(with_import(
        json!({ "mode": "move", "folder": folder.to_string_lossy(), "pathMappings": [] }),
    ))
    .await;
    (t, folder)
}

fn game_files(target: &Path) -> String {
    if target.extension().is_some_and(|e| e == "zip") {
        let seven = find_seven_zip().unwrap();
        String::from_utf8_lossy(
            &std::process::Command::new(&seven.path)
                .args(["l", "-ba"])
                .arg(target)
                .output()
                .unwrap()
                .stdout,
        )
        .into_owned()
    } else {
        std::fs::read_dir(target)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[tokio::test]
async fn leaves_a_folder_entry_alone_while_parts_are_still_downloading() {
    let (t, folder) = folder_setup("partial").await;
    t.put_settings(with_import(
        json!({ "mode": "copy", "folder": folder.to_string_lossy(), "autoImportFolder": true, "pathMappings": [] }),
    ))
    .await;
    let name = "Astro Bot [FitGirl Repack]";
    let src = folder.join(name);
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("Astro.Bot.part1.rar"), RAR).unwrap();
    std::fs::write(src.join("Astro.Bot.part2.rar.!qB"), "Rar!\x1a\x07").unwrap();
    // A stalled torrent: nothing changed for an hour, so it looks settled.
    for f in ["Astro.Bot.part1.rar", "Astro.Bot.part2.rar.!qB"] {
        set_old(&src.join(f));
    }
    set_old(&src);
    t.state.reconcile().await.unwrap();
    let (_, items) = t.call(Method::GET, "/api/downloads/folder", None).await;
    let item = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == name)
        .unwrap()
        .clone();
    assert_eq!(item["status"], "new");
    assert_eq!(item["settling"], false);
    assert!(
        item["incomplete"]
            .as_str()
            .unwrap()
            .contains("Astro.Bot.part2.rar.!qB is still downloading")
    );
    assert_eq!(t.library_has("astro").await, 0);
    let (status, res) = t
        .call(
            Method::POST,
            "/api/downloads/folder/import",
            Some(json!({ "name": name })),
        )
        .await;
    assert_ne!(status, StatusCode::OK);
    assert!(res["error"].as_str().unwrap().contains("isn't complete"));
    let leftovers: Vec<_> = std::fs::read_dir(t.games.path())
        .unwrap()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.starts_with(".import") || n.contains("astro")
        })
        .collect();
    assert!(leftovers.is_empty(), "nothing reached the games folder");
}

/// /downloads and /games are separate mounts, and the share still holds the folder after its files are gone.
struct BusyShare {
    src: PathBuf,
    tries: Mutex<u32>,
}

impl FsOps for BusyShare {
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        if from == self.src {
            return Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices));
        }
        std::fs::rename(from, to)
    }

    fn rm(&self, p: &Path) -> std::io::Result<()> {
        if p != self.src {
            return tidy::remove_retry(p);
        }
        *self.tries.lock().unwrap() += 1;
        let _ = std::fs::remove_file(self.src.join("busy.exe"));
        Err(std::io::Error::new(
            std::io::ErrorKind::DirectoryNotEmpty,
            "ENOTEMPTY: directory not empty",
        ))
    }
}

#[tokio::test]
async fn finishes_the_import_when_the_share_wont_let_go_of_the_moved_folder() {
    let (t, folder) = folder_setup("busy").await;
    let name = "Busy Game [FitGirl Repack]";
    let src = folder.join(name);
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("busy.exe"), "game").unwrap();
    let busy = Arc::new(BusyShare {
        src: src.clone(),
        tries: Mutex::new(0),
    });
    t.state.downloads.set_fs(busy.clone());
    let (status, res) = t
        .call(
            Method::POST,
            "/api/downloads/folder/import",
            Some(json!({ "name": name })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{res}");
    let target = PathBuf::from(res["target"].as_str().unwrap());
    assert!(game_files(&target).contains("busy.exe"));
    assert_eq!(*busy.tries.lock().unwrap(), 1);
    let (_, items) = t.call(Method::GET, "/api/downloads/folder", None).await;
    let mine: Vec<(Value, Value)> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["name"] == name)
        .map(|i| (i["status"].clone(), i["error"].clone()))
        .collect();
    assert_eq!(mine, [(json!("imported"), Value::Null)]);
    let staging: Vec<_> = std::fs::read_dir(t.games.path())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".import"))
        .collect();
    assert!(staging.is_empty(), "no staging folder left behind");
}

#[tokio::test]
async fn recovers_a_game_an_earlier_failed_import_left_in_a_hidden_staging_folder() {
    let (t, folder) = folder_setup("orphans").await;
    let name = "Orphan Game-TENOKE";
    std::fs::create_dir_all(folder.join(name)).unwrap();
    // What a failed move used to leave: an emptied-out source, and the files under a random id.
    let orphan = t.games.path().join(".import-1234567890");
    std::fs::create_dir_all(&orphan).unwrap();
    std::fs::write(orphan.join("orphan.exe"), "game").unwrap();
    let (n, src) = (name.to_string(), folder.join(name).to_string_lossy().into_owned());
    t.state
        .with_db(move |c, _| {
            c.execute(
                "INSERT INTO folder_imports (name, status, target, error, at) VALUES (?, 'failed', NULL, ?, ?)",
                rusqlite::params![
                    n,
                    format!("ENOTEMPTY: directory not empty, rmdir '{src}'"),
                    lootden_server::scanner::now()
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let (status, res) = t
        .call(
            Method::POST,
            "/api/downloads/folder/import",
            Some(json!({ "name": name })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{res}");
    let target = PathBuf::from(res["target"].as_str().unwrap());
    assert!(game_files(&target).contains("orphan.exe"));
    assert!(!orphan.exists(), "the leftover was used");
    assert!(!folder.join(name).exists(), "the empty source is cleaned up");
}

#[tokio::test]
async fn keeps_moved_files_when_cleanup_fails_and_picks_them_up_next_time() {
    let (t, folder) = folder_setup("broken").await;
    let name = "Broken Game";
    std::fs::create_dir_all(folder.join(name)).unwrap();
    std::fs::write(folder.join(name).join("Game.7z"), "not a 7z").unwrap();
    let staging = t.games.path().join(format!(".import-{}", folder_import_id(name)));
    let (status, first) = t
        .call(
            Method::POST,
            "/api/downloads/folder/import",
            Some(json!({ "name": name })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{first}");
    assert_eq!(std::fs::read_to_string(staging.join("Game.7z")).unwrap(), "not a 7z");
    let (_, again) = t
        .call(
            Method::POST,
            "/api/downloads/folder/import",
            Some(json!({ "name": name })),
        )
        .await;
    assert!(
        !again["error"].as_str().unwrap().contains("not found"),
        "retries from the kept copy"
    );
}

#[tokio::test]
async fn looks_in_the_downloads_folder_when_the_clients_path_doesnt_exist_here() {
    let t = make_app().await;
    let folder = t.dl("unmapped");
    let name = "Unmapped.Game-TENOKE";
    std::fs::create_dir_all(folder.join(name)).unwrap();
    std::fs::write(folder.join(name).join("unmapped.exe"), "game").unwrap();
    t.put_settings(with_import(
        json!({ "mode": "move", "folder": folder.to_string_lossy(), "pathMappings": [] }),
    ))
    .await;
    let (_, results) = t.call(Method::GET, "/api/downloads/search?q=cool%20game", None).await;
    t.call(
        Method::POST,
        "/api/downloads",
        Some(json!({ "url": results[1]["downloadUrl"], "title": name, "protocol": "torrent" })),
    )
    .await;
    {
        let mut s = t.svc();
        let tr = &mut s.torrents[0];
        tr["name"] = json!(name);
        tr["content_path"] = json!(format!("/data/games/{name}"));
        tr["progress"] = json!(1);
        tr["state"] = json!("stalledUP");
        tr["size"] = json!(4);
    }
    t.state.reconcile().await.unwrap();
    let list = t.list().await;
    let record = &list["downloads"][0];
    assert_eq!(record["status"], "imported", "{record}");
    let n = name.to_string();
    let st: String = t
        .state
        .with_db(move |c, _| Ok(c.query_row("SELECT status FROM folder_imports WHERE name = ?", [n], |r| r.get(0))?))
        .await
        .unwrap();
    assert_eq!(st, "imported", "the downloads folder list agrees");
    assert!(!folder.join(name).exists(), "moved out of the downloads folder");
}
