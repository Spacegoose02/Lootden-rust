//! `GET /api/home`: the home page's rows (routes/games.ts).

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::State;
use lootden_shared::platforms::PC_PLATFORM;
use lootden_shared::{FeaturedGame, GameSummary, HomeData, HomeGame, HomeSection, ResumeGame, UserGameState};
use rusqlite::Connection;

use crate::auth::Principal;
use crate::library::{GameQuery, Library};
use crate::{AppError, AppState, users};

pub async fn home(State(state): State<AppState>, p: Principal) -> Result<Json<HomeData>, AppError> {
    let kid = p.kid_mode;
    let admin = p.role == lootden_shared::Role::Admin;
    let user = p.user.as_ref().map(|u| u.id);
    let data = state
        .with_db(move |c, lib| {
            let mine = match user {
                Some(id) => Some(users::game_states(c, id)?),
                None => None,
            };
            Ok(build(c, lib, kid, admin, mine)?)
        })
        .await?;
    Ok(Json(data))
}

/// The rows, as the TS route builds them. `mine` is the person's installs and play (None for
/// the service token).
pub fn build(
    c: &Connection,
    lib: &Library,
    kid_safe: bool,
    admin: bool,
    mine: Option<Vec<UserGameState>>,
) -> rusqlite::Result<HomeData> {
    // The home page is the PC shelf; emulated games get one row of their own.
    let everything = lib.list(
        c,
        &GameQuery {
            kid_safe,
            ..Default::default()
        },
    )?;
    let all: Vec<GameSummary> = everything
        .iter()
        .filter(|g| g.platform == PC_PLATFORM)
        .cloned()
        .collect();
    let with_art = |g: &GameSummary| -> rusqlite::Result<FeaturedGame> {
        let d = lib.get(c, &g.id)?;
        Ok(FeaturedGame {
            summary: g.clone(),
            background_url: d.as_ref().and_then(|d| d.background_url.clone()),
            blurb: d
                .as_ref()
                .and_then(|d| d.metadata.as_ref())
                .and_then(|m| m.summary.as_ref())
                .map(|s| s.encode_utf16().take(280).collect::<Vec<u16>>())
                .map(|u| String::from_utf16_lossy(&u)),
        })
    };
    let plain = |games: Vec<GameSummary>| {
        games
            .into_iter()
            .map(|summary| HomeGame {
                summary,
                last_played_at: None,
            })
            .collect::<Vec<_>>()
    };
    let mut sections: Vec<HomeSection> = Vec::new();
    let add = |sections: &mut Vec<HomeSection>, id: &str, title: &str, games: Vec<HomeGame>| {
        if !games.is_empty() {
            sections.push(HomeSection {
                id: id.into(),
                title: title.into(),
                games: games.into_iter().take(20).collect(),
            });
        }
    };
    let mut resume = None;

    if let Some(mine) = mine {
        let by_id: HashMap<&str, &GameSummary> = everything.iter().map(|g| (g.id.as_str(), g)).collect();
        let games = |ids: Vec<&str>| -> Vec<GameSummary> {
            let mut seen = HashSet::new();
            ids.into_iter()
                .filter(|id| seen.insert(*id))
                .filter_map(|id| by_id.get(id).map(|g| (*g).clone()))
                .collect()
        };
        // Installed on any of this person's devices, last played or installed first. Not cut to
        // 20, so the desktop app still finds its own.
        let mut installed: Vec<&UserGameState> = mine
            .iter()
            .filter(|s| s.installed_at.is_some() && s.uninstalled_at.is_none())
            .collect();
        let key = |s: &UserGameState| {
            s.last_played_at
                .clone()
                .or_else(|| s.installed_at.clone())
                .unwrap_or_default()
        };
        installed.sort_by_key(|s| std::cmp::Reverse(key(s)));
        let installed_games = games(installed.iter().map(|s| s.game_id.as_str()).collect());
        if !installed_games.is_empty() {
            sections.push(HomeSection {
                id: "installed".into(),
                title: "Installed".into(),
                games: plain(installed_games.into_iter().take(100).collect()),
            });
        }
        let mut played: Vec<&UserGameState> = mine.iter().filter(|s| s.last_played_at.is_some()).collect();
        played.sort_by(|a, b| b.last_played_at.cmp(&a.last_played_at));
        let mut last_at: HashMap<&str, &str> = HashMap::new();
        for s in &played {
            last_at
                .entry(s.game_id.as_str())
                .or_insert(s.last_played_at.as_deref().unwrap_or_default());
        }
        let continued = games(played.iter().map(|s| s.game_id.as_str()).collect())
            .into_iter()
            .map(|g| {
                let at = last_at.get(g.id.as_str()).map(|s| s.to_string());
                HomeGame {
                    summary: g,
                    last_played_at: at,
                }
            })
            .collect();
        add(&mut sections, "continue", "Continue playing", continued);
        // The game played last leads the page, with its play time across this person's devices.
        let last = played
            .iter()
            .filter_map(|s| by_id.get(s.game_id.as_str()))
            .find(|g| g.platform == PC_PLATFORM);
        if let Some(last) = last {
            let states: Vec<&UserGameState> = mine.iter().filter(|s| s.game_id == last.id).collect();
            resume = Some(ResumeGame {
                game: with_art(last)?,
                playtime_seconds: states.iter().map(|s| s.playtime_seconds).sum(),
                last_played_at: states
                    .iter()
                    .filter_map(|s| s.last_played_at.clone())
                    .max()
                    .unwrap_or_default(),
            });
        }
    }
    // Disc images and installers wait for an admin to install them once in the app.
    if admin {
        add(
            &mut sections,
            "setup",
            "Needs setting up",
            plain(all.iter().filter(|g| g.needs_setup.is_some()).cloned().collect()),
        );
        // Copies that are behind GOG, itch.io or Steam (the daily update check).
        let behind: std::collections::HashSet<String> = crate::versions::behind(c, lib)?
            .into_iter()
            .map(|v| v.game_id)
            .collect();
        add(
            &mut sections,
            "updates",
            "Updates available",
            plain(all.iter().filter(|g| behind.contains(&g.id)).cloned().collect()),
        );
    }
    let recent = |platform: &str| GameQuery {
        kid_safe,
        platform: Some(platform.into()),
        sort: Some("added".into()),
        desc: true,
        limit: Some(20),
        ..Default::default()
    };
    add(
        &mut sections,
        "recent",
        "Recently added",
        plain(lib.list(c, &recent(PC_PLATFORM))?),
    );
    add(
        &mut sections,
        "emulation",
        "New on the Emulation shelf",
        plain(lib.list(c, &recent("emulated"))?),
    );
    let mut top: Vec<GameSummary> = all.iter().filter(|g| g.rating.is_some()).cloned().collect();
    top.sort_by_key(|g| std::cmp::Reverse(g.rating));
    add(&mut sections, "top", "Top rated", plain(top));
    let pick = |f: &dyn Fn(&GameSummary) -> bool| plain(all.iter().filter(|g| f(g)).cloned().collect());
    add(
        &mut sections,
        "controller",
        "Great with a controller",
        pick(&|g| g.controller_support == Some(lootden_shared::ControllerSupport::Full)),
    );
    // Couch co-op, split screen and party games, for family night.
    add(
        &mut sections,
        "together",
        "Play together",
        pick(&|g| g.together.iter().any(|t| t == "couch" || t == "split" || t == "party")),
    );
    if !kid_safe {
        add(
            &mut sections,
            "kids",
            "Family friendly",
            pick(&|g| g.kid_safe == Some(true)),
        );
    }
    for genre in lib.genres(c, kid_safe, Some(PC_PLATFORM.into()))?.into_iter().take(6) {
        let games = pick(&|g| g.genres.contains(&genre.name));
        add(&mut sections, &format!("genre:{}", genre.name), &genre.name, games);
    }
    let mut with_cover: Vec<&GameSummary> = all.iter().filter(|g| g.cover_url.is_some()).collect();
    shuffle(&mut with_cover);
    let featured = with_cover
        .into_iter()
        .take(6)
        .map(with_art)
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(HomeData {
        featured,
        sections,
        resume,
    })
}

/// A fresh order each time, like the TS `sort(() => Math.random() - 0.5)`.
fn shuffle<T>(v: &mut [T]) {
    for i in (1..v.len()).rev() {
        let mut b = [0u8; 4];
        let _ = getrandom::fill(&mut b);
        let j = (u32::from_le_bytes(b) as usize) % (i + 1);
        v.swap(i, j);
    }
}
