//! LootDen patch: spatial navigation for controllers (TV-style d-pad focus), which Blitz
//! doesn't have and which an app can't do itself because components can't see element
//! positions. The app queues a [`SpatialCmd`]; the document carries it out when it next polls:
//! moves focus to the nearest focusable element in that direction, scrolls it into view, or
//! clicks the focused element.

use std::sync::Mutex;

use blitz_dom::BaseDocument;
use blitz_traits::events::{BlitzMouseButtonEvent, DomEvent, DomEventData, MouseEventButton, MouseEventButtons};
use keyboard_types::Modifiers;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialCmd {
    Move(Dir),
    /// Click the focused element (the controller's A).
    Activate,
    /// Focus the first focusable element in view (after a page change).
    Reset,
}

static QUEUE: Mutex<Vec<SpatialCmd>> = Mutex::new(Vec::new());

/// Queues a command for the next poll. Call it from the app (a component or a task).
pub fn request(cmd: SpatialCmd) {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner()).push(cmd);
}

pub(crate) fn take() -> Vec<SpatialCmd> {
    std::mem::take(&mut *QUEUE.lock().unwrap_or_else(|e| e.into_inner()))
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
}

fn rect_of(doc: &BaseDocument, id: usize) -> Option<Rect> {
    let node = doc.get_node(id)?;
    let size = node.final_layout.size;
    if size.width < 1.0 || size.height < 1.0 {
        return None;
    }
    let p = node.absolute_position(0.0, 0.0);
    Some(Rect {
        x: p.x,
        y: p.y,
        w: size.width,
        h: size.height,
    })
}

/// Elements a controller can land on: focusable ones that take up space, except the app's
/// hidden focus sink.
fn candidates(doc: &BaseDocument) -> Vec<(usize, Rect)> {
    let mut out = Vec::new();
    doc.visit(|id, node| {
        if !node.is_focussable() {
            return;
        }
        let skip = node
            .element_data()
            .and_then(|e| e.attr(blitz_dom::local_name!("class")))
            .is_some_and(|c| c.split_whitespace().any(|c| c == "focus-sink"));
        if skip {
            return;
        }
        if let Some(r) = rect_of(doc, id) {
            out.push((id, r));
        }
    });
    out
}

/// Distance score for moving from `from` to `to` in `dir` (lower is better); None when `to`
/// isn't that way. Favors things in line with the current element, like a TV's focus engine.
fn score(dir: Dir, from: &Rect, to: &Rect) -> Option<f32> {
    let (along, across) = match dir {
        Dir::Right => (to.x - (from.x + from.w), (to.cy() - from.cy()).abs()),
        Dir::Left => (from.x - (to.x + to.w), (to.cy() - from.cy()).abs()),
        Dir::Down => (to.y - (from.y + from.h), (to.cx() - from.cx()).abs()),
        Dir::Up => (from.y - (to.y + to.h), (to.cx() - from.cx()).abs()),
    };
    // A little overlap is allowed (rows of uneven height).
    if along < -4.0 {
        return None;
    }
    let overlaps = match dir {
        Dir::Left | Dir::Right => to.y < from.y + from.h && from.y < to.y + to.h,
        Dir::Up | Dir::Down => to.x < from.x + from.w && from.x < to.x + to.w,
    };
    let across = if overlaps { 0.0 } else { across };
    Some(along.max(0.0) + across * 3.0)
}

/// Carries out queued commands. Answers whether anything changed (focus, scroll, or an event).
pub(crate) fn run(doc: &mut crate::DioxusDocument, cmds: Vec<SpatialCmd>) -> bool {
    let mut changed = false;
    for cmd in cmds {
        match cmd {
            SpatialCmd::Move(dir) => {
                let items = candidates(&doc.inner);
                let current = doc.inner.get_focussed_node_id().and_then(|id| rect_of(&doc.inner, id).map(|r| (id, r)));
                let target = match current {
                    Some((cur, from)) => items
                        .iter()
                        .filter(|(id, _)| *id != cur)
                        .filter_map(|(id, r)| score(dir, &from, r).map(|s| (*id, s)))
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|(id, _)| id),
                    None => first_in_view(&doc.inner, &items),
                };
                if let Some(id) = target {
                    focus_and_reveal(&mut doc.inner, id);
                    changed = true;
                }
            }
            SpatialCmd::Reset => {
                let items = candidates(&doc.inner);
                if let Some(id) = first_in_view(&doc.inner, &items) {
                    focus_and_reveal(&mut doc.inner, id);
                    changed = true;
                }
            }
            SpatialCmd::Activate => {
                let Some(id) = doc.inner.get_focussed_node_id() else { continue };
                let Some(r) = rect_of(&doc.inner, id) else { continue };
                let data = DomEventData::Click(BlitzMouseButtonEvent {
                    x: r.cx(),
                    y: r.cy(),
                    button: MouseEventButton::Main,
                    buttons: MouseEventButtons::None,
                    mods: Modifiers::empty(),
                });
                let handler = crate::dioxus_document::DioxusEventHandler {
                    vdom: &mut doc.vdom,
                    vdom_state: &mut doc.vdom_state,
                };
                let mut driver = blitz_dom::EventDriver::new(doc.inner.mutate(), handler);
                driver.handle_dom_event(DomEvent::new(id, data));
                changed = true;
            }
        }
    }
    changed
}

/// The top-left-most focusable element that's in the window.
fn first_in_view(doc: &BaseDocument, items: &[(usize, Rect)]) -> Option<usize> {
    let top = doc.viewport_scroll().y as f32;
    let height = doc.viewport().window_size.1 as f32 / doc.viewport().scale();
    items
        .iter()
        .filter(|(_, r)| r.y >= top && r.y < top + height)
        .min_by(|a, b| (a.1.y, a.1.x).partial_cmp(&(b.1.y, b.1.x)).unwrap_or(std::cmp::Ordering::Equal))
        .or_else(|| items.first())
        .map(|(id, _)| *id)
}

/// Focuses `id` and scrolls the window so it's in view, with a margin for the sticky top bar.
fn focus_and_reveal(doc: &mut BaseDocument, id: usize) {
    doc.set_focus_to(id);
    let Some(r) = rect_of(doc, id) else { return };
    let top = doc.viewport_scroll().y as f32;
    let height = doc.viewport().window_size.1 as f32 / doc.viewport().scale();
    const MARGIN: f32 = 96.0;
    let dy = if r.y < top + MARGIN {
        r.y - top - MARGIN
    } else if r.y + r.h > top + height - 24.0 {
        (r.y + r.h) - (top + height - 24.0)
    } else {
        0.0
    };
    if dy != 0.0 {
        // scroll_viewport_by moves the content: a positive y scrolls up.
        doc.scroll_viewport_by(0.0, -(dy as f64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f32, y: f32) -> Rect {
        Rect { x, y, w: 100.0, h: 50.0 }
    }

    #[test]
    fn picks_the_nearest_in_line() {
        let from = r(0.0, 0.0);
        // Right: the one in the same row beats a nearer one below it.
        assert!(score(Dir::Right, &from, &r(120.0, 0.0)).unwrap() < score(Dir::Right, &from, &r(110.0, 200.0)).unwrap());
        assert_eq!(score(Dir::Right, &from, &r(-150.0, 0.0)), None);
        assert_eq!(score(Dir::Up, &from, &r(0.0, 100.0)), None);
        assert!(score(Dir::Down, &from, &r(0.0, 80.0)).is_some());
    }
}
