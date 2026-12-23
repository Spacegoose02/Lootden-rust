//! Spatial navigation in the browser: the port of gamepad.ts's DOM side. Keys and gamepad
//! buttons move real focus between the page's focusable elements by their position on screen
//! (see the geometry in `nav.rs`), a box (`.pad-ring`) follows the focused element while a
//! controller or the arrow keys are in use, and A/Enter click it.
//!
//! What needs the router (back, another section, Home) goes to the shell as an [`Action`]
//! through a channel, because these handlers run outside Dioxus.

#[cfg(not(feature = "web"))]
use crate::nav::NavKey;

/// What the shell does for the web navigation.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Back,
    /// A path of the top menu (LB/RB) or Home.
    Go(String),
}

#[cfg(feature = "web")]
pub use imp::{install, press};

#[cfg(not(feature = "web"))]
pub fn press(_key: NavKey) {}

#[cfg(feature = "web")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    use futures_channel::mpsc::UnboundedSender;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use web_sys::{
        Document, Element, Gamepad, HtmlElement, HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement,
        KeyboardEvent, MouseEvent, ScrollBehavior, ScrollIntoViewOptions, ScrollLogicalPosition, Window,
    };

    use super::Action;
    use crate::nav::{Dir, NavKey, Rect, Repeater, ahead, hat_dir, nearest, score, step_section};

    const FOCUSABLE: &str = r#"a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex="0"]"#;
    const ZONES: &str = "[data-nav-zone], .filters, .collection, nav, header";

    thread_local! {
        static ACTIONS: RefCell<Option<UnboundedSender<Action>>> = const { RefCell::new(None) };
        static ADMIN: Cell<bool> = const { Cell::new(false) };
        static EDITING: RefCell<Option<HtmlSelectElement>> = const { RefCell::new(None) };
        static LAST_IN_ZONE: RefCell<Vec<(Element, HtmlElement)>> = const { RefCell::new(Vec::new()) };
        static LAST_SPOT: RefCell<Option<(String, Rect)>> = const { RefCell::new(None) };
        static RING: RefCell<Option<HtmlElement>> = const { RefCell::new(None) };
        static RING_FRAME: Cell<bool> = const { Cell::new(false) };
        static INSTALLED: Cell<bool> = const { Cell::new(false) };
        static HELD: RefCell<Repeater> = RefCell::new(Repeater::default());
    }

    fn window() -> Window {
        web_sys::window().expect("window")
    }
    fn document() -> Document {
        window().document().expect("document")
    }
    fn root() -> Option<Element> {
        document().document_element()
    }

    fn rect(el: &Element) -> Rect {
        let r = el.get_bounding_client_rect();
        Rect::new(r.left(), r.top(), r.width(), r.height())
    }

    fn send(a: Action) {
        ACTIONS.with(|s| {
            if let Some(s) = s.borrow().as_ref() {
                let _ = s.unbounded_send(a);
            }
        });
    }

    fn all(scope: &dyn Fn(&str) -> Option<web_sys::NodeList>, selector: &str) -> Vec<HtmlElement> {
        let Some(list) = scope(selector) else { return Vec::new() };
        (0..list.length())
            .filter_map(|i| list.item(i))
            .filter_map(|n| n.dyn_into::<HtmlElement>().ok())
            .collect()
    }

    fn query_all(selector: &str) -> Vec<HtmlElement> {
        all(&|s| document().query_selector_all(s).ok(), selector)
    }

    fn query_all_in(el: &Element, selector: &str) -> Vec<HtmlElement> {
        all(&|s| el.query_selector_all(s).ok(), selector)
    }

    fn visible(el: &HtmlElement) -> bool {
        // A closed <details> still lays its contents out; only its summary can be reached.
        if let Ok(Some(shut)) = el.closest("details:not([open])") {
            let is_summary = el.tag_name() == "SUMMARY" && el.parent_element().as_ref() == Some(&shut);
            if !is_summary {
                return false;
            }
        }
        let r = rect(el);
        let hidden = window()
            .get_computed_style(el)
            .ok()
            .flatten()
            .and_then(|s| s.get_property_value("visibility").ok())
            .is_some_and(|v| v == "hidden");
        r.width > 0.0 && r.height > 0.0 && !hidden
    }

    fn active() -> Option<HtmlElement> {
        document()
            .active_element()
            .and_then(|e| e.dyn_into::<HtmlElement>().ok())
    }

    fn is_body(el: &HtmlElement) -> bool {
        document().body().is_some_and(|b| &b == el)
    }

    fn zone_of(el: &Element) -> Option<Element> {
        el.closest(ZONES).ok().flatten()
    }

    fn in_sticky_bar(el: &Element) -> bool {
        el.closest(".topbar").ok().flatten().is_some()
    }

    /// Where the page's sticky bars end, for an item outside them.
    fn covered_top(el: &Element) -> f64 {
        let mut bottom: f64 = 0.0;
        for bar in query_all(".topbar, main .filters") {
            if bar.contains(Some(el)) {
                continue;
            }
            let sticky = window()
                .get_computed_style(&bar)
                .ok()
                .flatten()
                .and_then(|s| s.get_property_value("position").ok())
                .is_some_and(|p| p == "sticky");
            if !sticky {
                continue;
            }
            let r = rect(&bar);
            if r.height > 0.0 && r.top < 1.0 + bottom + 80.0 {
                bottom = bottom.max(r.bottom());
            }
        }
        bottom
    }

    fn hidden_under_bar(el: &Element, r: &Rect) -> bool {
        let top = covered_top(el);
        top > 0.0 && r.top < top && r.bottom() - r.top.max(top) < r.height * 0.4
    }

    fn on_screen(r: &Rect) -> bool {
        let w = window();
        let iw = w.inner_width().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        let ih = w.inner_height().ok().and_then(|v| v.as_f64()).unwrap_or(0.0);
        r.bottom() > 0.0 && r.top < ih && r.right() > 0.0 && r.left < iw
    }

    /// Scrolls an item into view below the sticky bars, not under them.
    fn reveal(el: &HtmlElement, instant: bool) {
        let Some(root) = root().and_then(|r| r.dyn_into::<HtmlElement>().ok()) else {
            return;
        };
        let style = root.style();
        let before_top = style.get_property_value("scroll-padding-top").unwrap_or_default();
        let before_bottom = style.get_property_value("scroll-padding-bottom").unwrap_or_default();
        let _ = style.set_property("scroll-padding-top", &format!("{}px", covered_top(el) + 12.0));
        let hints = document()
            .query_selector(".pad-hints")
            .ok()
            .flatten()
            .map(|h| rect(&h).height)
            .unwrap_or(0.0);
        let _ = style.set_property("scroll-padding-bottom", &format!("{}px", hints + 16.0));
        let opts = ScrollIntoViewOptions::new();
        opts.set_block(ScrollLogicalPosition::Nearest);
        opts.set_inline(ScrollLogicalPosition::Nearest);
        opts.set_behavior(if instant {
            ScrollBehavior::Auto
        } else {
            ScrollBehavior::Smooth
        });
        el.scroll_into_view_with_scroll_into_view_options(&opts);
        let _ = style.set_property("scroll-padding-top", &before_top);
        let _ = style.set_property("scroll-padding-bottom", &before_bottom);
    }

    fn focus(el: &HtmlElement) {
        let opts = web_sys::FocusOptions::new();
        opts.set_prevent_scroll(true);
        let _ = el.focus_with_options(&opts);
    }

    /// An open menu or dialog: B and Esc close it before going back a page.
    fn open_popup() -> Option<Element> {
        let list = document()
            .query_selector_all(r#"[role="dialog"], [role="menu"]"#)
            .ok()?;
        let n = list.length();
        if n == 0 {
            return None;
        }
        list.item(n - 1)?.dyn_into::<Element>().ok()
    }

    fn trapping(popup: &Element) -> bool {
        popup.get_attribute("aria-modal").as_deref() == Some("true")
            || popup.query_selector(FOCUSABLE).ok().flatten().is_some()
    }

    fn path() -> String {
        window().location().pathname().unwrap_or_default()
    }

    fn remember(el: &HtmlElement) {
        LAST_SPOT.with(|s| *s.borrow_mut() = Some((path(), rect(el))));
    }

    fn set_editing(el: Option<HtmlSelectElement>) {
        let on = el.is_some();
        EDITING.with(|e| *e.borrow_mut() = el);
        RING.with(|r| {
            if let Some(r) = r.borrow().as_ref() {
                let _ = r.class_list().toggle_with_force("editing", on);
            }
        });
    }

    fn editing() -> Option<HtmlSelectElement> {
        EDITING.with(|e| e.borrow().clone())
    }

    fn last_in_zone(zone: &Element) -> Option<HtmlElement> {
        LAST_IN_ZONE.with(|l| l.borrow().iter().find(|(z, _)| z == zone).map(|(_, e)| e.clone()))
    }

    fn set_last_in_zone(zone: Element, el: HtmlElement) {
        LAST_IN_ZONE.with(|l| {
            let mut l = l.borrow_mut();
            l.retain(|(z, _)| z != &zone && z.is_connected());
            l.push((zone, el));
        });
    }

    /// Controller or arrow keys: show the selection box until the mouse or a finger takes over.
    pub fn set_nav_mode(pad: bool) {
        let Some(root) = root() else { return };
        let mode = if pad { "pad" } else { "pointer" };
        if root.get_attribute("data-nav").as_deref() == Some(mode) {
            return;
        }
        let _ = root.set_attribute("data-nav", mode);
        if pad && !RING_FRAME.with(Cell::get) {
            RING_FRAME.with(|f| f.set(true));
            request_frame(track_ring);
        }
    }

    fn request_frame(f: fn()) {
        let cb = Closure::once_into_js(f);
        let _ = window().request_animation_frame(cb.unchecked_ref());
    }

    /// The selection box follows the focused element every frame while shown.
    fn track_ring() {
        let pad = root().and_then(|r| r.get_attribute("data-nav")).as_deref() == Some("pad");
        let ring = RING.with(|r| {
            r.borrow_mut()
                .get_or_insert_with(|| {
                    let el: HtmlElement = document().create_element("div").expect("div").unchecked_into();
                    el.set_class_name("pad-ring");
                    let _ = el.set_attribute("aria-hidden", "true");
                    if let Some(b) = document().body() {
                        let _ = b.append_child(&el);
                    }
                    el
                })
                .clone()
        });
        if !pad {
            let _ = ring.class_list().remove_1("on");
            RING_FRAME.with(|f| f.set(false));
            return;
        }
        let mut target = active().filter(|el| !is_body(el) && el.tag_name() != "IFRAME");
        // Toggle switches hide the real checkbox, so box its label instead.
        if let Some(t) = &target
            && !visible(t)
        {
            target = t
                .closest("label")
                .ok()
                .flatten()
                .and_then(|l| l.dyn_into::<HtmlElement>().ok());
        }
        match target {
            Some(t) if rect(&t).width > 0.0 && rect(&t).height > 0.0 => {
                let r = rect(&t);
                let radius = window()
                    .get_computed_style(&t)
                    .ok()
                    .flatten()
                    .and_then(|s| s.get_property_value("border-radius").ok())
                    .unwrap_or_default();
                let s = ring.style();
                let _ = s.set_property(
                    "transform",
                    &format!("translate({}px, {}px)", r.left - 5.0, r.top - 5.0),
                );
                let _ = s.set_property("width", &format!("{}px", r.width + 10.0));
                let _ = s.set_property("height", &format!("{}px", r.height + 10.0));
                let br = if radius == "0px" || radius.is_empty() {
                    "10px".to_string()
                } else {
                    format!("calc({radius} + 5px)")
                };
                let _ = s.set_property("border-radius", &br);
                let _ = ring.class_list().add_1("on");
            }
            _ => {
                let _ = ring.class_list().remove_1("on");
            }
        }
        request_frame(track_ring);
    }

    /// Moves focus one step in `dir` (gamepad.ts `moveFocus`). False when nothing is that way.
    pub fn move_focus(dir: Dir, repeating: bool) -> bool {
        set_nav_mode(true);
        set_editing(None);
        // An open menu keeps the d-pad inside it until B closes it.
        let popup = open_popup();
        let items: Vec<HtmlElement> = match popup.as_ref().filter(|p| trapping(p)) {
            Some(p) => query_all_in(p, FOCUSABLE),
            None => query_all(FOCUSABLE),
        }
        .into_iter()
        .filter(visible)
        .collect();
        let current = active().filter(|c| !is_body(c) && items.contains(c));
        let Some(current) = current else {
            let in_main: Vec<HtmlElement> = items
                .iter()
                .filter(|e| e.closest("main").ok().flatten().is_some())
                .cloned()
                .collect();
            let pool = if in_main.is_empty() { &items } else { &in_main };
            let resume = LAST_SPOT
                .with(|s| s.borrow().clone())
                .filter(|(p, _)| popup.is_none() && *p == path())
                .and_then(|(_, r)| {
                    let rects: Vec<Rect> = pool.iter().map(|e| rect(e)).collect();
                    nearest(&rects, &r).map(|i| pool[i].clone())
                });
            let first = resume.or_else(|| {
                if popup.is_some() {
                    items.first().cloned()
                } else {
                    pool.first().cloned()
                }
            });
            if let Some(f) = &first {
                focus(f);
                reveal(f, repeating);
                remember(f);
            }
            return first.is_some();
        };
        let from = rect(&current);
        let here = zone_of(&current);
        // From the page itself, the page comes first: up through a long library goes row by
        // row and only reaches the menu at the top.
        let from_page = !in_sticky_bar(&current);
        let mut best: Option<HtmlElement> = None;
        let mut best_score = f64::INFINITY;
        let mut best_on_page = false;
        let mut rects: HashMap<usize, Rect> = HashMap::new();
        for (i, el) in items.iter().enumerate() {
            if el == &current {
                continue;
            }
            let r = rect(el);
            if !ahead(dir, &from, &r) {
                continue;
            }
            let on_page = from_page && !in_sticky_bar(el);
            if !on_page && hidden_under_bar(el, &r) && !hidden_under_bar(&current, &from) {
                continue;
            }
            // Left and right stay in the row: off the end of the filters isn't a jump to Sign out.
            if matches!(dir, Dir::Left | Dir::Right)
                && (r.bottom() <= from.top || r.top >= from.bottom())
                && zone_of(el) != here
            {
                continue;
            }
            rects.insert(i, r);
            let sc = score(dir, &from, &r);
            if (on_page && !best_on_page) || (on_page == best_on_page && sc < best_score) {
                best_score = sc;
                best = Some(el.clone());
                best_on_page = on_page;
            }
        }
        let rect_of = |el: &HtmlElement| items.iter().position(|e| e == el).and_then(|i| rects.get(&i).copied());
        if let Some(b) = best.clone()
            && let Some(zone) = zone_of(&b)
            && Some(&zone) != here.as_ref()
        {
            // Into another area: where you were in it last, else (for the games) the first on screen.
            let remembered =
                last_in_zone(&zone).filter(|r| r.is_connected() && rect_of(r).is_some_and(|rr| on_screen(&rr)));
            let first = if zone.matches(".collection, [data-nav-zone]").unwrap_or(false) {
                items
                    .iter()
                    .find(|el| {
                        zone_of(el).as_ref() == Some(&zone)
                            && rect_of(el).is_some_and(|r| on_screen(&r) && !hidden_under_bar(el, &r))
                    })
                    .cloned()
            } else {
                None
            };
            best = remembered.or(first).or(Some(b));
        }
        match best {
            Some(b) => {
                if let Some(h) = here {
                    set_last_in_zone(h, current.clone());
                }
                focus(&b);
                reveal(&b, repeating);
                remember(&b);
                true
            }
            None => false,
        }
    }

    /// Y: between the filters (or the top of the page) and the games.
    fn switch_zone() {
        set_nav_mode(true);
        set_editing(None);
        if open_popup().is_some() {
            return;
        }
        let zones: Vec<HtmlElement> = query_all("main .filters, main .collection, main [data-nav-zone]");
        if zones.len() < 2 {
            return;
        }
        let current = active();
        let here = current
            .as_ref()
            .and_then(|c| zones.iter().position(|z| z.contains(Some(c))));
        if let (Some(h), Some(c)) = (here, current) {
            set_last_in_zone(zones[h].clone().into(), c);
        }
        let next = &zones[here.map(|h| (h + 1) % zones.len()).unwrap_or(0)];
        let target = last_in_zone(next).filter(|t| t.is_connected() && visible(t));
        let el = target.or_else(|| query_all_in(next, FOCUSABLE).into_iter().find(visible));
        if let Some(el) = el {
            focus(&el);
            reveal(&el, false);
        }
    }

    /// LT and RT: the previous or next tab of the page's tab bar.
    fn switch_tab(by: i32) {
        if open_popup().is_some() {
            return;
        }
        let Some(bar) = document().query_selector(r#"main [role="tablist"]"#).ok().flatten() else {
            return;
        };
        let tabs: Vec<HtmlElement> = query_all_in(&bar, r#"[role="tab"]"#)
            .into_iter()
            .filter(visible)
            .collect();
        if tabs.len() < 2 {
            return;
        }
        set_nav_mode(true);
        set_editing(None);
        let n = tabs.len() as i32;
        let at = tabs
            .iter()
            .position(|t| t.get_attribute("aria-selected").as_deref() == Some("true"))
            .unwrap_or(0) as i32;
        let next = &tabs[(at + by).rem_euclid(n) as usize];
        next.click();
        focus(next);
        reveal(next, false);
    }

    /// LB and RB: the previous or next section of the top menu.
    fn switch_section(by: i32) {
        set_nav_mode(true);
        set_editing(None);
        if open_popup().is_some() {
            return;
        }
        let to = step_section(&path(), by, ADMIN.with(Cell::get));
        send(Action::Go(to.to_string()));
    }

    /// R3: back to the top of the page and its first item.
    fn to_top() {
        window().scroll_to_with_x_and_y(0.0, 0.0);
        let sel: Vec<String> = FOCUSABLE.split(", ").map(|s| format!("main {s}")).collect();
        if let Some(first) = query_all(&sel.join(", ")).into_iter().find(visible) {
            focus(&first);
        }
    }

    fn is_text_field(el: &Element) -> bool {
        el.is_instance_of::<HtmlInputElement>()
            || el.is_instance_of::<HtmlTextAreaElement>()
            || el.is_instance_of::<HtmlSelectElement>()
    }

    /// B and Esc: close an open menu first, else back a page.
    fn back() {
        if open_popup().is_some() {
            let init = web_sys::KeyboardEventInit::new();
            init.set_key("Escape");
            init.set_bubbles(true);
            if let Ok(ev) = KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init) {
                let _ = document().dispatch_event(&ev);
            }
        } else {
            send(Action::Back);
        }
    }

    /// A or Enter: click the focused item; on a select, start or stop changing it.
    fn activate() {
        let Some(el) = active().filter(|e| !is_body(e)) else {
            move_focus(Dir::Down, false);
            return;
        };
        if let Some(sel) = el.dyn_ref::<HtmlSelectElement>() {
            let same = editing().as_ref() == Some(sel);
            set_editing(if same { None } else { Some(sel.clone()) });
            return;
        }
        if let Some(input) = el.dyn_ref::<HtmlInputElement>()
            && !matches!(input.type_().as_str(), "checkbox" | "radio")
        {
            let _ = el.focus();
            return;
        }
        if el.is_instance_of::<HtmlTextAreaElement>() {
            let _ = el.focus();
            return;
        }
        el.click();
    }

    /// One option up or down in the select being changed.
    fn step_select(el: &HtmlSelectElement, by: i32) {
        let opts = el.options();
        let n = opts.length() as i32;
        let mut i = el.selected_index();
        loop {
            i += by;
            if i < 0 || i >= n {
                return;
            }
            let disabled = opts
                .item(i as u32)
                .and_then(|o| o.dyn_into::<web_sys::HtmlOptionElement>().ok())
                .is_some_and(|o| o.disabled());
            if !disabled {
                break;
            }
        }
        el.set_selected_index(i);
        if let Ok(ev) = web_sys::Event::new_with_event_init_dict("change", &{
            let init = web_sys::EventInit::new();
            init.set_bubbles(true);
            init
        }) {
            let _ = el.dispatch_event(&ev);
        }
    }

    /// A move, or a step through the select being changed.
    fn move_or_step(dir: Dir, repeating: bool) {
        if let Some(sel) = editing()
            && active().is_some_and(|a| sel.is_same_node(Some(&a)))
        {
            step_select(&sel, if matches!(dir, Dir::Up | Dir::Left) { -1 } else { 1 });
            return;
        }
        move_focus(dir, repeating);
    }

    /// The desktop or keyboard way in: one press, as if from a controller.
    pub fn press(key: NavKey) {
        match key {
            NavKey::Left | NavKey::Right | NavKey::Up | NavKey::Down => move_or_step(key.dir().expect("dir"), false),
            NavKey::Select => activate(),
            NavKey::Back => {
                if let Some(el) = active().filter(|e| !is_body(e)) {
                    if editing().is_some_and(|s| s.is_same_node(Some(&el))) {
                        set_editing(None);
                        return;
                    }
                    if is_text_field(&el) && !el.is_instance_of::<HtmlSelectElement>() {
                        let _ = el.blur();
                        return;
                    }
                }
                back();
            }
            NavKey::PrevSection => switch_section(-1),
            NavKey::NextSection => switch_section(1),
            NavKey::PrevTab => switch_tab(-1),
            NavKey::NextTab => switch_tab(1),
            NavKey::SwitchZone => switch_zone(),
            NavKey::Top => to_top(),
            NavKey::Home => send(Action::Go("/".into())),
        }
    }

    /// Text boxes keep left and right for the cursor until it reaches the end of the text.
    fn keeps_key(el: &Element, dir: Dir) -> bool {
        if let Some(sel) = el.dyn_ref::<HtmlSelectElement>() {
            return editing().as_ref() == Some(sel);
        }
        if el.is_instance_of::<HtmlTextAreaElement>() {
            return true;
        }
        let Some(input) = el.dyn_ref::<HtmlInputElement>() else {
            return false;
        };
        if ["checkbox", "radio", "button", "submit", "range"].contains(&input.type_().as_str())
            || matches!(dir, Dir::Up | Dir::Down)
        {
            return false;
        }
        let (Ok(Some(start)), Ok(Some(end))) = (input.selection_start(), input.selection_end()) else {
            return false;
        };
        let len = input.value().chars().count() as u32;
        if dir == Dir::Left {
            start > 0 || end > 0
        } else {
            start < len || end < len
        }
    }

    fn on_key(e: KeyboardEvent) {
        let el = document().active_element();
        let key = e.key();
        // Enter starts and ends changing a select with the arrows; Esc ends it too.
        if let Some(sel) = el.as_ref().and_then(|e| e.dyn_ref::<HtmlSelectElement>()) {
            let is_editing = editing().as_ref() == Some(sel);
            if key == "Enter" || (key == "Escape" && is_editing) {
                e.prevent_default();
                set_editing(if is_editing { None } else { Some(sel.clone()) });
                return;
            }
        }
        let text = el.as_ref().is_some_and(is_text_field);
        if key == "Escape" && !e.default_prevented() && open_popup().is_none() {
            if text && !el.as_ref().is_some_and(|e| e.is_instance_of::<HtmlSelectElement>()) {
                if let Some(h) = el.as_ref().and_then(|e| e.dyn_ref::<HtmlElement>()) {
                    let _ = h.blur();
                }
                return;
            }
            if !text && !el.as_ref().is_some_and(|e| e.tag_name() == "IFRAME") {
                back();
                return;
            }
        }
        let dir = match key.as_str() {
            "ArrowUp" => Dir::Up,
            "ArrowDown" => Dir::Down,
            "ArrowLeft" => Dir::Left,
            "ArrowRight" => Dir::Right,
            _ => return,
        };
        if el.as_ref().is_some_and(|el| keeps_key(el, dir)) || e.alt_key() || e.ctrl_key() || e.meta_key() {
            return;
        }
        if el.as_ref().is_some_and(|e| e.tag_name() == "IFRAME") {
            return;
        }
        e.prevent_default();
        move_focus(dir, e.repeat());
    }

    fn pads() -> Vec<Gamepad> {
        let Ok(list) = window().navigator().get_gamepads() else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|p| p.dyn_into::<Gamepad>().ok())
            .filter(|p| p.connected())
            .collect()
    }

    fn pad_belongs_elsewhere() -> bool {
        let d = document();
        d.hidden() || !d.has_focus().unwrap_or(false) || d.active_element().is_some_and(|e| e.tag_name() == "IFRAME")
    }

    /// One frame of gamepad polling (gamepad.ts `poll`).
    fn poll() {
        let pads = pads();
        if pads.is_empty() {
            // Keep looking slowly: Chromium doesn't always send "gamepadconnected" for a pad
            // that was already plugged in.
            let cb = Closure::once_into_js(poll);
            let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), 1000);
            return;
        }
        let now = window().performance().map(|p| p.now()).unwrap_or(0.0);
        if pad_belongs_elsewhere() {
            HELD.with(|h| h.borrow_mut().clear());
        } else {
            for pad in pads {
                if let Some(r) = root() {
                    let _ = r.set_attribute("data-gamepad", "on");
                }
                let axes: Vec<f64> = pad.axes().iter().map(|a| a.as_f64().unwrap_or(0.0)).collect();
                let buttons: Vec<bool> = pad
                    .buttons()
                    .iter()
                    .map(|b| {
                        b.dyn_into::<web_sys::GamepadButton>()
                            .map(|b| b.pressed())
                            .unwrap_or(false)
                    })
                    .collect();
                let b = |i: usize| buttons.get(i).copied().unwrap_or(false);
                let (ax, ay) = (
                    axes.first().copied().unwrap_or(0.0),
                    axes.get(1).copied().unwrap_or(0.0),
                );
                let standard = pad.mapping() == web_sys::GamepadMappingType::Standard;
                let hat = if standard {
                    None
                } else {
                    axes.get(9).and_then(|v| hat_dir(*v))
                };
                if buttons.iter().any(|x| *x) || ax.abs() > 0.6 || ay.abs() > 0.6 {
                    set_nav_mode(true);
                }
                // The stick moves along whichever way it's pushed most.
                let sx = if ax.abs() >= ay.abs() { ax } else { 0.0 };
                let sy = if ay.abs() > ax.abs() { ay } else { 0.0 };
                let i = pad.index();
                let act = |name: &str, pressed: bool, f: &dyn Fn(bool)| {
                    if let Some(rep) = HELD.with(|h| h.borrow_mut().tick(&format!("{i}{name}"), pressed, now)) {
                        f(rep);
                    }
                };
                act("up", b(12) || hat == Some(Dir::Up) || sy < -0.55, &|r| {
                    move_or_step(Dir::Up, r)
                });
                act("down", b(13) || hat == Some(Dir::Down) || sy > 0.55, &|r| {
                    move_or_step(Dir::Down, r)
                });
                act("left", b(14) || hat == Some(Dir::Left) || sx < -0.55, &|r| {
                    move_or_step(Dir::Left, r)
                });
                act("right", b(15) || hat == Some(Dir::Right) || sx > 0.55, &|r| {
                    move_or_step(Dir::Right, r)
                });
                act("a", b(0), &|_| activate());
                act("b", b(1), &|_| press(NavKey::Back));
                act("y", b(3), &|_| switch_zone());
                act("lt", b(6), &|_| switch_tab(-1));
                act("rt", b(7), &|_| switch_tab(1));
                act("lb", b(4), &|_| switch_section(-1));
                act("rb", b(5), &|_| switch_section(1));
                act("r3", b(11), &|r| {
                    if !r {
                        to_top()
                    }
                });
                act("guide", b(16), &|r| {
                    if !r {
                        send(Action::Go("/".into()))
                    }
                });
                let ry = axes.get(3).copied().unwrap_or(0.0);
                if standard && ry.abs() > 0.25 {
                    // A full-screen reader (a guide) scrolls its own text; everything else scrolls the page.
                    match document().query_selector("[data-pad-scroll]").ok().flatten() {
                        Some(el) => el.scroll_by_with_x_and_y(0.0, ry * 18.0),
                        None => window().scroll_by_with_x_and_y(0.0, ry * 18.0),
                    }
                }
            }
        }
        request_frame(poll);
    }

    /// Installs keyboard and gamepad navigation once for the whole app. Actions that need the
    /// router go to `actions`; `admin` says whether Downloads is in the top menu.
    pub fn install(actions: UnboundedSender<Action>, admin: bool) {
        ACTIONS.with(|a| *a.borrow_mut() = Some(actions));
        ADMIN.with(|a| a.set(admin));
        if INSTALLED.with(|i| i.replace(true)) {
            return;
        }
        let w = window();
        let key = Closure::<dyn FnMut(KeyboardEvent)>::new(on_key);
        let _ = w.add_event_listener_with_callback("keydown", key.as_ref().unchecked_ref());
        key.forget();
        let focus_out = Closure::<dyn FnMut(web_sys::FocusEvent)>::new(|e: web_sys::FocusEvent| {
            if let (Some(t), Some(ed)) = (e.target(), editing())
                && ed.is_same_node(t.dyn_ref::<web_sys::Node>())
            {
                set_editing(None);
            }
        });
        let _ = w.add_event_listener_with_callback_and_bool("focusout", focus_out.as_ref().unchecked_ref(), true);
        focus_out.forget();
        // Only a real mouse move hides the box; Chromium also fires mousemove when the page
        // scrolls under a still cursor.
        let pointer = Closure::<dyn FnMut(MouseEvent)>::new(|e: MouseEvent| {
            if e.type_() == "mousemove" && e.movement_x().abs() + e.movement_y().abs() < 3 {
                return;
            }
            set_nav_mode(false);
        });
        let _ = w.add_event_listener_with_callback_and_bool("pointerdown", pointer.as_ref().unchecked_ref(), true);
        let _ = w.add_event_listener_with_callback_and_bool("mousemove", pointer.as_ref().unchecked_ref(), true);
        pointer.forget();
        request_frame(poll);
    }
}
