// @author kongweiguang

//! Forward/reverse sync jumps, diagnostics navigation, canvas bounds sync, page navigation,
//! zoom controls, and view-state serialization for [`TypstPreviewView`].

use std::path::Path;
use std::time::Duration;

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_typst::TypstPreviewLocation;
use gpui::{Bounds, Context, Pixels, Window};

use super::layout::TypstFitMode;
use super::toolbar;
use super::{CanvasSyncOutcome, TypstPreviewView};
use crate::state_codec::{TypstViewState, encode_view_state};

impl TypstPreviewView {
    /// Returns the active transient forward-sync highlight target `(page_index, y_pt)` if any.
    #[must_use]
    pub const fn jump_highlight(&self) -> Option<(usize, f32)> {
        self.jump_highlight
    }

    /// Returns `true` when a forward jump is waiting for a newer compiled revision.
    #[must_use]
    pub const fn has_pending_source_jump(&self) -> bool {
        self.pending_source_jump.is_some()
    }

    /// Returns `true` when a resolved forward jump is waiting for a measured visible viewport.
    #[must_use]
    pub const fn has_pending_page_jump(&self) -> bool {
        self.pending_page_jump.is_some()
    }

    /// Defers a forward jump until compilation reaches at least `target_revision`.
    pub fn queue_source_jump(
        &mut self,
        target_revision: u64,
        byte_offset: usize,
        cx: &mut Context<Self>,
    ) {
        self.pending_source_jump = Some((target_revision, byte_offset));
        self.pending_page_jump = None;
        cx.notify();
    }

    /// Scrolls the preview to the page and position corresponding to a UTF-8 byte offset
    /// in the main `.typ` source buffer and displays a subtle 1.3s accent highlight band.
    pub fn jump_to_source_offset(&mut self, byte_offset: usize, cx: &mut Context<Self>) -> bool {
        self.pending_source_jump = None;
        let Some(doc) = self.compiled_doc.as_ref() else {
            return false;
        };
        let Some(loc) = gmark_typst::jump_from_cursor(doc, byte_offset) else {
            return false;
        };
        self.apply_preview_location_jump(loc, cx);
        true
    }

    /// Applies a resolved preview location jump, preserving it for replay in `sync_canvas_bounds`
    /// whenever the preview canvas is currently hidden or awaiting measurement.
    fn apply_preview_location_jump(&mut self, loc: TypstPreviewLocation, cx: &mut Context<Self>) {
        self.pending_restore = None;
        let scroll_y_pt = (loc.y_pt - 72.0).max(0.0);
        self.layout
            .scroll_to_page_location(loc.page_index, loc.x_pt, scroll_y_pt);
        let (vw, vh) = self.layout.viewport_size();
        if !self.preview_visible || self.viewport_needs_measure || vw <= 1.0 || vh <= 1.0 {
            self.pending_page_jump = Some(loc);
        } else {
            self.pending_page_jump = None;
        }
        self.jump_highlight = Some((loc.page_index, loc.y_pt));
        self.restart_jump_highlight_timer(cx);
        self.request_wanted_pages();
        cx.notify();
    }

    /// Restarts the 1.3s fade timer for an active forward-sync highlight band (used both on
    /// immediate jumps and when a deferred jump replays into a newly measured viewport).
    pub(super) fn restart_jump_highlight_timer(&mut self, cx: &mut Context<Self>) {
        if self.jump_highlight.is_none() {
            return;
        }
        self._highlight_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1300))
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.jump_highlight = None;
                cx.notify();
            });
        }));
    }

    /// Invokes the forward-sync callback (toolbar jump-to-preview button).
    pub fn trigger_jump_to_preview(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = self.on_jump_to_preview.clone() {
            window.defer(cx, move |window, cx| {
                cb(window, cx);
            });
        }
    }

    /// Formats a diagnostic file path cleanly (relative to `root_dir` when inside workspace).
    #[must_use]
    pub fn format_diagnostic_path(&self, raw_path: Option<&str>) -> Option<String> {
        let raw = raw_path?.trim();
        if raw.is_empty() {
            return None;
        }
        let path = Path::new(raw);
        if let Some(root) = self.active_root_dir.as_deref() {
            if let Ok(rel) = path.strip_prefix(root) {
                return Some(rel.to_string_lossy().replace('\\', "/"));
            }
            if let (Ok(canon_root), Ok(canon_path)) =
                (std::fs::canonicalize(root), std::fs::canonicalize(path))
                && let Ok(rel) = canon_path.strip_prefix(&canon_root)
            {
                return Some(rel.to_string_lossy().replace('\\', "/"));
            }
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && path.is_absolute()
        {
            return Some(name.to_owned());
        }
        Some(raw.replace('\\', "/"))
    }

    /// Toggles the bottom diagnostic drawer between compact summary and expanded list.
    pub fn toggle_diagnostics_expanded(&mut self, cx: &mut Context<Self>) {
        self.diagnostics_expanded = !self.diagnostics_expanded;
        cx.notify();
    }

    /// Opens the bottom diagnostic drawer if diagnostics are present.
    pub fn expand_diagnostics(&mut self, cx: &mut Context<Self>) {
        if !self.diagnostics.is_empty() && !self.diagnostics_expanded {
            self.diagnostics_expanded = true;
            cx.notify();
        }
    }

    /// Advances to the next diagnostic (expanding the bar) and jumps source when it belongs to the main file.
    pub fn jump_next_diagnostic(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.diagnostics.is_empty() {
            return false;
        }
        self.diagnostics_expanded = true;
        let count = self.diagnostics.len();
        let start = self.diagnostic_cursor % count;
        for step in 0..count {
            let idx = (start + step) % count;
            let diag = &self.diagnostics[idx];
            if diag.is_main_file
                && let Some(line) = diag.line
            {
                let col = diag.col.unwrap_or(1);
                self.diagnostic_cursor = (idx + 1) % count;
                self.jump_to_source_location(line, col, window, cx);
                cx.notify();
                return true;
            }
        }
        cx.notify();
        true
    }

    /// Invokes the source-jump callback for 1-based `(line, col)`.
    pub fn jump_to_source_location(
        &self,
        line: usize,
        col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cb) = self.on_jump_to_source.clone() {
            window.defer(cx, move |window, cx| {
                cb(line, col, window, cx);
            });
        }
    }

    /// Invokes the recompile callback (toolbar refresh button).
    pub fn trigger_recompile(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = self.on_recompile.clone() {
            window.defer(cx, move |window, cx| {
                cb(window, cx);
            });
        }
    }

    /// Serializes preview zoom, fit mode, current page, and scroll offsets.
    #[must_use]
    pub fn serialize_view_state(&self) -> WorkspaceSessionPaneViewState {
        if let Some(state) = &self.pending_restore {
            return encode_view_state(state);
        }
        encode_view_state(&TypstViewState::new(
            self.layout.current_page(),
            self.layout.zoom(),
            self.layout.fit_mode(),
            self.layout.scroll_x(),
            self.layout.scroll_y() as f32,
        ))
    }

    /// Synchronizes canvas bounds and display scale during `prepaint` without notify loops.
    ///
    /// Returns a [`CanvasSyncOutcome`] reporting whether a deferred jump replayed or displayed
    /// toolbar chrome (page index, zoom %, or responsive tier) changed so `prepaint` can defer a
    /// single UI refresh outside layout/paint.
    pub fn sync_canvas_bounds(
        &mut self,
        bounds: Bounds<Pixels>,
        device_scale: f32,
    ) -> CanvasSyncOutcome {
        self.canvas_origin = bounds.origin;
        let dpr = if device_scale.is_finite() && device_scale > 0.25 {
            device_scale
        } else {
            1.0
        };
        let dpr_changed = (self.device_scale - dpr).abs() > 0.01;
        self.device_scale = dpr;
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if width > 1.0 && height > 1.0 {
            self.viewport_needs_measure = false;
        }
        let geom_changed = self.layout.set_viewport(width, height);
        let mut restore_applied = self.try_apply_pending_restore();
        let mut replayed_jump = false;
        if self.layout.page_count() > 0
            && self.layout.viewport_size().0 > 1.0
            && self.layout.viewport_size().1 > 1.0
            && let Some(loc) = self.pending_page_jump.take()
        {
            self.layout.scroll_to_page_location(
                loc.page_index,
                loc.x_pt,
                (loc.y_pt - 72.0).max(0.0),
            );
            restore_applied = true;
            replayed_jump = true;
        }
        if geom_changed || dpr_changed || restore_applied {
            self.request_wanted_pages();
        }
        let chrome_key = (
            self.layout.current_page(),
            (self.layout.zoom() * 100.0).round() as i32,
            toolbar::toolbar_tier_for_width(self.layout.viewport_size().0),
        );
        let chrome_changed = self.last_toolbar_chrome != Some(chrome_key);
        self.last_toolbar_chrome = Some(chrome_key);
        CanvasSyncOutcome {
            replayed_jump,
            chrome_changed,
        }
    }

    pub fn go_to_page(&mut self, page_index: usize, cx: &mut Context<Self>) {
        self.go_to_page_offset(page_index, 0.0, cx);
    }

    pub fn go_to_page_offset(&mut self, page_index: usize, y_pt: f32, cx: &mut Context<Self>) {
        self.pending_page_jump = None;
        self.pending_source_jump = None;
        if let Some(restored) = &mut self.pending_restore {
            restored.page = page_index;
            restored.scroll_x = 0.0;
            restored.scroll_y = 0.0;
            self.pending_jump_y_pt = Some(y_pt.max(0.0));
        }
        self.layout.scroll_to_page_offset(page_index, y_pt);
        self.request_wanted_pages();
        cx.notify();
    }

    pub fn prev_page(&mut self, cx: &mut Context<Self>) {
        let current = self
            .pending_restore
            .as_ref()
            .map_or_else(|| self.layout.current_page(), |r| r.page);
        self.go_to_page(current.saturating_sub(1), cx);
    }

    pub fn next_page(&mut self, cx: &mut Context<Self>) {
        let current = self
            .pending_restore
            .as_ref()
            .map_or_else(|| self.layout.current_page(), |r| r.page);
        let next = current.saturating_add(1);
        let count = self.layout.page_count();
        let target = if count == 0 {
            next
        } else {
            next.min(count.saturating_sub(1))
        };
        self.go_to_page(target, cx);
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.layout.step_zoom_in();
        self.remember_pending_zoom();
        self.request_wanted_pages();
        cx.notify();
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.layout.step_zoom_out();
        self.remember_pending_zoom();
        self.request_wanted_pages();
        cx.notify();
    }

    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.layout.set_manual_zoom(1.0);
        self.remember_pending_zoom();
        self.request_wanted_pages();
        cx.notify();
    }

    pub fn set_fit_mode(&mut self, mode: TypstFitMode, cx: &mut Context<Self>) {
        self.layout.set_fit_mode(mode);
        self.remember_pending_zoom();
        self.request_wanted_pages();
        cx.notify();
    }

    pub(super) fn remember_pending_zoom(&mut self) {
        if let Some(restored) = &mut self.pending_restore {
            restored.fit_mode = self.layout.fit_mode();
            restored.zoom = self.layout.zoom();
        }
    }
}
