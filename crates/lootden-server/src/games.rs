//! Library games, read from the `games` and `metadata` tables.

use lootden_shared::{AgeRating, ControllerSupport, GameDetail, GameSummary};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::de::DeserializeOwned;

const SELECT: &str = "
    SELECT g.id, g.source, g.added_at, g.title_override, g.kid_safe_override,
           g.controller_override, g.cover_override, g.background_override,
           m.name, m.summary, m.cover_url, m.genres, m.release_date, m.rating,
           m.controller_support, m.screenshots, m.themes, m.game_modes,
           m.age_ratings, m.steam_app_id
    FROM games g LEFT JOIN metadata m ON m.game_id = g.id
    WHERE g.removed_at IS NULL";

/// Every game in the library (not removed), by title.
pub fn list(conn: &Connection) -> rusqlite::Result<Vec<GameSummary>> {
    let mut stmt = conn.prepare_cached(SELECT)?;
    let mut games = stmt
        .query_map([], |r| Ok(detail(r)?.summary))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    games.sort_by_cached_key(|g| g.title.to_lowercase());
    Ok(games)
}

/// One game with its details; None when there is no such game in the library.
pub fn get(conn: &Connection, id: &str) -> rusqlite::Result<Option<GameDetail>> {
    conn.prepare_cached(&format!("{SELECT} AND g.id = ?1"))?
        .query_row(params![id], detail)
        .optional()
}

fn detail(r: &Row) -> rusqlite::Result<GameDetail> {
    let id: String = r.get("id")?;
    let source: String = r.get("source")?;
    let title = r
        .get::<_, Option<String>>("title_override")?
        .or(r.get::<_, Option<String>>("name")?)
        .unwrap_or_else(|| title_from_source(&source));
    let release_date: Option<String> = r.get("release_date")?;
    let controller = r
        .get::<_, Option<String>>("controller_override")?
        .or(r.get("controller_support")?)
        .and_then(|s| ControllerSupport::parse(&s));
    let cover = art(&id, "cover", r.get("cover_override")?).or(r.get("cover_url")?);
    let background = art(&id, "background", r.get("background_override")?);
    Ok(GameDetail {
        summary: GameSummary {
            platform: platform_of(&source),
            title,
            added_at: r.get("added_at")?,
            cover_url: cover,
            genres: json_list(r.get("genres")?),
            release_year: release_date.as_deref().and_then(year_of),
            rating: r.get("rating")?,
            controller_support: controller,
            kid_safe: r.get::<_, Option<i64>>("kid_safe_override")?.map(|v| v != 0),
            id,
            source,
        },
        description: r.get("summary")?,
        background_url: background,
        screenshots: json_list(r.get("screenshots")?),
        themes: json_list(r.get("themes")?),
        game_modes: json_list(r.get("game_modes")?),
        release_date,
        age_ratings: json_list::<AgeRating>(r.get("age_ratings")?),
        steam_app_id: r.get("steam_app_id")?,
    })
}

/// An admin's artwork choice: a URL as is; an upload is served by the server (a later phase).
fn art(id: &str, kind: &str, choice: Option<String>) -> Option<String> {
    let choice = choice?;
    if choice.starts_with("upload:") {
        Some(format!("/api/games/{id}/{kind}"))
    } else {
        Some(choice)
    }
}

fn json_list<T: DeserializeOwned>(text: Option<String>) -> Vec<T> {
    text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn year_of(date: &str) -> Option<i32> {
    date.get(..4)?.parse().ok()
}

/// "pc", or the system from Emulation/<platform>/...
fn platform_of(source: &str) -> String {
    let mut parts = source.split('/');
    match (parts.next(), parts.next()) {
        (Some("Emulation"), Some(p)) if !p.is_empty() => p.to_lowercase(),
        _ => "pc".into(),
    }
}

/// A readable title for a game with no metadata yet: its file or folder name.
fn title_from_source(source: &str) -> String {
    let name = source.rsplit('/').next().unwrap_or(source);
    let stem = match name.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty() && (1..=4).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => name,
    };
    stem.replace(['_', '.'], " ").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_comes_from_the_emulation_folder() {
        assert_eq!(platform_of("Emulation/PS1/Crash.chd"), "ps1");
        assert_eq!(platform_of("Celeste"), "pc");
        assert_eq!(platform_of("Emulation"), "pc");
    }

    #[test]
    fn titles_fall_back_to_the_file_name() {
        assert_eq!(title_from_source("Emulation/snes/Super_Game.sfc"), "Super Game");
        assert_eq!(title_from_source("Hollow Knight"), "Hollow Knight");
        assert_eq!(title_from_source("Game.v1.2.zip"), "Game v1 2");
    }

    #[test]
    fn uploaded_art_is_served_by_the_server() {
        assert_eq!(
            art("g1", "cover", Some("upload:123".into())).as_deref(),
            Some("/api/games/g1/cover")
        );
        assert_eq!(
            art("g1", "cover", Some("https://x/y.jpg".into())).as_deref(),
            Some("https://x/y.jpg")
        );
        assert_eq!(art("g1", "cover", None), None);
    }
}
