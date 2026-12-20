//! Truck game mods and the truck mod list, ported from the TS server's test/truckmods.test.ts
//! and test/truckmodlist.test.ts.

mod harness;

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use harness::{Options, TestApp, make_library};
use lootden_server::metadata::http::{BoxFuture, Fetch, Req, Resp};
use lootden_shared::Role;
use serde_json::{Value, json};

#[tokio::test]
async fn keeps_mods_for_every_pc_replaces_updates_and_lets_only_their_owner_or_an_admin_delete_them() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(root.path(), Options::default()).await;
    let alice = app.person("alice", Role::User).await;
    let bob = app.person("bob", Role::User).await;
    let admin = app.person("boss", Role::Admin).await;
    let kid = app.kid("kiddo").await;
    let upload = |who: &str, qs: &str, body: &str| {
        app.req(Method::POST, &format!("/api/truck-mods?{qs}"))
            .auth(who)
            .bytes("application/octet-stream", body.as_bytes().to_vec())
            .send()
    };

    let first = upload(
        &alice,
        "game=ats&name=w900.scs&source=https%3A%2F%2Ftruckymods.io%2Fats%2Fw900&version=2.4&compat=1.53.*,bogus",
        "w900 v1",
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text());
    let m = first.json();
    assert_eq!(m["title"], "w900");
    assert_eq!(m["sizeBytes"], 7);
    assert_eq!(m["sourceUrl"], "https://truckymods.io/ats/w900");
    assert_eq!(m["canDelete"], true);
    assert_eq!(m["modVersion"], "2.4");
    assert_eq!(m["compatibleVersions"], json!(["1.53.*"]));
    let id = &m["id"];

    // Everyone sees it; only for its own game.
    let list = app.get("/api/truck-mods?game=ats", &bob).await.json();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["addedBy"], "Alice");
    assert_eq!(list[0]["canDelete"], false);
    assert_eq!(app.get("/api/truck-mods?game=ets2", &bob).await.json(), json!([]));
    assert_eq!(
        app.get("/api/truck-mods?game=portal", &bob).await.status,
        StatusCode::BAD_REQUEST
    );

    let file = app.get(&format!("/api/truck-mods/{id}/file"), &bob).await;
    assert_eq!(file.text(), "w900 v1");
    assert!(file.header("content-disposition").unwrap().contains("w900.scs"));

    // The same file name again is a newer version of the same mod.
    let again = upload(&bob, "game=ats&name=W900.scs&title=Kenworth%20W900", "w900 v2!")
        .await
        .json();
    assert_eq!(again["id"], *id);
    assert_eq!(again["title"], "Kenworth W900");
    assert_eq!(
        app.get(&format!("/api/truck-mods/{id}/file"), &alice).await.text(),
        "w900 v2!"
    );
    assert_eq!(
        app.get("/api/truck-mods?game=ats", &alice)
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Not mods, empty files and kid profiles are turned away.
    assert_eq!(
        upload(&alice, "game=ats&name=setup.exe", "exe").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        upload(&alice, "game=ats&name=empty.scs", "").await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        upload(&kid, "game=ats&name=x.scs", "x").await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/truck-mods?game=ats", &kid).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        app.get("/api/truck-mods?game=ats", "").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Bob didn't add it (he only updated it), so he can't delete or rename it; Alice and admins can.
    let url = |id: &Value| format!("/api/truck-mods/{id}");
    let delete = |who: &str, id: &Value| app.req(Method::DELETE, &url(id)).auth(who).send();
    let rename = |who: &str, title: &str| {
        app.req(Method::PATCH, &url(id))
            .auth(who)
            .json(json!({"title": title}))
            .send()
    };
    assert_eq!(delete(&bob, id).await.status, StatusCode::NOT_FOUND);
    assert_eq!(rename(&bob, "Mine").await.status, StatusCode::NOT_FOUND);
    assert_eq!(rename(&alice, "W900 classic").await.json()["title"], "W900 classic");
    let other = upload(&bob, "game=ets2&name=promods.zip", "zip").await.json();
    assert_eq!(delete(&admin, &other["id"]).await.status, StatusCode::OK);
    assert_eq!(delete(&alice, id).await.status, StatusCode::OK);
    assert_eq!(
        app.get(&format!("/api/truck-mods/{id}/file"), &alice).await.status,
        StatusCode::NOT_FOUND
    );
}

/// Steam's GetPublishedFileDetails: 2618624602 is gone (result 9), 3370862855 is there.
struct Steam;

impl Fetch for Steam {
    fn fetch(&self, req: Req) -> BoxFuture<'_, Result<Resp, String>> {
        let r = if req.url.contains("GetPublishedFileDetails") {
            let body = String::from_utf8(req.body.clone().unwrap_or_default()).unwrap();
            let details: Vec<Value> = body
                .split('&')
                .filter(|kv| kv.starts_with("publishedfileids"))
                .map(|kv| kv.split_once('=').unwrap().1)
                .map(|id| {
                    if id == "3370862855" {
                        json!({"publishedfileid": id, "result": 1, "title": "Realistic Brutal Graphics And Weather",
                            "consumer_app_id": 270880, "time_updated": 1790000000, "file_size": "100"})
                    } else {
                        json!({"publishedfileid": id, "result": 9})
                    }
                })
                .collect();
            Ok(Resp {
                status: 200,
                headers: vec![],
                body: json!({"response": {"publishedfiledetails": details}})
                    .to_string()
                    .into_bytes(),
            })
        } else {
            Err("offline".into())
        };
        Box::pin(async move { r })
    }

    fn rate_limited(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn merges_the_mod_folder_a_pasted_sheet_and_workshop_items_into_one_list() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(
        root.path(),
        Options {
            fetch: Some(Arc::new(Steam)),
            ..Default::default()
        },
    )
    .await;
    let me = app.person("goose", Role::User).await;
    let kid = app.kid("kiddo").await;
    let send = |method: Method, url: &str, body: Value| app.req(method, url).auth(&me).json(body).send();

    // From the PC: files grouped into mods.
    let pc = send(
        Method::POST,
        "/api/truck-mod-list/import",
        json!({"game": "ats", "mods": [
            {"name": "Coast to Coast v2.22.58.0", "files": ["Coast_to_Coast_v2.22.58.0.scs"], "modVersion": "2.22.58"},
            {"name": "Reforma 2 9 7 158", "files": ["Reforma_2_9_7_158.scs"]},
        ]}),
    )
    .await;
    assert_eq!(pc.status, StatusCode::OK, "{}", pc.text());
    assert_eq!(pc.json()["added"], 2);

    // Then the sheet: same mods by name get the links; new ones are added.
    let sheet = send(
        Method::POST,
        "/api/truck-mod-list/import",
        json!({"game": "ats", "mods": [
            {"name": "Coast to Coast", "sourceUrl": "https://forum.scssoft.com/viewtopic.php?t=202317", "gameVersion": "1.46", "category": "Maps"},
            {"name": "Reforma Mod", "sourceUrl": "https://reformaats.dudaone.com/downloads", "category": "Maps"},
            {"name": "Island Map", "sourceUrl": "https://truckymods.io/american-truck-simulator/maps/island-map", "gameVersion": "1.43"},
        ]}),
    )
    .await
    .json();
    assert_eq!((sheet["added"].clone(), sheet["updated"].clone()), (json!(1), json!(2)));
    let mods = sheet["mods"].as_array().unwrap();
    let c2c = mods
        .iter()
        .find(|m| {
            m["files"]
                .as_array()
                .unwrap()
                .contains(&json!("Coast_to_Coast_v2.22.58.0.scs"))
        })
        .unwrap();
    assert_eq!(c2c["name"], "Coast to Coast");
    assert_eq!(c2c["sourceUrl"], "https://forum.scssoft.com/viewtopic.php?t=202317");
    assert_eq!(c2c["modVersion"], "2.22.58");
    assert_eq!(c2c["gameVersion"], "1.46");

    // Workshop subscriptions: titles from Steam; a removed item is marked dead.
    let ws = send(
        Method::POST,
        "/api/truck-mod-list/workshop",
        json!({"game": "ats", "ids": ["2618624602", "3370862855"]}),
    )
    .await;
    assert_eq!(ws.status, StatusCode::OK, "{}", ws.text());
    let ws = ws.json();
    let by_id = |id: &str| {
        ws["mods"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["workshopId"] == id)
            .unwrap()
            .clone()
    };
    let rbgw = by_id("3370862855");
    assert_eq!(rbgw["name"], "Realistic Brutal Graphics And Weather");
    assert_eq!(rbgw["check"]["status"], "live");
    assert_eq!(
        rbgw["sourceUrl"],
        "https://steamcommunity.com/sharedfiles/filedetails/?id=3370862855"
    );
    assert_eq!(by_id("2618624602")["check"]["status"], "dead");

    // A check from the desktop app is kept; a new link clears it.
    let island = mods.iter().find(|m| m["name"] == "Island Map").unwrap();
    let url = format!("/api/truck-mod-list/{}", island["id"]);
    let checked = send(
        Method::PATCH,
        &url,
        json!({"check": {"status": "live", "checkedAt": "2026-11-01T00:00:00Z", "latestVersion": "0.2.1",
            "latestGameVersion": "1.43", "note": "x".repeat(500)}}),
    )
    .await
    .json();
    assert_eq!(checked["check"]["latestGameVersion"], "1.43");
    assert_eq!(checked["check"]["checkedAt"], "2026-11-01T00:00:00.000Z");
    assert_eq!(checked["check"]["note"].as_str().unwrap().len(), 300);
    let bogus = send(Method::PATCH, &url, json!({"sourceUrl": "not a link"})).await;
    assert_eq!(bogus.status, StatusCode::BAD_REQUEST);
    let relinked = send(
        Method::PATCH,
        &url,
        json!({"sourceUrl": "https://example.com/island", "retired": true}),
    )
    .await
    .json();
    assert_eq!(relinked["check"], Value::Null);
    assert_eq!(relinked["retired"], true);

    // Load orders, by name, for every PC.
    let saved = send(
        Method::PUT,
        "/api/truck-load-orders",
        json!({"game": "ats", "name": "Main", "mods": [
            {"package": "Coast_to_Coast_v2.22.58.0", "name": "Coast to Coast"}, {"package": "", "name": "Reforma Mod"}]}),
    )
    .await;
    assert_eq!(saved.status, StatusCode::OK);
    let again = send(
        Method::PUT,
        "/api/truck-load-orders",
        json!({"game": "ats", "name": "main", "mods": [{"package": "x", "name": "X"}]}),
    )
    .await
    .json();
    assert_eq!(again["id"], saved.json()["id"]);
    let orders = app.get("/api/truck-load-orders?game=ats", &me).await.json();
    assert_eq!(orders.as_array().unwrap().len(), 1);
    assert_eq!(orders[0]["updatedBy"], "Goose");
    let empty = send(
        Method::PUT,
        "/api/truck-load-orders",
        json!({"game": "ats", "name": "Empty", "mods": []}),
    )
    .await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST);
    let gone = send(
        Method::DELETE,
        &format!("/api/truck-load-orders/{}", saved.json()["id"]),
        json!({}),
    )
    .await;
    assert_eq!(gone.status, StatusCode::OK);

    // Kid profiles stay out; the list is per game.
    assert_eq!(
        app.get("/api/truck-mod-list?game=ats", &kid).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(app.get("/api/truck-mod-list?game=ets2", &me).await.json(), json!([]));
    assert_eq!(send(Method::DELETE, &url, json!({})).await.status, StatusCode::OK);
    assert_eq!(
        app.get("/api/truck-mod-list?game=ats", &me)
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        4
    );
}
