//! The family screenshot wall: ported from the TS server's test/screenshots.test.ts.

mod family_support;

use family_support::{Person, SVC, T, make_app};
use lootden_server::http::uri_component;
use lootden_shared::Role;
use lootden_shared::presence::image_kind;
use serde_json::{Value, json};

fn png() -> Vec<u8> {
    let hex = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000d4944415478da63f8ffff3f0005fe02fea7d6a4b40000000049454e44ae426082";
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

async fn post(t: &T, who: &Person, query: &str, body: Vec<u8>) -> family_support::Res {
    t.post_bytes(&format!("/api/screenshots?{query}"), &who.h(), "image/png", body)
        .await
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn shares_pictures_with_the_family_kid_safe_for_kids_with_reactions() {
    let t = make_app(None).await;
    let dad = t.person("dad", Role::Admin, false).await;
    let kid = t.person("kai", Role::User, true).await;
    let games = t.get("/api/games", SVC).await.json();
    let (safe, grown) = (games[0].clone(), games[1].clone());
    let id = |g: &Value| uri_component(g["id"].as_str().unwrap());
    let r = t
        .patch(
            &format!("/api/games/{}", id(&safe)),
            &dad.h(),
            json!({ "kidSafe": true }),
        )
        .await;
    assert_eq!(r.code(), 200, "{}", r.text);
    t.patch(
        &format!("/api/games/{}", id(&grown)),
        &dad.h(),
        json!({ "kidSafe": false }),
    )
    .await;

    assert_eq!(post(&t, &dad, "", b"not a picture".to_vec()).await.code(), 400);
    let json_body = t.post("/api/screenshots", &dad.h(), json!({})).await;
    assert_eq!(json_body.code(), 400, "JSON isn't a picture");
    let mine = post(
        &t,
        &dad,
        &format!("gameId={}&caption=Boss%20down!&width=1920&height=1080", id(&grown)),
        png(),
    )
    .await;
    assert_eq!(mine.code(), 200, "{}", mine.text);
    let grown_shot = mine.json();
    assert_eq!(grown_shot["game"]["title"], grown["title"]);
    assert_eq!(grown_shot["game"]["id"], grown["id"]);
    assert_eq!(grown_shot["caption"], "Boss down!");
    assert_eq!(grown_shot["width"], 1920);
    assert_eq!(grown_shot["canDelete"], true);
    let safe_shot = post(&t, &dad, &format!("gameId={}", id(&safe)), png()).await.json();
    let kid_shot = post(&t, &kid, "title=Minecraft", png()).await.json();
    assert_eq!(kid_shot["game"], json!({ "id": null, "title": "Minecraft" }));
    let denied = post(&t, &kid, &format!("gameId={}", id(&grown)), png()).await;
    assert_eq!(denied.code(), 400, "kids can't post from games they can't see");

    let all = t.get("/api/screenshots", &dad.h()).await.json();
    let (g, s, k) = (
        grown_shot["id"].as_i64().unwrap(),
        safe_shot["id"].as_i64().unwrap(),
        kid_shot["id"].as_i64().unwrap(),
    );
    assert_eq!(ids(&all), [k, s, g]);
    let for_kid = t.get("/api/screenshots", &kid.h()).await.json();
    assert_eq!(ids(&for_kid), [k, s], "no grown-up games on a kid's wall");
    assert_eq!(
        ids(&t
            .get(&format!("/api/screenshots?before={k}&limit=1"), &dad.h())
            .await
            .json()),
        [s]
    );
    let (code, _, _) = t.get_bytes(&format!("/api/screenshots/{g}/image"), &kid.h()).await;
    assert_eq!(code, 404);
    let (code, ct, bytes) = t.get_bytes(&format!("/api/screenshots/{s}/image"), &kid.h()).await;
    assert_eq!(code, 200);
    assert_eq!(ct.as_deref(), Some("image/png"));
    assert_eq!(image_kind(&bytes), Some("png"));

    // Reactions toggle.
    let react = |emoji: &str| json!({ "emoji": emoji });
    let url = format!("/api/screenshots/{s}/react");
    assert_eq!(t.post(&url, &kid.h(), react("💩")).await.code(), 400);
    t.post(&url, &kid.h(), react("🔥")).await;
    let reacted = t.post(&url, &dad.h(), react("🔥")).await.json();
    assert_eq!(
        reacted["reactions"],
        json!([{ "emoji": "🔥", "count": 2, "mine": true }])
    );
    let undone = t.post(&url, &dad.h(), react("🔥")).await.json();
    assert_eq!(
        undone["reactions"],
        json!([{ "emoji": "🔥", "count": 1, "mine": false }])
    );

    // The Den Duty wall summary follows the same rules.
    let wall = t.get("/api/family/wall", &kid.h()).await.json();
    assert_eq!(ids(&wall["screenshots"]), [k, s]);
    assert_eq!(wall["screenshots"][0]["by"], "Kai");
    assert_eq!(wall["nextGameNight"], Value::Null);

    // Only the person who took it, or an admin, deletes it.
    assert_eq!(t.delete(&format!("/api/screenshots/{s}"), &kid.h()).await.code(), 404);
    assert_eq!(t.delete(&format!("/api/screenshots/{k}"), &dad.h()).await.code(), 200);
    assert_eq!(ids(&t.get("/api/screenshots", &dad.h()).await.json()).len(), 2);
}
