//! Keyboard and controller navigation (gamepad.ts).
//!
//! In a browser this is the TS app's spatial navigation: arrow keys and a gamepad move focus
//! between on-screen items by position, A activates, B goes back, LB/RB switch sections of the
//! top menu, LT/RT the page's tabs, Y jumps between the filters and the games, R3 goes to the
//! top. The geometry (which item is "next" in a direction) is [`ahead`], [`score`] and
//! [`nearest`], pure functions shared with the web part in `nav_web.rs`, which reads the page
//! through web-sys.
//!
//! The native renderer (Blitz) doesn't let the app read element positions or move focus yet, so
//! the desktop app gets a model of its own: the page says which games it shows, in rows
//! ([`Nav::set_rows`]), the selection moves over those, and the selected card draws the
//! `pad-focus` class. Buttons and fields are mouse-only there until Blitz exposes layout.

use dioxus::prelude::*;
use dioxus::router::Navigator;

use crate::Route;

/// One step of keyboard or controller navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavKey {
    Left,
    Right,
    Up,
    Down,
    /// Activate the selected item (Enter, controller A).
    Select,
    /// Back a page (Escape, controller B).
    Back,
    /// LB / RB: the previous or next section of the top menu.
    PrevSection,
    NextSection,
    /// LT / RT: the previous or next tab of the page.
    PrevTab,
    NextTab,
    /// Y: between the filters and the games.
    SwitchZone,
    /// R3: to the top of the page.
    Top,
    /// The Xbox (guide) button: Home.
    Home,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Up,
    Down,
    Left,
    Right,
}

impl NavKey {
    pub fn dir(self) -> Option<Dir> {
        match self {
            NavKey::Up => Some(Dir::Up),
            NavKey::Down => Some(Dir::Down),
            NavKey::Left => Some(Dir::Left),
            NavKey::Right => Some(Dir::Right),
            _ => None,
        }
    }
}

/// A box on screen, in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn new(left: f64, top: f64, width: f64, height: f64) -> Self {
        Self {
            left,
            top,
            width,
            height,
        }
    }
    pub fn right(&self) -> f64 {
        self.left + self.width
    }
    pub fn bottom(&self) -> f64 {
        self.top + self.height
    }
    fn cx(&self) -> f64 {
        self.left + self.width / 2.0
    }
    fn cy(&self) -> f64 {
        self.top + self.height / 2.0
    }
}

/// Whether `r` lies in direction `dir` from `from` (centres more than 4px apart that way).
pub fn ahead(dir: Dir, from: &Rect, r: &Rect) -> bool {
    let dx = r.cx() - from.cx();
    let dy = r.cy() - from.cy();
    match dir {
        Dir::Right => dx > 4.0,
        Dir::Left => dx < -4.0,
        Dir::Down => dy > 4.0,
        Dir::Up => dy < -4.0,
    }
}

/// Distance along the move from edge to edge, plus a heavy price for leaving the row or column.
pub fn score(dir: Dir, from: &Rect, r: &Rect) -> f64 {
    let across = matches!(dir, Dir::Left | Dir::Right);
    let main = match dir {
        Dir::Right => r.left - from.right(),
        Dir::Left => from.left - r.right(),
        Dir::Down => r.top - from.bottom(),
        Dir::Up => from.top - r.bottom(),
    }
    .max(0.0);
    let gap = if across {
        (r.top - from.bottom()).max(from.top - r.bottom()).max(0.0)
    } else {
        (r.left - from.right()).max(from.left - r.right()).max(0.0)
    };
    let centre = if across {
        (r.cy() - from.cy()).abs()
    } else {
        (r.cx() - from.cx()).abs()
    };
    main + gap * 4.0 + centre * 0.3
}

/// The index of the item nearest a spot on screen (vertical distance counts 1.5 times).
pub fn nearest(items: &[Rect], to: &Rect) -> Option<usize> {
    items
        .iter()
        .enumerate()
        .map(|(i, r)| (i, (r.cx() - to.cx()).hypot((r.cy() - to.cy()) * 1.5)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The best target in `dir` from `from` among `items` (index, rect), by [`score`].
pub fn best_target(dir: Dir, from: &Rect, items: &[(usize, Rect)]) -> Option<usize> {
    items
        .iter()
        .filter(|(_, r)| ahead(dir, from, r))
        .min_by(|a, b| score(dir, from, &a.1).total_cmp(&score(dir, from, &b.1)))
        .map(|(i, _)| *i)
}

/// The d-pad of a controller the browser doesn't map as standard: one hat axis going -1 (up)
/// clockwise to 1 (up-left), about 1.29 at rest.
pub fn hat_dir(v: f64) -> Option<Dir> {
    if v > 1.05 {
        return None;
    }
    let step = (((v + 1.0) / 2.0) * 7.0).round() as i64;
    [
        Some(Dir::Up),
        Some(Dir::Up),
        Some(Dir::Right),
        Some(Dir::Down),
        Some(Dir::Down),
        Some(Dir::Down),
        Some(Dir::Left),
        Some(Dir::Up),
    ]
    .get(step as usize)
    .copied()
    .flatten()
}

/// Held buttons repeat: first after 300 ms, then every 110 ms (gamepad.ts `repeat`).
#[derive(Debug, Default)]
pub struct Repeater {
    next: std::collections::HashMap<String, f64>,
}

impl Repeater {
    /// Whether to act now for button `id`, and whether it is a repeat.
    pub fn tick(&mut self, id: &str, pressed: bool, now: f64) -> Option<bool> {
        if !pressed {
            self.next.remove(id);
            return None;
        }
        match self.next.get(id).copied() {
            None => {
                self.next.insert(id.to_string(), now + 300.0);
                Some(false)
            }
            Some(at) if now > at => {
                self.next.insert(id.to_string(), now + 110.0);
                Some(true)
            }
            Some(_) => None,
        }
    }

    pub fn clear(&mut self) {
        self.next.clear();
    }
}

/// The top menu's sections (Layout.tsx `links`), for LB and RB.
pub fn sections(admin: bool) -> Vec<&'static str> {
    let mut s = vec!["/", "/library", "/discover", "/game-night"];
    if admin {
        s.push("/downloads");
    }
    s.push("/settings");
    s
}

/// Which section a path belongs to (Layout.tsx `isOn`, flattened).
pub fn section_of(path: &str) -> &'static str {
    let p = path.split('?').next().unwrap_or(path);
    let under = |base: &str| p == base || p.starts_with(&format!("{base}/"));
    if p == "/" {
        "/"
    } else if [
        "/library",
        "/games",
        "/store",
        "/play",
        "/emulation",
        "/handheld",
        "/updates",
        "/apps",
    ]
    .iter()
    .any(|b| under(b))
    {
        "/library"
    } else if ["/discover", "/wishlist", "/calendar", "/requests", "/news", "/browser"]
        .iter()
        .any(|b| under(b))
    {
        "/discover"
    } else if ["/game-night", "/screenshots"].iter().any(|b| under(b)) {
        "/game-night"
    } else if under("/downloads") {
        "/downloads"
    } else if under("/settings") {
        "/settings"
    } else {
        ""
    }
}

/// The section `by` steps from the one `path` is in, wrapping round.
pub fn step_section(path: &str, by: i32, admin: bool) -> &'static str {
    let list = sections(admin);
    let n = list.len() as i32;
    let at = list.iter().position(|s| *s == section_of(path));
    let i = match at {
        Some(i) => (i as i32 + by).rem_euclid(n),
        None if by > 0 => 0,
        None => n - 1,
    };
    list[i as usize]
}

/// Where the app is and what is selected; shared through context so the desktop app's
/// controller input can drive it.
static SPATIAL: std::sync::OnceLock<fn(NavKey) -> bool> = std::sync::OnceLock::new();

/// Lets the desktop app handle d-pad and A presses with focus that moves between every
/// button, link and field by their positions on screen (it answers true for the keys it took).
pub fn set_spatial_navigation(f: fn(NavKey) -> bool) {
    let _ = SPATIAL.set(f);
}

#[derive(Clone, Copy, PartialEq)]
pub struct Nav {
    /// The selected game, in the native renderer's model.
    pub focused: Signal<Option<String>>,
    /// The games the page shows, in rows (a grid is cut into rows of its column count).
    rows: Signal<Vec<Vec<String>>>,
    /// Columns of the library grid, for cutting it into rows.
    pub columns: Signal<usize>,
    /// The router's navigator, once the shell is drawn (controller input comes from outside it).
    navigator: Signal<Option<Navigator>>,
    /// The page's path, for LB/RB.
    path: Signal<String>,
    admin: Signal<bool>,
    /// The page's tabs (LT/RT) as routes, and which is open.
    tabs: Signal<(Vec<Route>, usize)>,
}

impl Nav {
    pub fn new() -> Self {
        Self {
            focused: Signal::new(None),
            rows: Signal::new(Vec::new()),
            columns: Signal::new(6),
            navigator: Signal::new(None),
            path: Signal::new("/".into()),
            admin: Signal::new(false),
            tabs: Signal::new((Vec::new(), 0)),
        }
    }

    /// Called by the shell on every page.
    pub fn attach(mut self, navigator: Navigator, path: String, admin: bool) {
        if self.navigator.peek().is_none() {
            self.navigator.set(Some(navigator));
        }
        if *self.path.peek() != path {
            self.path.set(path);
            self.tabs.set((Vec::new(), 0));
            self.rows.set(Vec::new());
        }
        if *self.admin.peek() != admin {
            self.admin.set(admin);
        }
    }

    /// The games this page shows, row by row, for the native renderer's selection.
    pub fn set_rows(mut self, rows: Vec<Vec<String>>) {
        if *self.rows.peek() != rows {
            self.rows.set(rows);
        }
    }

    /// The games of a grid, cut into rows of the grid's column count.
    pub fn set_grid(self, ids: Vec<String>) {
        let cols = (*self.columns.peek()).max(1);
        self.set_rows(ids.chunks(cols).map(|c| c.to_vec()).collect());
    }

    /// The page's tabs as routes, for LT and RT on the native renderer.
    pub fn set_tabs(mut self, tabs: Vec<Route>, open: usize) {
        if *self.tabs.peek() != (tabs.clone(), open) {
            self.tabs.set((tabs, open));
        }
    }

    /// Tells navigation the window width (CSS px), for renderers that don't send `onresize`
    /// (the native desktop app), so Up and Down move straight up and down the grid.
    pub fn set_window_width(mut self, width: f64) {
        let cols = grid_columns_for_window(width);
        if *self.columns.peek() != cols {
            self.columns.set(cols);
        }
    }

    fn go(self, route: Route) {
        if let Some(n) = *self.navigator.peek() {
            n.push(route);
        }
    }

    /// Whether the router is up (signed in, the shell drawn), so [Nav::open] can go somewhere.
    pub fn ready(&self) -> bool {
        self.navigator.peek().is_some()
    }

    /// Opens a page by its path (`/library?view=list`), from outside the router: the desktop
    /// app's test driver and, later, `lootden://` links.
    pub fn open(self, path: &str) {
        self.go(Route::from_path(path));
    }

    /// A key or button press. In a browser the web part handles keys itself, so this is the
    /// native renderer's (and the desktop controller's) way in.
    pub fn press(mut self, key: NavKey) {
        if crate::web_navigation() {
            crate::nav_web::press(key);
            return;
        }
        // The desktop app moves focus between everything on the page itself (it can see where
        // elements are); what it doesn't take falls through to the rows-of-games model.
        if let Some(spatial) = SPATIAL.get()
            && spatial(key)
        {
            return;
        }
        match key {
            NavKey::Back => {
                if let Some(n) = *self.navigator.peek() {
                    n.go_back();
                }
            }
            NavKey::Home => self.go(Route::Home {}),
            NavKey::PrevSection | NavKey::NextSection => {
                let by = if key == NavKey::NextSection { 1 } else { -1 };
                let to = step_section(&self.path.peek(), by, *self.admin.peek());
                self.go(Route::from_path(to));
            }
            NavKey::PrevTab | NavKey::NextTab => {
                let (tabs, open) = self.tabs.peek().clone();
                if tabs.len() > 1 {
                    let by = if key == NavKey::NextTab { 1 } else { tabs.len() - 1 };
                    self.go(tabs[(open + by) % tabs.len()].clone());
                }
            }
            NavKey::Select => {
                if let Some(id) = self.focused.peek().clone() {
                    self.go(Route::game(&id));
                }
            }
            NavKey::Top => {
                let first = self.rows.peek().first().and_then(|r| r.first()).cloned();
                self.focused.set(first);
            }
            NavKey::SwitchZone => {}
            NavKey::Left | NavKey::Right | NavKey::Up | NavKey::Down => {
                let rows = self.rows.peek().clone();
                let next = step_in_rows(&rows, self.focused.peek().as_deref(), key);
                if next.is_some() {
                    self.focused.set(next);
                }
            }
        }
    }
}

impl Default for Nav {
    fn default() -> Self {
        Self::new()
    }
}

/// The next game in rows of games: left/right along a row, up/down to the same place in the
/// row above or below (or its end). Nothing selected yet: the first game.
pub fn step_in_rows(rows: &[Vec<String>], at: Option<&str>, key: NavKey) -> Option<String> {
    let rows: Vec<&Vec<String>> = rows.iter().filter(|r| !r.is_empty()).collect();
    let first = rows.first().and_then(|r| r.first()).cloned();
    let Some(at) = at else { return first };
    let Some((r, c)) = rows
        .iter()
        .enumerate()
        .find_map(|(r, row)| row.iter().position(|id| id == at).map(|c| (r, c)))
    else {
        return first;
    };
    let (r, c) = match key {
        NavKey::Left => (r, c.saturating_sub(1)),
        NavKey::Right => (r, (c + 1).min(rows[r].len() - 1)),
        NavKey::Up => (r.saturating_sub(1), c),
        NavKey::Down => ((r + 1).min(rows.len() - 1), c),
        _ => (r, c),
    };
    let row = rows[r];
    Some(row[c.min(row.len() - 1)].clone())
}

/// Whether the native renderer's selection is on this game (draws `pad-focus`).
pub fn use_pad_focus(id: &str) -> bool {
    let nav = use_context::<Nav>();
    nav.focused.read().as_deref() == Some(id)
}

/// How many columns the library grid has in a window `width` CSS pixels wide, following
/// styles.css: `main` has `max-width: 1600px` and side padding `clamp(1rem, 3vw, 2.5rem)`,
/// and `.grid` is `repeat(auto-fill, minmax(160px, 1fr))` with a 0.6rem gap.
pub fn grid_columns_for_window(width: f64) -> usize {
    let padding = (width * 0.03).clamp(16.0, 40.0);
    let content = width.min(1600.0) - 2.0 * padding;
    grid_columns_for_width(content)
}

/// Columns of `.grid` (min 160px cards, 0.6rem gap) in a box `width` CSS pixels wide.
pub fn grid_columns_for_width(width: f64) -> usize {
    const CARD: f64 = 160.0;
    const GAP: f64 = 9.6;
    ((width + GAP) / (CARD + GAP)).floor().max(1.0) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_columns_follow_the_window() {
        assert_eq!(grid_columns_for_window(1400.0), 7);
        assert_eq!(grid_columns_for_window(800.0), 4);
        assert_eq!(grid_columns_for_window(200.0), 1);
        assert_eq!(grid_columns_for_window(3440.0), grid_columns_for_window(1600.0));
        assert_eq!(grid_columns_for_width(160.0), 1);
        assert_eq!(grid_columns_for_width(330.0), 2);
        assert_eq!(grid_columns_for_width(320.0), 1);
    }

    /// A 3-column grid of 100px cards with 10px gaps, and a button above the middle column.
    fn grid() -> Vec<(usize, Rect)> {
        let mut v: Vec<(usize, Rect)> = (0..6)
            .map(|i| {
                (
                    i,
                    Rect::new((i % 3) as f64 * 110.0, 100.0 + (i / 3) as f64 * 160.0, 100.0, 150.0),
                )
            })
            .collect();
        v.push((6, Rect::new(120.0, 0.0, 80.0, 30.0)));
        v
    }

    #[test]
    fn moves_by_position_like_gamepad_ts() {
        let g = grid();
        let from = |i: usize| g[i].1;
        let others = |i: usize| g.iter().copied().filter(|(j, _)| *j != i).collect::<Vec<_>>();
        assert_eq!(best_target(Dir::Right, &from(0), &others(0)), Some(1));
        assert_eq!(best_target(Dir::Down, &from(1), &others(1)), Some(4));
        assert_eq!(best_target(Dir::Left, &from(3), &others(3)), None);
        // Up from any card in the first row goes to the button above.
        assert_eq!(best_target(Dir::Up, &from(0), &others(0)), Some(6));
        assert_eq!(best_target(Dir::Up, &from(4), &others(4)), Some(1));
        // Down from the button: the card under it, not the one beside it.
        assert_eq!(best_target(Dir::Down, &from(6), &others(6)), Some(1));
    }

    #[test]
    fn nearest_prefers_the_same_row() {
        let items = [
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Rect::new(100.0, 60.0, 10.0, 10.0),
            Rect::new(0.0, 90.0, 10.0, 10.0),
        ];
        assert_eq!(nearest(&items, &Rect::new(0.0, 50.0, 10.0, 10.0)), Some(2));
        assert_eq!(nearest(&[], &items[0]), None);
    }

    #[test]
    fn reads_a_hat_dpad() {
        assert_eq!(hat_dir(-1.0), Some(Dir::Up));
        assert_eq!(hat_dir(-3.0 / 7.0), Some(Dir::Right));
        assert_eq!(hat_dir(1.0 / 7.0), Some(Dir::Down));
        assert_eq!(hat_dir(5.0 / 7.0), Some(Dir::Left));
        assert_eq!(hat_dir(1.29), None);
    }

    #[test]
    fn held_buttons_repeat() {
        let mut r = Repeater::default();
        assert_eq!(r.tick("a", true, 0.0), Some(false));
        assert_eq!(r.tick("a", true, 200.0), None);
        assert_eq!(r.tick("a", true, 301.0), Some(true));
        assert_eq!(r.tick("a", true, 380.0), None);
        assert_eq!(r.tick("a", true, 412.0), Some(true));
        assert_eq!(r.tick("a", false, 420.0), None);
        assert_eq!(r.tick("a", true, 430.0), Some(false));
    }

    #[test]
    fn sections_wrap_round() {
        assert_eq!(step_section("/", 1, false), "/library");
        assert_eq!(step_section("/games/abc", 1, false), "/discover");
        assert_eq!(step_section("/settings/themes", 1, false), "/");
        assert_eq!(step_section("/", -1, true), "/settings");
        assert_eq!(step_section("/game-night", 1, true), "/downloads");
        assert_eq!(step_section("/profile", -1, false), "/settings");
    }

    #[test]
    fn steps_through_rows() {
        let rows = vec![vec!["a".to_string(), "b".into(), "c".into()], vec![], vec!["d".into()]];
        assert_eq!(step_in_rows(&rows, None, NavKey::Right).as_deref(), Some("a"));
        assert_eq!(step_in_rows(&rows, Some("a"), NavKey::Right).as_deref(), Some("b"));
        assert_eq!(step_in_rows(&rows, Some("c"), NavKey::Right).as_deref(), Some("c"));
        assert_eq!(step_in_rows(&rows, Some("c"), NavKey::Down).as_deref(), Some("d"));
        assert_eq!(step_in_rows(&rows, Some("d"), NavKey::Up).as_deref(), Some("a"));
        assert_eq!(step_in_rows(&rows, Some("gone"), NavKey::Up).as_deref(), Some("a"));
    }
}
