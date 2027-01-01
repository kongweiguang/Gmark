// @author kongweiguang

//! Shared chrome slot, allowing its snapshot callbacks to be read outside the Workbench entity lease.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{AnyElement, App, Window};

use crate::chrome::{ChromeSnapshot, WorkbenchChromeSlot};
use crate::overlay::TransientOverlayState;

/// Deferred reads and normal rendering share the same instance; width writes still go through the original slot methods.
#[derive(Clone)]
pub(super) struct SharedChromeSlot(Rc<RefCell<Box<dyn WorkbenchChromeSlot>>>);

impl SharedChromeSlot {
    /// The extra sharing layer only manages lifetimes; it does not change the external slot contract.
    pub(super) fn new(slot: Box<dyn WorkbenchChromeSlot>) -> Self {
        Self(Rc::new(RefCell::new(slot)))
    }
}

impl WorkbenchChromeSlot for SharedChromeSlot {
    /// The title bar keeps using the original slot, avoiding state duplication.
    fn render_titlebar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0.borrow().render_titlebar(snapshot, window, cx)
    }
    /// The status bar must read from the same slot instance.
    fn render_status_bar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0.borrow().render_status_bar(snapshot, window, cx)
    }
    /// Sidebar rendering keeps using the slot's own state.
    fn render_document_sidebar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0
            .borrow()
            .render_document_sidebar(snapshot, window, cx)
    }
    /// Pass this frame's effective width through to the underlying slot, letting it decide to only override the drawn width without touching the preference.
    fn render_document_sidebar_with_width(
        &self,
        snapshot: &ChromeSnapshot,
        effective_width: f32,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0
            .borrow()
            .render_document_sidebar_with_width(snapshot, effective_width, window, cx)
    }
    /// The takeover decision for transient overlays is still returned synchronously by the original slot.
    fn render_transient_overlay(
        &self,
        transient: &TransientOverlayState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.0
            .borrow()
            .render_transient_overlay(transient, window, cx)
    }
    /// Width reads and drag writes share the same instance.
    fn document_sidebar_width(&self) -> Option<f32> {
        self.0.borrow().document_sidebar_width()
    }
    /// The mutable borrow is held only for the duration of the actual width write.
    fn set_document_sidebar_width(&mut self, width: f32) {
        self.0.borrow_mut().set_document_sidebar_width(width);
    }
    /// Dock state must come from the same source as width and rendering.
    fn document_sidebar_open(&self) -> Option<bool> {
        self.0.borrow().document_sidebar_open()
    }
    /// Preserve the existing synchronous button gate.
    fn show_tab_bar_actions(&self, cx: &App) -> bool {
        self.0.borrow().show_tab_bar_actions(cx)
    }
    /// Return the close result synchronously to preserve Escape's bubbling behavior.
    fn dismiss_update_panel(&self, window: &mut Window, cx: &mut App) -> bool {
        self.0.borrow().dismiss_update_panel(window, cx)
    }
    /// This entry is invoked by deferred tasks; the shared borrow allows callbacks to read the workbench and slot again.
    fn recent_files(&self, cx: &App) -> Vec<PathBuf> {
        self.0.borrow().recent_files(cx)
    }
}
