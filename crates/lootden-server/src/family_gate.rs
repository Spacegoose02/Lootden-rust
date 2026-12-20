//! Whether a person may start a game now: play time limits, bedtime and earned-game locks.
//!
//! The family features (workstream B) own the rules; this is the one place other routes ask, so
//! in-browser play (`GET /api/games/{id}/play`) counts limits the way the TS route does with
//! `ctx.family.allowance` and `ctx.family.gameLock`. Until the family module lands, everyone may play.

use rusqlite::Connection;

/// Why `user_id` can't play `game_id` now, in words for them; None when they may.
pub fn play_block(_conn: &Connection, _user_id: i64, _game_id: &str) -> Option<String> {
    None
}
