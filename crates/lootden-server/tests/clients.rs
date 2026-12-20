//! App downloads hosted by the server: ported from the TS server's test/client-prune.test.ts
//! (version reading, pruning, the background release fetch), plus the routes.

mod family_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use family_support::{Fake, SVC, make_app, text_resp};
use lootden_server::clients::{build_kind, compare_versions, file_version, outdated};
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_shared::Role;
use serde_json::{Value, json};

/// The downloads list an admin had built up before old builds were pruned.
const BACKLOG: &[&str] = &[
    "LootDen-Setup-0.37.0.exe",
    "LootDen-Setup-0.36.0.exe",
    "LootDen-0.37.0-portable.exe",
    "lootden-cli-win-x64.zip",
    "LootDen-0.33.0-linux-amd64.deb",
    "LootDen-0.33.0-linux-x86_64.AppImage",
    "LootDen-0.34.0-linux-amd64.deb",
    "LootDen-0.34.0-linux-x86_64.AppImage",
    "LootDen-0.35.0-linux-amd64.deb",
    "LootDen-0.35.0-linux-arm64.deb",
    "LootDen-0.35.0-linux-x86_64.AppImage",
    "LootDen-0.36.0-linux-amd64.deb",
    "LootDen-0.36.0-linux-arm64.deb",
    "LootDen-0.36.0-linux-x86_64.AppImage",
    "LootDen-0.37.0-linux-amd64.deb",
    "LootDen-0.37.0-linux-arm64.deb",
    "LootDen-0.37.0-linux-x86_64.AppImage",
    "LootDen-linux-arm64-0.35.0.AppImage",
    "LootDen-linux-arm64-0.36.0.AppImage",
    "LootDen-linux-arm64-0.37.0.AppImage",
    "lootden-cli-linux-arm64.tar.gz",
    "lootden-cli-linux-x64.tar.gz",
    "LootDen-0.33.0.apk",
    "LootDen-0.37.0.apk",
    "LootDen-Playnite-0.37.0.pext",
];

fn backlog() -> Vec<String> {
    BACKLOG.iter().map(|s| s.to_string()).collect()
}

#[test]
fn reads_versions_without_mistaking_arch_tags_for_them() {
    assert_eq!(
        file_version("LootDen-0.35.0-linux-x86_64.AppImage").as_deref(),
        Some("0.35.0")
    );
    assert_eq!(
        file_version("LootDen-linux-arm64-0.35.0.AppImage").as_deref(),
        Some("0.35.0")
    );
    assert_eq!(
        file_version("LootDen-Setup-0.38.0-rc.1.exe").as_deref(),
        Some("0.38.0-rc.1")
    );
    assert_eq!(file_version("lootden-cli-linux-x64.tar.gz"), None);
}

#[test]
fn groups_builds_of_the_same_thing_whatever_order_the_name_is_in() {
    assert_eq!(
        build_kind("LootDen-linux-arm64-0.35.0.AppImage"),
        build_kind("LootDen-0.38.0-linux-aarch64.AppImage")
    );
    assert_ne!(
        build_kind("LootDen-0.37.0-linux-x86_64.AppImage"),
        build_kind("LootDen-0.37.0-linux-arm64.AppImage")
    );
    assert_ne!(
        build_kind("LootDen-0.37.0-linux-amd64.deb"),
        build_kind("LootDen-0.37.0-linux-arm64.deb")
    );
    assert_ne!(
        build_kind("LootDen-Setup-0.37.0.exe"),
        build_kind("LootDen-0.37.0-portable.exe")
    );
}

#[test]
fn orders_versions_by_number_a_release_after_its_pre_release() {
    assert!(compare_versions("0.10.0", "0.9.0").is_gt());
    assert!(compare_versions("0.38.0", "0.38.0-rc.1").is_gt());
    assert!(compare_versions("v1.2.3", "1.2.3").is_eq());
    assert!(compare_versions("0.38.0-rc.10", "0.38.0-rc.2").is_gt());
}

#[test]
fn keeps_the_newest_of_each_kind_and_every_unversioned_file() {
    let all = backlog();
    let old = outdated(&all);
    let mut kept: Vec<String> = all.into_iter().filter(|n| !old.contains(n)).collect();
    kept.sort();
    let mut want = vec![
        "LootDen-0.37.0-linux-amd64.deb",
        "LootDen-0.37.0-linux-arm64.deb",
        "LootDen-0.37.0-linux-x86_64.AppImage",
        "LootDen-0.37.0-portable.exe",
        "LootDen-0.37.0.apk",
        "LootDen-Playnite-0.37.0.pext",
        "LootDen-Setup-0.37.0.exe",
        "LootDen-linux-arm64-0.37.0.AppImage",
        "lootden-cli-linux-arm64.tar.gz",
        "lootden-cli-linux-x64.tar.gz",
        "lootden-cli-win-x64.zip",
    ];
    want.sort();
    assert_eq!(kept, want);
}

fn release(assets: &[&str]) -> Value {
    json!({
        "tag_name": "v0.38.0",
        "assets": assets.iter().map(|n| json!({ "name": n, "browser_download_url": format!("https://dl/{n}") })).collect::<Vec<_>>(),
    })
}

#[tokio::test]
async fn removes_the_replaced_builds_when_a_new_release_is_fetched() {
    let assets = [
        "LootDen-0.38.0-linux-arm64.AppImage",
        "LootDen-0.38.0-linux-amd64.deb",
        "lootden-cli-linux-x64.tar.gz",
    ];
    let body = release(&assets).to_string();
    let t = make_app(Some(Fake::new(move |u, _| {
        if u.path().ends_with("/releases/latest") {
            text_resp(&body)
        } else {
            text_resp("new")
        }
    })))
    .await;
    let dir = t.state.clients.dir.clone();
    std::fs::create_dir_all(&dir).unwrap();
    for n in BACKLOG {
        std::fs::write(dir.join(n), "old").unwrap();
    }
    let r = t
        .state
        .clients
        .fetch_release("you/lootden", t.state.clone())
        .await
        .unwrap();
    assert_eq!(r.files, assets);
    let left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let has = |n: &str| left.iter().any(|x| x == n);
    assert!(has("LootDen-0.38.0-linux-arm64.AppImage"));
    assert!(
        !has("LootDen-linux-arm64-0.37.0.AppImage"),
        "the old-style ARM AppImage is replaced"
    );
    assert!(has("LootDen-0.38.0-linux-amd64.deb"));
    assert!(!left.iter().any(|n| {
        ["33", "34", "35", "36", "37"]
            .iter()
            .any(|v| *n == format!("LootDen-0.{v}.0-linux-amd64.deb"))
    }));
    // Kinds the release didn't ship keep their newest build.
    assert!(has("LootDen-0.37.0-linux-x86_64.AppImage"));
    assert!(has("LootDen-Setup-0.37.0.exe"));
    assert!(!has("LootDen-Setup-0.36.0.exe"));
    assert!(r.removed.iter().any(|n| n == "LootDen-0.33.0.apk"));
    assert_eq!(
        std::fs::read_to_string(dir.join("LootDen-0.38.0-linux-amd64.deb")).unwrap(),
        "new"
    );
    // The release is remembered, so newer ones are fetched by themselves.
    let src = t.get("/api/clients/source", SVC).await.json();
    assert_eq!(src["repo"], "you/lootden");
    assert_eq!(src["tag"], "v0.38.0");
}

/// Answers the release at once and holds every download until `open` is set.
struct Gated {
    lookups: AtomicUsize,
    open: tokio::sync::watch::Receiver<bool>,
    body: String,
}

impl Fetch for Gated {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        Box::pin(async move {
            if req.url.ends_with("/releases/latest") {
                self.lookups.fetch_add(1, Ordering::SeqCst);
                return Ok(Resp {
                    status: 200,
                    headers: vec![],
                    body: self.body.as_bytes().to_vec(),
                });
            }
            let mut open = self.open.clone();
            let _ = open.wait_for(|o| *o).await;
            Ok(Resp {
                status: 200,
                headers: vec![],
                body: b"new".to_vec(),
            })
        })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn fetches_a_release_in_the_background_one_at_a_time_and_reports_progress() {
    let assets = ["LootDen-0.38.0-portable.exe", "LootDen-0.38.0.apk"];
    let (tx, rx) = tokio::sync::watch::channel(false);
    let fake = Arc::new(Gated {
        lookups: AtomicUsize::new(0),
        open: rx,
        body: release(&assets).to_string(),
    });
    let t = family_support::make_app_with_fetch(fake.clone()).await;
    let state = t.state.clone();
    let clients = state.clients.clone();
    let started = clients.start_fetch("you/lootden", state.clone());
    assert!(started.running);
    // A second click while it runs joins the same fetch.
    clients.start_fetch("you/lootden", state.clone());
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let mid = clients.fetch_status().unwrap();
    assert!(mid.running);
    assert_eq!((mid.total, mid.done), (2, 0));
    tx.send(true).unwrap();
    let r = clients.fetch_release("you/lootden", state.clone()).await.unwrap();
    assert_eq!(r.files, assets);
    assert_eq!(fake.lookups.load(Ordering::SeqCst), 1);
    let end = clients.fetch_status().unwrap();
    assert!(!end.running);
    assert_eq!(end.done, 2);
    assert_eq!(end.error, None);
}

#[tokio::test]
async fn hosts_files_for_signed_in_players_and_lets_admins_change_them() {
    let t = make_app(None).await;
    let admin = t.person("boss", Role::Admin, false).await;
    let sam = t.person("sam", Role::User, false).await;

    let up = t
        .put_bytes("/api/clients/LootDen-Setup-0.37.0.exe", &admin.h(), b"MZ app".to_vec())
        .await;
    assert_eq!(up.code(), 200, "{}", up.text);
    assert_eq!(up.json()["kind"], "Desktop app (installer)");
    assert_eq!(up.json()["platform"], "windows");
    assert_eq!(up.json()["size"], 6);
    t.put_bytes("/api/clients/LootDen-0.37.0.apk", &admin.h(), b"apk".to_vec())
        .await;
    t.put_bytes("/api/clients/lootden-cli-win-x64.zip", &admin.h(), b"zip".to_vec())
        .await;

    assert_eq!(
        t.put_bytes("/api/clients/notes.txt", &admin.h(), b"x".to_vec())
            .await
            .code(),
        400
    );
    assert_eq!(
        t.put_bytes("/api/clients/LootDen-0.38.0.apk", &sam.h(), b"x".to_vec())
            .await
            .code(),
        403
    );
    assert_eq!(t.get("/api/clients", &[]).await.code(), 401, "signed-in players only");

    let names: Vec<String> = t
        .get("/api/clients", &sam.h())
        .await
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        names,
        [
            "LootDen-Setup-0.37.0.exe",
            "lootden-cli-win-x64.zip",
            "LootDen-0.37.0.apk"
        ],
        "Windows first, the app before the CLI"
    );

    let (status, disposition, body) = t.download("/api/clients/LootDen-Setup-0.37.0.exe", &sam.h()).await;
    assert_eq!(status, 200);
    assert_eq!(body, b"MZ app");
    assert_eq!(
        disposition.as_deref(),
        Some("attachment; filename*=UTF-8''LootDen-Setup-0.37.0.exe")
    );
    assert_eq!(t.get("/api/clients/LootDen-0.1.0.apk", &sam.h()).await.code(), 404);

    assert_eq!(t.delete("/api/clients/LootDen-0.37.0.apk", &sam.h()).await.code(), 403);
    assert_eq!(
        t.delete("/api/clients/LootDen-0.37.0.apk", &admin.h()).await.json(),
        json!({ "ok": true })
    );
    assert_eq!(
        t.get("/api/clients", &sam.h()).await.json().as_array().unwrap().len(),
        2
    );

    assert_eq!(
        t.post("/api/clients/github", &admin.h(), json!({ "repo": "not a repo" }))
            .await
            .code(),
        400
    );
    assert_eq!(
        t.get("/api/clients/github", &admin.h()).await.json(),
        Value::Null,
        "no fetch since the start"
    );
    assert_eq!(t.get("/api/clients/source", &sam.h()).await.json(), Value::Null);
}
