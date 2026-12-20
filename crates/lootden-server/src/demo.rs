//! Demo games for trying the apps without a real library: `lootden-server --demo`.
//!
//! When the games folder is empty (or missing), small stand-in game folders are made in it,
//! and once they are scanned, each gets Steam metadata so covers and genres show.

use std::path::Path;

use rusqlite::{Connection, params};

use crate::scanner::game_id_for;

/// (folder, name, steam app id, genres, release date, rating, controller support)
type DemoGame = (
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
        "Celeste",
        "Celeste",
        "504230",
        r#"["Platform","Indie"]"#,
        "2018-01-25",
        92.0,
        "full",
    ),
    (
        "Hades",
        "Hades",
        "1145360",
        r#"["Role-playing (RPG)","Hack and slash"]"#,
        "2020-09-17",
        93.0,
        "full",
    ),
    (
        "Hollow Knight",
        "Hollow Knight",
        "367520",
        r#"["Platform","Adventure"]"#,
        "2017-02-24",
        90.0,
        "full",
    ),
    (
        "Stardew Valley",
        "Stardew Valley",
        "413150",
        r#"["Simulator","Role-playing (RPG)"]"#,
        "2016-02-26",
        89.0,
        "full",
    ),
    (
        "Terraria",
        "Terraria",
        "105600",
        r#"["Adventure","Platform"]"#,
        "2011-05-16",
        85.0,
        "partial",
    ),
    (
        "Portal 2",
        "Portal 2",
        "620",
        r#"["Puzzle","Shooter"]"#,
        "2011-04-18",
        95.0,
        "full",
    ),
    (
        "Slay the Spire",
        "Slay the Spire",
        "646570",
        r#"["Card & Board Game","Strategy"]"#,
        "2019-01-23",
        89.0,
        "full",
    ),
    (
        "Baldurs.Gate.3",
        "Baldur's Gate 3",
        "1086940",
        r#"["Role-playing (RPG)","Strategy"]"#,
        "2023-08-03",
        96.0,
        "full",
    ),
];

/// One console game without metadata, to show the fallback title and placeholder cover.
const UNMATCHED: &str = "Emulation/snes/Mystery Cart (USA).sfc";

/// Makes the demo game folders when `games_dir` is empty or missing; returns how many it made.
pub fn prepare_folder(games_dir: &Path) -> std::io::Result<usize> {
    if games_dir.exists() && std::fs::read_dir(games_dir)?.next().is_some() {
        return Ok(0);
    }
    for (folder, name, ..) in GAMES {
        let dir = games_dir.join(folder);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{}.exe", name.replace(['\'', ' '], ""))), b"demo")?;
    }
    let rom = games_dir.join(UNMATCHED);
    std::fs::create_dir_all(rom.parent().expect("has a folder"))?;
    std::fs::write(rom, b"demo")?;
    Ok(GAMES.len() + 1)
}

/// Gives the demo games their metadata (once); call after the first scan.
pub fn seed_metadata(conn: &Connection) -> rusqlite::Result<usize> {
    let now = "2026-12-19T00:00:00.000Z";
    let mut added = 0;
    for (folder, name, app, genres, date, rating, pad) in GAMES {
        let id = game_id_for(folder);
        let exists: bool = conn.query_row("SELECT count(*) FROM games WHERE id = ?1", params![id], |r| {
            r.get::<_, i64>(0)
        })? > 0;
        if !exists {
            continue;
        }
        let cover = format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/library_600x900.jpg");
        let hero = format!("https://cdn.cloudflare.steamstatic.com/steam/apps/{app}/library_hero.jpg");
        added += conn.execute(
            "INSERT OR IGNORE INTO metadata (game_id, provider, provider_id, name, summary, cover_url, screenshots, genres,
                                   release_date, rating, controller_support, steam_app_id, fetched_at)
             VALUES (?1, 'steam', ?2, ?3, ?4, ?5, '[]', ?6, ?7, ?8, ?9, ?2, ?10)",
            params![id, app, name, format!("{name} is a demo entry for trying LootDen."), cover, genres, date, rating, pad, now],
        )?;
        conn.execute(
            "UPDATE games SET background_override = ?2 WHERE id = ?1 AND background_override IS NULL",
            params![id, hero],
        )?;
    }
    Ok(added)
}
