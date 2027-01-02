// @author kongweiguang

//! Cross-plugin reusable draggable split-view compositor (`SplitViewHost` plus shared state/render primitives).
//!
//! Key invariants:
//! - the divider layout slot defaults to 7px (kept for historical contract compatibility); visually a restrained 1px thin line is drawn centered, becoming a 2px accent bar on hover/drag;
//! - the global ratio is clamped to `[0.1, 0.9]` and dynamically tightened according to container available width and the minimum widths of the left/right panels;
//! - `gmark_ui::ResizeDragCoordinator` uniformly manages window-level unique drag ownership and Escape interception;
//! - during dragging, if the container width changes by more than `0.5px` or a deactivation/key-loss event arrives (`!event.dragging()`), the drag is cancelled immediately without committing a stale ratio.

mod render;

use std::sync::{Arc, Mutex};

use gmark_ui::resize_drag::{ResizeDragCoordinator, ResizeDragToken};
use gmark_ui::theme::{Theme, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyView, App, Bounds, Context, IntoElement, Pixels, Render, Size, Window, WindowId, px,
};

pub use render::{SplitContainerTheme, render_split_container};

/// Default left-pane ratio for generic split views (shared with `kong-gpui-workbench`).
pub const SPLIT_VIEW_DEFAULT_RATIO: f32 = kong_gpui_workbench::SPLIT_DEFAULT_RATIO;
/// Minimum left-pane ratio for generic split views (shared with `kong-gpui-workbench`).
pub const SPLIT_VIEW_MIN_RATIO: f32 = kong_gpui_workbench::SPLIT_MIN_RATIO;
/// Maximum left-pane ratio for generic split views (shared with `kong-gpui-workbench`).
pub const SPLIT_VIEW_MAX_RATIO: f32 = kong_gpui_workbench::SPLIT_MAX_RATIO;
/// Pixel width of the interactive draggable divider (shared with `kong-gpui-workbench`).
pub const SPLIT_VIEW_DIVIDER_WIDTH: f32 = kong_gpui_workbench::SPLIT_DIVIDER_HIT_PX;
/// Minimum configurable width of the draggable divider (shared with `kong-gpui-workbench`).
pub const SPLIT_VIEW_MIN_DIVIDER_WIDTH: f32 = kong_gpui_workbench::SPLIT_MIN_DIVIDER_PX;
/// Maximum configurable width of the draggable divider (shared with `kong-gpui-workbench`).
pub const SPLIT_VIEW_MAX_DIVIDER_WIDTH: f32 = kong_gpui_workbench::SPLIT_MAX_DIVIDER_PX;
/// Minimum pixel width protection for the left/right panels (shared with `kong-gpui-workbench`).
pub const SPLIT_VIEW_MIN_PANE_WIDTH: f32 = kong_gpui_workbench::SPLIT_MIN_PANE_PX;
/// Allowed container width drift threshold during dragging (shared with `kong-gpui-workbench`).
pub(super) const SPLIT_DRAG_WIDTH_EPSILON: f32 = kong_gpui_workbench::SPLIT_DRAG_DRIFT_EPSILON_PX;

/// Persistence callback type for split ratio changes, letting the host write back to session or configuration when the user drags the divider or code adjusts the ratio.
pub type SplitRatioCallback = kong_gpui_workbench::SplitRatioCallback;

/// Clamp any split ratio via `kong_gpui_workbench::clamp_split_ratio`.
#[must_use]
pub fn clamp_split_ratio(ratio: f32) -> f32 {
    kong_gpui_workbench::clamp_split_ratio(ratio)
}

/// Clamp the draggable divider width to `[SPLIT_VIEW_MIN_DIVIDER_WIDTH, SPLIT_VIEW_MAX_DIVIDER_WIDTH]`.
#[must_use]
pub fn clamp_divider_width(width: f32) -> f32 {
    if !width.is_finite() {
        return SPLIT_VIEW_DIVIDER_WIDTH;
    }
    width.clamp(SPLIT_VIEW_MIN_DIVIDER_WIDTH, SPLIT_VIEW_MAX_DIVIDER_WIDTH)
}

/// Transient session of a single divider drag; preview values are never written directly into durable preferences.
#[derive(Clone, Copy, Debug)]
struct SplitDragSession {
    start_mouse_x: f32,
    start_effective_ratio: f32,
    preview_ratio: f32,
    start_container_width: Option<f32>,
    owner: Option<(WindowId, ResizeDragToken)>,
}

/// Lightweight split drag state embeddable in any parent view (shared by `SplitViewHost` and custom subviews).
#[derive(Clone, Debug)]
pub struct SplitViewState {
    /// Durable preferences are only constrained by the global ratio limits and are never permanently rewritten by narrow containers or drag previews.
    ratio: f32,
    drag_session: Option<SplitDragSession>,
    bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    viewport: Arc<Mutex<Option<Size<Pixels>>>>,
    min_pane_width: f32,
    divider_width: f32,
}

impl Default for SplitViewState {
    fn default() -> Self {
        Self::new(SPLIT_VIEW_DEFAULT_RATIO)
    }
}

impl SplitViewState {
    /// Create split state with the given initial ratio (automatically clamped to the global `[0.1, 0.9]`).
    #[must_use]
    pub fn new(initial_ratio: f32) -> Self {
        Self {
            ratio: clamp_split_ratio(initial_ratio),
            drag_session: None,
            bounds: Arc::new(Mutex::new(None)),
            viewport: Arc::new(Mutex::new(None)),
            min_pane_width: SPLIT_VIEW_MIN_PANE_WIDTH,
            divider_width: SPLIT_VIEW_DIVIDER_WIDTH,
        }
    }

    /// Configure the draggable divider pixel width (automatically clamped to `[4.0, 24.0]`).
    #[must_use]
    pub fn with_divider_width(mut self, width: f32) -> Self {
        self.divider_width = clamp_divider_width(width);
        self
    }

    /// Configure the minimum width protection pixels for the left/right panels (falls back to the default for non-finite or negative values).
    #[must_use]
    pub fn with_min_pane_width(mut self, min_pane_width: f32) -> Self {
        if min_pane_width.is_finite() && min_pane_width >= 0.0 {
            self.min_pane_width = min_pane_width;
        }
        self
    }

    /// Return the durable left-pane preferred ratio; narrow containers never rewrite this value.
    #[must_use]
    pub const fn ratio(&self) -> f32 {
        self.ratio
    }

    /// Return the effective ratio used by the current layout and interaction, preferring the transient preview value while dragging.
    ///
    /// Narrow containers only visually fall back to the balanced ratio, never modifying durable preferences or the drag session.
    #[must_use]
    pub fn effective_ratio(&self) -> f32 {
        let active_ratio = self
            .drag_session
            .map_or(self.ratio, |session| session.preview_ratio);
        match self.bounds().map(|bounds| f32::from(bounds.size.width)) {
            Some(container_width) => self.clamp_ratio_for_width(active_ratio, container_width),
            None => active_ratio,
        }
    }

    /// Return the current draggable divider pixel width.
    #[must_use]
    pub const fn divider_width(&self) -> f32 {
        self.divider_width
    }

    /// Update the divider pixel width.
    pub fn set_divider_width(&mut self, width: f32) {
        self.divider_width = clamp_divider_width(width);
    }

    /// Compute the divider-aware effective ratio interval for the given container width.
    ///
    /// Available width is the container width minus the divider; if the container is too narrow to hold both minimum panels
    /// (`lower > upper`) or the available width is non-positive, return `None`, letting the caller fall back to the balanced ratio.
    fn effective_ratio_bounds(&self, container_width: f32) -> Option<(f32, f32)> {
        if !container_width.is_finite() {
            return None;
        }
        let available = (container_width - self.divider_width).max(0.0);
        if available <= 0.0 {
            return None;
        }
        let min_ratio_from_px = self.min_pane_width / available;
        let lower = SPLIT_VIEW_MIN_RATIO.max(min_ratio_from_px);
        let upper = SPLIT_VIEW_MAX_RATIO.min(1.0 - min_ratio_from_px);
        (lower <= upper).then_some((lower, upper))
    }

    /// Clamp the ratio to the effective interval at the given container width; narrow containers fall back to `0.5` without writing state.
    #[must_use]
    pub fn clamp_ratio_for_width(&self, ratio: f32, container_width: f32) -> f32 {
        if !ratio.is_finite() {
            return SPLIT_VIEW_DEFAULT_RATIO;
        }
        match self.effective_ratio_bounds(container_width) {
            Some((lower, upper)) => ratio.clamp(lower, upper),
            None => SPLIT_VIEW_DEFAULT_RATIO,
        }
    }

    /// Update durable preferences; non-finite input keeps the original value, and all input is clamped only by the global `[0.1, 0.9]`.
    pub fn set_ratio(&mut self, ratio: f32) -> bool {
        if !ratio.is_finite() {
            return false;
        }
        let clamped = clamp_split_ratio(ratio);
        if (self.ratio - clamped).abs() > f32::EPSILON {
            self.ratio = clamped;
            true
        } else {
            false
        }
    }

    /// Return whether the divider is currently being dragged.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.drag_session.is_some()
    }

    /// Begin a compatibility-style drag session at the current divider center (no window coordinator token; kept for pure unit calls).
    pub fn begin_drag(&mut self) {
        let start_mouse_x = self.bounds().map_or(0.0, |bounds| {
            let available = (f32::from(bounds.size.width) - self.divider_width).max(0.0);
            f32::from(bounds.origin.x)
                + available * self.effective_ratio()
                + self.divider_width * 0.5
        });
        self.begin_drag_at(px(start_mouse_x), None);
    }

    /// Begin a session from the real press position, recording the starting container width and the optional window-level coordinator token.
    pub(super) fn begin_drag_at(
        &mut self,
        mouse_x: Pixels,
        owner: Option<(WindowId, ResizeDragToken)>,
    ) {
        let start_effective_ratio = self.effective_ratio();
        let start_container_width = self.bounds().map(|bounds| f32::from(bounds.size.width));
        self.drag_session = Some(SplitDragSession {
            start_mouse_x: f32::from(mouse_x),
            start_effective_ratio,
            preview_ratio: start_effective_ratio,
            start_container_width,
            owner,
        });
    }

    /// Check whether the current drag session's container width still matches the starting width.
    pub(super) fn is_drag_geometry_valid(&self) -> bool {
        let Some(session) = self.drag_session else {
            return false;
        };
        match (
            session.start_container_width,
            self.bounds().map(|bounds| f32::from(bounds.size.width)),
        ) {
            (Some(start), Some(current)) => (current - start).abs() <= SPLIT_DRAG_WIDTH_EPSILON,
            (None, None) => true,
            _ => false,
        }
    }

    /// Cancel the drag, discard the preview, and return the coordinator token it held (if any) so the caller can release it.
    pub(super) fn take_drag_owner(&mut self) -> (bool, Option<(WindowId, ResizeDragToken)>) {
        let Some(session) = self.drag_session.take() else {
            return (false, None);
        };
        (true, session.owner)
    }

    /// Cancel the drag and discard the preview; returns `true` if a drag was in progress.
    pub fn end_drag(&mut self) -> bool {
        self.take_drag_owner().0
    }

    /// Explicitly cancel the drag session; called by the host on mode switching or deactivation.
    pub fn cancel_drag(&mut self) -> bool {
        self.end_drag()
    }

    /// Cancel the drag and synchronously release window-level `ResizeDragCoordinator` ownership.
    pub fn cancel_drag_in(&mut self, cx: &mut App) -> bool {
        let (was_dragging, owner) = self.take_drag_owner();
        if let Some((window_id, token)) = owner {
            ResizeDragCoordinator::end(window_id, token, cx);
        }
        was_dragging
    }

    /// Only update the drag preview; durable preferences stay unchanged while geometry is invalid or a narrow container lock is active.
    pub(super) fn update_drag_preview(&mut self, mouse_x: Pixels) -> bool {
        let Some(session) = self.drag_session else {
            return false;
        };
        let Some(bounds) = self.bounds() else {
            return false;
        };
        let container_width = f32::from(bounds.size.width);
        let Some((lower, upper)) = self.effective_ratio_bounds(container_width) else {
            return false;
        };
        let available = container_width - self.divider_width;
        let delta = f32::from(mouse_x) - session.start_mouse_x;
        if !available.is_finite() || available <= 0.0 || !delta.is_finite() {
            return false;
        }
        let next = (session.start_effective_ratio + delta / available).clamp(lower, upper);
        if (next - session.preview_ratio).abs() <= f32::EPSILON {
            return false;
        }
        if let Some(current) = self.drag_session.as_mut() {
            current.preview_ratio = next;
        }
        true
    }

    /// End the interactive drag, committing the durable preference exactly once only when geometry is valid, the container has not scaled, and the preview actually moved.
    pub(super) fn finish_drag(&mut self) -> (Option<f32>, Option<(WindowId, ResizeDragToken)>) {
        let Some(session) = self.drag_session.take() else {
            return (None, None);
        };
        let Some(container_width) = self.bounds().map(|bounds| f32::from(bounds.size.width)) else {
            return (None, session.owner);
        };
        if let Some(start_width) = session.start_container_width
            && (container_width - start_width).abs() > SPLIT_DRAG_WIDTH_EPSILON
        {
            return (None, session.owner);
        }
        if self.effective_ratio_bounds(container_width).is_none()
            || (session.preview_ratio - session.start_effective_ratio).abs() <= 0.001
        {
            return (None, session.owner);
        }
        (
            self.set_ratio(session.preview_ratio).then_some(self.ratio),
            session.owner,
        )
    }

    /// Return the container geometric bounds recorded in the most recent frame.
    #[must_use]
    pub fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.bounds.lock().ok().and_then(|guard| *guard)
    }

    /// Return the underlying boundary probe slot handle.
    #[must_use]
    pub fn bounds_slot(&self) -> Arc<Mutex<Option<Bounds<Pixels>>>> {
        Arc::clone(&self.bounds)
    }

    /// Return the window size most recently recorded by the probe, used by fullscreen drag capture layers that escape container clipping.
    pub(super) fn viewport_size(&self) -> Option<Size<Pixels>> {
        self.viewport.lock().ok().and_then(|guard| *guard)
    }

    /// Return the minimum width protection pixels for the left/right panels.
    #[must_use]
    pub const fn min_pane_width(&self) -> f32 {
        self.min_pane_width
    }

    /// Kept legacy absolute pointer mapping entry; the interactive renderer instead uses incremental preview with commit on release.
    ///
    /// External callers may still read the updated durable ratio immediately, but it is always a no-op while a narrow container lock is active.
    pub fn update_ratio_from_mouse_x(&mut self, mouse_x: Pixels) -> bool {
        if !self.is_dragging() {
            return false;
        }
        let Some(bounds) = self.bounds() else {
            return false;
        };
        let container_width = f32::from(bounds.size.width);
        let Some((lower, upper)) = self.effective_ratio_bounds(container_width) else {
            return false;
        };
        let available = container_width - self.divider_width;
        if !available.is_finite() || available <= 0.0 {
            return false;
        }
        let rel_x = f32::from(mouse_x - bounds.origin.x);
        let next = ((rel_x - self.divider_width * 0.5) / available).clamp(lower, upper);
        let changed = self.set_ratio(next);
        if let Some(session) = self.drag_session.as_mut() {
            session.preview_ratio = self.ratio;
        }
        changed
    }
}

/// Standalone GPUI entity version of the generic split-view compositor, hosting arbitrary left/right `AnyView`s.
pub struct SplitViewHost {
    id_prefix: &'static str,
    left: AnyView,
    right: AnyView,
    state: SplitViewState,
    on_ratio_changed: Option<SplitRatioCallback>,
}

impl SplitViewHost {
    /// Construct a draggable split-view compositor hosting the `left` and `right` subviews.
    #[must_use]
    pub fn new(id_prefix: &'static str, left: AnyView, right: AnyView, initial_ratio: f32) -> Self {
        Self {
            id_prefix,
            left,
            right,
            state: SplitViewState::new(initial_ratio),
            on_ratio_changed: None,
        }
    }

    /// Configure the draggable divider pixel width (clamped to `[4.0, 24.0]`).
    #[must_use]
    pub fn with_divider_width(mut self, width: f32) -> Self {
        self.state.set_divider_width(width);
        self
    }

    /// Inject the split ratio persistence callback, triggered when the ratio changes through dragging or programmatic adjustment.
    #[must_use]
    pub fn with_on_ratio_changed(mut self, callback: SplitRatioCallback) -> Self {
        self.on_ratio_changed = Some(callback);
        self
    }

    /// Return the durable left-pane preference (clamped only to the global `[0.1, 0.9]`; narrow containers never rewrite it).
    #[must_use]
    pub const fn ratio(&self) -> f32 {
        self.state.ratio()
    }

    /// Return the current draggable divider pixel width.
    #[must_use]
    pub const fn divider_width(&self) -> f32 {
        self.state.divider_width()
    }

    /// Set the draggable divider pixel width and request a repaint.
    pub fn set_divider_width(&mut self, width: f32, cx: &mut Context<Self>) {
        self.state.set_divider_width(width);
        cx.notify();
    }

    /// Set the left-pane ratio, triggering the persistence callback (if registered) and notifying the view to repaint.
    pub fn set_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        if self.state.set_ratio(ratio) {
            let next = self.state.ratio();
            if let Some(cb) = self.on_ratio_changed.clone() {
                cb(next, cx);
            }
            cx.notify();
        }
    }

    /// Return whether the divider is currently being dragged.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.state.is_dragging()
    }

    /// Cancel the in-progress drag session and release window-level `ResizeDragCoordinator` ownership.
    pub fn cancel_drag(&mut self, cx: &mut Context<Self>) -> bool {
        let was_dragging = self.state.cancel_drag_in(cx);
        if was_dragging {
            cx.notify();
        }
        was_dragging
    }

    /// Return the internal state reference (for hosts/tests to read geometric bounds).
    #[must_use]
    pub const fn split_state(&self) -> &SplitViewState {
        &self.state
    }

    /// Replace the left subview.
    pub fn set_left(&mut self, left: AnyView, cx: &mut Context<Self>) {
        self.left = left;
        cx.notify();
    }

    /// Replace the right subview.
    pub fn set_right(&mut self, right: AnyView, cx: &mut Context<Self>) {
        self.right = right;
        cx.notify();
    }
}

impl Render for SplitViewHost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx
            .try_global::<ThemeManager>()
            .map(ThemeManager::current_arc)
            .unwrap_or_else(|| Arc::new(Theme::paper_light()));
        let prefs = VisualPreferencesManager::resolved_in(cx);
        let left = self.left.clone().into_any_element();
        let right = self.right.clone().into_any_element();
        let state_snapshot = self.state.clone();
        render_split_container(
            self.id_prefix,
            &state_snapshot,
            (left, right),
            SplitContainerTheme {
                colors: &theme.colors,
                prefs,
            },
            cx,
            |this| &mut this.state,
            |this, ratio, cx| {
                if let Some(cb) = this.on_ratio_changed.clone() {
                    cb(ratio, cx);
                }
            },
        )
    }
}
