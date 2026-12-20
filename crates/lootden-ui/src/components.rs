//! Pieces shared by the pages: covers, game cards and rows, badges, the version tag, and the
//! loading, error and empty states (Cover.tsx, GameCard.tsx, Badges.tsx, VersionTag.tsx,
//! States.tsx, LibraryLayout.tsx's InstalledPill).

use std::cmp::Ordering;

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::packages::{PackageKind, compare_version, version_label};
use lootden_shared::{ControllerSupport, GameSummary, SetupKind, platform_info, together_label};

use crate::Route;

/// The inline style of a page's art layer (`.hero-bg`, `.detail-bg`). The native renderer
/// (Blitz) has no `filter` or `mask-image` and doesn't paint `::after` or an inset shadow
/// over the image, so there the art is darkened and faded by a gradient drawn in the same
/// background, above the picture (`--bg-35` and friends: the theme's background at that
/// opacity, theme.rs).
pub fn art_style(url: &str) -> String {
    if crate::native_renderer() {
        format!(
            "background-image: linear-gradient(to bottom, var(--bg-35), var(--bg-60) 45%, var(--bg)), url(\"{url}\")"
        )
    } else {
        format!("background-image: url(\"{url}\")")
    }
}

/// The Featured banner's art: darkened the same on every theme, light ones included, as
/// styles.css does with `brightness(0.55)`, because the banner's text is always white.
pub fn banner_art_style(url: &str) -> String {
    if crate::native_renderer() {
        format!("background-image: linear-gradient(rgba(0, 0, 0, 0.5), rgba(0, 0, 0, 0.5)), url(\"{url}\")")
    } else {
        format!("background-image: url(\"{url}\")")
    }
}

/// "1.5 GB" (api.ts `formatBytes`).
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// "45 min" or "3.2 h" (api.ts `formatPlaytime`).
pub fn format_playtime(seconds: i64) -> String {
    if seconds < 3600 {
        format!("{} min", (seconds as f64 / 60.0).round())
    } else {
        format!("{:.1} h", seconds as f64 / 3600.0)
    }
}

/// The hue of a game's generated placeholder tile (Cover.tsx's hash).
fn hue(id: &str) -> u32 {
    id.chars().fold(0u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32)) % 360
}

/// Cover art. If the cover is missing or won't load, the game's background is used, then a
/// generated tile with the title.
#[component]
pub fn Cover(
    id: String,
    title: String,
    cover_url: Option<String>,
    #[props(default)] background_url: Option<String>,
    #[props(default)] hero: bool,
) -> Element {
    // Failures are remembered per address, so one broken image doesn't blank the next game shown
    // in the same spot (the Featured banner reuses this component as it rotates).
    let mut failed = use_signal(Vec::<String>::new);
    let client = use_context::<Client>();
    let size = if hero { "cover-hero" } else { "cover-card" };
    let ok = |u: &Option<String>| u.as_ref().filter(|u| !failed.read().contains(u)).cloned();
    if let Some(url) = ok(&cover_url) {
        let src = client.url(&url);
        if hero {
            return rsx! {
                img { class: "cover cover-hero cover-natural", src: "{src}", alt: "", onerror: move |_| failed.write().push(url.clone()) }
            };
        }
        // Cards keep one shape; art of another shape is fitted whole over a blurred copy.
        return rsx! {
            div { class: "cover {size} cover-frame",
                span { class: "cover-blur", style: "background-image: url(\"{src}\")" }
                img { src: "{src}", alt: "", loading: "lazy", onerror: move |_| failed.write().push(url.clone()) }
            }
        };
    }
    if let Some(url) = ok(&background_url) {
        let src = client.url(&url);
        return rsx! {
            img { class: "cover {size}", src: "{src}", alt: "", onerror: move |_| failed.write().push(url.clone()) }
        };
    }
    let h = hue(&id);
    let h2 = (h + 50) % 360;
    rsx! {
        div {
            class: "cover {size} cover-placeholder",
            style: "background: linear-gradient(150deg, hsl({h} 55% 32%), hsl({h2} 60% 18%)); --tint: hsl({h} 70% 55%)",
            span { "{title}" }
        }
    }
}

/// The small marks under a game's title: system, controller, kid-safe, play together...
#[component]
pub fn Badges(game: GameSummary, #[props(default)] compact: bool) -> Element {
    let platform = (game.platform != "pc").then(|| platform_info(&game.platform));
    let together_title = game
        .together
        .iter()
        .map(|t| together_label(t))
        .collect::<Vec<_>>()
        .join(", ");
    rsx! {
        div { class: if compact { "badges badges-compact" } else { "badges" },
            if let Some(p) = platform {
                span { class: "badge badge-platform", style: "border-color: {p.color}", title: "{p.name}", "{p.short}" }
            }
            match game.controller_support {
                Some(ControllerSupport::Full) => rsx! {
                    span { class: "badge badge-pad", title: "Full controller support", if compact { "🎮 " } else { "🎮 Controller" } }
                },
                Some(ControllerSupport::Partial) => rsx! {
                    span { class: "badge badge-pad-partial", title: "Partial controller support", if compact { "🎮 ½" } else { "🎮 Partial" } }
                },
                _ => rsx! {},
            }
            if game.kid_safe == Some(true) {
                span { class: "badge badge-kid", title: "Suitable for kids", if compact { "★" } else { "Kid-safe" } }
            }
            if !game.together.is_empty() {
                if compact {
                    span { class: "badge badge-together", title: "{together_title}", "👥" }
                } else {
                    for t in game.together.iter() {
                        span { key: "{t}", class: "badge badge-together", "👥 {together_label(t)}" }
                    }
                }
            }
            if let (Some(r), false) = (game.rating, compact) {
                span { class: "badge", "{r}/100" }
            }
            if game.packed && !compact {
                span { class: "badge badge-muted", title: "Unpacked automatically after download", "Packed" }
            }
            match game.needs_setup {
                Some(SetupKind::Disc) => rsx! { span { class: "badge badge-muted", title: "Install once with the app, then it installs like any other game", "Disc image" } },
                Some(SetupKind::Installer) => rsx! { span { class: "badge badge-muted", title: "Install once with the app, then it installs like any other game", "Installer" } },
                None => rsx! {},
            }
        }
    }
}

/// Up to date, behind, or not checked (VersionTag.tsx `versionStatus`).
#[derive(Debug, Clone, PartialEq)]
pub struct VersionStatus {
    pub label: String,
    /// "current", "outdated" or "unknown".
    pub state: &'static str,
    pub note: String,
}

/// A store version worth showing as a version ("1.2", "Build 123"); itch.io sometimes gives a date.
fn looks_like_version(v: &str) -> bool {
    v.chars().next().is_some_and(|c| c.is_ascii_digit()) || v.to_lowercase().starts_with("build ")
}

pub fn version_status(game: &GameSummary, installed: Option<&str>) -> Option<VersionStatus> {
    if game.kind != PackageKind::Game {
        return None;
    }
    let latest = game.latest_version.as_deref();
    let store = game.store_version.as_ref();
    let here = installed.is_some_and(|v| !v.is_empty());
    let version = installed.filter(|v| !v.is_empty()).or(game.version.as_deref());
    let copy = if here { "this PC's copy" } else { "this copy" };
    let vl = version_label;
    if let Some(latest) = latest
        && version.is_none_or(|v| compare_version(latest, v) == Ordering::Greater)
    {
        return Some(VersionStatus {
            label: match version {
                Some(v) => format!("{} → {}", vl(v), vl(latest)),
                None => format!("Update {}", vl(latest)),
            },
            state: "outdated",
            note: match version {
                Some(v) if here => format!(
                    "Out of date: this PC has {}, the server has an update to {}",
                    vl(v),
                    vl(latest)
                ),
                Some(v) => format!("Out of date: {}, the server has an update to {}", vl(v), vl(latest)),
                None => format!("Out of date: the server has an update to {}", vl(latest)),
            },
        });
    }
    let where_ = store
        .map(|s| match s.source.as_str() {
            "gog" => "GOG",
            "steam" => "Steam",
            "itch" => "itch.io",
            _ => "the store",
        })
        .unwrap_or("");
    let store_latest = store
        .and_then(|s| s.latest.as_deref())
        .filter(|v| looks_like_version(v));
    // The check is from before this copy was replaced with one at (or past) the store's version.
    let caught_up = matches!((version, store_latest), (Some(v), Some(s)) if compare_version(s, v) != Ordering::Greater);
    if store.is_some_and(|s| s.behind) && !caught_up {
        let label = match (version, store_latest) {
            (Some(v), Some(s)) => format!("{} → {}", vl(v), vl(s)),
            (Some(v), None) => format!("{} · update", vl(v)),
            (None, Some(s)) => format!("Update {}", vl(s)),
            (None, None) => "Update available".into(),
        };
        let has = store_latest.map(vl).unwrap_or_else(|| "a newer version".into());
        let tail = version.map(|v| format!(", {copy} is {}", vl(v))).unwrap_or_default();
        return Some(VersionStatus {
            label,
            state: "outdated",
            note: format!("Out of date: {where_} has {has}{tail}"),
        });
    }
    let v = version?;
    if store.is_some() {
        let who = if here { "this PC has " } else { "" };
        return Some(VersionStatus {
            label: vl(v),
            state: "current",
            note: format!("Up to date: {who}{}, matching {where_}", vl(v)),
        });
    }
    if here && latest.is_some() {
        return Some(VersionStatus {
            label: vl(v),
            state: "current",
            note: format!("Up to date: this PC has {}, the newest version on the server", vl(v)),
        });
    }
    Some(VersionStatus {
        label: vl(v),
        state: "unknown",
        note: format!(
            "{}: the newest version on the server, not compared with a store yet",
            vl(v)
        ),
    })
}

/// The game's version on its cover: green when up to date, amber when behind, grey when not checked.
#[component]
pub fn VersionTag(
    game: GameSummary,
    #[props(default)] installed: Option<String>,
    #[props(default)] inline: bool,
) -> Element {
    let Some(s) = version_status(&game, installed.as_deref()) else {
        return rsx! {};
    };
    let class = if inline {
        format!("version-tag version-{} version-inline", s.state)
    } else {
        format!("version-tag version-{}", s.state)
    };
    rsx! {
        span { class: "{class}", title: "{s.note}", aria_label: "{s.note}",
            span { class: "version-dot", aria_hidden: "true" }
            "{s.label}"
        }
    }
}

/// A game's card: cover, version, title, year and genre, badges. Opens the game.
#[component]
pub fn GameCard(game: GameSummary, #[props(default)] installed_version: Option<String>) -> Element {
    let focus = crate::nav::use_pad_focus(&game.id);
    let preview = crate::preview::use_hover_preview(&game.id);
    // The controller's selection resting on the card starts it too.
    use_effect(use_reactive((&focus,), move |(f,)| {
        if f { preview.start() } else { preview.stop() }
    }));
    let trailer = preview.trailer.read().clone();
    let class = match (focus, trailer.is_some()) {
        (true, true) => "card pad-focus previewing",
        (true, false) => "card pad-focus",
        (false, true) => "card previewing",
        (false, false) => "card",
    };
    let meta = format!(
        "{}{}",
        game.release_year.map(|y| y.to_string()).unwrap_or_default(),
        game.genres.first().map(|g| format!(" · {g}")).unwrap_or_default()
    );
    rsx! {
        Link {
            to: Route::game(&game.id),
            class,
            aria_label: "{game.title}",
            "data-game": "{game.id}",
            // Link takes no pointer handlers, so a box-less wrapper hears them for the card.
            // The controller's selection arrives here as a "pad" pointer (preview.rs `idle::listen`).
            div {
                class: "card-hover",
                style: "display: contents",
                onpointerenter: move |e: PointerEvent| {
                    if matches!(e.data().pointer_type().as_str(), "mouse" | "pad") {
                        preview.start();
                    }
                },
                onpointerleave: move |_| preview.stop(),
                Cover { id: game.id.clone(), title: game.title.clone(), cover_url: game.cover_url.clone() }
                if let Some(t) = trailer {
                    div { class: "card-preview", "aria-hidden": "true",
                        crate::preview::TrailerPreview { trailer: t, title: game.title.clone() }
                    }
                }
                VersionTag { game: game.clone(), installed: installed_version }
                div { class: "card-body",
                    div { class: "card-title", "{game.title}" }
                    div { class: "card-meta", "{meta}" }
                    Badges { game: game.clone(), compact: true }
                }
            }
        }
    }
}

/// A row of game cards that scrolls sideways (GameCard.tsx `GameRow`).
#[component]
pub fn GameRow(title: String, games: Vec<GameSummary>, #[props(default)] note: Option<String>) -> Element {
    rsx! {
        section { class: "row",
            h2 { {crate::t(&title)} }
            if let Some(n) = note {
                p { class: "muted small row-note", "{n}" }
            }
            div { class: "row-track",
                for g in games {
                    GameCard { key: "{g.id}", game: g }
                }
            }
        }
    }
}

/// The installed mark on a cover.
#[component]
pub fn InstalledPill(#[props(default = "Installed".to_string())] label: String) -> Element {
    rsx! {
        span { class: "installed-pill", title: "{label}",
            span { class: "installed-glyph", aria_hidden: "true" }
            "{label}"
        }
    }
}

/// Cover-shaped placeholders while a list of games loads, laid out like the real grid.
#[component]
pub fn CoverSkeletons(
    #[props(default = 12)] count: usize,
    #[props(default = "Loading games".to_string())] label: String,
) -> Element {
    rsx! {
        div { class: "grid", role: "status", aria_label: "{label}",
            for i in 0..count {
                div { key: "{i}", aria_hidden: "true",
                    div { class: "skeleton skeleton-card" }
                    div { class: "skeleton skeleton-line", style: "width: {55 + (i * 17) % 35}%" }
                }
            }
        }
    }
}

/// Row-shaped placeholders for lists (downloads, panels).
#[component]
pub fn RowSkeletons(
    #[props(default = 3)] count: usize,
    #[props(default = "Loading".to_string())] label: String,
) -> Element {
    rsx! {
        div { role: "status", aria_label: "{label}",
            for i in 0..count {
                div { key: "{i}", class: "skeleton skeleton-row", aria_hidden: "true" }
            }
        }
    }
}

/// "Couldn't load" in place of the part that failed, with a way to try again.
#[component]
pub fn LoadError(
    what: String,
    #[props(default)] message: Option<String>,
    #[props(default)] on_retry: Option<EventHandler<()>>,
) -> Element {
    rsx! {
        div { class: "load-error", role: "alert",
            span { class: "load-error-text",
                "Couldn't load {what}."
                if let Some(m) = message {
                    small { "{m}" }
                }
            }
            if let Some(retry) = on_retry {
                button { class: "secondary small", onclick: move |_| retry.call(()), "Try again" }
            }
        }
    }
}

/// Nothing to show, said kindly, with what to do about it.
#[component]
pub fn EmptyState(#[props(default = "🦝".to_string())] icon: String, title: String, children: Element) -> Element {
    rsx! {
        div { class: "empty-state",
            div { class: "empty-state-icon", aria_hidden: "true", "{icon}" }
            p { class: "empty-state-title", "{title}" }
            div { class: "empty-state-body muted", {children} }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_the_web_app() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024 * 1024), "5.0 GB");
        assert_eq!(format_playtime(1800), "30 min");
        assert_eq!(format_playtime(11520), "3.2 h");
    }
}

/// Milliseconds since 1970, now.
pub fn now_ms() -> f64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now()
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as f64)
            .unwrap_or(0.0)
    }
}

/// An ISO 8601 UTC time ("2026-12-19T10:20:30.123Z") as milliseconds since 1970.
pub fn parse_iso_ms(iso: &str) -> Option<f64> {
    let n = |s: Option<&str>| s.and_then(|s| s.parse::<i64>().ok());
    let (date, time) = iso.split_once('T').unwrap_or((iso, "00:00:00"));
    let mut d = date.split('-');
    let (y, m, day) = (n(d.next())?, n(d.next())?, n(d.next())?);
    let time = time.trim_end_matches('Z');
    let time = time.split(['+']).next().unwrap_or(time);
    let mut t = time.split(':');
    let (hh, mm) = (n(t.next()).unwrap_or(0), n(t.next()).unwrap_or(0));
    let secs: f64 = t.next().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    // Days from 1970-01-01 (Howard Hinnant's days_from_civil).
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 86400 + hh * 3600 + mm * 60) as f64 + secs) * 1000.0)
}

/// "12 Dec" for an ISO time.
pub fn day_month(iso: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut d = iso.split('T').next().unwrap_or(iso).split('-').skip(1);
    let m: usize = d.next().and_then(|m| m.parse().ok()).unwrap_or(1);
    let day: u32 = d.next().and_then(|d| d.parse().ok()).unwrap_or(1);
    format!("{day} {}", MONTHS[(m.clamp(1, 12)) - 1])
}

#[cfg(test)]
mod time_tests {
    use super::*;

    #[test]
    fn parses_iso_times() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00.000Z"), Some(0.0));
        assert_eq!(parse_iso_ms("2000-03-01T00:00:01Z"), Some(951_868_801_000.0));
        assert_eq!(parse_iso_ms("2026-12-19T12:30:00.000Z"), Some(1797683400000.0));
        assert_eq!(parse_iso_ms("2026-12-19"), parse_iso_ms("2026-12-19T00:00:00Z"));
        assert_eq!(day_month("2026-12-05T10:00:00Z"), "5 Dec");
    }
}
