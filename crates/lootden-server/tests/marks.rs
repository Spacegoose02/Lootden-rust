//! Favourites, hidden games, tags, custom fields, bulk edits and exporting the library: ported
//! from the TS server's test/organize.test.ts (its marks, export and smart shelf cases).

mod family_support;

use family_support::make_app;
use lootden_shared::Role;
use serde_json::{Value, json};

async fn ids(t: &family_support::T) -> Vec<String> {
    t.get("/api/games", family_support::SVC)
        .await
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn keeps_each_persons_marks_and_edits_many_games_at_once() {
    let t = make_app(None).await;
    let sam = t.person("sam", Role::User, false).await;
    let games = ids(&t).await;
    let (a, b) = (&games[0], &games[1]);
    let one = t
        .patch(
            &format!("/api/me/marks/{a}"),
            &sam.h(),
            json!({ "favourite": true, "tags": ["Co-op", "co-op", " Couch "], "fields": { "Mods installed": "Yes" } }),
        )
        .await;
    assert_eq!(one.code(), 200, "{}", one.text);
    assert_eq!(one.json()["tags"], json!(["Co-op", "Couch"]));
    let bulk = t
        .post(
            "/api/me/marks/bulk",
            &sam.h(),
            json!({ "keys": [a, b, "store:steam:620"], "patch": { "addTags": ["Weekend"], "hidden": false }, "status": "backlog" }),
        )
        .await;
    assert_eq!(bulk.json()["changed"], 3, "{}", bulk.text);
    let marks = t.get("/api/me/marks", &sam.h()).await.json();
    assert_eq!(marks[a]["tags"], json!(["Co-op", "Couch", "Weekend"]));
    assert_eq!(marks[a]["fields"]["Mods installed"], "Yes");
    assert_eq!(marks["store:steam:620"]["tags"], json!(["Weekend"]));
    let tags = t.get("/api/me/tags", &sam.h()).await.json();
    assert_eq!(tags["tags"][0], json!({ "name": "Weekend", "count": 3 }));
    assert_eq!(tags["fields"], json!(["Mods installed"]));
    let journal = t.get(&format!("/api/games/{b}/journal"), &sam.h()).await.json();
    assert_eq!(journal["status"], "backlog");
    // Removing the last mark drops the row.
    t.patch(&format!("/api/me/marks/{b}"), &sam.h(), json!({ "tags": [] }))
        .await;
    assert_eq!(t.get("/api/me/marks", &sam.h()).await.json()[b], Value::Null);
    let bad = t
        .patch("/api/me/marks/..%2Fx", &sam.h(), json!({ "favourite": true }))
        .await;
    assert_eq!(bad.code(), 400);
    assert_eq!(
        t.post("/api/me/marks/bulk", &sam.h(), json!({ "keys": [] }))
            .await
            .code(),
        400
    );
    // Too many custom fields is refused.
    let many: serde_json::Map<String, Value> = (0..31).map(|i| (format!("F{i}"), json!("x"))).collect();
    assert_eq!(
        t.patch(&format!("/api/me/marks/{a}"), &sam.h(), json!({ "fields": many }))
            .await
            .code(),
        400
    );
    // Marks are each person's own.
    let ana = t.person("ana", Role::User, false).await;
    assert_eq!(t.get("/api/me/marks", &ana.h()).await.json(), json!({}));
}

#[tokio::test]
async fn exports_the_library_as_csv_with_custom_fields_safe_for_spreadsheets() {
    let t = make_app(None).await;
    let kim = t.person("kim", Role::User, false).await;
    let list = t.get("/api/games", family_support::SVC).await.json();
    let g = list[0].clone();
    let id = g["id"].as_str().unwrap();
    t.patch(
        &format!("/api/me/marks/{id}"),
        &kim.h(),
        json!({ "tags": ["=cmd"], "fields": { "Platform": "Deck" } }),
    )
    .await;
    let csv = t.get("/api/me/export/library.csv", &kim.h()).await;
    assert_eq!(csv.code(), 200);
    let text = csv.text.trim_start_matches('\u{feff}');
    let lines: Vec<&str> = text.split("\r\n").collect();
    assert!(lines[0].ends_with(",Platform"), "{}", lines[0]);
    let title = g["title"].as_str().unwrap();
    let start = if title.contains(['"', ',']) {
        format!("\"{title}")
    } else {
        title.to_string()
    };
    let row = lines.iter().find(|l| l.starts_with(&start)).unwrap();
    assert!(row.contains("'=cmd"), "a formula-looking tag is defused: {row}");
    assert!(row.ends_with(",Deck"));
    let json = t.get("/api/me/export/library.json", &kim.h()).await.json();
    assert_eq!(json["games"].as_array().unwrap().len(), list.as_array().unwrap().len());
}

#[tokio::test]
async fn smart_shelves_fill_themselves_from_marks_for_the_person_looking() {
    let t = make_app(None).await;
    let lee = t.person("lee", Role::User, false).await;
    let games = ids(&t).await;
    t.patch(
        &format!("/api/me/marks/{}", games[0]),
        &lee.h(),
        json!({ "tags": ["Co-op"] }),
    )
    .await;
    t.patch(
        &format!("/api/me/marks/{}", games[1]),
        &lee.h(),
        json!({ "tags": ["Co-op"], "hidden": true }),
    )
    .await;
    let made = t
        .post(
            "/api/shelves",
            &lee.h(),
            json!({ "name": "Co-op night", "rules": { "tags": ["co-op"] } }),
        )
        .await;
    assert_eq!(made.code(), 200, "{}", made.text);
    assert_eq!(made.json()["rules"], json!({ "tags": ["co-op"] }));
    let made_json = made.json();
    let on: Vec<&str> = made_json["games"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    assert_eq!(on, [games[0].as_str()], "hidden games stay off");
    let shelf = made.json()["id"].as_i64().unwrap();
    // A bulk edit can't put games on a smart shelf either.
    let bulk = t
        .post(
            "/api/me/marks/bulk",
            &lee.h(),
            json!({ "keys": [games[2]], "shelfId": shelf }),
        )
        .await;
    assert_eq!(bulk.code(), 400);
}
