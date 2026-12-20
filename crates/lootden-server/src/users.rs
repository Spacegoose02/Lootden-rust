//! Accounts, API token listings and per-device game tracking: port of
//! packages/server/src/users/repo.ts. Password hashing is slow, so callers hash outside the
//! database lock and pass the hash in (see `AppState::create_user`).

use lootden_shared::{ApiTokenInfo, Role, SsoInfo, User, UserGameState};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::scanner::now;

/// An account with the fields the API never sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub email: Option<String>,
    pub password_hash: Option<String>,
    pub role: Role,
    pub avatar: String,
    pub kid_mode: bool,
    pub oidc_subject: Option<String>,
    /// The TinyAuth username this account is linked to.
    pub sso_username: Option<String>,
    pub created_at: String,
}

impl UserRecord {
    /// Strips secrets before a user goes over the wire (TS `publicUser`).
    pub fn public(&self) -> User {
        User {
            id: self.id,
            username: self.username.clone(),
            display_name: self.display_name.clone(),
            email: self.email.clone(),
            role: self.role,
            avatar: self.avatar.clone(),
            kid_mode: self.kid_mode,
            has_password: self.password_hash.is_some(),
            created_at: self.created_at.clone(),
            sso: Some(SsoInfo {
                username: self.sso_username.clone(),
                oidc: self.oidc_subject.is_some(),
            }),
        }
    }

    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
}

fn from_row(r: &Row) -> rusqlite::Result<UserRecord> {
    let role: String = r.get("role")?;
    let hash: Option<String> = r.get("password_hash")?;
    Ok(UserRecord {
        id: r.get("id")?,
        username: r.get("username")?,
        display_name: r.get("display_name")?,
        email: r.get("email")?,
        // An empty hash means no password, as `!!password_hash` does in TS.
        password_hash: hash.filter(|h| !h.is_empty()),
        role: Role::parse(&role).unwrap_or(Role::User),
        avatar: r.get("avatar")?,
        kid_mode: r.get::<_, i64>("kid_mode")? == 1,
        oidc_subject: r.get("oidc_subject")?,
        sso_username: r.get("sso_username")?,
        created_at: r.get("created_at")?,
    })
}

fn one(conn: &Connection, sql: &str, p: impl rusqlite::Params) -> rusqlite::Result<Option<UserRecord>> {
    conn.query_row(sql, p, from_row).optional()
}

pub fn count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))
}

pub fn admin_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM users WHERE role = 'admin'", [], |r| r.get(0))
}

pub fn list(conn: &Connection) -> rusqlite::Result<Vec<UserRecord>> {
    let mut stmt = conn.prepare("SELECT * FROM users ORDER BY username")?;
    stmt.query_map([], from_row)?.collect()
}

pub fn by_id(conn: &Connection, id: i64) -> rusqlite::Result<Option<UserRecord>> {
    one(conn, "SELECT * FROM users WHERE id = ?", [id])
}

/// Usernames are case-insensitive (the column is `COLLATE NOCASE`).
pub fn by_username(conn: &Connection, username: &str) -> rusqlite::Result<Option<UserRecord>> {
    one(conn, "SELECT * FROM users WHERE username = ?", [username])
}

pub fn by_email(conn: &Connection, email: &str) -> rusqlite::Result<Option<UserRecord>> {
    one(conn, "SELECT * FROM users WHERE email = ?", [email])
}

/// The profile linked to this TinyAuth username. TinyAuth names people who sign in with Google,
/// GitHub and the like after their email with the @ swapped for _ (alex@gmail.com signs in as
/// alex_gmail.com), so a profile linked by typing the email address still matches.
pub fn by_sso_username(conn: &Connection, name: &str) -> rusqlite::Result<Option<UserRecord>> {
    let n = name.trim();
    if let Some(u) = one(conn, "SELECT * FROM users WHERE sso_username = ?", [n])? {
        return Ok(Some(u));
    }
    one(
        conn,
        "SELECT * FROM users WHERE lower(replace(sso_username, '@', '_')) = lower(replace(?, '@', '_')) ORDER BY id LIMIT 1",
        [n],
    )
}

/// A new account. `password_hash` is already hashed (or None for no password).
#[derive(Debug, Clone, Default)]
pub struct NewUser {
    pub username: String,
    pub display_name: Option<String>,
    pub email: Option<String>,
    pub password_hash: Option<String>,
    pub role: Option<Role>,
    pub kid_mode: bool,
    pub oidc_subject: Option<String>,
    pub sso_username: Option<String>,
}

/// The checks `UserRepo.create` makes before hashing, with its messages.
pub fn check_new(conn: &Connection, username: &str, password: Option<&str>) -> Result<(), String> {
    let username = username.trim();
    if !valid_username(username) {
        return Err("Usernames are 2-64 letters, digits, dots, dashes, underscores or @".into());
    }
    if by_username(conn, username).map_err(|e| e.to_string())?.is_some() {
        return Err(format!("User \"{username}\" already exists"));
    }
    check_password(password)
}

/// `^[\w.@-]{2,64}$`.
fn valid_username(s: &str) -> bool {
    let n = s.chars().count();
    (2..=64).contains(&n)
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-'))
}

/// Passwords need 8 characters (counted as JS does, in UTF-16 units).
pub fn check_password(password: Option<&str>) -> Result<(), String> {
    match password {
        Some(p) if p.encode_utf16().count() < 8 => Err("Passwords need at least 8 characters".into()),
        _ => Ok(()),
    }
}

pub fn create(conn: &Connection, u: &NewUser) -> Result<UserRecord, String> {
    let username = u.username.trim();
    if !valid_username(username) {
        return Err("Usernames are 2-64 letters, digits, dots, dashes, underscores or @".into());
    }
    let display = u
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or(username);
    let sso = u.sso_username.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let r = conn.execute(
        "INSERT INTO users (username, display_name, email, password_hash, role, avatar, kid_mode, oidc_subject, sso_username, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        params![
            username,
            display,
            u.email,
            u.password_hash,
            u.role.unwrap_or(Role::User).as_str(),
            crate::avatars::random_seed(),
            u.kid_mode as i64,
            u.oidc_subject,
            sso,
            now()
        ],
    );
    match r {
        Ok(_) => by_id(conn, conn.last_insert_rowid())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "The new account is gone".into()),
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::ConstraintViolation => {
            Err(format!("User \"{username}\" already exists"))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Fields to change; `None` leaves one alone. Inner `None` clears it.
#[derive(Debug, Clone, Default)]
pub struct UserPatch {
    pub display_name: Option<String>,
    pub email: Option<Option<String>>,
    pub role: Option<Role>,
    pub kid_mode: Option<bool>,
    pub avatar: Option<String>,
    /// Already hashed; `Some(None)` removes the password.
    pub password_hash: Option<Option<String>>,
    pub oidc_subject: Option<Option<String>>,
    pub sso_username: Option<Option<String>>,
}

pub fn update(conn: &Connection, id: i64, p: &UserPatch) -> rusqlite::Result<Option<UserRecord>> {
    let Some(current) = by_id(conn, id)? else {
        return Ok(None);
    };
    let mut sets: Vec<&str> = Vec::new();
    let mut values: Vec<rusqlite::types::Value> = Vec::new();
    use rusqlite::types::Value as V;
    let text = |s: Option<String>| s.map(V::Text).unwrap_or(V::Null);
    if let Some(d) = &p.display_name {
        let d = d.trim();
        sets.push("display_name = ?");
        values.push(V::Text(if d.is_empty() {
            current.username.clone()
        } else {
            d.to_string()
        }));
    }
    if let Some(e) = &p.email {
        sets.push("email = ?");
        values.push(text(e.clone()));
    }
    if let Some(r) = p.role {
        sets.push("role = ?");
        values.push(V::Text(r.as_str().into()));
    }
    if let Some(k) = p.kid_mode {
        sets.push("kid_mode = ?");
        values.push(V::Integer(k as i64));
    }
    if let Some(a) = &p.avatar {
        sets.push("avatar = ?");
        values.push(V::Text(a.clone()));
    }
    if let Some(o) = &p.oidc_subject {
        sets.push("oidc_subject = ?");
        values.push(text(o.clone()));
    }
    if let Some(s) = &p.sso_username {
        sets.push("sso_username = ?");
        values.push(text(
            s.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(String::from),
        ));
    }
    if let Some(h) = &p.password_hash {
        sets.push("password_hash = ?");
        values.push(text(h.clone()));
    }
    if !sets.is_empty() {
        values.push(V::Integer(id));
        conn.execute(
            &format!("UPDATE users SET {} WHERE id = ?", sets.join(", ")),
            rusqlite::params_from_iter(values),
        )?;
    }
    by_id(conn, id)
}

pub fn delete(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM users WHERE id = ?", [id])?;
    Ok(())
}

// ---- API tokens ------------------------------------------------------------------------

pub fn list_tokens(conn: &Connection, user_id: i64) -> rusqlite::Result<Vec<ApiTokenInfo>> {
    let mut stmt =
        conn.prepare("SELECT id, name, created_at, last_used_at FROM api_tokens WHERE user_id = ? ORDER BY id")?;
    stmt.query_map([user_id], |r| {
        Ok(ApiTokenInfo {
            id: r.get(0)?,
            name: r.get(1)?,
            created_at: r.get(2)?,
            last_used_at: r.get(3)?,
        })
    })?
    .collect()
}

// ---- Game tracking ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityEvent {
    Installed,
    Uninstalled,
    Played,
}

impl ActivityEvent {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "installed" => Some(Self::Installed),
            "uninstalled" => Some(Self::Uninstalled),
            "played" => Some(Self::Played),
            _ => None,
        }
    }
}

/// A game a PC moved to another folder: only its path changes, so it keeps its install date and
/// stays installed (an "installed" report with `moved`, a Rust-client addition).
pub fn record_move(
    conn: &Connection,
    user_id: i64,
    game_id: &str,
    device: &str,
    install_path: Option<&str>,
) -> rusqlite::Result<()> {
    let n = conn.execute(
        "UPDATE user_games SET install_path = ? WHERE user_id = ? AND game_id = ? AND device = ? AND installed_at IS NOT NULL AND uninstalled_at IS NULL",
        params![install_path, user_id, game_id, device],
    )?;
    if n == 0 {
        // The server never heard about the install (made offline, or by another account): record it now.
        record_activity(
            conn,
            user_id,
            game_id,
            device,
            ActivityEvent::Installed,
            install_path,
            0.0,
        )?;
    }
    Ok(())
}

pub fn record_activity(
    conn: &Connection,
    user_id: i64,
    game_id: &str,
    device: &str,
    event: ActivityEvent,
    install_path: Option<&str>,
    seconds: f64,
) -> rusqlite::Result<()> {
    let ts = now();
    conn.execute(
        "INSERT INTO user_games (user_id, game_id, device) VALUES (?, ?, ?) ON CONFLICT DO NOTHING",
        params![user_id, game_id, device],
    )?;
    match event {
        ActivityEvent::Installed => conn.execute(
            "UPDATE user_games SET installed_at = ?, uninstalled_at = NULL, install_path = ? WHERE user_id = ? AND game_id = ? AND device = ?",
            params![ts, install_path, user_id, game_id, device],
        )?,
        ActivityEvent::Uninstalled => conn.execute(
            "UPDATE user_games SET uninstalled_at = ? WHERE user_id = ? AND game_id = ? AND device = ?",
            params![ts, user_id, game_id, device],
        )?,
        ActivityEvent::Played => {
            let seconds = if seconds.is_finite() { seconds.round().clamp(0.0, 86_400.0) as i64 } else { 0 };
            conn.execute(
                "UPDATE user_games SET playtime_seconds = playtime_seconds + ?, last_played_at = ? WHERE user_id = ? AND game_id = ? AND device = ?",
                params![seconds, ts, user_id, game_id, device],
            )?
        }
    };
    Ok(())
}

pub fn game_states(conn: &Connection, user_id: i64) -> rusqlite::Result<Vec<UserGameState>> {
    let mut stmt = conn.prepare(
        "SELECT game_id, device, installed_at, uninstalled_at, install_path, playtime_seconds, last_played_at FROM user_games WHERE user_id = ? ORDER BY COALESCE(last_played_at, installed_at) DESC",
    )?;
    stmt.query_map([user_id], |r| {
        Ok(UserGameState {
            game_id: r.get(0)?,
            device: r.get(1)?,
            installed_at: r.get(2)?,
            uninstalled_at: r.get(3)?,
            install_path: r.get(4)?,
            playtime_seconds: r.get(5)?,
            last_played_at: r.get(6)?,
        })
    })?
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_follow_the_ts_rule() {
        assert!(valid_username("sam"));
        assert!(valid_username("alex@home.lan"));
        assert!(!valid_username("a"));
        assert!(!valid_username("has space"));
        assert!(!valid_username(&"x".repeat(65)));
    }

    #[test]
    fn creates_finds_and_updates_accounts() {
        let conn = crate::db::open_in_memory().unwrap();
        let u = create(
            &conn,
            &NewUser {
                username: " Sam ".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(u.username, "Sam");
        assert_eq!(u.display_name, "Sam");
        assert_eq!(u.role, Role::User);
        assert_eq!(
            by_username(&conn, "sam").unwrap().unwrap().id,
            u.id,
            "usernames ignore case"
        );
        assert!(
            create(
                &conn,
                &NewUser {
                    username: "SAM".into(),
                    ..Default::default()
                }
            )
            .is_err()
        );
        let p = UserPatch {
            display_name: Some("  ".into()),
            kid_mode: Some(true),
            ..Default::default()
        };
        let u = update(&conn, u.id, &p).unwrap().unwrap();
        assert_eq!(u.display_name, "Sam", "blank goes back to the username");
        assert!(u.kid_mode);
        assert!(!u.public().has_password);
    }
}
