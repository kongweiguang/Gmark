// @author kongweiguang

//! Pointer, wheel/pinch zoom, scrollbar dragging, click-to-source reverse sync, and keyboard
//! navigation handlers for [`TypstPreviewView`].

use gmark_typst::jump_from_click;
use gmark_ui::zoom_gesture::{pinch_zoom_factor, wheel_zoom_factor};
use gpui::*;

use super::TypstPreviewView;
use super::layout::TypstPreviewLayout;

const WHEEL_LINE_HEIGHT_PX: f32 = 42.0;
const CLICK_SLOP_PX: f32 = 4.0;
const KEYBOARD_SCROLL_STEP_PX: f64 = 64.0;

/// Tracks pointer pan, scrollbar drag, and click-to-source candidate state for [`TypstPreviewView`].
#[derive(Clone, Debug, Default)]
pub struct TypstPointerState {
    pub pan_anchor: Option<(Point<Pixels>, f32, f64)>,
    pub scrollbar_drag_offset: Option<f32>,
    pub hovering_scrollbar: bool,
    pub space_held: bool,
    pub click_start: Option<(Point<Pixels>, usize, f32, f32)>,
}

impl TypstPointerState {
    #[must_use]
    pub const fn scrollbar_active(&self) -> bool {
        self.hovering_scrollbar || self.scrollbar_drag_offset.is_some()
    }

    #[must_use]
    pub fn cursor_style(&self) -> CursorStyle {
        if self.scrollbar_active() {
            CursorStyle::Arrow
        } else if self.pan_anchor.is_some() {
            CursorStyle::ClosedHand
        } else if self.space_held {
            CursorStyle::OpenHand
        } else {
            CursorStyle::Arrow
        }
    }

    pub fn try_begin_scrollbar_drag(
        &mut self,
        local: (f32, f32),
        layout: &mut TypstPreviewLayout,
    ) -> Option<bool> {
        let geom = layout.scrollbar_geometry()?;
        if !geom.hit_track(local.0, local.1) {
            return None;
        }
        self.click_start = None;
        self.pan_anchor = None;
        self.hovering_scrollbar = true;
        if geom.hit_thumb(local.0, local.1) {
            self.scrollbar_drag_offset = Some(local.1 - geom.thumb_top);
            return Some(false);
        }
        let grab_offset = geom.thumb_height * 0.5;
        let prev_y = layout.scroll_y();
        let next_y = geom.scroll_y_for_thumb_top(local.1 - grab_offset, layout.max_scroll_y());
        layout.set_scroll(layout.scroll_x(), next_y);
        self.scrollbar_drag_offset = Some(grab_offset);
        Some(next_y >= prev_y)
    }

    pub fn update_scrollbar_drag(
        &mut self,
        local_y: f32,
        layout: &mut TypstPreviewLayout,
    ) -> Option<bool> {
        let grab_offset = self.scrollbar_drag_offset?;
        let geom = layout.scrollbar_geometry()?;
        let prev_y = layout.scroll_y();
        let next_y = geom.scroll_y_for_thumb_top(local_y - grab_offset, layout.max_scroll_y());
        layout.set_scroll(layout.scroll_x(), next_y);
        Some(next_y >= prev_y)
    }

    pub fn begin_pan(&mut self, pos: Point<Pixels>, layout: &TypstPreviewLayout) {
        self.click_start = None;
        self.scrollbar_drag_offset = None;
        self.pan_anchor = Some((pos, layout.scroll_x(), layout.scroll_y()));
    }

    pub fn update_pan(
        &mut self,
        pos: Point<Pixels>,
        layout: &mut TypstPreviewLayout,
    ) -> Option<bool> {
        let (start, sx, sy) = self.pan_anchor?;
        let (dx, dy) = (f32::from(pos.x - start.x), f32::from(pos.y - start.y));
        layout.set_scroll(sx - dx, sy - f64::from(dy));
        Some(dy < 0.0)
    }
}

impl TypstPreviewView {
    pub(super) fn local_point(&self, pos: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(pos.x - self.canvas_origin.x),
            f32::from(pos.y - self.canvas_origin.y),
        )
    }

    pub(super) fn on_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_page_jump = None;
        self.pending_source_jump = None;
        if event.modifiers.control || event.modifiers.platform {
            if let Some(factor) = wheel_zoom_factor(event, px(WHEEL_LINE_HEIGHT_PX)) {
                self.layout.zoom_at(
                    self.layout.zoom() * factor,
                    self.local_point(event.position),
                );
                self.remember_pending_zoom();
                self.request_wanted_pages();
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        let delta = event.delta.pixel_delta(px(WHEEL_LINE_HEIGHT_PX));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        if dy != 0.0 {
            self.scroll_dir_down = dy < 0.0;
        }
        self.layout.scroll_by(-dx, f64::from(-dy));
        self.request_wanted_pages();
        cx.notify();
        cx.stop_propagation();
    }

    pub(super) fn on_pinch(
        &mut self,
        event: &PinchEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(factor) = pinch_zoom_factor(event) {
            self.layout.zoom_at(
                self.layout.zoom() * factor,
                self.local_point(event.position),
            );
            self.remember_pending_zoom();
            self.request_wanted_pages();
            cx.notify();
        }
        cx.stop_propagation();
    }

    pub(super) fn on_left_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let local = self.local_point(event.position);
        if let Some(dir_down) = self
            .pointer
            .try_begin_scrollbar_drag(local, &mut self.layout)
        {
            self.pending_page_jump = None;
            self.pending_source_jump = None;
            self.scroll_dir_down = dir_down;
            self.request_wanted_pages();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if self.pointer.space_held {
            self.pending_page_jump = None;
            self.pending_source_jump = None;
            self.pointer.begin_pan(event.position, &self.layout);
            cx.notify();
            return;
        }
        self.pointer.click_start = self
            .layout
            .hit_test_page(local.0, local.1)
            .map(|(page, x_pt, y_pt)| (event.position, page, x_pt, y_pt));
        cx.notify();
    }

    pub(super) fn on_middle_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.pending_page_jump = None;
        self.pending_source_jump = None;
        self.pointer.begin_pan(event.position, &self.layout);
        cx.notify();
    }

    pub(super) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let local = self.local_point(event.position);
        if let Some(dir_down) = self
            .pointer
            .update_scrollbar_drag(local.1, &mut self.layout)
        {
            self.scroll_dir_down = dir_down;
            self.request_wanted_pages();
            cx.notify();
            return;
        }
        if let Some(dir_down) = self.pointer.update_pan(event.position, &mut self.layout) {
            self.scroll_dir_down = dir_down;
            self.request_wanted_pages();
            cx.notify();
            return;
        }
        if let Some((start, _, _, _)) = self.pointer.click_start {
            let moved =
                f32::from(event.position.x - start.x).hypot(f32::from(event.position.y - start.y));
            if moved > CLICK_SLOP_PX {
                self.pointer.click_start = None;
            }
        }
        let over_sb = self
            .layout
            .scrollbar_geometry()
            .is_some_and(|g| g.hit_track(local.0, local.1));
        if over_sb != self.pointer.hovering_scrollbar {
            self.pointer.hovering_scrollbar = over_sb;
            cx.notify();
        }
    }

    pub(super) fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut dirty = self.pointer.pan_anchor.take().is_some()
            | self.pointer.scrollbar_drag_offset.take().is_some();
        if event.button == MouseButton::Left
            && let Some((start, page, x_pt, y_pt)) = self.pointer.click_start.take()
        {
            let moved =
                f32::from(event.position.x - start.x).hypot(f32::from(event.position.y - start.y));
            if moved <= CLICK_SLOP_PX
                && let Some(doc) = self.compiled_doc.as_ref()
                && let Some(loc) = jump_from_click(doc, page, x_pt, y_pt)
                && loc.is_main_file
            {
                self.jump_to_source_location(loc.line, loc.col, window, cx);
            }
            dirty = true;
        }
        if dirty {
            cx.notify();
        }
    }

    pub(super) fn on_mouse_up_out(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dirty = self.pointer.pan_anchor.take().is_some()
            | self.pointer.scrollbar_drag_offset.take().is_some()
            | self.pointer.click_start.take().is_some();
        if dirty {
            cx.notify();
        }
    }

    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let accel = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        if accel {
            match key {
                "=" | "+" => {
                    self.zoom_in(cx);
                    cx.stop_propagation();
                    return;
                }
                "-" => {
                    self.zoom_out(cx);
                    cx.stop_propagation();
                    return;
                }
                "0" => {
                    self.zoom_reset(cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        if accel || event.keystroke.modifiers.alt {
            return;
        }
        match key {
            "space" if !self.pointer.space_held => {
                self.pointer.space_held = true;
                cx.notify();
            }
            "up" => {
                self.pending_page_jump = None;
                self.pending_source_jump = None;
                self.scroll_dir_down = false;
                self.layout.scroll_by(0.0, -KEYBOARD_SCROLL_STEP_PX);
                self.request_wanted_pages();
                cx.notify();
                cx.stop_propagation();
            }
            "down" => {
                self.pending_page_jump = None;
                self.pending_source_jump = None;
                self.scroll_dir_down = true;
                self.layout.scroll_by(0.0, KEYBOARD_SCROLL_STEP_PX);
                self.request_wanted_pages();
                cx.notify();
                cx.stop_propagation();
            }
            "left" if self.layout.max_scroll_x() > 0.0 => {
                self.pending_page_jump = None;
                self.pending_source_jump = None;
                self.layout
                    .scroll_by(-(KEYBOARD_SCROLL_STEP_PX as f32), 0.0);
                self.request_wanted_pages();
                cx.notify();
                cx.stop_propagation();
            }
            "right" if self.layout.max_scroll_x() > 0.0 => {
                self.pending_page_jump = None;
                self.pending_source_jump = None;
                self.layout.scroll_by(KEYBOARD_SCROLL_STEP_PX as f32, 0.0);
                self.request_wanted_pages();
                cx.notify();
                cx.stop_propagation();
            }
            "pageup" => {
                self.prev_page(cx);
                cx.stop_propagation();
            }
            "pagedown" => {
                self.next_page(cx);
                cx.stop_propagation();
            }
            "home" => {
                self.go_to_page(0, cx);
                cx.stop_propagation();
            }
            "end" => {
                let last = self.layout.page_count().saturating_sub(1);
                self.go_to_page(last, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub(super) fn on_key_up(
        &mut self,
        event: &KeyUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key.as_str() == "space" && self.pointer.space_held {
            self.pointer.space_held = false;
            cx.notify();
        }
    }
}
