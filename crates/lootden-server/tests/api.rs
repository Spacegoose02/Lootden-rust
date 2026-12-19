use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::{AppState, app, db, demo};
use lootden_shared::{ControllerSupport, GameDetail, GameSummary, Health};
use rusqlite::{Connection, params};
use tower::ServiceExt;

async fn get(conn: Connection, uri: &str) -> (StatusCode, serde_json::Value) {
    let res = app(AppState::new(conn), None)
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[test]
fn migrations_run_once_and_reopen_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("nested").join("lootden.db");
    let conn = db::open(&file).unwrap();
    assert_eq!(db::schema_version(&conn).unwrap() as usize, db::MIGRATIONS.len());
    conn.execute("INSERT INTO games (id, source, added_at) VALUES ('a', 'A', 'now')", [])
        .unwrap();
    drop(conn);
    let conn = db::open(&file).unwrap();
    let n: i64 = conn.query_row("SELECT count(*) FROM games", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1, "reopening must not re-run migrations");
    // Columns added by later migrations are there.
    conn.query_row("SELECT setup_override, version_override FROM games", [], |_| Ok(()))
        .unwrap();
}

#[tokio::test]
async fn health_reports_the_schema_version() {
    let (status, body) = get(db::open_in_memory().unwrap(), "/api/health").await;
    assert_eq!(status, StatusCode::OK);
    let h: Health = serde_json::from_value(body).unwrap();
    assert_eq!(h.status, "ok");
    assert_eq!(h.api_version, 1);
    assert_eq!(h.schema_version as usize, db::MIGRATIONS.len());
}

#[tokio::test]
async fn games_lists_the_library_by_title() {
    let conn = db::open_in_memory().unwrap();
    demo::seed(&conn).unwrap();
    // Removed games are left out; an admin's overrides win over metadata.
    conn.execute("UPDATE games SET removed_at = 'now' WHERE id = 'demo-portal2'", [])
        .unwrap();
    conn.execute(
        "UPDATE games SET title_override = 'Aaa First', kid_safe_override = 1, controller_override = 'none' WHERE id = 'demo-hades'",
        [],
    )
    .unwrap();

    let (status, body) = get(conn, "/api/games").await;
    assert_eq!(status, StatusCode::OK);
    let games: Vec<GameSummary> = serde_json::from_value(body).unwrap();
    assert_eq!(games.len(), 8);
    assert!(games.iter().all(|g| g.id != "demo-portal2"));

    let first = &games[0];
    assert_eq!(first.title, "Aaa First");
    assert_eq!(first.kid_safe, Some(true));
    assert_eq!(first.controller_support, Some(ControllerSupport::None));
    assert_eq!(first.release_year, Some(2020));
    assert_eq!(first.genres[0], "Role-playing (RPG)");

    let unmatched = games.iter().find(|g| g.id == "demo-unmatched").unwrap();
    assert_eq!(unmatched.title, "Mystery Cart");
    assert_eq!(unmatched.platform, "snes");
    assert_eq!(unmatched.cover_url, None);
}

#[tokio::test]
async fn a_game_has_its_details() {
    let conn = db::open_in_memory().unwrap();
    demo::seed(&conn).unwrap();
    conn.execute(
        "UPDATE metadata SET age_ratings = ?2, screenshots = 'not json' WHERE game_id = ?1",
        params!["demo-celeste", r#"[{"organization":"ESRB","rating":"E10+"}]"#],
    )
    .unwrap();
    let (status, body) = get(conn, "/api/games/demo-celeste").await;
    assert_eq!(status, StatusCode::OK);
    let g: GameDetail = serde_json::from_value(body).unwrap();
    assert_eq!(g.summary.title, "Celeste");
    assert_eq!(g.age_ratings[0].rating, "E10+");
    assert!(g.screenshots.is_empty(), "bad JSON in a column reads as empty");
    assert!(g.background_url.unwrap().ends_with("library_hero.jpg"));
}

#[tokio::test]
async fn unknown_games_and_routes_are_404_json() {
    let (status, body) = get(db::open_in_memory().unwrap(), "/api/games/nope").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "game not found");
    let (status, _) = get(db::open_in_memory().unwrap(), "/api/nothing/here").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
