//! What the server says changed (web/src/live.ts): one EventSource for the page frame, and a
//! counter per topic that pages read, so a page fetches again when its topic ticks. After a
//! dropped connection every topic ticks, since events may have been missed. The desktop app
//! has no EventSource yet: its counters stay put and pages refresh as before.

use dioxus::prelude::*;

pub const TOPICS: [&str; 5] = ["library", "alerts", "downloads", "playing", "screenshots"];

/// How many times each topic changed since the page opened.
#[derive(Clone, Copy)]
pub struct Live(pub Signal<[u64; 5]>);

fn index(topic: &str) -> usize {
    TOPICS.iter().position(|t| *t == topic).unwrap_or(0)
}

impl Live {
    /// The counter for `topic`; read inside a resource or effect, it runs again on a change.
    pub fn tick(&self, topic: &str) -> u64 {
        self.0.read()[index(topic)]
    }
}

/// The page frame's counters (a stand-in that never ticks outside it).
pub fn use_live() -> Live {
    let fallback = use_hook(|| Live(Signal::new([0; 5])));
    try_consume_context::<Live>().unwrap_or(fallback)
}

/// Opens the stream (from the page frame) and keeps the counters.
pub fn provide_live() {
    let live = use_context_provider(|| Live(Signal::new([0; 5])));
    web::connect(live);
}

#[cfg(feature = "web")]
mod web {
    use std::cell::RefCell;
    use std::rc::Rc;

    use dioxus::prelude::*;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::Closure;

    use super::{Live, TOPICS};

    /// The stream and the closures it calls, kept while the frame is up.
    struct Stream {
        source: web_sys::EventSource,
        _handlers: Vec<Closure<dyn FnMut(web_sys::Event)>>,
    }

    impl Drop for Stream {
        fn drop(&mut self) {
            self.source.close();
        }
    }

    pub fn connect(live: Live) {
        let holder: Rc<RefCell<Option<Stream>>> = use_hook(|| Rc::new(RefCell::new(open(live))));
        // Closed when the frame goes (signing out).
        use_drop(move || {
            holder.borrow_mut().take();
        });
    }

    fn bump(mut live: Live, i: Option<usize>) {
        let mut c = live.0.write();
        match i {
            Some(i) => c[i] += 1,
            None => c.iter_mut().for_each(|n| *n += 1),
        }
    }

    fn open(live: Live) -> Option<Stream> {
        let source = web_sys::EventSource::new("/api/events").ok()?;
        let mut handlers = Vec::new();
        for (i, topic) in TOPICS.iter().enumerate() {
            let f = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| bump(live, Some(i)));
            source
                .add_event_listener_with_callback(topic, f.as_ref().unchecked_ref())
                .ok()?;
            handlers.push(f);
        }
        // After a gap everything refreshes; the browser reconnects by itself.
        let lost = Rc::new(std::cell::Cell::new(false));
        let l2 = lost.clone();
        let on_open = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
            if l2.replace(false) {
                bump(live, None);
            }
        });
        source.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        handlers.push(on_open);
        let on_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| lost.set(true));
        source.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        handlers.push(on_error);
        Some(Stream {
            source,
            _handlers: handlers,
        })
    }
}

#[cfg(not(feature = "web"))]
mod web {
    pub fn connect(_live: super::Live) {}
}
