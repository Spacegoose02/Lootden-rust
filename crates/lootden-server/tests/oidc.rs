//! OIDC single sign-on, ported from the TS server's test/oidc.test.ts. The fake provider here
//! signs ES256 ID tokens (the TS one uses RS256, which the RS256 fixture test in oidc.rs covers
//! with a Node-signed token).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::{
    Form, Json, Router,
    body::Body,
    extract::State as AxState,
    http::{HeaderMap, Request, StatusCode},
    routing::{get, post},
};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use http_body_util::BodyExt;
use lootden_server::{AppState, Config, app, auth, config::Oidc, db, users};
use lootden_shared::Role;
use serde_json::{Value, json};
use sha2::Digest;
use tower::ServiceExt;

#[derive(Clone)]
struct Idp {
    issuer: String,
    claims: Value,
    /// code -> PKCE code_challenge
    codes: Arc<Mutex<HashMap<String, String>>>,
    key: p256::ecdsa::SigningKey,
}

fn b64(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}

/// Minimal OpenID provider: discovery, JWKS and a token endpoint that checks PKCE.
async fn fake_idp(claims: Value) -> Idp {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("http://{}", listener.local_addr().unwrap());
    let idp = Idp {
        issuer: issuer.clone(),
        claims,
        codes: Default::default(),
        key: p256::ecdsa::SigningKey::from_bytes(&[9u8; 32].into()).unwrap(),
    };
    let router = Router::new()
        .route(
            "/.well-known/openid-configuration",
            get(|AxState(i): AxState<Idp>| async move {
                Json(json!({
                    "issuer": i.issuer,
                    "authorization_endpoint": format!("{}/authorize", i.issuer),
                    "token_endpoint": format!("{}/token", i.issuer),
                    "jwks_uri": format!("{}/jwks", i.issuer),
                    "response_types_supported": ["code"],
                    "subject_types_supported": ["public"],
                    "id_token_signing_alg_values_supported": ["ES256"],
                    "code_challenge_methods_supported": ["S256"],
                }))
            }),
        )
        .route(
            "/jwks",
            get(|AxState(i): AxState<Idp>| async move {
                let p = i.key.verifying_key().to_encoded_point(false);
                Json(
                    json!({ "keys": [{ "kty": "EC", "crv": "P-256", "kid": "k1", "alg": "ES256", "use": "sig",
                    "x": b64(p.x().unwrap()), "y": b64(p.y().unwrap()) }] }),
                )
            }),
        )
        .route(
            "/token",
            post(
                |AxState(i): AxState<Idp>, Form(form): Form<HashMap<String, String>>| async move {
                    use p256::ecdsa::signature::Signer;
                    let challenge = i
                        .codes
                        .lock()
                        .unwrap()
                        .remove(form.get("code").map(String::as_str).unwrap_or(""));
                    let verifier = form.get("code_verifier").cloned().unwrap_or_default();
                    if challenge.is_none_or(|c| b64(&sha2::Sha256::digest(verifier.as_bytes())) != c) {
                        return (StatusCode::BAD_REQUEST, Json(json!({ "error": "invalid_grant" })));
                    }
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_secs();
                    let header = b64(json!({ "alg": "ES256", "kid": "k1", "typ": "JWT" })
                        .to_string()
                        .as_bytes());
                    let mut payload = json!({ "iss": i.issuer, "aud": "gm", "iat": now, "exp": now + 300 });
                    payload
                        .as_object_mut()
                        .unwrap()
                        .extend(i.claims.as_object().unwrap().clone());
                    let payload = b64(payload.to_string().as_bytes());
                    let sig: p256::ecdsa::Signature = i.key.sign(format!("{header}.{payload}").as_bytes());
                    (
                        StatusCode::OK,
                        Json(json!({ "access_token": "at", "token_type": "Bearer", "expires_in": 300,
                        "id_token": format!("{header}.{payload}.{}", b64(&sig.to_bytes())) })),
                    )
                },
            ),
        )
        .with_state(idp.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    idp
}

impl Idp {
    /// Plays the person approving the login at the provider: answers the callback path + query.
    fn approve(&self, authorize_url: &str) -> String {
        let q: HashMap<String, String> = url_query(authorize_url);
        let code = format!("code-{}", self.codes.lock().unwrap().len() + rand_suffix());
        self.codes
            .lock()
            .unwrap()
            .insert(code.clone(), q["code_challenge"].clone());
        let redirect = &q["redirect_uri"];
        assert_eq!(redirect, "https://games.example.com/api/auth/oidc/callback");
        format!("/api/auth/oidc/callback?code={code}&state={}", q["state"])
    }
}

fn rand_suffix() -> usize {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos() as usize
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap(), 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn url_query(url: &str) -> HashMap<String, String> {
    url.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or("")
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), decode(v)))
        .collect()
}

struct T {
    router: Router,
    state: AppState,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Res {
    fn location(&self) -> String {
        self.headers
            .get("location")
            .map(|v| v.to_str().unwrap().to_string())
            .unwrap_or_default()
    }

    fn cookie(&self) -> Option<String> {
        self.headers
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .filter(|c| c.starts_with("gm_session=") && c.len() > 11)
            .map(String::from)
    }
}

async fn make_app(idp: &Idp, auto_create: bool, admin_group: &str) -> T {
    let (games, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let config = Config {
        games_dir: games.path().to_path_buf(),
        data_dir: data.path().to_path_buf(),
        public_url: "https://games.example.com".into(),
        oidc: Oidc {
            issuer: idp.issuer.clone(),
            client_id: "gm".into(),
            client_secret: "s3cret".into(),
            name: "TinyAuth".into(),
            scopes: "openid profile email groups".into(),
            auto_create,
            admin_group: admin_group.into(),
        },
        metadata_auto: false,
        ..Config::from_lookup(|_| None)
    };
    let state = AppState::new(db::open_in_memory().unwrap(), &config).unwrap();
    T {
        router: app(state.clone(), None),
        state,
        _dirs: (games, data),
    }
}

impl T {
    async fn get(&self, uri: &str, cookie: Option<&str>) -> Res {
        let mut req = Request::builder().uri(uri);
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Res {
            status,
            headers,
            text: String::from_utf8_lossy(&bytes).into_owned(),
        }
    }

    async fn me(&self, cookie: &str) -> Value {
        serde_json::from_str(&self.get("/api/me", Some(cookie)).await.text).unwrap()
    }

    async fn user(&self, username: &str, email: Option<&str>, sso: Option<&str>, role: Role) -> users::UserRecord {
        let new = users::NewUser {
            username: username.into(),
            email: email.map(String::from),
            sso_username: sso.map(String::from),
            role: Some(role),
            ..Default::default()
        };
        self.state
            .create_user(new, Some("password1".into()), false)
            .await
            .unwrap()
    }

    async fn session(&self, user_id: i64) -> String {
        let t = self
            .state
            .with_db(move |c, _| Ok(auth::create_session(c, user_id, None)?))
            .await
            .unwrap();
        format!("gm_session={t}")
    }

    async fn by_id(&self, id: i64) -> users::UserRecord {
        self.state
            .with_db(move |c, _| Ok(users::by_id(c, id)?))
            .await
            .unwrap()
            .unwrap()
    }

    async fn count(&self) -> i64 {
        self.state.with_db(|c, _| Ok(users::count(c)?)).await.unwrap()
    }

    /// Starts at `start`, approves at the provider, and follows the callback.
    async fn sign_in(&self, idp: &Idp, start: &str, cookie: Option<&str>) -> Res {
        let s = self.get(start, cookie).await;
        assert_eq!(s.status, StatusCode::FOUND, "{}", s.text);
        let cb = idp.approve(&s.location());
        self.get(&cb, cookie).await
    }
}

#[tokio::test]
async fn logs_in_through_the_provider_creates_the_account_and_maps_the_admin_group() {
    let idp = fake_idp(json!({ "sub": "user-42", "preferred_username": "underwood", "name": "Underwood", "email": "u@example.com", "groups": ["gm-admins"] })).await;
    let t = make_app(&idp, true, "gm-admins").await;
    let providers: Value = serde_json::from_str(&t.get("/api/auth/providers", None).await.text).unwrap();
    assert_eq!(
        providers["oidc"],
        json!({ "enabled": true, "name": "TinyAuth", "appHandoff": true })
    );

    let start = t.get("/api/auth/oidc/login?returnTo=/library", None).await;
    assert_eq!(start.status, StatusCode::FOUND);
    let authorize = start.location();
    assert!(
        authorize.starts_with(&format!("{}/authorize", idp.issuer)),
        "{authorize}"
    );
    assert_eq!(url_query(&authorize)["code_challenge_method"], "S256");
    assert_eq!(url_query(&authorize)["scope"], "openid profile email groups");

    let callback = idp.approve(&authorize);
    let done = t.get(&callback, None).await;
    assert_eq!(done.status, StatusCode::FOUND, "{}", done.text);
    assert_eq!(done.location(), "/library");
    let me = t.me(&done.cookie().unwrap()).await;
    assert_eq!(me["user"]["username"], "underwood");
    assert_eq!(me["user"]["email"], "u@example.com");
    assert_eq!(me["role"], "admin");

    // Replaying the same callback fails cleanly.
    let replay = t.get(&callback, None).await;
    assert!(replay.location().starts_with("/login?error="), "{}", replay.location());
}

#[tokio::test]
async fn hands_a_sign_in_from_the_system_browser_back_to_the_desktop_app() {
    let idp = fake_idp(json!({ "sub": "user-7", "preferred_username": "deck", "email": "deck@example.com" })).await;
    let t = make_app(&idp, true, "").await;
    let nonce = "n".repeat(43);
    let done = t
        .sign_in(
            &idp,
            &format!("/api/auth/oidc/login?returnTo=/library&app={nonce}"),
            None,
        )
        .await;
    // The browser gets no session, only a page that opens the app with a one-time code.
    assert_eq!(done.status, StatusCode::OK);
    assert!(done.cookie().is_none());
    let code = done
        .text
        .split("lootden://auth?code=")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();

    // Another app (or a planted link) without the nonce can't use the code, and burns it.
    let wrong = t
        .get(&format!("/api/auth/oidc/app?code={code}&app={}", "x".repeat(43)), None)
        .await;
    assert!(wrong.location().starts_with("/login?error="));
    let late = t
        .get(&format!("/api/auth/oidc/app?code={code}&app={nonce}"), None)
        .await;
    assert!(late.location().starts_with("/login?error="));

    // The app that started it gets the session.
    let again = t
        .sign_in(&idp, &format!("/api/auth/oidc/login?app={nonce}"), None)
        .await;
    let code2 = again
        .text
        .split("code=")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    let redeemed = t
        .get(&format!("/api/auth/oidc/app?code={code2}&app={nonce}"), None)
        .await;
    assert_eq!(redeemed.status, StatusCode::FOUND);
    assert_eq!(redeemed.location(), "/");
    assert_eq!(t.me(&redeemed.cookie().unwrap()).await["user"]["username"], "deck");
}

#[tokio::test]
async fn links_to_an_existing_account_by_email_instead_of_creating_a_duplicate() {
    let idp = fake_idp(json!({ "sub": "abc", "preferred_username": "someone-else", "email": "sam@example.com" })).await;
    let t = make_app(&idp, false, "").await;
    let sam = t.user("sam", Some("sam@example.com"), None, Role::User).await;
    let done = t.sign_in(&idp, "/api/auth/oidc/login", None).await;
    assert_eq!(t.me(&done.cookie().unwrap()).await["user"]["id"], sam.id);
    assert_eq!(t.count().await, 1);
    assert_eq!(t.by_id(sam.id).await.oidc_subject.as_deref(), Some("abc"));
}

#[tokio::test]
async fn lets_a_signed_in_person_link_their_account_and_uses_an_admins_link() {
    let idp = fake_idp(json!({ "sub": "t-1", "preferred_username": "jamie" })).await;
    let t = make_app(&idp, true, "").await;
    let pat = t.user("pat", None, None, Role::Admin).await;
    let cookie = t.session(pat.id).await;
    let done = t
        .sign_in(&idp, "/api/auth/oidc/link?returnTo=/profile", Some(&cookie))
        .await;
    assert_eq!(done.location(), "/profile?linked=1");
    let p = t.by_id(pat.id).await;
    assert_eq!(p.oidc_subject.as_deref(), Some("t-1"));
    assert_eq!(p.sso_username.as_deref(), Some("jamie"));
    let login = t.sign_in(&idp, "/api/auth/oidc/login", None).await;
    assert_eq!(t.me(&login.cookie().unwrap()).await["user"]["id"], pat.id);
    assert_eq!(t.count().await, 1);

    // Linking needs a signed-in person.
    assert_eq!(
        t.get("/api/auth/oidc/link", None).await.status,
        StatusCode::UNAUTHORIZED
    );
    // Another account can't take a provider account that's already linked.
    let lee = t.user("lee", None, None, Role::User).await;
    let lee_cookie = t.session(lee.id).await;
    let refused = t.sign_in(&idp, "/api/auth/oidc/link", Some(&lee_cookie)).await;
    let loc = decode(&refused.location());
    assert!(
        loc.starts_with("/profile?linkError=") && loc.contains("already linked to pat"),
        "{loc}"
    );

    // Admin-made link: the account with TinyAuth username "robin" is used on robin's first sign-in.
    let idp2 = fake_idp(json!({ "sub": "t-2", "preferred_username": "robin" })).await;
    let t2 = make_app(&idp2, true, "").await;
    let kid = t2.user("kiddo", None, Some("robin"), Role::User).await;
    let done = t2.sign_in(&idp2, "/api/auth/oidc/login", None).await;
    assert_eq!(t2.me(&done.cookie().unwrap()).await["user"]["id"], kid.id);
    assert_eq!(t2.by_id(kid.id).await.oidc_subject.as_deref(), Some("t-2"));
    assert_eq!(t2.count().await, 1);
}

#[tokio::test]
async fn never_takes_over_a_local_account_by_username_or_an_unverified_email() {
    for claims in [
        json!({ "sub": "g1", "email": "admin@gmail.com", "email_verified": true }),
        json!({ "sub": "g2", "preferred_username": "admin" }),
        json!({ "sub": "g3", "preferred_username": "someone", "email": "boss@example.com", "email_verified": false }),
    ] {
        let idp = fake_idp(claims.clone()).await;
        let t = make_app(&idp, true, "").await;
        let admin = t.user("admin", Some("boss@example.com"), None, Role::Admin).await;
        let done = t.sign_in(&idp, "/api/auth/oidc/login", None).await;
        assert_eq!(t.by_id(admin.id).await.oidc_subject, None, "{claims}");
        if claims["sub"] != "g3" {
            assert!(
                decode(&done.location()).contains("already an account named admin"),
                "{}",
                done.location()
            );
        }
    }
}

#[tokio::test]
async fn the_settings_test_button_discovers_the_provider() {
    let idp = fake_idp(json!({ "sub": "x" })).await;
    let t = make_app(&idp, true, "").await;
    // The settings Test button discovers the provider.
    let req = Request::builder()
        .method("POST")
        .uri("/api/settings/integrations/oidc/test")
        .header("authorization", format!("Bearer {}", "svc-none"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        t.router.clone().oneshot(req).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let admin = t.user("boss", None, None, Role::Admin).await;
    let cookie = t.session(admin.id).await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/settings/integrations/oidc/test")
        .header("cookie", &cookie)
        .body(Body::empty())
        .unwrap();
    let res = t.router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body["message"], format!("Found {}", idp.issuer));
}
