//! A handful of demo games for trying the apps without a real library.

use rusqlite::{Connection, params};

/// (id, source, name, steam app id, genres, release date, rating, controller support)
type DemoGame = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    f64,
    &'static str,
);

const GAMES: &[DemoGame] = &[
    (
        "demo-celeste",
        "Celeste",
        "Celeste",
        "504230",
        r#"["Platform","Indie"]"#,
        "2018-01-25",
        92.0,
        "full",
    ),
    (
        "demo-hades",
        "Hades",
        "Hades",
        "1145360",
        r#"["Role-playing (RPG)","Hack and slash"]"#,
        "2020-09-17",
        93.0,
        "full",
    ),
    (
        "demo-hollow-knight",
        "Hollow Knight",
        "Hollow Knight",
        "367520",
        r#"["Platform","Adventure"]"#,
        "2017-02-24",
        90.0,
        "full",
    ),
    (
        "demo-stardew",
        "Stardew Valley",
        "Stardew Valley",
        "413150",
        r#"["Simulator","Role-playing (RPG)"]"#,
        "2016-02-26",
        89.0,
        "full",
    ),
    (
        "demo-terraria",
        "Terraria",
        "Terraria",
        "105600",
        r#"["Adventure","Platform"]"#,
        "2011-05-16",
        85.0,
        "partial",
    ),
    (
        "demo-portal2",
        "Portal 2",
        "Portal 2",
        "620",
        r#"["Puzzle","Shooter"]"#,
        "2011-04-18",
        95.0,
        "full",
    ),
    (
        "demo-slay",
        "Slay the Spire",
        "Slay the Spire",
        "646570",
        r#"["Card & Board Game","Strategy"]"#,
        "2019-01-23",
        89.0,
        "full",
    ),
    (
        "demo-bg3",
        "Baldurs.Gate.3",
        "Baldur's Gate 3",
        "1086940",
        r#"["Role-playing (RPG)","Strategy"]"#,
        "2023-08-03",
        96.0,
        "full",
    ),
];

/// Fills an empty library with the demo games; does nothing when it has games already.
pub fn seed(conn: &Connection) -> rusqlite::Result<usize> {
    let have: i64 = conn.query_row("SELECT count(*) FROM games", [], |r| r.get(0))?;
    if have > 0 {
        return Ok(0);
    }
    let now = "2026-12-19T00:00:00.000Z";
    for (id, source, name, app, genres, date, rating, pad) in GAMES {
        conn.execute(
            "INSERT INTO games (id, source, added_at) VALUES (?1, ?2, ?3)",
            params![id, source, now],
        )?;
        let cover = format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/library_600x900.jpg");
        let hero = format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/library_hero.jpg");
        conn.execute(
            "INSERT INTO metadata (game_id, provider, provider_id, name, summary, cover_url, screenshots, genres,
                                   release_date, rating, controller_support, steam_app_id, fetched_at)
             VALUES (?1, 'steam', ?2, ?3, ?4, ?5, '[]', ?6, ?7, ?8, ?9, ?2, ?10)",
            params![
                id,
                app,
                name,
                format!("{name} is a demo entry for trying LootDen."),
                cover,
                genres,
                date,
                rating,
                pad,
                now
            ],
        )?;
        conn.execute(
            "UPDATE games SET background_override = ?2 WHERE id = ?1",
            params![id, hero],
        )?;
    }
    // One game without metadata, to show the fallback title and placeholder cover.
    conn.execute(
        "INSERT INTO games (id, source, added_at) VALUES ('demo-unmatched', 'Emulation/snes/Mystery_Cart.sfc', ?1)",
        params![now],
    )?;
    Ok(GAMES.len() + 1)
}
