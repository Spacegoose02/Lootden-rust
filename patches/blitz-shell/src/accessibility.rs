use crate::event::BlitzShellEvent;
use accesskit_winit::Adapter;
use blitz_dom::BaseDocument;
use winit::{event_loop::EventLoopProxy, window::Window};

/// State of the accessibility node tree and platform adapter.
pub struct AccessibilityState {
    /// Adapter to connect to the [`EventLoop`](`winit::event_loop::EventLoop`).
    adapter: accesskit_winit::Adapter,
}

impl AccessibilityState {
    pub fn new(window: &Window, proxy: EventLoopProxy<BlitzShellEvent>) -> Self {
        Self {
            adapter: Adapter::with_event_loop_proxy(window, proxy.clone()),
        }
    }
    pub fn update_tree(&mut self, doc: &BaseDocument) {
        // LootDen patch: the document's focused node can be one that is no longer in the tree
        // (removed, or not attached yet), and accesskit panics when the focus names a node the
        // update doesn't hold ("Focused id is not in the node list"). That crashed the app as
        // soon as something read the window's accessibility tree (a screen reader, UI
        // automation). Point the focus at the window instead.
        self.adapter.update_if_active(|| {
            let mut update = doc.build_accessibility_tree();
            if !update.nodes.iter().any(|(id, _)| *id == update.focus) {
                update.focus = accesskit::NodeId(u64::MAX);
            }
            update
        });
    }
}
