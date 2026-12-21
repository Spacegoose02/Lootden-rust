//! The home page (pages/Home.tsx): the game played last or the Featured banner, then the
//! library's rows: Continue playing, Installed, Play together, Recently added, Top rated, Great
//! with a controller, and the rest of the server's rows. Above them, who's playing now and the
//! next game night (pages/nowplaying.rs); below, the newest shots from the family wall.
//!
//! Store games (Steam, Xbox...) join Continue playing and have rows of their own
//! (pages/storegames.rs). Not here yet: news, videos, the release calendar and the
//! play time card.

use dioxus::prelude::*;
use lootden_client::Client;
use lootden_shared::{FeaturedGame, GameSummary, HomeData, HomeSection, ResumeGame};

use crate::components::{
    Badges, Cover, CoverSkeletons, GameCard, GameRow, LoadError, day_month, format_playtime, now_ms, parse_iso_ms,
};
use crate::layout::use_me;
use crate::local::LocalCommand;
use crate::{Appearance, Nav, Route};

/// A word under a row (Home.tsx `NOTES`).
fn note(id: &str) -> Option<String> {
    (id == "setup").then(|| {
        "These are still installers or disc images. Install one once in the Windows app (Run installer, then Upload installed game) and everyone after you gets a ready-to-play download.".to_string()
    })
}

/// "played today", "played 3 days ago", "played 12 Dec".
fn last_played(iso: &str) -> String {
    let days = parse_iso_ms(iso)
        .map(|t| ((now_ms() - t) / 86_400_000.0).floor() as i64)
        .unwrap_or(0);
    match days {
        d if d < 1 => "played today".into(),
        d if d < 2 => "played yesterday".into(),
        d if d < 7 => format!("played {d} days ago"),
        _ => format!("played {}", day_month(iso)),
    }
}

/// A blurb cut at a word, as the hero shows it.
fn blurb(text: &str) -> String {
    if text.encode_utf16().count() >= 280 {
        let cut = text.trim_end();
        let cut = match cut.rfind(char::is_whitespace) {
            Some(i) => &cut[..i],
            None => cut,
        };
        format!("{}…", cut.trim_end())
    } else {
        text.to_string()
    }
}

fn games(s: &HomeSection) -> Vec<GameSummary> {
    s.games.iter().map(|g| g.summary.clone()).collect()
}

#[component]
pub fn Home() -> Element {
    let client = use_context::<Client>();
    let me = use_me();
    let kid = me.user.as_ref().is_some_and(|u| u.kid_mode);
    let mut attempt = use_signal(|| 0u32);
    let data = use_resource(move || {
        let client = client.clone();
        let _ = attempt();
        async move { client.home().await }
    });
    let look = use_context::<Appearance>();
    let poster = look.poster.read().clone();
    let nav = use_context::<Nav>();
    let store = crate::pages::storegames::use_store_games();

    let data: HomeData = match &*data.read() {
        None => {
            return rsx! {
                div { class: "skeleton home-hero-skeleton", role: "status", aria_label: "Loading" }
                CoverSkeletons { count: 8 }
            };
        }
        Some(Err(e)) => {
            return rsx! {
                LoadError { what: "your library", message: e.message(), on_retry: move |_| attempt += 1 }
            };
        }
        Some(Ok(d)) => d.clone(),
    };
    if data.sections.is_empty() {
        return rsx! {
            div { class: "empty",
                h1 { "Your library is empty" }
                p { class: "muted",
                    "Put games in the server's games folder (one folder per game, or one archive per game). They show up here automatically."
                }
                if !kid {
                    p {
                        Link { class: "button primary", to: Route::from_path("/discover"), "Discover games" }
                    }
                }
            }
        };
    }

    let mut sections = data.sections.clone();
    let mut take = |id: &str| sections.iter().position(|s| s.id == id).map(|i| sections.remove(i));
    let installed = take("installed");
    let continued = take("continue");
    let together = take("together");
    let recent = take("recent");
    let top = take("top");
    let controller = take("controller");
    let rest = sections;

    // The controller's rows on the native renderer, top to bottom.
    let rows: Vec<Vec<String>> = [&continued, &installed, &together, &recent, &top, &controller]
        .into_iter()
        .flatten()
        .chain(rest.iter())
        .map(|s| s.games.iter().take(20).map(|g| g.summary.id.clone()).collect())
        .collect();
    use_effect(use_reactive!(|rows| nav.set_rows(rows)));

    let resume = data.resume.clone().filter(|_| poster != "off");
    rsx! {
        crate::pages::playtime::PlayTimeCard { compact: true }
        crate::pages::nowplaying::NowPlayingStrip {}
        crate::pages::nowplaying::NextGameNight {}
        if let Some(r) = resume {
            ResumeHero { game: r }
        } else if !data.featured.is_empty() && poster != "off" {
            Featured { featured: data.featured.clone(), poster: poster.clone() }
        }
        crate::pages::storegames::ContinueRow { games: continued.as_ref().map(|c| c.games.clone()).unwrap_or_default(), store }
        if let Some(i) = installed {
            section { class: "row row-installed",
                div { class: "row-head",
                    h2 { {crate::t("Installed")} }
                    Link { to: Route::library(&[("tab", "installed")]), class: "muted small", "All installed" }
                }
                div { class: "row-track",
                    for g in i.games.iter() {
                        GameCard { key: "{g.summary.id}", game: g.summary.clone() }
                    }
                }
            }
        }
        crate::pages::storegames::XboxRow { store }
        if let Some(t) = together {
            section { class: "row",
                div { class: "row-head",
                    h2 { "👥 " {crate::t("Play together")} }
                    span { class: "muted small row-sub", "Couch co-op, split screen and party games" }
                    Link { to: Route::library(&[("tab", "all"), ("together", "any")]), class: "muted small", "All of them" }
                }
                div { class: "row-track",
                    for g in t.games.iter().take(20) {
                        GameCard { key: "{g.summary.id}", game: g.summary.clone() }
                    }
                }
            }
        }
        crate::pages::shelves::HomeShelves {}
        crate::pages::storegames::StoreRecentRow { store, continued: continued.map(|c| c.games).unwrap_or_default() }
        for s in [recent, top, controller].into_iter().flatten().chain(rest) {
            GameRow { key: "{s.id}", title: s.title.clone(), games: games(&s), note: note(&s.id) }
        }
        HomeScreenshots {}
    }
}

/// The newest shots from the family wall (Screenshots.tsx `HomeScreenshots`).
#[component]
fn HomeScreenshots() -> Element {
    let client = use_context::<Client>();
    let live = crate::live::use_live();
    let shots = use_resource(move || {
        let client = client.clone();
        // Again when someone shares or reacts.
        let _ = live.tick("screenshots");
        async move { client.get_json("/api/screenshots?limit=8").await.ok() }
    });
    let client = use_context::<Client>();
    let list = shots
        .read()
        .clone()
        .flatten()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    if list.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "row",
            div { class: "row-head",
                h2 { "📸 From the family wall" }
                Link { to: Route::from_path("/screenshots"), class: "muted small", "See them all" }
            }
            div { class: "shot-strip",
                for s in list {
                    {
                        let by = s["by"]["name"].as_str().unwrap_or_default().to_string();
                        let title = match s["game"]["title"].as_str() {
                            Some(g) => format!("{by} · {g}"),
                            None => by.clone(),
                        };
                        let reactions: String = s["reactions"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|r| r["emoji"].as_str())
                            .collect();
                        let src = client.url(s["imageUrl"].as_str().unwrap_or_default());
                        rsx! {
                            Link { key: "{s[\"id\"]}", to: Route::from_path("/screenshots"), class: "shot-mini", title: "{title}",
                                img { src, alt: "", loading: "lazy" }
                                span { class: "small",
                                    "{by}"
                                    if !reactions.is_empty() { " · {reactions}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The Featured banner: a few games with art, one at a time, changing every 8 seconds.
#[component]
fn Featured(featured: Vec<FeaturedGame>, poster: String) -> Element {
    let mut slide = use_signal(|| 0usize);
    let count = featured.len();
    use_future(move || async move {
        loop {
            crate::sleep(8000).await;
            slide.with_mut(|s| *s = (*s + 1) % count.max(1));
        }
    });
    let client = use_context::<Client>();
    let at = *slide.read() % count.max(1);
    let hero = &featured[at];
    let art = hero
        .background_url
        .clone()
        .or(hero.summary.cover_url.clone())
        .map(|u| client.url(&u));
    let wide = hero.background_url.is_some();
    rsx! {
        section { class: "hero hero-{poster}",
            div {
                class: if wide { "hero-bg wide" } else { "hero-bg" },
                style: art.map(|a| crate::components::banner_art_style(&a)),
            }
            // Every featured game is laid out in the same spot and only the current one shows, so
            // the banner is as tall as the tallest and the page doesn't jump when it changes.
            div { class: "hero-slides",
                for (i , g) in featured.iter().enumerate() {
                    div {
                        key: "{g.summary.id}",
                        class: if i == at { "hero-content active" } else { "hero-content" },
                        aria_hidden: i != at,
                        inert: i != at,
                        Link { to: Route::game(&g.summary.id), tabindex: "-1",
                            Cover { id: g.summary.id.clone(), title: g.summary.title.clone(), cover_url: g.summary.cover_url.clone(), hero: true }
                        }
                        div {
                            p { class: "eyebrow", "Featured" }
                            h1 { "{g.summary.title}" }
                            p { class: "muted",
                                {
                                    [g.summary.release_year.map(|y| y.to_string()), Some(g.summary.genres.iter().take(3).cloned().collect::<Vec<_>>().join(", "))]
                                        .into_iter()
                                        .flatten()
                                        .filter(|s| !s.is_empty())
                                        .collect::<Vec<_>>()
                                        .join(" · ")
                                }
                            }
                            Badges { game: g.summary.clone() }
                            if let Some(b) = &g.blurb {
                                p { class: "hero-blurb", "{blurb(b)}" }
                            }
                            Link { to: Route::game(&g.summary.id), class: "button primary", "View game" }
                        }
                    }
                }
            }
            div { class: "hero-dots",
                for (i , g) in featured.iter().enumerate() {
                    button {
                        key: "{g.summary.id}",
                        class: if i == at { "dot active" } else { "dot" },
                        aria_label: "Show {g.summary.title}",
                        onclick: move |_| slide.set(i),
                    }
                }
            }
        }
    }
}

/// The game played last, full width: pick up where you left off.
#[component]
fn ResumeHero(game: ResumeGame) -> Element {
    let client = use_context::<Client>();
    let local = crate::local::use_local();
    let g = &game.game.summary;
    let art = game
        .game
        .background_url
        .clone()
        .or(g.cover_url.clone())
        .map(|u| client.url(&u));
    let cover_only = game.game.background_url.is_none();
    let plain = art.is_none();
    let meta = [
        (game.playtime_seconds >= 60).then(|| format!("{} played", format_playtime(game.playtime_seconds))),
        Some(last_played(&game.last_played_at)),
        Some(g.genres.iter().take(2).cloned().collect::<Vec<_>>().join(", ")).filter(|s| !s.is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    rsx! {
        section { class: if plain { "console-hero plain" } else { "console-hero" }, aria_label: crate::t("Continue playing"),
            if let Some(a) = art {
                div {
                    class: if cover_only { "console-hero-art cover" } else { "console-hero-art" },
                    style: "background-image: url(\"{a}\")",
                }
            }
            div { class: "console-hero-body",
                p { class: "eyebrow", {crate::t("Continue playing")} }
                h1 { "{g.title}" }
                p { class: "console-hero-meta", "{meta}" }
                div { class: "console-hero-actions",
                    // The desktop app plays it from here when it's installed on this PC.
                    if let Some(local) = local.filter(|l| l.game(&g.id).is_some_and(|x| !x.needs_setup)) {
                        if local.running.read().as_deref() == Some(g.id.as_str()) {
                            button { class: "button primary play-big", onclick: { let id = g.id.clone(); move |_| local.send(LocalCommand::Stop(id.clone())) }, "Stop" }
                        } else {
                            button { class: "button primary play-big", onclick: { let id = g.id.clone(); move |_| local.send(LocalCommand::Play(id.clone())) }, "▶ Play" }
                        }
                    } else {
                        Link { to: Route::game(&g.id), class: "button primary play-big", "Open" }
                    }
                    Link { to: Route::game(&g.id), class: "button glass", "Details" }
                    Link { to: Route::library(&[("tab", "installed")]), class: "button glass", {crate::t("Library")} }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blurbs_are_cut_at_a_word() {
        assert_eq!(blurb("short"), "short");
        let long = "word ".repeat(56) + "end";
        let b = blurb(&long);
        assert!(b.ends_with("word…"), "{b}");
        assert!(b.len() < long.len());
    }

    #[test]
    fn says_when_played() {
        let ms = now_ms();
        let iso = |days_ago: f64| {
            // Back to an ISO string through the parser's inverse is overkill: use whole days from 1970.
            let t = (ms - days_ago * 86_400_000.0) / 1000.0;
            let days = (t / 86400.0).floor() as i64;
            let secs = t as i64 - days * 86400;
            // civil_from_days
            let z = days + 719468;
            let era = z.div_euclid(146097);
            let doe = z - era * 146097;
            let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let d = doy - (153 * mp + 2) / 5 + 1;
            let m = if mp < 10 { mp + 3 } else { mp - 9 };
            let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
            format!(
                "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
                secs / 3600,
                secs % 3600 / 60,
                secs % 60
            )
        };
        assert_eq!(last_played(&iso(0.1)), "played today");
        assert_eq!(last_played(&iso(1.5)), "played yesterday");
        assert_eq!(last_played(&iso(3.5)), "played 3 days ago");
        assert!(last_played(&iso(30.0)).starts_with("played "));
    }
}
