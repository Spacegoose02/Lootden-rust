//! Games from the person's other stores (components/StoreGames.tsx, StoreGameCard.tsx and the
//! store rows of pages/Home.tsx): the store game card, the Library's store section and the home
//! page's Continue playing, Play on your Xbox and Recently played on your other stores rows.
//!
//! As a browser sees them: nothing can tell what this PC's launchers have installed, so Play
//! just hands over to the store's launcher and nothing says Installed or Install.

use std::collections::HashSet;

use dioxus::prelude::*;
use lootden_client::{Client, encode_component};
use lootden_shared::HomeGame;
use lootden_shared::addons::{StoreGame, XBOX_CONSOLE_ADDON, xbox_remote_play_url};
use lootden_shared::collate::locale_compare;
use lootden_shared::roblox::ROBLOX_ADDON;
use serde_json::json;

use crate::components::{Cover, GameCard, format_playtime, parse_iso_ms};
use crate::{Query, Route};

/// `addon:externalId`, a store game's key.
pub fn store_key(g: &StoreGame) -> String {
    format!("{}:{}", g.addon, g.external_id)
}

/// Whether a store game plays by streaming it from the person's own Xbox console.
pub fn is_remote_play(addon: &str) -> bool {
    addon == XBOX_CONSOLE_ADDON
}

/// The store game's page. Games only found on one PC carry their title, as the server doesn't know them.
pub fn store_game_route(g: &StoreGame) -> Route {
    let titled = g.art_url.as_deref().is_some_and(|a| a.contains("?title="));
    Route::StoreGame {
        addon: g.addon.clone(),
        id: g.external_id.clone(),
        query: if titled {
            Query::from_pairs(&[("title", &g.title)])
        } else {
            Query::default()
        },
    }
}

/// Edition words that don't make a different game (shared `duplicateKey`).
const EDITION_WORDS: &[&[&str]] = &[
    &["goty"],
    &["game", "of", "the", "year"],
    &["definitive"],
    &["complete"],
    &["remastered"],
    &["enhanced"],
    &["deluxe"],
];

/// Store games that are the same game: one from LootDen's library, or the same title on several
/// stores (shared `duplicateKey`).
pub fn duplicate_key(g: &StoreGame) -> String {
    if let Some(id) = &g.library_game_id {
        return format!("lib:{id}");
    }
    let lower: String = g
        .title
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '®' | '™' | '©'))
        .collect();
    let words: Vec<&str> = lower
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit()))
        .filter(|w| !w.is_empty())
        .collect();
    let mut out: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < words.len() {
        if let Some(p) = EDITION_WORDS.iter().find(|p| words[i..].starts_with(p)) {
            i += p.len();
            if words.get(i) == Some(&"edition") {
                i += 1;
            }
            continue;
        }
        out.push(words[i]);
        i += 1;
    }
    format!("t:{}", out.join(" "))
}

/// The later of two ISO times, as `Date.parse` compares them.
fn later(a: Option<String>, b: Option<String>) -> Option<String> {
    match (a, b) {
        (None, b) => b,
        (a, None) => a,
        (Some(a), Some(b)) => match (parse_iso_ms(&a), parse_iso_ms(&b)) {
            (Some(x), Some(y)) if x >= y => Some(a),
            _ => Some(b),
        },
    }
}

/// The Xbox add-on and the Xbox console add-on both list a console game by the same title id:
/// one card stays, the console's (it can stream), with the other copy's play time, last played
/// date, cover and store page (shared `mergeXboxCopies`; a browser has no copies on this PC).
pub fn merge_xbox_copies(games: Vec<StoreGame>) -> Vec<StoreGame> {
    let mut out = games;
    let mut dropped = vec![false; out.len()];
    for i in 0..out.len() {
        if out[i].addon != "xbox" {
            continue;
        }
        let Some(c) = out
            .iter()
            .position(|x| x.addon == XBOX_CONSOLE_ADDON && x.external_id == out[i].external_id)
        else {
            continue;
        };
        let g = out[i].clone();
        let base = &mut out[c];
        base.cover_url = base.cover_url.take().or(g.cover_url);
        base.store_url = base.store_url.take().or(g.store_url);
        let most = base.playtime_seconds.unwrap_or(0).max(g.playtime_seconds.unwrap_or(0));
        base.playtime_seconds = (most != 0).then_some(most);
        base.last_played_at = later(base.last_played_at.take(), g.last_played_at);
        dropped[i] = true;
    }
    out.into_iter()
        .zip(dropped)
        .filter(|(_, d)| !d)
        .map(|(g, _)| g)
        .collect()
}

/// The store games that pass the filters, one per game: the same game on several stores is one
/// card (the most played copy leads) with the other stores beside it, sorted by title
/// (StoreGames.tsx `StoreSection`).
pub fn store_matches(
    games: &[StoreGame],
    search: &str,
    store: &str,
    keep: impl Fn(&StoreGame) -> bool,
    library_ids: Option<&HashSet<String>>,
) -> Vec<(StoreGame, Vec<String>)> {
    let q = search.trim().to_lowercase();
    let mut groups: Vec<(String, Vec<&StoreGame>)> = Vec::new();
    for g in games {
        if !(q.is_empty() || g.title.to_lowercase().contains(&q)) || !(store.is_empty() || g.addon == store) || !keep(g)
        {
            continue;
        }
        // Already shown as a LootDen game above (its page has "Also on" with Play there).
        if let (Some(ids), Some(id)) = (library_ids, &g.library_game_id)
            && ids.contains(id)
        {
            continue;
        }
        let k = if store.is_empty() {
            duplicate_key(g)
        } else {
            store_key(g)
        };
        match groups.iter_mut().find(|(key, _)| *key == k) {
            Some((_, list)) => list.push(g),
            None => groups.push((k, vec![g])),
        }
    }
    let mut out: Vec<(StoreGame, Vec<String>)> = groups
        .into_iter()
        .map(|(_, mut list)| {
            // Stable, so the first store wins a tie.
            list.sort_by_key(|g| std::cmp::Reverse(g.playtime_seconds.unwrap_or(0)));
            let lead = list[0].clone();
            let others = list[1..].iter().map(|g| g.store.clone()).collect();
            (lead, others)
        })
        .collect();
    out.sort_by(|a, b| locale_compare(&a.0.title, &b.0.title));
    out
}

/// This person's store games (`GET /api/store-games`), None until they arrive.
#[derive(Clone, Copy, PartialEq)]
pub struct StoreGames(pub Signal<Option<Vec<StoreGame>>>);

impl StoreGames {
    pub fn list(&self) -> Vec<StoreGame> {
        self.0.read().clone().unwrap_or_default()
    }
}

pub fn use_store_games() -> StoreGames {
    let client = use_context::<Client>();
    let mut games = use_signal(|| None::<Vec<StoreGame>>);
    use_hook(move || {
        spawn(async move {
            // A failure (or no stores connected) just leaves the store games out.
            let list = client
                .send_as::<Vec<StoreGame>>("GET", "/api/store-games", None)
                .await
                .unwrap_or_default();
            games.set(Some(merge_xbox_copies(list)));
        });
    });
    StoreGames(games)
}

/// Puts a store game at the front of Continue playing. Best effort: a failure doesn't stop the game.
fn store_played(client: &Client, g: &StoreGame) {
    let client = client.clone();
    let path = format!(
        "/api/store-games/{}/{}/played",
        encode_component(&g.addon),
        encode_component(&g.external_id)
    );
    let body = json!({ "title": g.title });
    spawn(async move {
        let _ = client.send_json("POST", &path, Some(&body)).await;
    });
}

/// The stream page for a Play remotely link, without LootDen's own `#product=` part.
fn remote_play_url(launch: Option<&str>) -> String {
    let url = launch.unwrap_or_default();
    let url = url.split('#').next().unwrap_or_default();
    if url.is_empty() {
        xbox_remote_play_url(None)
    } else {
        url.to_string()
    }
}

/// A game from another store: cover, store badge, and Play / In LootDen / Store.
#[component]
pub fn StoreGameCard(game: StoreGame, #[props(default)] also_on: Vec<String>) -> Element {
    let client = use_context::<Client>();
    let g = game;
    let badge = format!(
        "badge launcher-badge launcher-{}",
        g.addon
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
    );
    let remote = is_remote_play(&g.addon);
    let cover = g.cover_url.clone().or(g.art_url.clone());
    let background = g.cover_url.as_ref().and(g.art_url.clone());
    let played = g
        .playtime_seconds
        .filter(|p| *p > 0)
        .map(|p| format!(" {}", format_playtime(p)));
    let also = also_on.join(", ");
    let (c1, c2, g1, g2) = (client.clone(), client.clone(), g.clone(), g.clone());
    rsx! {
        div { class: "card store-card",
            // The cover and title open the game's page, like a LootDen game's card.
            Link { to: store_game_route(&g), class: "store-card-link", aria_label: "{g.title}",
                Cover { id: store_key(&g), title: g.title.clone(), cover_url: cover, background_url: background }
                div { class: "card-body",
                    div { class: "card-title", title: "{g.title}", "{g.title}" }
                    div { class: "card-meta",
                        span { class: "{badge}", "{g.store}" }
                        if !also_on.is_empty() {
                            span { class: "badge also-on", title: "Also on {also}", "+{also_on.len()}" }
                        }
                        if let Some(p) = played {
                            "{p}"
                        }
                    }
                }
            }
            div { class: "card-body store-card-actions",
                div { class: "store-actions",
                    // An Xbox console game isn't on this PC at all: it streams from the console.
                    if remote {
                        a {
                            class: "button small primary",
                            href: remote_play_url(g.launch_url.as_deref()),
                            target: "_blank",
                            rel: "noreferrer",
                            title: "Streams your Xbox in LootDen's browser, full screen. Sign in under Profile, This computer, Xbox remote play for LootDen's own player",
                            onclick: move |_| store_played(&c1, &g1),
                            "▶ Play remotely"
                        }
                    } else if let Some(url) = g.launch_url.clone() {
                        a {
                            class: "button small primary",
                            href: "{url}",
                            title: "Opens the store's launcher to install or play it",
                            onclick: move |_| store_played(&c2, &g2),
                            "Play"
                        }
                    }
                    if let Some(id) = &g.library_game_id {
                        Link { class: "button small secondary", to: Route::game(id), title: "This game is on your LootDen server too", "In LootDen" }
                    }
                    if let Some(u) = g.store_url.as_ref().filter(|_| g.addon != ROBLOX_ADDON) {
                        a { class: "button small ghost", href: "{u}", target: "_blank", rel: "noreferrer", "Store" }
                    }
                }
            }
        }
    }
}

/// The Library's store games: under the LootDen ones (the first 48, with a link to the rest), or
/// alone when one store or every store is picked. `hidden`, `favourites` and `tag` are the
/// Library's mark filters.
#[component]
pub fn StoreSection(
    store_games: StoreGames,
    search: String,
    /// One store's games alone.
    store: String,
    /// Every store's games alone, without the LootDen ones above them.
    all: bool,
    only_installed: bool,
    hidden: String,
    favourites: bool,
    tag: String,
    /// The LootDen games shown above: the same game on a store merges into them.
    library_ids: Option<HashSet<String>>,
) -> Element {
    let marks = crate::marks::use_marks();
    let alone = all || !store.is_empty();
    let games = store_games.list();
    // A browser can't tell what's installed on this PC, so "Installed" has no store games.
    let matches = if only_installed {
        Vec::new()
    } else {
        store_matches(
            &games,
            &search,
            &store,
            |g| {
                crate::marks::passes(
                    &marks.get(&format!("store:{}", store_key(g))),
                    &hidden,
                    favourites,
                    &tag,
                )
            },
            library_ids.as_ref(),
        )
    };
    if matches.is_empty() {
        return if alone {
            rsx! {
                p { class: "muted",
                    if store.is_empty() { "No games from your other stores match." } else { "No games from that store match." }
                }
            }
        } else {
            rsx! {}
        };
    }
    let total = matches.len();
    let limit = if alone { total } else { 48 };
    rsx! {
        section { class: "store-matches",
            if !alone {
                h2 { class: "collection-title", "On your other stores" }
            } else {
                p { class: "muted count", "{total} games" }
            }
            div { class: "grid store-grid", "data-nav-zone": "",
                for (g, others) in matches.into_iter().take(limit) {
                    StoreGameCard { key: "{store_key(&g)}", game: g, also_on: others }
                }
            }
            if limit < total {
                p {
                    Link { to: Route::library(&[("tab", "all"), ("source", "stores")]), class: "button ghost",
                        "See all {total} from your other stores"
                    }
                }
            }
        }
    }
}

/// Store games the person hasn't hidden.
fn visible(store: &StoreGames, marks: &crate::marks::Marks) -> Vec<StoreGame> {
    store
        .list()
        .into_iter()
        .filter(|g| !marks.get(&format!("store:{}", store_key(g))).hidden)
        .collect()
}

fn played_ms(iso: Option<&str>) -> f64 {
    iso.and_then(parse_iso_ms).unwrap_or(0.0)
}

/// A Continue playing card: a LootDen game or a store game.
enum Resume {
    LootDen(Box<HomeGame>),
    Store(Box<StoreGame>),
}

/// The Continue playing row's keys, newest first: LootDen games and store games,
/// mixed by when they were last played, 20 at most (Home.tsx `resumeItems`).
fn resume_items(lootden: &[HomeGame], store: &[StoreGame]) -> Vec<Resume> {
    let mut items: Vec<(f64, Resume)> = lootden
        .iter()
        .map(|g| {
            (
                played_ms(g.last_played_at.as_deref()),
                Resume::LootDen(Box::new(g.clone())),
            )
        })
        .chain(store.iter().filter(|g| g.last_played_at.is_some()).map(|g| {
            (
                played_ms(g.last_played_at.as_deref()),
                Resume::Store(Box::new(g.clone())),
            )
        }))
        .collect();
    items.sort_by(|a, b| b.0.total_cmp(&a.0));
    items.into_iter().take(20).map(|(_, x)| x).collect()
}

/// Continue playing: the LootDen games someone is in the middle of, with the store games played
/// lately mixed in by when they were last played. A browser can't tell what's installed, so it
/// keeps every device's.
#[component]
pub fn ContinueRow(games: Vec<HomeGame>, store: StoreGames) -> Element {
    let marks = crate::marks::use_marks();
    let items = resume_items(&games, &visible(&store, &marks));
    if items.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "row",
            h2 { {crate::t("Continue playing")} }
            div { class: "row-track",
                for item in items {
                    match item {
                        Resume::LootDen(g) => rsx! { GameCard { key: "{g.summary.id}", game: g.summary.clone() } },
                        Resume::Store(g) => rsx! { StoreGameCard { key: "{store_key(&g)}", game: *g } },
                    }
                }
            }
        }
    }
}

/// Games on the Xbox console get a shelf of their own (Play remotely streams them).
#[component]
pub fn XboxRow(store: StoreGames) -> Element {
    let marks = crate::marks::use_marks();
    let mut on_xbox: Vec<StoreGame> = visible(&store, &marks)
        .into_iter()
        .filter(|g| is_remote_play(&g.addon))
        .collect();
    on_xbox.sort_by(|a, b| {
        played_ms(b.last_played_at.as_deref())
            .total_cmp(&played_ms(a.last_played_at.as_deref()))
            .then_with(|| locale_compare(&a.title, &b.title))
    });
    on_xbox.truncate(20);
    if on_xbox.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "row",
            div { class: "row-head",
                h2 { "🎮 Play on your Xbox" }
                span { class: "muted small row-sub", "Streams from your console with Play remotely" }
                Link { to: Route::library(&[("tab", "all"), ("source", XBOX_CONSOLE_ADDON)]), class: "muted small", "All Xbox console games" }
            }
            div { class: "row-track",
                for g in on_xbox {
                    StoreGameCard { key: "{store_key(&g)}", game: g }
                }
            }
        }
    }
}

/// Store games played lately that Continue playing (`continued`, its LootDen games) left out.
#[component]
pub fn StoreRecentRow(store: StoreGames, continued: Vec<HomeGame>) -> Element {
    let marks = crate::marks::use_marks();
    let games = visible(&store, &marks);
    let in_continue: HashSet<String> = resume_items(&continued, &games)
        .into_iter()
        .filter_map(|x| match x {
            Resume::Store(g) => Some(store_key(&g)),
            Resume::LootDen(_) => None,
        })
        .collect();
    let mut recent: Vec<StoreGame> = games
        .into_iter()
        .filter(|g| g.last_played_at.is_some() && !is_remote_play(&g.addon))
        .collect();
    recent.sort_by(|a, b| played_ms(b.last_played_at.as_deref()).total_cmp(&played_ms(a.last_played_at.as_deref())));
    recent.truncate(20);
    recent.retain(|g| !in_continue.contains(&store_key(g)));
    if recent.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "row",
            div { class: "row-head",
                h2 { "Recently played on your other stores" }
                Link { to: Route::library(&[("tab", "all"), ("source", "stores")]), class: "muted small", "All store games" }
            }
            div { class: "row-track",
                for g in recent {
                    StoreGameCard { key: "{store_key(&g)}", game: g }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sg(addon: &str, id: &str, title: &str) -> StoreGame {
        StoreGame {
            addon: addon.into(),
            store: addon.to_uppercase(),
            external_id: id.into(),
            title: title.into(),
            cover_url: None,
            store_url: None,
            launch_url: None,
            playtime_seconds: None,
            last_played_at: None,
            library_game_id: None,
            art_url: None,
        }
    }

    #[test]
    fn same_game_across_stores_shares_a_key() {
        assert_eq!(duplicate_key(&sg("steam", "1", "Skyrim® Special")), "t:skyrim special");
        assert_eq!(
            duplicate_key(&sg("gog", "2", "The Witcher 3: Game of the Year Edition")),
            "t:the witcher 3"
        );
        assert_eq!(
            duplicate_key(&sg("epic", "3", "Control Ultimate")),
            "t:control ultimate"
        );
        assert_eq!(duplicate_key(&sg("gog", "4", "Edition Wars")), "t:edition wars");
        let mut lib = sg("steam", "5", "X");
        lib.library_game_id = Some("abc".into());
        assert_eq!(duplicate_key(&lib), "lib:abc");
    }

    #[test]
    fn groups_by_game_and_sorts_by_title() {
        let mut a = sg("steam", "1", "Portal");
        a.playtime_seconds = Some(10);
        let mut b = sg("gog", "2", "Portal");
        b.playtime_seconds = Some(100);
        let c = sg("epic", "3", "Abzu");
        let m = store_matches(&[a.clone(), b, c], "", "", |_| true, None);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].0.title, "Abzu");
        assert_eq!(m[1].0.addon, "gog");
        assert_eq!(m[1].1, vec!["STEAM".to_string()]);
        // One store alone: each copy is its own card.
        let m = store_matches(&[a.clone()], "port", "steam", |_| true, None);
        assert_eq!(m.len(), 1);
        let mut lib = a;
        lib.library_game_id = Some("g1".into());
        let ids: HashSet<String> = ["g1".to_string()].into();
        assert!(store_matches(&[lib], "", "", |_| true, Some(&ids)).is_empty());
    }

    #[test]
    fn merges_xbox_console_copies() {
        let mut x = sg("xbox", "T1", "Halo");
        x.playtime_seconds = Some(50);
        x.cover_url = Some("c".into());
        x.last_played_at = Some("2026-02-01T00:00:00Z".into());
        let mut c = sg(XBOX_CONSOLE_ADDON, "T1", "Halo");
        c.last_played_at = Some("2026-01-01T00:00:00Z".into());
        let out = merge_xbox_copies(vec![x, c, sg("xbox", "T2", "Forza")]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].addon, XBOX_CONSOLE_ADDON);
        assert_eq!(out[0].playtime_seconds, Some(50));
        assert_eq!(out[0].cover_url.as_deref(), Some("c"));
        assert_eq!(out[0].last_played_at.as_deref(), Some("2026-02-01T00:00:00Z"));
        assert_eq!(
            remote_play_url(Some("https://x/launch/A#product=9")),
            "https://x/launch/A"
        );
    }

    #[test]
    fn continue_mixes_by_play_time() {
        let mut s = sg("steam", "1", "Portal");
        s.last_played_at = Some("2026-03-01T00:00:00Z".into());
        let items = resume_items(&[], &[s, sg("gog", "2", "Never played")]);
        assert_eq!(items.len(), 1);
        assert!(matches!(items[0], Resume::Store(_)));
    }
}
