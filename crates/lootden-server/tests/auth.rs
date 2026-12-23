//! Sign-in, accounts and kid profiles: ported from the TS server's test/server.test.ts
//! ("accounts and auth"), test/security.test.ts, test/mfa.test.ts (the authenticator app
//! half; passkeys are not ported) and the pairing tests in test/store-games.test.ts.

use std::net::SocketAddr;
use std::path::Path;

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{HeaderMap, Method, Request, StatusCode},
};
use http_body_util::BodyExt;
use lootden_server::{AppState, Config, app, auth, config::HeaderAuth, db, mfa, users};
use lootden_shared::Role;
use serde_json::{Value, json};
use tower::ServiceExt;

/// The TS tests' library (test/helpers.ts `makeLibrary`).
fn make_library(root: &Path) {
    std::fs::create_dir_all(root.join("The.Sims.4/Data")).unwrap();
    std::fs::write(root.join("The.Sims.4/setup.exe"), "exe").unwrap();
    std::fs::write(root.join("The.Sims.4/Data/assets.bin"), "0123456789").unwrap();
    std::fs::create_dir_all(root.join("Grand Theft Auto V")).unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part1.rar"), "a").unwrap();
    std::fs::write(root.join("Grand Theft Auto V/gta.part2.rar"), "b").unwrap();
    std::fs::write(root.join("Portal_2.7z"), "7z").unwrap();
    std::fs::write(root.join("notes.txt"), "ignored").unwrap();
}

struct T {
    router: Router,
    state: AppState,
    _games: tempfile::TempDir,
    _data: tempfile::TempDir,
}

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Res {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }

    /// `gm_session=<value>` from Set-Cookie, as the TS `sessionCookie` helper.
    fn cookie(&self) -> String {
        self.headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find_map(|v| {
                v.split(';')
                    .next()
                    .filter(|c| c.starts_with("gm_session=") && c.len() > 11)
            })
            .expect("no session cookie set")
            .to_string()
    }

    fn has_cookie(&self) -> bool {
        self.headers.get("set-cookie").is_some()
    }
}

async fn make_app(tweak: impl FnOnce(&mut Config)) -> T {
    let games = tempfile::tempdir().unwrap();
    make_library(games.path());
    let data = tempfile::tempdir().unwrap();
    let mut config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    tweak(&mut config);
    let state = AppState::new(db::open_in_memory().unwrap(), &config).unwrap();
    state.rescan().await.unwrap();
    T {
        router: app(state.clone(), None),
        state,
        _games: games,
        _data: data,
    }
}

fn header_auth(admin_group: &str) -> HeaderAuth {
    HeaderAuth {
        user_header: "remote-user".into(),
        email_header: "remote-email".into(),
        name_header: "remote-name".into(),
        groups_header: "remote-groups".into(),
        trusted_proxies: vec!["10.0.0.0/8".into()],
        admin_group: admin_group.into(),
    }
}

impl T {
    async fn send(
        &self,
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
        remote: Option<&str>,
    ) -> Res {
        let mut req = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut req = match body {
            Some(b) => req
                .header("content-type", "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let addr: SocketAddr = format!("{}:5000", remote.unwrap_or("127.0.0.1")).parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(addr));
        let res = self.router.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Res {
            status,
            headers,
            text: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn get(&self, uri: &str, headers: &[(&str, &str)]) -> Res {
        self.send(Method::GET, uri, headers, None, None).await
    }

    async fn post(&self, uri: &str, headers: &[(&str, &str)], body: Value) -> Res {
        self.send(Method::POST, uri, headers, Some(body), None).await
    }

    async fn user(&self, username: &str, password: &str, role: Role, kid: bool) -> users::UserRecord {
        let new = users::NewUser {
            username: username.into(),
            role: Some(role),
            kid_mode: kid,
            ..Default::default()
        };
        self.state.create_user(new, Some(password.into()), false).await.unwrap()
    }

    /// `Bearer <token>` for a new API token of this person.
    async fn bearer(&self, user_id: i64) -> String {
        let t = self
            .state
            .with_db(move |c, _| Ok(auth::create_api_token(c, user_id, "t")?))
            .await
            .unwrap();
        format!("Bearer {}", t.token)
    }

    async fn find(&self, search: &str) -> String {
        let list = self
            .get(
                &format!("/api/games?search={search}"),
                &[("authorization", "Bearer svc")],
            )
            .await;
        list.json()[0]["id"].as_str().unwrap().to_string()
    }

    async fn count(&self) -> i64 {
        self.state.with_db(|c, _| Ok(users::count(c)?)).await.unwrap()
    }
}

// ---- server.test.ts: accounts and auth ----------------------------------------------------

#[tokio::test]
async fn requires_sign_in_runs_first_time_setup_once_and_keeps_health_public() {
    let t = make_app(|_| {}).await;
    assert_eq!(t.get("/api/health", &[]).await.status, StatusCode::OK);
    assert_eq!(t.get("/api/games", &[]).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(t.get("/api/auth/providers", &[]).await.json()["setupRequired"], true);

    let setup = t
        .post(
            "/api/auth/setup",
            &[],
            json!({ "username": "admin", "password": "correct horse" }),
        )
        .await;
    assert_eq!(setup.status, StatusCode::OK, "{}", setup.text);
    assert_eq!(setup.json()["role"], "admin");
    let cookie = setup.cookie();
    assert_eq!(t.get("/api/games", &[("cookie", &cookie)]).await.status, StatusCode::OK);

    let again = t
        .post(
            "/api/auth/setup",
            &[],
            json!({ "username": "x", "password": "whatever123" }),
        )
        .await;
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(t.get("/api/auth/providers", &[]).await.json()["setupRequired"], false);

    t.post("/api/auth/logout", &[("cookie", &cookie)], json!({})).await;
    assert_eq!(
        t.get("/api/games", &[("cookie", &cookie)]).await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn logs_in_with_a_password_issues_client_tokens_and_blocks_wrong_passwords() {
    let t = make_app(|_| {}).await;
    let sam = t.user("sam", "password1", Role::User, false).await;
    let patch = users::UserPatch {
        display_name: Some("Sam".into()),
        ..Default::default()
    };
    t.state
        .with_db(move |c, _| Ok(users::update(c, sam.id, &patch)?))
        .await
        .unwrap();
    let bad = t
        .post("/api/auth/login", &[], json!({ "username": "sam", "password": "nope" }))
        .await;
    assert_eq!(bad.status, StatusCode::UNAUTHORIZED);

    let login = t
        .post(
            "/api/auth/login",
            &[],
            json!({ "username": "SAM", "password": "password1", "client": true, "device": "Ally" }),
        )
        .await;
    assert_eq!(login.status, StatusCode::OK, "{}", login.text);
    let token = login.json()["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("gmt_"));
    let bearer = format!("Bearer {token}");
    let me = t.get("/api/me", &[("authorization", &bearer)]).await;
    assert_eq!(me.json()["user"]["displayName"], "Sam");
    let tokens = t.get("/api/me/tokens", &[("authorization", &bearer)]).await;
    assert_eq!(tokens.json()[0]["name"], "Ally");
    let forged = t.get("/api/games", &[("authorization", "Bearer gmt_forged")]).await;
    assert_eq!(forged.status, StatusCode::UNAUTHORIZED);

    // Signing in again on the same device replaces its token instead of adding one.
    let client_login = |device: &'static str| {
        t.post(
            "/api/auth/login",
            &[],
            json!({ "username": "sam", "password": "password1", "client": true, "device": device }),
        )
    };
    let fresh = format!(
        "Bearer {}",
        client_login("Ally").await.json()["token"].as_str().unwrap()
    );
    assert_eq!(
        t.get("/api/me", &[("authorization", &bearer)]).await.status,
        StatusCode::UNAUTHORIZED,
        "the old token is gone"
    );
    let den = format!(
        "Bearer {}",
        client_login("Den-PC").await.json()["token"].as_str().unwrap()
    );
    let mut names: Vec<String> = t
        .get("/api/me/tokens", &[("authorization", &fresh)])
        .await
        .json()
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(names, vec!["Ally", "Den-PC"]);

    // Tokens nobody has used for half a year are cleaned up with old sessions.
    let long_ago =
        lootden_server::scanner::iso_time(std::time::SystemTime::now() - std::time::Duration::from_secs(200 * 86_400));
    t.state
        .with_db(move |c, _| {
            c.execute(
                "UPDATE api_tokens SET last_used_at = ?1, created_at = ?1 WHERE name = 'Den-PC'",
                [&long_ago],
            )?;
            Ok(auth::prune_sessions(c)?)
        })
        .await
        .unwrap();
    assert_eq!(
        t.get("/api/me", &[("authorization", &den)]).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        t.get("/api/me", &[("authorization", &fresh)]).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn limits_regular_users_and_hides_grown_up_games_from_kid_profiles() {
    let t = make_app(|c| c.api_token = "svc".into()).await;
    let admin = t.user("admin", "password1", Role::Admin, false).await;
    let kid = t.user("kid", "password1", Role::User, true).await;
    let user = t.user("user", "password1", Role::User, false).await;
    let (as_admin, as_kid, as_user) = (
        t.bearer(admin.id).await,
        t.bearer(kid.id).await,
        t.bearer(user.id).await,
    );

    let portal = t.find("portal").await;
    let sims = t.find("sims").await;
    let set = t
        .send(
            Method::PATCH,
            &format!("/api/games/{portal}"),
            &[("authorization", &as_admin)],
            Some(json!({ "kidSafe": true })),
            None,
        )
        .await;
    assert_eq!(set.status, StatusCode::OK);

    let kid_games = t.get("/api/games", &[("authorization", &as_kid)]).await.json();
    let titles: Vec<&str> = kid_games
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Portal 2"]);
    assert_eq!(
        t.get(&format!("/api/games/{sims}"), &[("authorization", &as_kid)])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.get(&format!("/api/games/{sims}/files/0"), &[("authorization", &as_kid)])
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.get(&format!("/api/games/{sims}/cover"), &[("authorization", &as_kid)])
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    let rescan = t
        .post("/api/library/rescan", &[("authorization", &as_user)], json!({}))
        .await;
    assert_eq!(rescan.status, StatusCode::FORBIDDEN);
    let patch = t
        .send(
            Method::PATCH,
            &format!("/api/games/{sims}"),
            &[("authorization", &as_user)],
            Some(json!({ "title": "x" })),
            None,
        )
        .await;
    assert_eq!(patch.status, StatusCode::FORBIDDEN);
    let package = t
        .send(
            Method::PUT,
            &format!("/api/games/{sims}/package"),
            &[("authorization", &as_user)],
            Some(json!({ "kind": "dlc" })),
            None,
        )
        .await;
    assert_eq!(package.status, StatusCode::FORBIDDEN);
    assert_eq!(
        t.get("/api/users", &[("authorization", &as_user)]).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.get("/api/users", &[("authorization", &as_admin)])
            .await
            .json()
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let del = t
        .send(
            Method::DELETE,
            &format!("/api/users/{}", admin.id),
            &[("authorization", &as_admin)],
            None,
            None,
        )
        .await;
    assert_eq!(del.status, StatusCode::CONFLICT);
    assert_eq!(
        t.post("/api/library/rescan", &[("authorization", "Bearer svc")], json!({}))
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn tracks_installs_and_playtime_and_surfaces_them_on_the_home_page() {
    let t = make_app(|c| c.api_token = "svc".into()).await;
    let u = t.user("player", "password1", Role::User, false).await;
    let bearer = t.bearer(u.id).await;
    let h = [("authorization", bearer.as_str())];
    let sims = t.find("sims").await;
    let post = |body: Value| t.post("/api/me/activity", &h, body);
    let r = post(
        json!({ "gameId": sims, "device": "Desktop", "event": "installed", "installPath": "D:\\Games\\The Sims 4" }),
    )
    .await;
    assert_eq!(r.status, StatusCode::OK);
    post(json!({ "gameId": sims, "device": "Desktop", "event": "played", "seconds": 1800 })).await;
    post(json!({ "gameId": sims, "device": "Desktop", "event": "played", "seconds": 600 })).await;
    let states = t.get("/api/me/games", &h).await.json();
    assert_eq!(states[0]["playtimeSeconds"], 2400);
    assert_eq!(states[0]["installPath"], "D:\\Games\\The Sims 4");
    // Moved to another drive: the path follows, the install date stays.
    let r = post(json!({ "gameId": sims, "device": "Desktop", "event": "installed", "installPath": "E:\\Games\\The Sims 4", "moved": true })).await;
    assert_eq!(r.status, StatusCode::OK);
    let moved = t.get("/api/me/games", &h).await.json();
    assert_eq!(moved[0]["installPath"], "E:\\Games\\The Sims 4");
    assert_eq!(moved[0]["installedAt"], states[0]["installedAt"]);
    assert_eq!(moved[0]["playtimeSeconds"], 2400);
    let home = t.get("/api/home", &h).await.json();
    let ids: Vec<&str> = home["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap())
        .collect();
    assert_eq!(&ids[..2], ["installed", "continue"], "installed games come first");
    assert_eq!(home["sections"][0]["games"][0]["id"], sims);
    assert_eq!(home["sections"][1]["games"][0]["id"], sims);
    assert_eq!(
        home["sections"][1]["games"][0]["lastPlayedAt"], home["resume"]["lastPlayedAt"],
        "Continue playing says when, so store games can slot in"
    );
    assert_eq!(home["resume"]["id"], sims, "the game played last leads the page");
    assert_eq!(home["resume"]["playtimeSeconds"], 2400);
    assert!(home["resume"]["lastPlayedAt"].is_string());
    assert!(home["featured"].is_array());
    post(json!({ "gameId": sims, "device": "Desktop", "event": "uninstalled" })).await;
    let after = t.get("/api/home", &h).await.json();
    assert_eq!(
        after["sections"][0]["id"], "continue",
        "uninstalled games leave the Installed row"
    );
    assert_eq!(
        post(json!({ "gameId": "x", "device": "d", "event": "bogus" }))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn accepts_forward_auth_headers_only_from_trusted_proxies() {
    let t = make_app(|c| c.header_auth = header_auth("admins")).await;
    let h = [
        ("remote-user", "alex"),
        ("remote-email", "alex@example.com"),
        ("remote-groups", "admins,gamers"),
    ];
    let untrusted = t.send(Method::GET, "/api/me", &h, None, Some("192.168.1.9")).await;
    assert_eq!(untrusted.status, StatusCode::UNAUTHORIZED);
    let trusted = t.send(Method::GET, "/api/me", &h, None, Some("10.1.2.3")).await;
    assert_eq!(trusted.status, StatusCode::OK, "{}", trusted.text);
    assert_eq!(trusted.json()["user"]["username"], "alex");
    assert_eq!(trusted.json()["role"], "admin");
}

#[tokio::test]
async fn signs_a_linked_tinyauth_user_into_their_existing_account() {
    let t = &make_app(|c| c.header_auth = header_auth("")).await;
    let admin = t.user("boss", "password1", Role::Admin, false).await;
    let kid = t.user("kiddo", "password1", Role::User, false).await;
    let ab = t.bearer(admin.id).await;
    let admin_h = [("authorization", ab.as_str())];
    let via = |user: &'static str| async move {
        t.send(Method::GET, "/api/me", &[("remote-user", user)], None, Some("10.0.0.2"))
            .await
            .json()
    };
    let patch = |id: i64, body: Value| {
        let uri = format!("/api/users/{id}");
        let h = admin_h;
        async move { t.send(Method::PATCH, &uri, &h, Some(body), None).await }
    };

    // Admin links kiddo to TinyAuth user "jamie"; jamie signs in as kiddo.
    let linked = patch(kid.id, json!({ "ssoUsername": "jamie" })).await;
    assert_eq!(linked.status, StatusCode::OK, "{}", linked.text);
    assert_eq!(linked.json()["sso"], json!({ "username": "jamie", "oidc": false }));
    assert_eq!(via("Jamie").await["user"]["id"], kid.id);
    let before = t.count().await;

    // A second account can't take the same TinyAuth user.
    assert_eq!(
        patch(admin.id, json!({ "ssoUsername": "jamie" })).await.status,
        StatusCode::CONFLICT
    );

    // A TinyAuth user named like a local account linked to someone else gets a new account.
    let p = users::UserPatch {
        sso_username: Some(Some("the-boss".into())),
        ..Default::default()
    };
    let id = admin.id;
    t.state
        .with_db(move |c, _| Ok(users::update(c, id, &p)?))
        .await
        .unwrap();
    let other = via("boss").await;
    assert_ne!(other["user"]["id"], admin.id);
    assert_eq!(other["user"]["username"], "boss-2");
    assert_eq!(t.count().await, before + 1);

    // Self-service: a local account opened through TinyAuth links the TinyAuth user it sees.
    let sam = t.user("sam", "password1", Role::User, false).await;
    let token = t
        .state
        .with_db(move |c, _| Ok(auth::create_session(c, sam.id, None)?))
        .await
        .unwrap();
    let cookie = format!("gm_session={token}");
    let seen_h = [("cookie", cookie.as_str()), ("remote-user", "sammy")];
    let status = t
        .send(Method::GET, "/api/me/sso", &seen_h, None, Some("10.0.0.2"))
        .await
        .json();
    assert_eq!(status["seen"], "sammy");
    assert_eq!(status["username"], Value::Null);
    let me = t
        .send(Method::POST, "/api/me/sso/header", &seen_h, None, Some("10.0.0.2"))
        .await;
    assert_eq!(me.json()["username"], "sammy");
    assert_eq!(via("sammy").await["user"]["id"], sam.id);
    // Headers from an untrusted address prove nothing.
    let jamie_h = [("cookie", cookie.as_str()), ("remote-user", "jamie")];
    let spoof = t
        .send(Method::POST, "/api/me/sso/header", &jamie_h, None, Some("192.168.1.5"))
        .await;
    assert_eq!(spoof.status, StatusCode::BAD_REQUEST);
    // Someone else's TinyAuth user can't be claimed.
    let taken = t
        .send(Method::POST, "/api/me/sso/header", &jamie_h, None, Some("10.0.0.2"))
        .await;
    assert_eq!(taken.status, StatusCode::CONFLICT);

    // Unlinking: jamie no longer opens kiddo.
    let unlink = patch(kid.id, json!({ "ssoUsername": null })).await;
    assert_eq!(unlink.json()["sso"], json!({ "username": null, "oidc": false }));
    assert_ne!(via("jamie").await["user"]["id"], kid.id);
    let self_unlink = t
        .send(Method::DELETE, "/api/me/sso", &[("cookie", &cookie)], None, None)
        .await;
    assert_eq!(self_unlink.json()["username"], Value::Null);
}

#[tokio::test]
async fn matches_a_profile_linked_by_email_to_a_google_style_tinyauth_username() {
    let t = make_app(|c| c.header_auth = header_auth("")).await;
    let owner = t.user("owner", "password1", Role::Admin, false).await;
    let ab = t.bearer(owner.id).await;
    let google = [("remote-user", "owner_gmail.com"), ("remote-email", "owner@gmail.com")];
    let linked = t
        .send(
            Method::PATCH,
            &format!("/api/users/{}", owner.id),
            &[("authorization", &ab)],
            Some(json!({ "ssoUsername": "owner@gmail.com" })),
            None,
        )
        .await;
    assert_eq!(linked.status, StatusCode::OK);
    let count = t.count().await;
    let me = t.send(Method::GET, "/api/me", &google, None, Some("10.0.0.2")).await;
    assert_eq!(me.json()["user"]["id"], owner.id);
    assert_eq!(t.count().await, count);
}

#[tokio::test]
async fn serves_deterministic_avatars_and_lets_users_reroll_theirs() {
    let t = make_app(|_| {}).await;
    let a = t.get("/api/avatars/abc123.svg", &[]).await;
    assert_eq!(a.headers["content-type"], "image/svg+xml");
    assert_eq!(a.text, t.get("/api/avatars/abc123.svg", &[]).await.text);
    assert!(a.text.starts_with("<svg"));
    let u = t.user("rolly", "password1", Role::User, false).await;
    let b = t.bearer(u.id).await;
    let rerolled = t
        .send(
            Method::PATCH,
            "/api/me",
            &[("authorization", &b)],
            Some(json!({ "avatar": "random", "displayName": "Rolly" })),
            None,
        )
        .await;
    assert_ne!(rerolled.json()["avatar"], u.avatar.as_str());
    assert_eq!(rerolled.json()["displayName"], "Rolly");
    // Built raccoons: unknown parts are refused, and parts past level 1 are locked for now.
    let bad = t
        .send(
            Method::PATCH,
            "/api/me",
            &[("authorization", &b)],
            Some(json!({ "avatar": "b-99-0-0-0-0" })),
            None,
        )
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let locked = t
        .send(
            Method::PATCH,
            "/api/me",
            &[("authorization", &b)],
            Some(json!({ "avatar": "b-8-0-0-0-0" })),
            None,
        )
        .await;
    assert_eq!(locked.status, StatusCode::FORBIDDEN);
    assert_eq!(locked.json()["error"], "The Frost unlocks at level 3");
}

#[tokio::test]
async fn admins_manage_accounts() {
    let t = make_app(|_| {}).await;
    let admin = t.user("boss", "password1", Role::Admin, false).await;
    let ab = t.bearer(admin.id).await;
    let h = [("authorization", ab.as_str())];
    let made = t
        .post(
            "/api/users",
            &h,
            json!({ "username": "kiddo", "password": "password1", "kidMode": true }),
        )
        .await;
    assert_eq!(made.status, StatusCode::OK, "{}", made.text);
    assert_eq!(made.json()["kidMode"], true);
    assert_eq!(made.json()["hasPassword"], true);
    assert!(made.json().get("passwordHash").is_none());
    let dup = t
        .post(
            "/api/users",
            &h,
            json!({ "username": "KIDDO", "password": "password1" }),
        )
        .await;
    assert_eq!(dup.status, StatusCode::BAD_REQUEST);
    assert_eq!(dup.json()["error"], "User \"KIDDO\" already exists");
    let short = t
        .post("/api/users", &h, json!({ "username": "x2", "password": "short" }))
        .await;
    assert_eq!(short.json()["error"], "Passwords need at least 8 characters");
    let id = made.json()["id"].as_i64().unwrap();
    let demote = t
        .send(
            Method::PATCH,
            &format!("/api/users/{}", admin.id),
            &h,
            Some(json!({ "role": "user" })),
            None,
        )
        .await;
    assert_eq!(demote.status, StatusCode::CONFLICT, "keep at least one admin");
    let bad_role = t
        .send(
            Method::PATCH,
            &format!("/api/users/{id}"),
            &h,
            Some(json!({ "role": "owner" })),
            None,
        )
        .await;
    assert_eq!(bad_role.status, StatusCode::BAD_REQUEST);
    let gone = t
        .send(Method::DELETE, &format!("/api/users/{id}"), &h, None, None)
        .await;
    assert_eq!(gone.status, StatusCode::OK);
    assert_eq!(
        t.send(Method::DELETE, "/api/users/999", &h, None, None).await.status,
        StatusCode::NOT_FOUND
    );
}

// ---- security.test.ts ------------------------------------------------------------------------

#[tokio::test]
async fn percent_encoded_paths_dont_skip_sign_in() {
    let t = make_app(|_| {}).await;
    for url in [
        "/%61pi/library/stats",
        "/ap%69/news/feeds",
        "/%61pi/clients",
        "/%61pi/videos/groups",
    ] {
        assert_eq!(t.get(url, &[]).await.status, StatusCode::UNAUTHORIZED, "{url}");
    }
    assert_eq!(
        t.get("/api/avatars/abc.svg", &[]).await.status,
        StatusCode::OK,
        "avatars stay public"
    );
}

#[tokio::test]
async fn sends_headers_against_sniffing_framing_and_referrer_leaks() {
    let t = make_app(|_| {}).await;
    let res = t.get("/api/health", &[]).await;
    assert_eq!(res.headers["x-content-type-options"], "nosniff");
    assert_eq!(res.headers["x-frame-options"], "SAMEORIGIN");
    assert_eq!(res.headers["referrer-policy"], "strict-origin-when-cross-origin");
    assert!(res.headers.get("content-security-policy").is_none());
}

#[tokio::test]
async fn sends_a_content_security_policy_with_the_web_ui_page() {
    let web = tempfile::tempdir().unwrap();
    let inline = "window.x = 1;";
    std::fs::write(
        web.path().join("index.html"),
        format!("<!doctype html><title>LootDen</title><script>{inline}</script><script type=\"module\" src=\"/app.js\"></script>"),
    )
    .unwrap();
    let hash = {
        use base64::Engine;
        use sha2::Digest;
        base64::engine::general_purpose::STANDARD.encode(sha2::Sha256::digest(inline.as_bytes()))
    };
    std::fs::write(web.path().join("app.js"), "// ui").unwrap();
    let base = make_app(|_| {}).await;
    let t = T {
        router: app(base.state.clone(), Some(web.path())),
        ..base
    };
    for url in ["/", "/index.html", "/library", "/games/abc"] {
        let res = t.get(url, &[]).await;
        assert_eq!(res.status, StatusCode::OK, "{url}");
        let csp = res
            .headers
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        // The TS policy, plus what a WebAssembly UI needs: compiling wasm and dx's inline
        // loader script by hash. Still no 'unsafe-inline' or 'unsafe-eval'.
        assert!(
            csp.contains(&format!("script-src 'self' 'wasm-unsafe-eval' 'sha256-{hash}';")),
            "{url}: {csp}"
        );
        assert!(!csp.contains("'unsafe-eval'") && !csp.contains("script-src 'self' 'unsafe-inline'"));
        assert!(csp.contains("object-src 'none'"), "{url}");
        assert!(csp.contains("frame-ancestors 'self'"), "{url}");
    }
    assert!(
        t.get("/app.js", &[])
            .await
            .headers
            .get("content-security-policy")
            .is_none()
    );
}

#[tokio::test]
async fn holds_the_login_limit_against_a_burst_of_parallel_guesses() {
    let t = make_app(|_| {}).await;
    t.user("sam", "password1", Role::User, false).await;
    let tries = futures_join(
        (0..25)
            .map(|_| {
                t.post(
                    "/api/auth/login",
                    &[],
                    json!({ "username": "sam", "password": "wrong" }),
                )
            })
            .collect(),
    )
    .await;
    assert_eq!(
        tries.iter().filter(|r| r.status == StatusCode::UNAUTHORIZED).count(),
        10
    );
    assert_eq!(
        tries
            .iter()
            .filter(|r| r.status == StatusCode::TOO_MANY_REQUESTS)
            .count(),
        15
    );
    let right = t
        .post(
            "/api/auth/login",
            &[],
            json!({ "username": "sam", "password": "password1" }),
        )
        .await;
    assert_eq!(
        right.status,
        StatusCode::TOO_MANY_REQUESTS,
        "still locked out after the burst"
    );
}

/// Runs the futures together on this task, as `Promise.all` does.
async fn futures_join<F: std::future::Future<Output = Res>>(futs: Vec<F>) -> Vec<Res> {
    let mut futs: Vec<_> = futs.into_iter().map(Box::pin).collect();
    let mut out: Vec<Option<Res>> = futs.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        for (f, slot) in futs.iter_mut().zip(out.iter_mut()) {
            if slot.is_none()
                && let std::task::Poll::Ready(r) = f.as_mut().poll(cx)
            {
                *slot = Some(r);
            }
        }
        if out.iter().all(Option::is_some) {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    out.into_iter().map(Option::unwrap).collect()
}

#[tokio::test]
async fn signs_other_browsers_out_when_the_password_changes() {
    let t = &make_app(|_| {}).await;
    let sam = t.user("sam", "password1", Role::User, false).await;
    let login = |pw: &'static str, who: &'static str| async move {
        t.post("/api/auth/login", &[], json!({ "username": who, "password": pw }))
            .await
            .cookie()
    };
    let here = login("password1", "sam").await;
    let elsewhere = login("password1", "sam").await;
    let changed = t
        .post(
            "/api/me/password",
            &[("cookie", &here)],
            json!({ "currentPassword": "password1", "newPassword": "password2" }),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{}", changed.text);
    assert_eq!(t.get("/api/me", &[("cookie", &here)]).await.status, StatusCode::OK);
    assert_eq!(
        t.get("/api/me", &[("cookie", &elsewhere)]).await.status,
        StatusCode::UNAUTHORIZED
    );
    let wrong = t
        .post(
            "/api/me/password",
            &[("cookie", &here)],
            json!({ "currentPassword": "nope", "newPassword": "password9" }),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::FORBIDDEN);

    // An admin resetting someone's password signs them out everywhere.
    t.user("boss", "password1", Role::Admin, false).await;
    let boss = login("password1", "boss").await;
    let sam_cookie = login("password2", "sam").await;
    let reset = t
        .send(
            Method::PATCH,
            &format!("/api/users/{}", sam.id),
            &[("cookie", &boss)],
            Some(json!({ "password": "password3" })),
            None,
        )
        .await;
    assert_eq!(reset.status, StatusCode::OK);
    assert_eq!(
        t.get("/api/me", &[("cookie", &sam_cookie)]).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert!(login("password3", "sam").await.starts_with("gm_session="));
}

// ---- mfa.test.ts (authenticator app) -----------------------------------------------------------

#[tokio::test]
async fn asks_for_a_code_after_the_password() {
    let t = make_app(|_| {}).await;
    let mum = t.user("mum", "password123", Role::Admin, false).await;
    let login = |extra: Value| {
        let mut body = json!({ "username": "mum", "password": "password123" });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        t.post("/api/auth/login", &[], body)
    };
    let cookie = login(json!({})).await.cookie();
    let me = [("cookie", cookie.as_str())];

    let begin = t.post("/api/me/security/totp", &me, json!({})).await.json();
    assert!(
        begin["uri"]
            .as_str()
            .unwrap()
            .starts_with("otpauth://totp/LootDen:mum?secret=")
    );
    let bad = t
        .post("/api/me/security/totp/confirm", &me, json!({ "code": "000000" }))
        .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
    let secret = begin["secret"].as_str().unwrap().to_string();
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let confirm = t
        .post(
            "/api/me/security/totp/confirm",
            &me,
            json!({ "code": mfa::totp(&secret, now_ms) }),
        )
        .await;
    let recovery: Vec<String> = serde_json::from_value(confirm.json()["recoveryCodes"].clone()).unwrap();
    assert_eq!(recovery.len(), 10);

    // The password alone now answers a ticket, not a session.
    let step1 = login(json!({})).await;
    assert!(!step1.has_cookie());
    let ticket = step1.json()["mfa"]["ticket"].as_str().unwrap().to_string();
    assert_eq!(step1.json()["mfa"]["totp"], true);
    let wrong = t
        .post(
            "/api/auth/login/mfa",
            &[],
            json!({ "ticket": ticket, "code": "123456" }),
        )
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let ok = t
        .post(
            "/api/auth/login/mfa",
            &[],
            json!({ "ticket": ticket, "code": recovery[0] }),
        )
        .await;
    assert_eq!(ok.status, StatusCode::OK, "{}", ok.text);
    assert!(ok.cookie().starts_with("gm_session="));
    let again = t
        .post(
            "/api/auth/login/mfa",
            &[],
            json!({ "ticket": ticket, "code": recovery[1] }),
        )
        .await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED, "a ticket works once");
    assert_eq!(
        login(json!({ "client": true })).await.status,
        StatusCode::UNAUTHORIZED,
        "the CLI needs --code"
    );
    let second = login(json!({})).await.json()["mfa"]["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let reused = t
        .post(
            "/api/auth/login/mfa",
            &[],
            json!({ "ticket": second, "code": recovery[0] }),
        )
        .await;
    assert_eq!(reused.status, StatusCode::UNAUTHORIZED, "recovery codes are one-time");
    // The CLI passes the code with the password.
    let cli = login(json!({ "client": true, "code": recovery[2] })).await;
    assert_eq!(cli.status, StatusCode::OK);

    // Turning the app off takes a current code; an admin can reset everything.
    let off = t
        .post("/api/me/security/totp/off", &me, json!({ "code": "000000" }))
        .await;
    assert_eq!(off.status, StatusCode::FORBIDDEN);
    let status = t.get("/api/me/security", &me).await.json();
    assert_eq!(status["totp"], true);
    assert_eq!(status["recoveryLeft"], 8);
    let reset = t
        .send(Method::DELETE, &format!("/api/users/{}/mfa", mum.id), &me, None, None)
        .await;
    assert_eq!(reset.status, StatusCode::OK);
    assert!(
        login(json!({})).await.cookie().starts_with("gm_session="),
        "back to a password alone"
    );
}

// ---- store-games.test.ts: pairing codes -----------------------------------------------------------

#[tokio::test]
async fn pairing_signs_a_new_device_in_as_the_person_who_asked() {
    let t = make_app(|_| {}).await;
    let sam = t.user("sam", "password1", Role::User, false).await;
    let b = t.bearer(sam.id).await;
    let h = [("authorization", b.as_str())];
    assert_eq!(
        t.post("/api/auth/pair", &[], json!({})).await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(t.get("/api/auth/providers", &[]).await.json()["pairing"], true);

    let code = t.post("/api/auth/pair", &h, json!({})).await.json()["code"]
        .as_str()
        .unwrap()
        .to_string();
    let wrong = t
        .post("/api/auth/pair/redeem", &[], json!({ "code": "AAAA-AAAA" }))
        .await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    let browser = t.post("/api/auth/pair/redeem", &[], json!({ "code": code })).await;
    assert_eq!(browser.json()["user"]["username"], "sam");
    let cookie = browser.cookie();
    assert_eq!(
        t.get("/api/me", &[("cookie", &cookie)]).await.json()["user"]["username"],
        "sam"
    );
    let used = t.post("/api/auth/pair/redeem", &[], json!({ "code": code })).await;
    assert_eq!(used.status, StatusCode::UNAUTHORIZED, "a code works once");

    let for_app = t.post("/api/auth/pair", &h, json!({})).await.json()["code"]
        .as_str()
        .unwrap()
        .to_string();
    let token = t
        .post(
            "/api/auth/pair/redeem",
            &[],
            json!({ "code": for_app, "client": true, "device": "Ally" }),
        )
        .await;
    assert!(token.json()["token"].as_str().unwrap().starts_with("gmt_"));
}

#[tokio::test]
async fn pairing_stops_guessing_after_ten_wrong_codes() {
    let t = make_app(|_| {}).await;
    for _ in 0..10 {
        t.post("/api/auth/pair/redeem", &[], json!({ "code": "BBBB-BBBB" }))
            .await;
    }
    let r = t
        .post("/api/auth/pair/redeem", &[], json!({ "code": "BBBB-BBBB" }))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn service_token_is_an_admin_without_a_profile() {
    let t = make_app(|c| c.api_token = "svc".into()).await;
    let me = t.get("/api/me", &[("authorization", "Bearer svc")]).await.json();
    assert_eq!(me, json!({ "user": null, "role": "admin", "via": "service" }));
    let tokens = t.get("/api/me/tokens", &[("authorization", "Bearer svc")]).await;
    assert_eq!(tokens.status, StatusCode::BAD_REQUEST);
    // ?token= works where a header can't be set (downloads in a browser).
    assert_eq!(t.get("/api/games?token=svc", &[]).await.status, StatusCode::OK);
}

// ---- mfa.test.ts: passkeys -----------------------------------------------------------------

/// A software passkey, as a phone or security key would answer (mfa.test.ts `SoftKey`).
struct SoftKey {
    key: p256::ecdsa::SigningKey,
    id: String,
    count: u32,
}

fn b64u(b: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn sha(b: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(b).to_vec()
}

/// The bits of CBOR the test needs.
enum C {
    I(i64),
    T(&'static str),
    B(Vec<u8>),
    M(Vec<(C, C)>),
}

fn cbor(v: &C) -> Vec<u8> {
    fn head(major: u8, n: u64) -> Vec<u8> {
        match n {
            0..=23 => vec![(major << 5) | n as u8],
            24..=255 => vec![(major << 5) | 24, n as u8],
            _ => {
                let mut v = vec![(major << 5) | 25];
                v.extend((n as u16).to_be_bytes());
                v
            }
        }
    }
    match v {
        C::I(n) if *n >= 0 => head(0, *n as u64),
        C::I(n) => head(1, (-1 - n) as u64),
        C::T(s) => [head(3, s.len() as u64), s.as_bytes().to_vec()].concat(),
        C::B(b) => [head(2, b.len() as u64), b.clone()].concat(),
        C::M(m) => {
            let mut out = head(5, m.len() as u64);
            for (k, v) in m {
                out.extend(cbor(k));
                out.extend(cbor(v));
            }
            out
        }
    }
}

const HOST: &str = "localhost";

impl SoftKey {
    fn new() -> Self {
        Self {
            key: p256::ecdsa::SigningKey::from_bytes(&[7u8; 32].into()).unwrap(),
            id: b64u(b"soft-key-1"),
            count: 0,
        }
    }

    fn create(&self, challenge: &str) -> Value {
        let point = self.key.verifying_key().to_encoded_point(false);
        let cose = C::M(vec![
            (C::I(1), C::I(2)),
            (C::I(3), C::I(-7)),
            (C::I(-1), C::I(1)),
            (C::I(-2), C::B(point.x().unwrap().to_vec())),
            (C::I(-3), C::B(point.y().unwrap().to_vec())),
        ]);
        let cred = b"soft-key-1".to_vec();
        let mut auth = sha(HOST.as_bytes());
        auth.push(0x45);
        auth.extend([0u8; 4]);
        auth.extend([0u8; 16]);
        auth.extend((cred.len() as u16).to_be_bytes());
        auth.extend(&cred);
        auth.extend(cbor(&cose));
        let client =
            json!({ "type": "webauthn.create", "challenge": challenge, "origin": format!("http://{HOST}:5173") });
        let att = C::M(vec![
            (C::T("fmt"), C::T("none")),
            (C::T("attStmt"), C::M(vec![])),
            (C::T("authData"), C::B(auth)),
        ]);
        json!({ "id": self.id, "response": { "clientDataJSON": b64u(client.to_string().as_bytes()), "attestationObject": b64u(&cbor(&att)) } })
    }

    fn get(&mut self, challenge: &str, origin: &str) -> Value {
        use p256::ecdsa::signature::Signer;
        self.count += 1;
        let mut auth = sha(HOST.as_bytes());
        auth.push(0x05);
        auth.extend(self.count.to_be_bytes());
        let client = json!({ "type": "webauthn.get", "challenge": challenge, "origin": origin }).to_string();
        let mut signed = auth.clone();
        signed.extend(sha(client.as_bytes()));
        let sig: p256::ecdsa::Signature = self.key.sign(&signed);
        json!({ "id": self.id, "response": {
            "clientDataJSON": b64u(client.as_bytes()),
            "authenticatorData": b64u(&auth),
            "signature": b64u(sig.to_der().as_bytes()),
        } })
    }
}

#[tokio::test]
async fn adds_a_passkey_and_signs_in_with_it() {
    let t = make_app(|_| {}).await;
    t.user("mum", "password123", Role::Admin, false).await;
    let host = format!("{HOST}:5173");
    let login = t
        .send(
            Method::POST,
            "/api/auth/login",
            &[("host", &host)],
            Some(json!({ "username": "mum", "password": "password123" })),
            None,
        )
        .await;
    let cookie = login.cookie();
    let me = [("cookie", cookie.as_str()), ("host", host.as_str())];

    let mut key = SoftKey::new();
    let reg = t.post("/api/me/security/passkeys/options", &me, json!({})).await.json();
    assert_eq!(reg["rp"]["id"], HOST);
    assert_eq!(reg["attestation"], "none");
    let added = t
        .post(
            "/api/me/security/passkeys",
            &me,
            json!({ "credential": key.create(reg["challenge"].as_str().unwrap()), "name": "Phone" }),
        )
        .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.text);
    assert_eq!(added.json()["passkey"]["name"], "Phone");
    assert_eq!(
        added.json()["recoveryCodes"].as_array().unwrap().len(),
        10,
        "the first passkey comes with recovery codes"
    );
    // The stored key is SPKI DER, as the TS server stores it.
    let stored: String = t
        .state
        .with_db(|c, _| Ok(c.query_row("SELECT public_key FROM passkeys", [], |r| r.get(0))?))
        .await
        .unwrap();
    assert!(stored.starts_with("MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE"), "{stored}");

    // Used on its own, without a password.
    let h = [("host", host.as_str())];
    let opts = t.post("/api/auth/passkey/options", &h, json!({})).await.json();
    assert_eq!(opts["userVerification"], "required");
    let challenge = opts["challenge"].as_str().unwrap().to_string();
    let answer = key.get(&challenge, &format!("http://{HOST}:5173"));
    let signed_in = t.post("/api/auth/passkey", &h, json!({ "credential": answer })).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{}", signed_in.text);
    assert_eq!(signed_in.json()["user"]["username"], "mum");
    assert!(signed_in.cookie().starts_with("gm_session="));
    // Replaying the same answer fails: the challenge is used up.
    let again = t.post("/api/auth/passkey", &h, json!({ "credential": answer })).await;
    assert_eq!(again.status, StatusCode::UNAUTHORIZED);
    // A phishing site's origin doesn't pass.
    let o2 = t.post("/api/auth/passkey/options", &h, json!({})).await.json();
    let phish = key.get(o2["challenge"].as_str().unwrap(), "https://evil.example");
    assert_eq!(
        t.post("/api/auth/passkey", &h, json!({ "credential": phish }))
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    // Another address is another site.
    let o3 = t
        .post("/api/auth/passkey/options", &[("host", "other.lan")], json!({}))
        .await
        .json();
    let elsewhere = key.get(o3["challenge"].as_str().unwrap(), "http://other.lan");
    assert_eq!(
        t.post(
            "/api/auth/passkey",
            &[("host", "other.lan")],
            json!({ "credential": elsewhere })
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );

    // After a password, the passkey is the second step.
    let step1 = t
        .send(
            Method::POST,
            "/api/auth/login",
            &h,
            Some(json!({ "username": "mum", "password": "password123" })),
            None,
        )
        .await;
    let mfa = step1.json()["mfa"].clone();
    assert_eq!(mfa["passkey"], true);
    assert_eq!(mfa["totp"], false);
    let ticket = mfa["ticket"].as_str().unwrap();
    let o4 = t
        .post("/api/auth/passkey/options", &h, json!({ "ticket": ticket }))
        .await
        .json();
    assert_eq!(o4["allowCredentials"][0]["id"], key.id);
    let second = key.get(o4["challenge"].as_str().unwrap(), &format!("http://{HOST}:5173"));
    let done = t
        .post(
            "/api/auth/passkey",
            &h,
            json!({ "credential": second, "ticket": ticket }),
        )
        .await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.text);

    // Removing it turns two-step sign-in off again.
    let status = t.get("/api/me/security", &me).await.json();
    assert_eq!(status["passkeys"].as_array().unwrap().len(), 1);
    let id = status["passkeys"][0]["id"].as_str().unwrap().to_string();
    let after = t
        .send(
            Method::DELETE,
            &format!("/api/me/security/passkeys/{id}"),
            &me,
            None,
            None,
        )
        .await
        .json();
    assert_eq!(after["passkeys"], json!([]));
    assert_eq!(after["recoveryLeft"], 0);
}
