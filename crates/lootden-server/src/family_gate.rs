//! Whether a person may start a game now: play time limits, bedtime and earned-game locks.
//!
//! The family features own the rules (`family::play_block`); this is the one place other routes
//! ask, so in-browser play (`GET /api/games/{id}/play`) counts limits the way the TS route does
//! with `ctx.family.allowance` and `ctx.family.gameLock`.

use rusqlite::Connection;

/// Why `user_id` can't play `game_id` now, in words for them; None when they may. A database
/// error lets them play rather than locking everyone out.
pub fn play_block(conn: &Connection, user_id: i64, game_id: &str) -> Option<String> {
    crate::family::play_block(conn, user_id, game_id).unwrap_or_else(|e| {
        tracing::warn!("Could not check play time: {e}");
        None
    })
}
