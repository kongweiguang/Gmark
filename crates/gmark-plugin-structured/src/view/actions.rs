// @author kongweiguang

//! Shared and JSON Graph interactive action helpers for [`StructuredSurfaceView`].

use gmark_json_graph::JsonGraphItemId;
use gmark_ui::theme::ThemeManager;
use gpui::{
    Context, MouseButton, PinchEvent, Pixels, Point, ScrollDelta, ScrollEvent, TouchPhase, Window,
    px,
};

use crate::json_graph::layout::{MAX_ZOOM, MIN_ZOOM, READABLE_MIN_ZOOM};
use crate::json_graph::{JsonGraphContextMenu, editing as json_editing};

use super::{
    PendingFocusTarget, SPLIT_DIVIDER_WIDTH, StructuredDomain, StructuredSurfaceView,
    StructuredViewMode,
};

impl StructuredSurfaceView {
    /// Opens or closes the structured inspector panel.
    pub fn set_inspector_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.inspector_open != open {
            self.inspector_open = open;
            cx.notify();
        }
    }

    /// Toggles the structured inspector panel, switching out of Source-only mode if needed.
    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        if self.mode == StructuredViewMode::Source {
            self.set_view_mode(StructuredViewMode::Live, cx);
            self.inspector_open = true;
        } else {
            self.inspector_open = !self.inspector_open;
        }
        cx.notify();
    }

    pub(crate) fn sync_localized_placeholders(&self, cx: &mut Context<Self>) {
        match &self.domain {
            StructuredDomain::JsonGraph(graph) => graph.sync_localized_placeholders(cx),
            StructuredDomain::Tabular(tabular) => tabular.sync_localized_placeholders(cx),
            StructuredDomain::JsonLines(jsonl) => jsonl.sync_localized_placeholders(cx),
        }
    }

    pub(crate) fn prepare_camera_after_mode_switch(
        &mut self,
        previous: StructuredViewMode,
        next: StructuredViewMode,
    ) {
        let StructuredDomain::JsonGraph(graph) = &mut self.domain else {
            return;
        };
        let ratio = self.split_state.ratio();
        if next == StructuredViewMode::Split {
            let estimated_viewport = self
                .split_state
                .bounds()
                .map(|b| {
                    let total_w = f32::from(b.size.width);
                    let right_w = (total_w * (1.0 - ratio) - SPLIT_DIVIDER_WIDTH).max(240.0);
                    (right_w, f32::from(b.size.height).max(180.0))
                })
                .or_else(|| {
                    graph.canvas_bounds.lock().ok().and_then(|b| *b).map(|b| {
                        let full_w = f32::from(b.size.width);
                        let right_w = (full_w * (1.0 - ratio) - SPLIT_DIVIDER_WIDTH).max(240.0);
                        (right_w, f32::from(b.size.height).max(180.0))
                    })
                });
            if let Ok(mut guard) = graph.canvas_bounds.lock() {
                *guard = None;
            }
            if let Some((est_w, est_h)) = estimated_viewport {
                graph.fit_to_viewport_dimensions(est_w, est_h, MIN_ZOOM, false);
            } else {
                graph.fit_to_viewport(MIN_ZOOM);
            }
            graph.request_auto_fit(MIN_ZOOM);
        } else if next.is_full_structured() && previous == StructuredViewMode::Split {
            if let Ok(mut guard) = graph.canvas_bounds.lock() {
                *guard = None;
            }
            graph.request_auto_fit(READABLE_MIN_ZOOM);
        }
    }

    pub(crate) fn maybe_auto_fit_json_graph(&mut self, cx: &mut Context<Self>) {
        let mode = self.mode;
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            let measured = graph
                .canvas_bounds
                .lock()
                .ok()
                .and_then(|b| *b)
                .map(|b| (f32::from(b.size.width), f32::from(b.size.height)));
            if let Some((vw, vh)) = measured
                && graph.should_auto_fit_for_viewport(vw, vh)
            {
                let min_zoom = if mode == StructuredViewMode::Split || vw < 760.0 {
                    MIN_ZOOM
                } else if graph.pending_auto_fit {
                    graph.auto_fit_min_zoom
                } else {
                    READABLE_MIN_ZOOM
                };
                graph.fit_to_viewport(min_zoom);
                cx.notify();
            }
        }
    }

    pub(crate) fn sync_tabular_viewport_columns(&mut self, cx: &mut Context<Self>) {
        let text_size = cx
            .try_global::<ThemeManager>()
            .map_or(16.0, |tm| tm.current_arc().typography.text_size);
        if let StructuredDomain::Tabular(tabular) = &mut self.domain
            && tabular.sync_viewport_column_window_for_font(text_size)
        {
            cx.notify();
        }
    }

    // ---- JSON Graph interactive helpers ----

    /// Selects a JSON Graph node or field and dismisses any open context menu.
    pub fn select_json_graph_item(&mut self, id: JsonGraphItemId, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.selected_item = Some(id);
            graph.context_menu = None;
            cx.notify();
        }
    }

    /// Toggles collapsed state for a JSON Graph container node.
    pub fn toggle_json_graph_collapse(&mut self, node_id: &str, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.toggle_collapse(node_id);
            cx.notify();
        }
    }

    /// Expands the visible row budget for one JSON Graph card.
    pub fn expand_json_graph_rows(&mut self, node_id: &JsonGraphItemId, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.expand_more_rows(node_id);
            cx.notify();
        }
    }

    /// Advances to the next JSON Graph filter match.
    pub fn json_graph_find_next(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.find_next();
            cx.notify();
        }
    }

    /// Moves to the previous JSON Graph filter match.
    pub fn json_graph_find_previous(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.find_previous();
            cx.notify();
        }
    }

    /// Fits the JSON Graph camera into the canvas viewport.
    pub fn json_graph_fit(&mut self, min_zoom: f32, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.fit_to_viewport(min_zoom);
            cx.notify();
        }
    }

    /// Adjusts the JSON Graph zoom by `delta` clamped to `[MIN_ZOOM, MAX_ZOOM]`.
    pub fn json_graph_adjust_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            let next = (graph.zoom + delta).clamp(MIN_ZOOM, MAX_ZOOM);
            graph.set_zoom(next);
            cx.notify();
        }
    }

    /// Resets the JSON Graph camera to 100% actual size centered around the current viewport focus.
    pub fn json_graph_reset_actual_size(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            let (vw, vh) = graph
                .canvas_bounds
                .lock()
                .ok()
                .and_then(|b| *b)
                .map(|b| (f32::from(b.size.width), f32::from(b.size.height)))
                .filter(|(w, h)| *w > 1.0 && *h > 1.0)
                .unwrap_or((960.0, 600.0));
            let world_x = (vw * 0.5 - graph.camera_x) / graph.zoom.max(f32::EPSILON);
            let world_y = (vh * 0.5 - graph.camera_y) / graph.zoom.max(f32::EPSILON);
            graph.zoom = 1.0;
            graph.camera_x = vw * 0.5 - world_x;
            graph.camera_y = vh * 0.5 - world_y;
            cx.notify();
        }
    }

    /// Starts a left-mouse drag pan gesture on the JSON Graph canvas.
    pub fn json_graph_begin_pan_drag(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.pan_drag_origin = Some((
                f32::from(position.x),
                f32::from(position.y),
                graph.camera_x,
                graph.camera_y,
            ));
            cx.notify();
        }
    }

    /// Updates camera offset during an active left-mouse drag pan on the JSON Graph canvas.
    pub fn json_graph_update_pan_drag(
        &mut self,
        position: Point<Pixels>,
        pressed_button: Option<MouseButton>,
        cx: &mut Context<Self>,
    ) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain
            && let Some((sx, sy, cam_x, cam_y)) = graph.pan_drag_origin
        {
            if pressed_button != Some(MouseButton::Left) {
                graph.pan_drag_origin = None;
                return;
            }
            graph.camera_x = cam_x + (f32::from(position.x) - sx);
            graph.camera_y = cam_y + (f32::from(position.y) - sy);
            graph.camera_fitted = true;
            graph.pending_auto_fit = false;
            cx.notify();
        }
    }

    /// Ends an active JSON Graph canvas drag pan gesture.
    pub fn json_graph_end_pan_drag(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain
            && graph.pan_drag_origin.take().is_some()
        {
            cx.notify();
        }
    }

    /// Handles scroll-wheel panning and `Ctrl`/`Cmd`+wheel cursor-anchored zoom on the JSON Graph canvas.
    ///
    /// 鼠标滚轮（`ScrollDelta::Lines`）维持每次 ±0.1 的清晰档位；精确触摸板 `Ctrl`+双指滚动
    /// （`ScrollDelta::Pixels`）会高频发送小像素增量，按像素幅度折算缩放量可避免瞬间撞到缩放边界。
    pub fn json_graph_handle_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let StructuredDomain::JsonGraph(graph) = &mut self.domain else {
            return false;
        };
        let delta = event.delta.pixel_delta(px(28.0));
        let dx = f32::from(delta.x);
        let dy = f32::from(delta.y);
        if dx.abs() < 0.01 && dy.abs() < 0.01 {
            return false;
        }
        if event.modifiers.control || event.modifiers.platform {
            if dy.abs() < 0.01 {
                return false;
            }
            let (origin_x, origin_y) = graph
                .canvas_bounds
                .lock()
                .ok()
                .and_then(|b| *b)
                .map_or((0.0, 0.0), |b| {
                    (f32::from(b.origin.x), f32::from(b.origin.y))
                });
            let anchor_x = f32::from(event.position.x) - origin_x;
            let anchor_y = f32::from(event.position.y) - origin_y;
            let zoom_delta = match event.delta {
                ScrollDelta::Lines(_) => {
                    if dy > 0.0 {
                        0.1
                    } else {
                        -0.1
                    }
                }
                ScrollDelta::Pixels(_) => (dy / 240.0).clamp(-0.25, 0.25),
            };
            graph.zoom_around_point(zoom_delta, anchor_x, anchor_y);
        } else if event.modifiers.shift && dx.abs() < 0.01 {
            graph.camera_x += dy;
            graph.camera_fitted = true;
            graph.pending_auto_fit = false;
        } else {
            graph.camera_x += dx;
            graph.camera_y += dy;
            graph.camera_fitted = true;
            graph.pending_auto_fit = false;
        }
        cx.notify();
        true
    }

    /// 处理 JSON Graph 画布上的触摸板双指捏合缩放手势（以手势位置为锚点）。
    ///
    /// Windows 精确触摸板在 GPUI DirectManipulation 接管后会直接发送 `PinchEvent`
    /// 而非退化为 `Ctrl+WM_MOUSEWHEEL`，必须在画布上单独消费该事件才能支持触摸板缩放。
    pub fn json_graph_handle_pinch(
        &mut self,
        event: &PinchEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let StructuredDomain::JsonGraph(graph) = &mut self.domain else {
            return false;
        };
        if event.phase != TouchPhase::Moved
            || !event.delta.is_finite()
            || event.delta.abs() < 1e-5
        {
            return false;
        }
        let factor = (1.0 + event.delta).clamp(0.25, 4.0);
        let (origin_x, origin_y) = graph
            .canvas_bounds
            .lock()
            .ok()
            .and_then(|b| *b)
            .map_or((0.0, 0.0), |b| {
                (f32::from(b.origin.x), f32::from(b.origin.y))
            });
        let anchor_x = f32::from(event.position.x) - origin_x;
        let anchor_y = f32::from(event.position.y) - origin_y;
        if graph.zoom_by_factor_around_point(factor, anchor_x, anchor_y) {
            cx.notify();
        }
        true
    }

    /// Opens the right-click context menu anchored at `(x, y)` for `item_id`.
    pub fn open_json_context_menu(
        &mut self,
        item_id: JsonGraphItemId,
        x: f32,
        y: f32,
        cx: &mut Context<Self>,
    ) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            graph.selected_item = Some(item_id.clone());
            graph.context_menu = Some(JsonGraphContextMenu { item_id, x, y });
            cx.notify();
        }
    }

    /// Dismisses the active JSON Graph right-click context menu if open.
    pub fn dismiss_json_context_menu(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain
            && graph.context_menu.is_some()
        {
            graph.context_menu = None;
            cx.notify();
        }
    }

    /// Starts editing the JSON Graph node or scalar field identified by `item_id`.
    ///
    /// Blocked in read-only `Preview` mode so projections can never mutate the document.
    pub fn begin_json_graph_edit_for(
        &mut self,
        item_id: &JsonGraphItemId,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.mode.is_read_only_projection() {
            return false;
        }
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), src.is_read_only())
        };
        let target = match &self.domain {
            StructuredDomain::JsonGraph(graph) => graph
                .snapshot
                .as_ref()
                .and_then(|snap| json_editing::resolve_edit_target(snap, item_id)),
            _ => None,
        };
        let Some(target) = target else {
            return false;
        };
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            json_editing::begin_edit(graph, &doc, read_only, target, window, cx);
            cx.notify();
            return true;
        }
        false
    }

    /// Commits the active JSON Graph edit through `SourceSurfaceView::replace_document_range`
    /// so crash-recovery journaling, `ContentChanged`, and `DirtyChanged` stay strictly unified.
    pub fn commit_json_graph_edit(&mut self, cx: &mut Context<Self>) {
        if self.mode.is_read_only_projection() {
            return;
        }
        let (doc, read_only) = {
            let src = self.source_surface.read(cx);
            (src.document().clone(), src.is_read_only())
        };
        let epoch = self.document_epoch;
        let prepared = match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => {
                json_editing::prepare_commit(graph, &doc, epoch, read_only, cx)
            }
            _ => return,
        };
        match prepared {
            json_editing::PreparedJsonGraphOutcome::Apply(edit) => {
                let applied = self.source_surface.update(cx, |source, cx| {
                    source.replace_document_range(edit.range, &edit.replacement, cx)
                });
                if applied {
                    if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
                        json_editing::cancel_edit(graph);
                    }
                    self.pending_focus = Some(PendingFocusTarget::Surface);
                    self.rebuild_projection(cx);
                }
            }
            json_editing::PreparedJsonGraphOutcome::Unchanged => {
                self.pending_focus = Some(PendingFocusTarget::Surface);
            }
            json_editing::PreparedJsonGraphOutcome::Rejected => {}
        }
        cx.notify();
    }

    /// Cancels the active JSON Graph edit modal.
    pub fn cancel_json_graph_edit(&mut self, cx: &mut Context<Self>) {
        if let StructuredDomain::JsonGraph(graph) = &mut self.domain {
            json_editing::cancel_edit(graph);
            self.pending_focus = Some(PendingFocusTarget::Surface);
            cx.notify();
        }
    }
}
