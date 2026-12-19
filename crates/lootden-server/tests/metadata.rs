//! The metadata service and its sources, ported from the TS server's test/metadata.test.ts
//! ("metadata service") and test/retro-metadata.test.ts, with the same fake responses.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_server::{AppState, Config, app, db};
use serde_json::{Value, json};
use tower::ServiceExt;

/// A request's parts, as `new URL(...)` gives them.
struct Url {
    host: String,
    path: String,
    q: HashMap<String, String>,
}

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

fn parse(url: &str) -> Url {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let (hp, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (host, path) = hp
        .split_once('/')
        .map(|(h, p)| (h, format!("/{p}")))
        .unwrap_or((hp, "/".into()));
    let q = query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect();
    Url {
        host: host.into(),
        path,
        q,
    }
}

type Handler = dyn Fn(&Url, &Req) -> Option<Resp> + Send + Sync;

/// Answers from a handler and records every call, as the TS tests' fake fetch.
struct Fake {
    handler: Box<Handler>,
    calls: Mutex<Vec<String>>,
}

impl Fetch for Fake {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        self.calls.lock().unwrap().push(req.url.clone());
        let r = (self.handler)(&parse(&req.url), &req).unwrap_or(Resp {
            status: 404,
            headers: vec![],
            body: b"not found".to_vec(),
        });
        Box::pin(async move { Ok(r) })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

fn json_resp(v: Value) -> Option<Resp> {
    Some(Resp {
        status: 200,
        headers: vec![("content-type".into(), "application/json".into())],
        body: v.to_string().into_bytes(),
    })
}

fn status(code: u16, v: Value) -> Option<Resp> {
    Some(Resp {
        status: code,
        ..json_resp(v).unwrap()
    })
}

fn bytes(b: &[u8], ct: &str) -> Option<Resp> {
    Some(Resp {
        status: 200,
        headers: vec![("content-type".into(), ct.into())],
        body: b.to_vec(),
    })
}

struct T {
    router: Router,
    state: AppState,
    fake: Arc<Fake>,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

async fn make_app(
    handler: impl Fn(&Url, &Req) -> Option<Resp> + Send + Sync + 'static,
    library: impl FnOnce(&Path),
    tweak: impl FnOnce(&mut Config),
) -> T {
    let (games, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    library(games.path());
    let mut config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        api_token: "svc".into(),
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    tweak(&mut config);
    let fake = Arc::new(Fake {
        handler: Box::new(handler),
        calls: Mutex::new(Vec::new()),
    });
    let state = AppState::with_fetch(db::open_in_memory().unwrap(), &config, fake.clone()).unwrap();
    state.rescan().await.unwrap();
    T {
        router: app(state.clone(), None),
        state,
        fake,
        _dirs: (games, data),
    }
}

/// test/helpers.ts `makeLibrary`.
fn pc_library(root: &Path) {
    std::fs::create_dir_all(root.join("The.Sims.4/Data")).unwrap();
    std::fs::write(root.join("The.Sims.4/setup.exe"), "exe").unwrap();
    std::fs::write(root.join("The.Sims.4/Data/assets.bin"), "0123456789").unwrap();
    std::fs::create_dir_all(root.join("Grand Theft Auto V")).unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part1.rar"), "a").unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part2.rar"), "b").unwrap();
    std::fs::write(root.join("Portal_2.7z"), "7z").unwrap();
}

const SONIC_ROM: &[u8] = b"SEGA GENESIS sonic rom bytes";

fn retro_library(root: &Path) {
    for p in ["genesis", "nes", "snes"] {
        std::fs::create_dir_all(root.join("Emulation").join(p)).unwrap();
    }
    // The file name is deliberately unhelpful: ScreenScraper has to match it by checksum.
    std::fs::write(root.join("Emulation/genesis/sth1 (U) [!].md"), SONIC_ROM).unwrap();
    std::fs::write(root.join("Emulation/nes/Super Mario Bros. (World).nes"), "nes rom").unwrap();
    std::fs::write(root.join("Emulation/snes/Super Metroid (USA).sfc"), "snes rom").unwrap();
}

impl T {
    async fn get(&self, uri: &str) -> (StatusCode, Value, String) {
        self.call(Method::GET, uri, None).await
    }

    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value, String) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", "Bearer svc");
        let req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let ct = res
            .headers()
            .get("content-type")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default();
        let b = res.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&b).unwrap_or(Value::Null), ct)
    }

    async fn find(&self, search: &str) -> String {
        self.get(&format!("/api/games?search={search}")).await.1[0]["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn on(&self, platform: &str) -> String {
        self.get(&format!("/api/games?platform={platform}")).await.1[0]["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    async fn game(&self, id: &str) -> Value {
        self.get(&format!("/api/games/{id}")).await.1
    }

    fn calls(&self) -> Vec<String> {
        self.fake.calls.lock().unwrap().clone()
    }
}

// ---- metadata.test.ts ------------------------------------------------------------------------

fn sims_igdb() -> Value {
    json!({
        "id": 72129, "name": "The Sims 4", "summary": "Life simulation.", "first_release_date": 1409616000,
        "total_rating": 71.4, "cover": { "image_id": "co1abc" }, "screenshots": [{ "image_id": "sc1" }],
        "genres": [{ "name": "Simulator" }], "themes": [{ "name": "Sandbox" }], "game_modes": [{ "name": "Single player" }],
        "platforms": [6, 48],
        "age_ratings": [
            { "organization": { "name": "ESRB" }, "rating_category": { "rating": "T" } },
            { "organization": { "name": "PEGI" }, "rating_category": { "rating": "Twelve" } }
        ],
        "external_games": [{ "uid": "1222670", "external_game_source": 1 }]
    })
}

fn igdb_handler(reject_new_fields: bool) -> impl Fn(&Url, &Req) -> Option<Resp> + Send + Sync {
    move |url, req| {
        if url.host == "id.twitch.tv" {
            return json_resp(json!({ "access_token": "tok", "expires_in": 3600 }));
        }
        if url.host == "api.igdb.com" {
            let body = String::from_utf8_lossy(req.body.as_deref().unwrap_or_default()).into_owned();
            if reject_new_fields && body.contains("rating_category") {
                return status(400, json!([{ "title": "Invalid Field" }]));
            }
            if body.starts_with("search") {
                if !body.contains("\"The Sims 4\"") {
                    return json_resp(json!([]));
                }
                return json_resp(json!([{ "id": 999, "name": "The Sims 3", "platforms": [6] }, sims_igdb()]));
            }
            if body.contains("where id = 72129") {
                if reject_new_fields {
                    let mut g = sims_igdb();
                    g["age_ratings"] = json!([{ "category": 1, "rating": 8 }]);
                    g["external_games"] = json!([{ "uid": "1222670", "category": 1 }]);
                    return json_resp(json!([g]));
                }
                return json_resp(json!([sims_igdb()]));
            }
            return json_resp(json!([]));
        }
        if url.host == "store.steampowered.com" && url.path == "/api/appdetails" {
            return json_resp(
                json!({ "1222670": { "success": true, "data": { "name": "The Sims 4", "steam_appid": 1222670, "required_age": 0, "categories": [{ "id": 2 }, { "id": 18 }], "genres": [] } } }),
            );
        }
        if url.host == "store.steampowered.com" && url.path == "/api/storesearch/" {
            return json_resp(json!({ "items": [] }));
        }
        if url.host == "images.igdb.com" {
            return bytes(&[0xff, 0xd8, 0xff], "image/jpeg");
        }
        None
    }
}

fn with_igdb(c: &mut Config) {
    c.keys.igdb_client_id = "id".into();
    c.keys.igdb_client_secret = "secret".into();
}

#[tokio::test]
async fn matches_with_igdb_adds_steam_controller_support_and_caches_the_cover() {
    let t = make_app(igdb_handler(false), pc_library, with_igdb).await;
    let sims = t.find("sims").await;
    t.state.auto_match(&sims).await.unwrap();
    let g = t.game(&sims).await;
    assert_eq!(
        g["metadata"]["providerId"], "72129",
        "picked The Sims 4 over The Sims 3"
    );
    assert_eq!(g["title"], "The Sims 4");
    assert_eq!(g["genres"], json!(["Simulator"]));
    assert_eq!(g["releaseYear"], 2014);
    assert_eq!(g["metadata"]["releaseDate"], "2014-09-02");
    assert_eq!(g["rating"], 71);
    assert_eq!(g["controllerSupport"], "partial");
    assert_eq!(g["kidSafe"], false);
    assert_eq!(
        g["metadata"]["ageRatings"],
        json!([{ "organization": "ESRB", "rating": "T" }, { "organization": "PEGI", "rating": "12" }])
    );

    let (status, _, ct) = t.get(&format!("/api/games/{sims}/cover")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct, "image/jpeg");
    let before = t.calls().len();
    t.get(&format!("/api/games/{sims}/cover")).await;
    assert_eq!(
        t.calls().len(),
        before,
        "the second cover request is served from the cache"
    );
}

#[tokio::test]
async fn falls_back_to_igdbs_older_field_names_when_the_new_ones_are_rejected() {
    let t = make_app(igdb_handler(true), pc_library, with_igdb).await;
    let sims = t.find("sims").await;
    t.state.auto_match(&sims).await.unwrap();
    let g = t.game(&sims).await;
    assert_eq!(
        g["metadata"]["ageRatings"],
        json!([{ "organization": "ESRB", "rating": "E" }])
    );
    assert_eq!(g["metadata"]["steamAppId"], "1222670");
    assert_eq!(g["kidSafe"], true);
}

#[tokio::test]
async fn uses_the_keyless_steam_store_without_igdb_and_pcgamingwiki_for_controllers() {
    let t = make_app(
        |url, _| {
            if url.path == "/api/storesearch/" {
                let items = if url.q.get("term").map(String::as_str) == Some("Portal 2") {
                    json!([{ "id": 620, "name": "Portal 2", "type": "app" }])
                } else {
                    json!([])
                };
                return json_resp(json!({ "items": items }));
            }
            if url.path == "/api/appdetails" {
                return json_resp(json!({ "620": { "success": true, "data": {
                    "name": "Portal 2", "steam_appid": 620, "required_age": 0, "short_description": "Puzzle <b>game</b>",
                    "genres": [{ "description": "Action" }, { "description": "Adventure" }],
                    "categories": [{ "id": 2, "description": "Single-player" }],
                    "release_date": { "date": "18 Apr, 2011" }, "metacritic": { "score": 95 } } } }));
            }
            if url.host == "www.pcgamingwiki.com" {
                return json_resp(json!({ "cargoquery": [{ "title": { "controller": "true", "full": "true" } }] }));
            }
            None
        },
        pc_library,
        |_| {},
    )
    .await;
    assert_eq!(t.get("/api/metadata/status").await.1["providers"], json!(["steam"]));
    let portal = t.find("portal").await;
    t.state.auto_match(&portal).await.unwrap();
    let g = t.game(&portal).await;
    assert_eq!(g["metadata"]["provider"], "steam");
    assert_eq!(g["metadata"]["summary"], "Puzzle game");
    assert_eq!(g["releaseYear"], 2011);
    assert_eq!(g["rating"], 95);
    assert_eq!(g["controllerSupport"], "full");
    assert_eq!(g["kidSafe"], Value::Null);
    assert!(t.calls().iter().any(|c| c.contains("Steam_AppID")));
}

#[tokio::test]
async fn leaves_unmatched_games_for_an_admin_who_can_match_by_hand() {
    let t = make_app(igdb_handler(false), pc_library, with_igdb).await;
    let gta = t.find("grand").await;
    assert_eq!(t.state.auto_match(&gta).await.unwrap(), None);
    assert_eq!(t.get("/api/metadata/status").await.1["unmatched"], 3);
    // Not retried on the next scan.
    let only: Vec<_> = t
        .state
        .library
        .all_scanned()
        .into_iter()
        .filter(|g| g.id == gta)
        .collect();
    assert_eq!(t.state.queue_missing(only, false).await.unwrap(), 0);

    let (status, body, _) = t
        .call(
            Method::PUT,
            &format!("/api/games/{gta}/metadata"),
            Some(json!({ "provider": "igdb", "providerId": "72129" })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["metadata"]["locked"], true);
    // Locked matches survive automatic matching.
    assert_eq!(t.state.auto_match(&gta).await.unwrap(), None);
    assert_eq!(t.game(&gta).await["metadata"]["providerId"], "72129");
    // And an admin can search, and clear it.
    let (_, found, _) = t
        .get(&format!("/api/games/{gta}/metadata/search?q=The%20Sims%204"))
        .await;
    assert_eq!(found[0]["providerId"], "72129");
    assert_eq!(found[0]["score"], 1.0);
    t.call(Method::DELETE, &format!("/api/games/{gta}/metadata"), None)
        .await;
    assert_eq!(t.game(&gta).await["metadata"], Value::Null);
}

// ---- retro-metadata.test.ts --------------------------------------------------------------------

const PNG: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 1, 2, 3];

fn media(t: &str, region: &str) -> Value {
    json!({ "type": t, "region": region,
        "url": format!("https://neoclone.screenscraper.fr/api2/mediaJeu.php?devid=dev&devpassword=devpass&softname=LootDen&ssid=me&sspassword=mypass&systemeid=1&jeuid=1&media={t}({region})") })
}

fn screenscraper(url: &Url) -> Option<Resp> {
    if url.host == "neoclone.screenscraper.fr" {
        return if url.q.get("devid").map(String::as_str) == Some("dev") {
            bytes(PNG, "image/png")
        } else {
            status(401, json!("login"))
        };
    }
    if url.host != "api.screenscraper.fr" {
        return None;
    }
    if url.q.get("devid").map(String::as_str) != Some("dev") || url.q.get("ssid").map(String::as_str) != Some("me") {
        return status(403, json!("Erreur de login"));
    }
    if url.path.ends_with("/jeuInfos.php") {
        use md5::Digest;
        let md5: String = md5::Md5::digest(SONIC_ROM).iter().map(|b| format!("{b:02x}")).collect();
        if url.q.get("md5") == Some(&md5) && url.q.get("systemeid").map(String::as_str) == Some("1") {
            return json_resp(json!({ "response": { "jeu": {
                "id": "1",
                "noms": [{ "region": "jp", "text": "Sonic the Hedgehog (JP)" }, { "region": "us", "text": "Sonic The Hedgehog" }],
                "synopsis": [{ "langue": "fr", "text": "Un hérisson." }, { "langue": "en", "text": "A fast hedgehog." }],
                "dates": [{ "region": "us", "text": "1991-06-23" }],
                "genres": [{ "noms": [{ "langue": "en", "text": "Platform" }] }],
                "note": { "text": "17" },
                "classifications": [{ "type": "ESRB", "text": "E" }],
                "medias": [media("box-2D", "jp"), media("box-2D", "us"), media("ss", "wor")]
            } } }));
        }
        return status(404, json!("Erreur : Rom/Iso/Dossier non trouvée !"));
    }
    if url.path.ends_with("/jeuRecherche.php") {
        return json_resp(json!({ "response": { "jeux": [{}] } }));
    }
    None
}

fn thegamesdb(url: &Url) -> Option<Resp> {
    if url.host != "api.thegamesdb.net" {
        return None;
    }
    if url.q.get("apikey").map(String::as_str) != Some("tgdb-key") {
        return status(403, json!({ "status": "Invalid API key" }));
    }
    let boxart = json!({ "base_url": { "original": "https://cdn.thegamesdb.net/images/original/", "medium": "https://cdn.thegamesdb.net/images/medium/" },
        "data": { "140": [{ "type": "boxart", "side": "front", "filename": "boxart/front/140-1.jpg" }] } });
    match url.path.as_str() {
        "/v1/Games/ByGameName" => {
            let nes = url.q.get("filter[platform]").map(String::as_str) == Some("7")
                && url.q.get("name").is_some_and(|n| n.to_lowercase().contains("mario"));
            let games = if nes {
                json!([{ "id": 140, "game_title": "Super Mario Bros.", "release_date": "1985-09-13", "platform": 7 }])
            } else {
                json!([])
            };
            json_resp(json!({ "data": { "games": games }, "include": { "boxart": boxart } }))
        }
        "/v1/Games/ByGameID" if url.q.get("id").map(String::as_str) == Some("140") => json_resp(json!({
            "data": { "games": [{ "id": 140, "game_title": "Super Mario Bros.", "release_date": "1985-09-13", "players": 2, "rating": "E - Everyone", "genres": [1], "overview": null }] },
            "include": { "boxart": boxart } })),
        "/v1/Genres" => json_resp(json!({ "data": { "genres": { "1": { "id": 1, "name": "Platform" } } } })),
        "/v1/Games/Images" => json_resp(
            json!({ "data": { "base_url": { "original": "https://cdn.thegamesdb.net/images/original/" },
            "images": { "140": [{ "type": "screenshot", "filename": "screenshots/140-1.jpg" }] } } }),
        ),
        _ => None,
    }
}

const METADATA_XML: &str = r#"<?xml version="1.0" standalone="yes"?>
<LaunchBox>
  <Platform><Name>Super Nintendo Entertainment System</Name></Platform>
  <Game>
    <Name>Super Metroid</Name>
    <ReleaseDate>1994-03-19T00:00:00-08:00</ReleaseDate>
    <ReleaseYear>1994</ReleaseYear>
    <Overview>Samus &amp; the last Metroid.</Overview>
    <MaxPlayers>1</MaxPlayers>
    <DatabaseID>1234</DatabaseID>
    <CommunityRating>4.6</CommunityRating>
    <Platform>Super Nintendo Entertainment System</Platform>
    <ESRB>E - Everyone</ESRB>
    <Genres>Action; Platform</Genres>
  </Game>
  <Game>
    <Name>Super Metroid</Name>
    <DatabaseID>999</DatabaseID>
    <Platform>Windows</Platform>
  </Game>
  <Game>
    <Name>Super Mario Bros.</Name>
    <Overview>Mushroom Kingdom adventure.</Overview>
    <DatabaseID>77</DatabaseID>
    <Platform>Nintendo Entertainment System</Platform>
  </Game>
  <GameAlternateName><AlternateName>Metroid III</AlternateName><DatabaseID>1234</DatabaseID><Region>Japan</Region></GameAlternateName>
  <GameImage><DatabaseID>1234</DatabaseID><FileName>a1b2-c3.jpg</FileName><Type>Box - Front</Type><Region>Japan</Region></GameImage>
  <GameImage><DatabaseID>1234</DatabaseID><FileName>d4e5-f6.png</FileName><Type>Box - Front</Type><Region>North America</Region></GameImage>
  <GameImage><DatabaseID>1234</DatabaseID><FileName>shot.png</FileName><Type>Screenshot - Gameplay</Type></GameImage>
  <GameImage><DatabaseID>1234</DatabaseID><FileName>logo.png</FileName><Type>Clear Logo</Type></GameImage>
</LaunchBox>"#;

/// A minimal deflated zip holding one file, like LaunchBox's Metadata.zip (the TS test's `zip`).
fn zip(name: &str, content: &str) -> Vec<u8> {
    use std::io::Write;
    let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(content.as_bytes()).unwrap();
    let data = enc.finish().unwrap();
    let n = name.as_bytes();
    let mut local = vec![0u8; 30];
    local[0..4].copy_from_slice(&0x04034b50u32.to_le_bytes());
    local[8..10].copy_from_slice(&8u16.to_le_bytes());
    local[18..22].copy_from_slice(&(data.len() as u32).to_le_bytes());
    local[22..26].copy_from_slice(&(content.len() as u32).to_le_bytes());
    local[26..28].copy_from_slice(&(n.len() as u16).to_le_bytes());
    let mut central = vec![0u8; 46];
    central[0..4].copy_from_slice(&0x02014b50u32.to_le_bytes());
    central[10..12].copy_from_slice(&8u16.to_le_bytes());
    central[20..24].copy_from_slice(&(data.len() as u32).to_le_bytes());
    central[24..28].copy_from_slice(&(content.len() as u32).to_le_bytes());
    central[28..30].copy_from_slice(&(n.len() as u16).to_le_bytes());
    let cd_offset = local.len() + n.len() + data.len();
    let mut end = vec![0u8; 22];
    end[0..4].copy_from_slice(&0x06054b50u32.to_le_bytes());
    end[8..10].copy_from_slice(&1u16.to_le_bytes());
    end[10..12].copy_from_slice(&1u16.to_le_bytes());
    end[12..16].copy_from_slice(&((central.len() + n.len()) as u32).to_le_bytes());
    end[16..20].copy_from_slice(&(cd_offset as u32).to_le_bytes());
    [local, n.to_vec(), data, central, n.to_vec(), end].concat()
}

fn launchbox(url: &Url) -> Option<Resp> {
    (url.host == "gamesdb.launchbox-app.com" && url.path == "/Metadata.zip").then(|| Resp {
        status: 200,
        headers: vec![("content-type".into(), "application/zip".into())],
        body: zip("Metadata.xml", METADATA_XML),
    })
}

fn with_ss(c: &mut Config) {
    c.keys.screenscraper_dev_id = "dev".into();
    c.keys.screenscraper_dev_password = "devpass".into();
    c.keys.screenscraper_username = "me".into();
    c.keys.screenscraper_password = "mypass".into();
}

#[tokio::test]
async fn matches_a_rom_on_screenscraper_by_checksum_and_keeps_credentials_out_of_links() {
    let t = make_app(|u, _| screenscraper(u), retro_library, with_ss).await;
    let sonic = t.on("genesis").await;
    t.state.auto_match(&sonic).await.unwrap();
    let g = t.game(&sonic).await;
    assert_eq!(g["metadata"]["provider"], "screenscraper");
    assert_eq!(g["title"], "Sonic The Hedgehog", "US name preferred");
    assert_eq!(g["metadata"]["summary"], "A fast hedgehog.");
    assert_eq!(g["rating"], 85);
    assert_eq!(g["genres"], json!(["Platform"]));

    let (cover, shots): (String, String) = t
        .state
        .with_db(move |c, _| {
            Ok(c.query_row(
                "SELECT cover_url, screenshots FROM metadata WHERE game_id = ?",
                [&sonic],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert!(cover.contains("media=box-2D(us)"), "{cover}");
    let both = format!("{cover}{shots}");
    assert!(!both.contains("devpass") && !both.contains("mypass") && !both.contains("devid"));
    let sonic = t.on("genesis").await;
    assert_eq!(
        g["metadata"]["screenshots"][0],
        format!("/api/games/{sonic}/screenshots/0")
    );
    assert!(!g.to_string().contains("screenscraper.fr"));

    let (status, _, _) = t.get(&format!("/api/games/{sonic}/cover")).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the server adds the credentials back when it downloads the image"
    );
    assert_eq!(
        t.get(&format!("/api/games/{sonic}/screenshots/0")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        t.get(&format!("/api/games/{sonic}/screenshots/5")).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn matches_with_thegamesdb_on_the_right_platform() {
    let t = make_app(
        |u, _| thegamesdb(u),
        retro_library,
        |c| c.keys.thegamesdb_api_key = "tgdb-key".into(),
    )
    .await;
    let mario = t.on("nes").await;
    t.state.auto_match(&mario).await.unwrap();
    let m = &t.game(&mario).await["metadata"];
    assert_eq!(m["provider"], "thegamesdb");
    assert_eq!(
        m["coverUrl"],
        "https://cdn.thegamesdb.net/images/original/boxart/front/140-1.jpg"
    );
    assert_eq!(
        m["screenshots"],
        json!(["https://cdn.thegamesdb.net/images/original/screenshots/140-1.jpg"])
    );
    assert_eq!(m["genres"], json!(["Platform"]));
    assert_eq!(m["ageRatings"], json!([{ "organization": "ESRB", "rating": "E" }]));
    assert_eq!(m["gameModes"], json!(["Multiplayer"]));
}

#[tokio::test]
async fn downloads_and_searches_the_launchbox_database_locally_with_alternate_names() {
    let t = make_app(|u, _| launchbox(u), retro_library, |c| c.keys.launchbox = true).await;
    let lb = t.state.metadata.sources().launchbox.clone();
    lb.refresh(t.state.metadata.fetch.as_ref()).await.unwrap();
    assert_eq!(lb.count(), Some(3));
    assert!(t.state.test_source("launchbox").await.unwrap().contains("3 games"));

    let metroid = t.on("snes").await;
    t.state.auto_match(&metroid).await.unwrap();
    let m = &t.game(&metroid).await["metadata"];
    assert_eq!(m["provider"], "launchbox");
    assert_eq!(m["providerId"], "1234", "the SNES game, not the Windows one");
    assert_eq!(m["summary"], "Samus & the last Metroid.");
    assert_eq!(
        m["coverUrl"], "https://images.launchbox-app.com/d4e5-f6.png",
        "North American box first"
    );
    assert_eq!(m["screenshots"], json!(["https://images.launchbox-app.com/shot.png"]));
    assert_eq!(m["genres"], json!(["Action", "Platform"]));
    assert_eq!(m["releaseDate"], "1994-03-19");
    assert_eq!(m["rating"], 92.0);

    let alt = t.state.metadata_search("Metroid III", None, Some("snes")).await;
    assert_eq!(alt[0].provider_id, "1234");
}

#[tokio::test]
async fn follows_the_admins_source_order_and_fills_missing_details_from_the_next_source() {
    let t = make_app(
        |u, _| screenscraper(u).or_else(|| thegamesdb(u)).or_else(|| launchbox(u)),
        retro_library,
        |c| {
            with_ss(c);
            c.keys.thegamesdb_api_key = "tgdb-key".into();
            c.keys.launchbox = true;
        },
    )
    .await;
    let (status, view, _) = t
        .call(
            Method::PUT,
            "/api/settings/integrations",
            Some(json!({ "metadataOrder": { "emulated": [
                { "id": "thegamesdb", "on": true }, { "id": "launchbox", "on": true }, { "id": "screenscraper", "on": false }
            ] } })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let ready = view["ready"].to_string();
    assert!(ready.contains("screenscraper") && ready.contains("launchbox") && !ready.contains("igdb"));
    let lb = t.state.metadata.sources().launchbox.clone();
    lb.refresh(t.state.metadata.fetch.as_ref()).await.unwrap();

    let mario = t.on("nes").await;
    t.state.auto_match(&mario).await.unwrap();
    let m = &t.game(&mario).await["metadata"];
    assert_eq!(m["provider"], "thegamesdb");
    assert_eq!(
        m["summary"], "Mushroom Kingdom adventure.",
        "TheGamesDB had no description, LaunchBox filled it"
    );

    // ScreenScraper is off for emulated games now, so the Genesis ROM goes unmatched.
    let sonic = t.on("genesis").await;
    let before = t.calls().len();
    assert_eq!(t.state.auto_match(&sonic).await.unwrap(), None);
    assert!(!t.calls()[before..].iter().any(|c| c.contains("screenscraper")));
}

#[tokio::test]
async fn refreshes_matched_games_by_system_and_queues_missing_ones_after_a_scan() {
    let t = make_app(
        |u, _| thegamesdb(u),
        retro_library,
        |c| c.keys.thegamesdb_api_key = "tgdb-key".into(),
    )
    .await;
    let (_, r, _) = t.call(Method::POST, "/api/metadata/refresh", Some(json!({}))).await;
    assert_eq!(r["queued"], 3);
    t.state.metadata_idle().await;
    let mario = t.on("nes").await;
    assert_eq!(t.game(&mario).await["metadata"]["provider"], "thegamesdb");
    // Tried and unmatched: not queued again unless forced.
    assert_eq!(
        t.call(Method::POST, "/api/metadata/refresh", Some(json!({}))).await.1["queued"],
        0
    );
    assert_eq!(
        t.call(Method::POST, "/api/metadata/refresh", Some(json!({ "force": true })))
            .await
            .1["queued"],
        2
    );
    t.state.metadata_idle().await;
    assert_eq!(
        t.call(Method::POST, "/api/metadata/refresh", Some(json!({ "scope": "nes" })))
            .await
            .1["queued"],
        1
    );
    t.state.metadata_idle().await;
    let s = t.get("/api/metadata/status").await.1;
    assert_eq!(
        (s["matched"].clone(), s["unmatched"].clone(), s["running"].clone()),
        (json!(1), json!(2), json!(false))
    );
    // Settings test buttons now really ask the source.
    let (status, body, _) = t
        .call(Method::POST, "/api/settings/integrations/thegamesdb/test", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["message"].as_str().unwrap().contains("1 results"));
}
