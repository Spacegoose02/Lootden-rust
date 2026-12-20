//! Stardew Valley mods, ported from the TS server's test/stardewmods.test.ts (the manifest and
//! version parts are unit tests in lootden-shared).

mod harness;

use axum::http::{Method, StatusCode};
use harness::{Options, TestApp, make_library, make_zip};
use lootden_server::stardewmods::{read_stardew_zip, safe_folder_name};
use lootden_shared::Role;
use serde_json::{Value, json};

fn manifest(id: &str, name: &str, version: &str, extra: Value) -> String {
    let mut o = json!({"Name": name, "Author": "Someone", "Version": version, "UniqueID": id});
    if let Value::Object(e) = extra {
        o.as_object_mut().unwrap().extend(e);
    }
    o.to_string()
}

#[test]
fn finds_the_mods_in_a_zip_and_the_folder_it_goes_into() {
    let dir = tempfile::tempdir().unwrap();
    let one = dir.path().join("one.zip");
    let lookup = manifest("Pathoschild.LookupAnything", "Lookup Anything", "1.40.0", json!({}));
    std::fs::write(
        &one,
        make_zip(&[
            ("Lookup Anything/manifest.json", &lookup),
            ("Lookup Anything/LookupAnything.dll", "dll"),
            ("Lookup Anything/i18n/de.json", "{}"),
        ]),
    )
    .unwrap();
    let (folder, mods) = read_stardew_zip(&one, "Lookup Anything 1.40.0-541-1-40-0-1700000000.zip").unwrap();
    assert_eq!(folder, "Lookup Anything");
    assert_eq!(
        mods.iter().map(|m| m.unique_id.as_str()).collect::<Vec<_>>(),
        ["Pathoschild.LookupAnything"]
    );

    // A mod with its content pack in one zip; a manifest deeper inside a mod isn't a mod.
    let two = dir.path().join("two.zip");
    let (x, cp, nope) = (
        manifest("X.Mod", "X", "1.0.0", json!({})),
        manifest(
            "X.CP",
            "[CP] X",
            "1.0.0",
            json!({"ContentPackFor": {"UniqueID": "Pathoschild.ContentPatcher"}}),
        ),
        manifest("Not.A.Mod", "Nope", "1.0.0", json!({})),
    );
    std::fs::write(
        &two,
        make_zip(&[
            ("Pack/Mod/manifest.json", &x),
            ("Pack/[CP] X/manifest.json", &cp),
            ("Pack/Mod/assets/manifest.json", &nope),
            ("__MACOSX/Pack/._manifest.json", "junk"),
        ]),
    )
    .unwrap();
    let (folder, mods) = read_stardew_zip(&two, "pack.zip").unwrap();
    assert_eq!(folder, "Pack");
    let mut ids: Vec<&str> = mods.iter().map(|m| m.unique_id.as_str()).collect();
    ids.sort();
    assert_eq!(ids, ["X.CP", "X.Mod"]);

    // Loose files: a folder named after the zip.
    let three = dir.path().join("three.zip");
    let loose = manifest("Loose.Mod", "Loose", "1.0.0", json!({}));
    std::fs::write(&three, make_zip(&[("manifest.json", &loose)])).unwrap();
    assert_eq!(
        read_stardew_zip(&three, "Loose Mod-123-1-0-0.zip").unwrap().0,
        "Loose Mod"
    );

    let none = dir.path().join("none.zip");
    std::fs::write(&none, make_zip(&[("readme.txt", "hi")])).unwrap();
    assert!(
        read_stardew_zip(&none, "none.zip")
            .unwrap_err()
            .contains("no SMAPI mod")
    );
    assert_eq!(safe_folder_name("..\\.hidden: mod?"), "hidden mod");
}

#[tokio::test]
async fn keeps_one_set_for_every_pc() {
    let root = tempfile::tempdir().unwrap();
    make_library(root.path());
    let app = TestApp::new(root.path(), Options::default()).await;
    let admin = app.person("boss", Role::Admin).await;
    let wife = app.person("wife", Role::User).await;
    let kid = app.kid("kiddo").await;
    let upload = |who: &str, qs: &str, body: Vec<u8>| {
        app.req(Method::POST, &format!("/api/stardew-mods?{qs}"))
            .auth(who)
            .bytes("application/octet-stream", body)
            .send()
    };
    let cp = |v: &str| {
        let m = manifest("Pathoschild.ContentPatcher", "Content Patcher", v, json!({}));
        make_zip(&[
            ("ContentPatcher/manifest.json", &m),
            ("ContentPatcher/ContentPatcher.dll", &format!("dll {v}")),
        ])
    };
    let patch = |who: &str, id: &Value, body: Value| {
        app.req(Method::PATCH, &format!("/api/stardew-mods/{id}"))
            .auth(who)
            .json(body)
            .send()
    };
    let delete = |who: &str, url: String| app.req(Method::DELETE, &url).auth(who).send();

    let first = upload(
        &admin,
        "name=ContentPatcher-1915-2-0-0.zip&source=https%3A%2F%2Fwww.nexusmods.com%2Fstardewvalley%2Fmods%2F1915",
        cp("2.0.0"),
    )
    .await;
    assert_eq!(first.status, StatusCode::OK, "{}", first.text());
    let m = first.json();
    assert_eq!(m["title"], "Content Patcher");
    assert_eq!(m["folder"], "ContentPatcher");
    assert_eq!(m["enabled"], true, "an admin's mod is on at once");
    assert_eq!(m["sourceUrl"], "https://www.nexusmods.com/stardewvalley/mods/1915");

    // Someone else's mod waits for an admin, and needs something the set doesn't have on.
    let flowers = manifest(
        "Wife.Flowers",
        "[CP] Flowers",
        "1.0.0",
        json!({"ContentPackFor": {"UniqueID": "Pathoschild.ContentPatcher", "MinimumVersion": "2.1.0"}}),
    );
    let pack = upload(
        &wife,
        "name=Flowers.zip",
        make_zip(&[("[CP] Flowers/manifest.json", &flowers)]),
    )
    .await
    .json();
    assert_eq!(pack["enabled"], false);
    assert_eq!(pack["folder"], "[CP] Flowers");
    assert_eq!(
        patch(&wife, &pack["id"], json!({"enabled": true})).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        patch(&admin, &pack["id"], json!({"enabled": true})).await.json()["enabled"],
        true
    );
    let set = app.get("/api/stardew-mods", &wife).await.json();
    assert_eq!(set["mods"].as_array().unwrap().len(), 2);
    let problems: Vec<String> = set["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| format!("{}:{}", p["needs"].as_str().unwrap(), p["kind"].as_str().unwrap()))
        .collect();
    assert_eq!(problems, ["Pathoschild.ContentPatcher:too-old"]);

    // A newer zip of a mod in the set replaces it, keeping it on.
    let updated = upload(&wife, "name=ContentPatcher-1915-2-1-0.zip", cp("2.1.0"))
        .await
        .json();
    assert_eq!(updated["id"], m["id"]);
    assert_eq!(updated["enabled"], true);
    assert_eq!(updated["mods"][0]["version"], "2.1.0");
    let file = app.get(&format!("/api/stardew-mods/{}/file", m["id"]), &wife).await;
    assert_eq!(file.body, cp("2.1.0"));
    assert_eq!(file.header("content-type"), Some("application/zip"));
    assert_eq!(app.get("/api/stardew-mods", &wife).await.json()["problems"], json!([]));

    // PCs report their Mods folder; the page shows where they differ.
    let report = |who: &str, device: &str, mods: Value| {
        app.req(Method::PUT, "/api/stardew-mods/report")
            .auth(who)
            .json(json!({"device": device, "mods": mods}))
            .send()
    };
    let his = json!([
        {"uniqueId": "Pathoschild.ContentPatcher", "name": "Content Patcher", "version": "2.1.0"},
        {"uniqueId": "Wife.Flowers", "name": "[CP] Flowers", "version": "1.0.0"},
    ]);
    assert_eq!(report(&admin, "DESKTOP-HIS", his).await.status, StatusCode::OK);
    let hers = json!([{"uniqueId": "Pathoschild.ContentPatcher", "name": "Content Patcher", "version": "2.0.0"}]);
    assert_eq!(report(&wife, "DESKTOP-HERS", hers).await.status, StatusCode::OK);
    let set = app.get("/api/stardew-mods", &admin).await.json();
    let pcs: Vec<(String, Vec<String>)> = set["pcs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let mut states: Vec<String> = p["differences"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["state"].as_str().unwrap().to_string())
                .collect();
            states.sort();
            (p["device"].as_str().unwrap().to_string(), states)
        })
        .collect();
    assert!(pcs.contains(&("DESKTOP-HIS".into(), vec![])));
    assert!(pcs.contains(&("DESKTOP-HERS".into(), vec!["missing".into(), "outdated".into()])));
    let hers = set["pcs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["device"] == "DESKTOP-HERS")
        .unwrap();
    assert_eq!(hers["user"], "Wife");

    // Not zips, zips without a mod, and kid profiles are turned away.
    assert_eq!(
        upload(&wife, "name=mod.7z", b"7z".to_vec()).await.status,
        StatusCode::BAD_REQUEST
    );
    let readme = make_zip(&[("readme.txt", "x")]);
    assert_eq!(
        upload(&wife, "name=readme.zip", readme).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        upload(&kid, "name=x.zip", cp("1.0.0")).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(app.get("/api/stardew-mods", &kid).await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get("/api/stardew-mods", "").await.status, StatusCode::UNAUTHORIZED);

    // Only who added a mod, or an admin, deletes it.
    let url = |id: &Value| format!("/api/stardew-mods/{id}");
    assert_eq!(delete(&wife, url(&m["id"])).await.status, StatusCode::NOT_FOUND);
    assert_eq!(
        patch(&wife, &pack["id"], json!({"title": "Pretty flowers"}))
            .await
            .json()["title"],
        "Pretty flowers"
    );
    assert_eq!(delete(&wife, url(&pack["id"])).await.status, StatusCode::OK);
    assert_eq!(delete(&admin, url(&m["id"])).await.status, StatusCode::OK);
    assert_eq!(app.get("/api/stardew-mods", &admin).await.json()["mods"], json!([]));
    let pc = "/api/stardew-mods/pcs/DESKTOP-HERS".to_string();
    assert_eq!(delete(&wife, pc.clone()).await.status, StatusCode::FORBIDDEN);
    assert_eq!(delete(&admin, pc).await.status, StatusCode::OK);
}
