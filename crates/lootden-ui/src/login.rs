//! The sign-in page: port of packages/web/src/pages/Login.tsx (first-run admin setup,
//! password sign-in, the two-step code, and signing in with a code from another device).
//!
//! The web app signs in with a session cookie, as the TS web UI does. The desktop app has no
//! cookie jar: it asks for a personal API token (`client: true`) and keeps it (see
//! [`set_token_saver`](crate::set_token_saver)). Passkeys work in the web app only (the native
//! renderer has no WebAuthn).

use dioxus::prelude::*;
use lootden_client::{Client, SignIn};
use lootden_shared::AuthProviders;

use crate::passkeys::{get_passkey, passkeys_work};
use crate::{save_token, t, token_mode};

/// The server's answer when a token sign-in needs the authenticator code in the same request.
const CLIENT_NEEDS_CODE: &str = "This account uses two-step sign-in";

/// What the second step is waiting for.
#[derive(Debug, Clone, PartialEq)]
enum Second {
    /// Browser sign-in: the server's ticket.
    Ticket { ticket: String, totp: bool, passkey: bool },
    /// Token sign-in: send the password again with the code.
    WithPassword,
}

#[cfg(feature = "web")]
fn initial_error() -> String {
    let search = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .unwrap_or_default();
    let raw = search
        .trim_start_matches('?')
        .split('&')
        .find_map(|p| p.strip_prefix("error="))
        .unwrap_or("");
    js_sys::decode_uri_component(&raw.replace('+', " "))
        .ok()
        .and_then(|s| s.as_string())
        .unwrap_or_default()
}

#[cfg(not(feature = "web"))]
fn initial_error() -> String {
    String::new()
}

/// The device name a desktop token is listed under (Profile, API tokens).
fn device_name() -> String {
    "LootDen desktop".into()
}

#[component]
pub fn Login(on_signed_in: EventHandler<()>) -> Element {
    let client = use_context::<Client>();
    let providers = use_resource({
        let client = client.clone();
        move || {
            let client = client.clone();
            async move { client.providers().await }
        }
    });
    let mut username = use_signal(String::new);
    let password = use_signal(String::new);
    // A failed single sign-on comes back as /login?error=... (as in the TS web UI).
    let mut error = use_signal(initial_error);
    let mut busy = use_signal(|| false);
    // Signing in with a code from a device that's signed in already (Profile, Link another device).
    let mut with_code = use_signal(|| false);
    let mut code = use_signal(String::new);
    let mut second = use_signal(|| None::<Second>);
    let mut otp = use_signal(String::new);

    let loaded: Option<AuthProviders> = match &*providers.read_unchecked() {
        Some(Ok(p)) => Some(p.clone()),
        Some(Err(e)) => {
            if error.peek().is_empty() {
                error.set(e.message());
            }
            None
        }
        None => None,
    };
    let setup = loaded.as_ref().is_some_and(|p| p.setup_required);
    let pairing = loaded.as_ref().and_then(|p| p.pairing).unwrap_or(false);
    let oidc = loaded.as_ref().filter(|p| p.oidc.enabled).map(|p| p.oidc.name.clone());

    let go = {
        let client = client.clone();
        move || {
            if *busy.peek() {
                return;
            }
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                let (user, pass) = (username.peek().clone(), password.peek().clone());
                let result: Result<bool, String> = async {
                    let device = device_name();
                    if setup {
                        client.setup(&user, &pass).await.map_err(|e| e.message())?;
                        if token_mode() {
                            let t = client
                                .login(&user, &pass, &device, None)
                                .await
                                .map_err(|e| e.message())?;
                            save_token(&client, Some(t.token));
                        }
                        return Ok(true);
                    }
                    if *with_code.peek() {
                        let wanted = token_mode().then_some(device.as_str());
                        let (_, token) = client
                            .redeem_pairing_code(&code.peek(), wanted)
                            .await
                            .map_err(|e| e.message())?;
                        if token.is_some() {
                            save_token(&client, token);
                        }
                        return Ok(true);
                    }
                    let step = second.peek().clone();
                    match step {
                        Some(Second::Ticket { ticket, .. }) => {
                            client
                                .sign_in_code(&ticket, &otp.peek())
                                .await
                                .map_err(|e| e.message())?;
                            Ok(true)
                        }
                        Some(Second::WithPassword) => {
                            let t = client
                                .login(&user, &pass, &device, Some(&otp.peek()))
                                .await
                                .map_err(|e| e.message())?;
                            save_token(&client, Some(t.token));
                            Ok(true)
                        }
                        None if token_mode() => match client.login(&user, &pass, &device, None).await {
                            Ok(t) => {
                                save_token(&client, Some(t.token));
                                Ok(true)
                            }
                            Err(e) if e.status() == Some(401) && e.message().starts_with(CLIENT_NEEDS_CODE) => {
                                second.set(Some(Second::WithPassword));
                                otp.set(String::new());
                                Ok(false)
                            }
                            Err(e) => Err(e.message()),
                        },
                        None => match client.sign_in(&user, &pass).await.map_err(|e| e.message())? {
                            SignIn::Done(_) => Ok(true),
                            SignIn::Mfa(m) => {
                                second.set(Some(Second::Ticket {
                                    ticket: m.ticket,
                                    totp: m.totp,
                                    passkey: m.passkey,
                                }));
                                otp.set(String::new());
                                Ok(false)
                            }
                        },
                    }
                }
                .await;
                busy.set(false);
                match result {
                    Ok(true) => on_signed_in.call(()),
                    Ok(false) => {}
                    Err(msg) => error.set(msg),
                }
            });
        }
    };
    let submit = {
        let go = go.clone();
        move |e: FormEvent| {
            e.prevent_default();
            go();
        }
    };
    // Blitz 0.2 sends no submit event to the app (neither the button nor Enter in a field
    // reaches `onsubmit`), so the native renderer submits from the button's click and from
    // Enter instead. The web keeps the browser's own form submission.
    let native = crate::native_renderer();
    let click_submit = {
        let go = go.clone();
        move |_: MouseEvent| {
            if native {
                go();
            }
        }
    };
    let enter_submits = move |e: KeyboardEvent| {
        if native && e.key() == Key::Enter {
            go();
        }
    };

    let passkey = {
        let client = client.clone();
        move |_| {
            let client = client.clone();
            spawn(async move {
                busy.set(true);
                error.set(String::new());
                let ticket = match &*second.peek() {
                    Some(Second::Ticket { ticket, .. }) => Some(ticket.clone()),
                    _ => None,
                };
                let result: Result<(), String> = async {
                    let options = client
                        .passkey_options(ticket.as_deref())
                        .await
                        .map_err(|e| e.message())?;
                    let credential = get_passkey(&options).await?;
                    client
                        .sign_in_passkey(credential, ticket.as_deref())
                        .await
                        .map_err(|e| e.message())?;
                    Ok(())
                }
                .await;
                busy.set(false);
                match result {
                    Ok(()) => on_signed_in.call(()),
                    Err(msg) => error.set(msg),
                }
            });
        }
    };
    let step = second.read().clone();
    let passkey_step = matches!(step, Some(Second::Ticket { passkey: true, .. }));
    let totp = !matches!(step, Some(Second::Ticket { totp: false, .. }));
    let pairing_mode = *with_code.read();
    let masked = crate::native_renderer();
    rsx! {
        div { class: "login",
            form { class: "panel login-panel", onsubmit: submit, onkeydown: enter_submits,
                BrandLogo { size: 88 }
                h1 { if setup { {t("Create the admin account")} } else { "LootDen" } }
                if setup {
                    p { class: "muted",
                        "This is the first start. The account you create here manages the library and other profiles."
                    }
                }
                if !error.read().is_empty() {
                    p { class: "error", "{error}" }
                }
                if step.is_some() {
                    p { class: "muted small",
                        if totp {
                            "Enter the code from your authenticator app, or one of your recovery codes."
                        } else {
                            "Use your passkey, or enter one of your recovery codes."
                        }
                    }
                    label {
                        "Code"
                        input {
                            autofocus: true,
                            autocomplete: "one-time-code",
                            inputmode: if totp { "numeric" } else { "text" },
                            spellcheck: false,
                            value: "{otp}",
                            oninput: move |e| otp.set(e.value()),
                            required: !passkey_step,
                        }
                    }
                } else if pairing_mode {
                    p { class: "muted small",
                        "On a device where you're signed in, open Profile and choose Link another device."
                    }
                    label {
                        "Code"
                        input {
                            autofocus: true,
                            autocomplete: "one-time-code",
                            autocapitalize: "characters",
                            spellcheck: false,
                            placeholder: "ABCD-2345",
                            value: "{code}",
                            oninput: move |e| code.set(e.value().to_uppercase()),
                            required: true,
                            minlength: 8,
                            maxlength: 9,
                        }
                    }
                } else {
                    label {
                        {t("Username")}
                        input {
                            autofocus: true,
                            autocomplete: "username",
                            value: "{username}",
                            oninput: move |e| username.set(e.value()),
                            required: true,
                        }
                    }
                    label {
                        {t("Password")}
                        // Blitz 0.2 draws a password field's text in the clear, so the native
                        // renderer draws it transparent with bullets laid over it
                        // (native.css `.masked-field`). Setting the value to bullets instead
                        // would move the caret to the start on every key.
                        if masked {
                            div { class: "masked-field",
                                PasswordInput { setup, password }
                                span { class: "mask", "{MASK.to_string().repeat(password.read().chars().count())}" }
                            }
                        } else {
                            PasswordInput { setup, password }
                        }
                    }
                }
                button { class: "primary", disabled: *busy.read(), onclick: click_submit,
                    if setup { {t("Create admin")} } else if step.is_some() { {t("Continue")} } else { {t("Sign in")} }
                }
                if !setup && passkeys_work() && (step.is_none() || passkey_step) && !pairing_mode {
                    button {
                        r#type: "button",
                        class: "secondary",
                        disabled: *busy.read(),
                        onclick: passkey,
                        if step.is_some() { {t("Use my passkey")} } else { {t("Sign in with a passkey")} }
                    }
                }
                if step.is_some() {
                    button {
                        r#type: "button",
                        class: "ghost",
                        onclick: move |_| {
                            second.set(None);
                            error.set(String::new());
                        },
                        "Back"
                    }
                }
                if !setup && step.is_none() && pairing {
                    button {
                        r#type: "button",
                        class: "ghost",
                        onclick: move |_| {
                            let now = *with_code.peek();
                            with_code.set(!now);
                            error.set(String::new());
                        },
                        if pairing_mode { {t("Sign in with a password")} } else { {t("Sign in with a code")} }
                    }
                }
                // Single sign-on opens the provider's page. The desktop app runs it in the system
                // browser (providers refuse app windows) and gets the sign-in back by a link.
                if let Some(name) = oidc.clone().filter(|_| !setup && !token_mode()) {
                    a { class: "button secondary", href: "/api/auth/oidc/login?returnTo=%2F", "Sign in with {name}" }
                }
                if let (Some(name), Some(start)) = (oidc.filter(|_| !setup && token_mode()), SSO.get().copied()) {
                    button { class: "secondary", onclick: move |_| start(), "Sign in with {name}" }
                }
            }
        }
    }
}

static SSO: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// The desktop app's single sign-on: start opens the provider's page in the system browser.
/// Without it the desktop's sign-in page has no single sign-on button.
pub fn set_sso_starter(start: fn()) {
    let _ = SSO.set(start);
}

/// The LootDen raccoon in the theme's colours (BrandLogo.tsx `logoSvg` with `FROM_CSS`).
#[component]
pub fn BrandLogo(size: u32) -> Element {
    // Drawn again when the theme or logo style changes (the native renderer writes colours in).
    let _look = try_use_context::<crate::Appearance>().map(|a| (a.theme.read().clone(), a.logo.read().clone()));
    let mut svg = logo_svg("ld");
    if crate::native_renderer() {
        // The native renderer sizes inline SVG by its own width and height, not the span's:
        // "100%" came out as the whole top bar's height and the raccoon spilled over the page.
        svg = svg.replacen(
            r#"width="100%" height="100%""#,
            &format!(r#"width="{size}" height="{size}""#),
            1,
        );
    }
    rsx! {
        span {
            class: "brand-logo",
            style: "width: {size}px; height: {size}px",
            dangerous_inner_html: svg,
        }
    }
}

/// What the password field shows for each character when the UI masks it itself.
const MASK: char = '•';

#[component]
fn PasswordInput(setup: bool, password: Signal<String>) -> Element {
    rsx! {
        input {
            r#type: "password",
            autocomplete: if setup { "new-password" } else { "current-password" },
            value: "{password}",
            oninput: move |e| password.set(e.value()),
            required: true,
            minlength: if setup { "8" } else { "0" },
        }
    }
}

/// BrandLogo.tsx `logoSvg`, coloured from the CSS variables styles.css sets on `.brand-logo`.
pub fn logo_svg(id: &str) -> String {
    // The native renderer draws inline SVG as its own document, outside the page's CSS, so
    // var() there comes out black: it gets the current theme's colours written in instead.
    let colors = crate::theme::logo_colors();
    let fixed = crate::native_renderer();
    let pick = |i: usize, var: &'static str| if fixed { colors[i].clone() } else { var.to_string() };
    let (fur_a, fur_b, line) = (
        pick(0, "var(--logo-fur-a)"),
        pick(1, "var(--logo-fur-b)"),
        pick(2, "var(--logo-line)"),
    );
    let (couch_a, couch_b, pad) = (
        pick(3, "var(--logo-couch-a)"),
        pick(4, "var(--logo-couch-b)"),
        pick(5, "var(--logo-pad)"),
    );
    let (button_a, button_b) = (pick(6, "var(--logo-button-a)"), pick(7, "var(--logo-button-b)"));
    let g = format!("{id}-fur");
    let couch = format!("{id}-couch");
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 128 128" width="100%" height="100%" aria-hidden="true">
<defs>
<linearGradient id="{g}" x1="0" y1="0" x2="1" y2="1"><stop offset="0" style="stop-color:{fur_a}"/><stop offset="1" style="stop-color:{fur_b}"/></linearGradient>
<linearGradient id="{couch}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" style="stop-color:{couch_a}"/><stop offset="1" style="stop-color:{couch_b}"/></linearGradient>
</defs>
<path d="M96 70 C110 60 113 40 105 26 C101 20 94 20 92 26" fill="none" stroke="url(#{g})" stroke-width="12" stroke-linecap="round"/>
<path d="M96 70 C110 60 113 40 105 26 C101 20 94 20 92 26" fill="none" style="stroke:{line}" stroke-width="12.5" stroke-dasharray="4 6" stroke-dashoffset="-8"/>
<g transform="translate(32 14)" fill="url(#{g})" style="stroke:{line}" stroke-width="1.5" paint-order="stroke">
<path fill-rule="evenodd" d="M32 55.5 L25 51.5 L17.5 49 L13 45 L7.5 42.5 L11.5 39.5 L8.5 35.5 L13 33.5 L12 26 C11 21 12.5 15.5 15 13 C17.5 10.5 21.5 12 23.5 15.5 Q32 12.5 40.5 15.5 C42.5 12 46.5 10.5 49 13 C51.5 15.5 53 21 52 26 L51 33.5 L55.5 35.5 L52.5 39.5 L56.5 42.5 L51 45 L46.5 49 L39 51.5 Z M30.6 17.5 L33.4 17.5 L33 27 L31 27 Z M14.5 30 C19 24 25 24.5 29 28 L32 30.5 L35 28 C39 24.5 45 24 49.5 30 C46 36.5 40 37 36 35 L32 38.5 L28 35 C24 37 18 36.5 14.5 30 Z M29 43 L35 43 L32 46.6 Z"/>
<circle cx="23" cy="30.4" r="2.5"/><circle cx="41" cy="30.4" r="2.5"/>
</g>
<g fill="url(#{couch})" style="stroke:{line}" stroke-width="3" paint-order="stroke" stroke-linejoin="round">
<rect x="10" y="64" width="108" height="36" rx="14"/>
<rect x="4" y="80" width="26" height="34" rx="10"/><rect x="98" y="80" width="26" height="34" rx="10"/>
<rect x="16" y="98" width="96" height="16" rx="5"/>
</g>
<path d="M22 69 H106" stroke="#ffffff" stroke-opacity="0.16" stroke-width="3" stroke-linecap="round"/>
<path d="M64 100 V113" style="stroke:{line}" stroke-opacity="0.55" stroke-width="2"/>
<g transform="translate(64 66) scale(1.35)">
<path style="fill:{pad};stroke:{line}" stroke-width="2" paint-order="stroke" d="M-15 -5 C-15 -8 -12 -9 -9 -9 L9 -9 C12 -9 15 -8 15 -5 L17 5 C18 9 14 11 11 8 L7 4 L-7 4 L-11 8 C-14 11 -18 9 -17 5 Z"/>
<rect x="-11" y="-4.2" width="7" height="2" rx="0.8" style="fill:{line}"/><rect x="-8.5" y="-6.6" width="2" height="7" rx="0.8" style="fill:{line}"/>
<circle cx="7" cy="-5" r="1.4" style="fill:{button_a}"/><circle cx="10" cy="-2.6" r="1.4" style="fill:{button_b}"/>
</g>
<g fill="url(#{g})" style="stroke:{line}" stroke-width="2.5" paint-order="stroke">
<ellipse cx="40" cy="69" rx="7" ry="5"/><ellipse cx="88" cy="69" rx="7" ry="5"/>
</g>
<g style="stroke:{line}" stroke-width="1.2" stroke-linecap="round" fill="none">
<path d="M37.5 66.5 V70 M40 66 V70.5 M42.5 66.5 V70"/><path d="M85.5 66.5 V70 M88 66 V70.5 M90.5 66.5 V70"/>
</g>
</svg>"##
    )
}
