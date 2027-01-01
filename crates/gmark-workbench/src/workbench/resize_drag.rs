// @author kongweiguang

//! Unified workbench boundary-drag transactions and geometry derivation (docked left/right sidebars and multi-pane split lines share the same preview/commit state machine).
//!
//! Key invariants:
//! - During a drag only `preview_*` values update; slot preferences are never written. On release, the release-point coordinates are substituted first, then the commit is gated by the **net-change threshold**;
//! - Drag ownership is mutually exclusively managed at window level via `gmark_ui::ResizeDragCoordinator`; Escape, deactivation, modals, tab switches, and key loss (`!event.dragging()`) all cancel the drag;
//! - The dragged side renders at `preview_width` while the opposite side freezes at `opposite_effective_width`; if the opposite preference was compressed at drag start it is written back on commit to eliminate release jumping;
//! - Rendering, lifecycle validation, and drag initialization share the same `effective_sidebar_geometry` and `pane_tree_container_size` truths.

use gmark_ui::resize_drag::{ResizeDragCoordinator, ResizeDragToken};
use gmark_ui::theme::ThemeManager;
use gpui::*;

use crate::chrome::WorkbenchChromeSlot;
use crate::pane_tree::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, PaneNode, SplitAxis};

use super::Workbench;
use super::layout::ResponsiveWorkbenchLayout;
use super::sidebar_layout::{
    DOCUMENT_SIDEBAR_DEFAULT_WIDTH, SIDEBAR_DRAG_COMMIT_EPSILON, SPLIT_DRAG_COMMIT_EPSILON,
    SidebarGeometry, SidebarSide, WORKSPACE_SIDEBAR_DEFAULT_WIDTH, resolve_effective_split_ratio,
    resolve_sidebar_drag_width,
};

/// Skip notification when the preview value changes by less than this threshold, avoiding redraw flooding from high-frequency mouse movement.
pub(super) const PREVIEW_EPSILON: f32 = 0.1;
/// Cancel the active drag when the window content size changes by more than this threshold (px), avoiding stale-geometry mis-commits.
pub(super) const DRAG_LIFECYCLE_SIZE_EPSILON: f32 = 0.5;
/// Threshold (px) for deciding whether the opposite preference is compressed: a preference exceeding the effective width by more than this value counts as compressed.
pub(super) const OPPOSITE_COMPRESSED_EPSILON: f32 = 0.5;

/// The currently active workbench-level boundary drag session.
#[derive(Clone, Debug)]
pub(super) enum WorkbenchResizeDrag {
    Sidebar {
        side: SidebarSide,
        start_x: f32,
        start_effective_width: f32,
        opposite_effective_width: f32,
        opposite_docked: bool,
        opposite_was_compressed: bool,
        start_content_size: (f32, f32),
        start_editor_width: f32,
        topology_revision: u64,
        drag_window_id: WindowId,
        owner_token: ResizeDragToken,
        preview_width: f32,
    },
    PaneSplit {
        path: Vec<bool>,
        axis: SplitAxis,
        start_pos: f32,
        start_ratio: f32,
        preview_ratio: f32,
        span: f32,
        start_content_size: (f32, f32),
        start_pane_size: (f32, f32),
        start_is_compact: bool,
        topology_revision: u64,
        drag_window_id: WindowId,
        owner_token: ResizeDragToken,
    },
}

impl WorkbenchResizeDrag {
    pub(super) fn owner(&self) -> (WindowId, ResizeDragToken) {
        match self {
            Self::Sidebar {
                drag_window_id,
                owner_token,
                ..
            }
            | Self::PaneSplit {
                drag_window_id,
                owner_token,
                ..
            } => (*drag_window_id, *owner_token),
        }
    }
}

/// Locate the target split node along `path`, returning its axis and both child subtree references; returns `None` for an invalid path or a leaf target.
pub(super) fn find_split_node_at_path<'a>(
    root: &'a PaneNode,
    path: &[bool],
) -> Option<(SplitAxis, &'a PaneNode, &'a PaneNode)> {
    let mut current = root;
    for &go_second in path {
        match current {
            PaneNode::Split { first, second, .. } => {
                current = if go_second { second } else { first };
            }
            PaneNode::Leaf(_) => return None,
        }
    }
    match current {
        PaneNode::Split {
            axis,
            first,
            second,
            ..
        } => Some((*axis, first, second)),
        PaneNode::Leaf(_) => None,
    }
}

/// Derive the target split node's axis, effective ratio, and available pixel span along `path` from the container's currently available width/height.
pub(super) fn split_node_span(
    root: &PaneNode,
    path: &[bool],
    container_width: f32,
    container_height: f32,
) -> (SplitAxis, f32, f32) {
    let mut width = container_width.max(1.0);
    let mut height = container_height.max(1.0);
    let mut current = root;
    for &go_second in path {
        if let PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } = current
        {
            let span = match axis {
                SplitAxis::Horizontal => width,
                SplitAxis::Vertical => height,
            };
            let effective = resolve_effective_split_ratio(*axis, *ratio, first, second, span);
            let available = (span - 1.0).max(1.0);
            let fraction = if go_second {
                1.0 - effective
            } else {
                effective
            };
            match axis {
                SplitAxis::Horizontal => width = (available * fraction).max(1.0),
                SplitAxis::Vertical => height = (available * fraction).max(1.0),
            }
            current = if go_second { second } else { first };
        }
    }
    match current {
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let span = match axis {
                SplitAxis::Horizontal => width.max(1.0),
                SplitAxis::Vertical => height.max(1.0),
            };
            let effective = resolve_effective_split_ratio(*axis, *ratio, first, second, span);
            let available = (span - 1.0).max(1.0);
            (*axis, effective, available)
        }
        PaneNode::Leaf(_) => (SplitAxis::Horizontal, 0.5, width.max(1.0)),
    }
}

impl Workbench {
    /// Compute this frame's effective sidebar geometry (single source of truth): during a sidebar drag preview, layer the preview width onto the absolute drag-start geometry.
    pub(super) fn effective_sidebar_geometry(
        &self,
        window: &Window,
        layout: ResponsiveWorkbenchLayout,
    ) -> SidebarGeometry {
        let mut geometry = self.sidebar_geometry_for_layout(window, layout);
        if let Some(WorkbenchResizeDrag::Sidebar {
            side,
            preview_width,
            opposite_effective_width,
            start_effective_width,
            start_editor_width,
            ..
        }) = &self.modal_aux.resize_drag
        {
            match side {
                SidebarSide::Workspace => {
                    geometry.effective.workspace = *preview_width;
                    geometry.effective.document = *opposite_effective_width;
                }
                SidebarSide::Document => {
                    geometry.effective.workspace = *opposite_effective_width;
                    geometry.effective.document = *preview_width;
                }
            }
            geometry.editor_width =
                (start_editor_width + start_effective_width - preview_width).max(1.0);
        }
        geometry
    }

    /// Return the `PaneTree` container's available width/height: prefer measured bounds, fall back to content size on the first frame, and uniformly subtract the status bar height from `ThemeManager`.
    pub(super) fn pane_tree_container_size(&self, window: &Window, cx: &App) -> (f32, f32) {
        let status_bar_height = cx
            .try_global::<ThemeManager>()
            .map(|manager| manager.current_arc().dimensions.status_bar_height)
            .unwrap_or(0.0);
        let (_content_width, content_height) = super::layout::workbench_content_size(window);
        let layout = self.responsive_layout(window);
        let geometry = self.effective_sidebar_geometry(window, layout);

        // During sidebar drag preview use the derived editor width directly; never read measured bounds that may already reflect the previous preview frame.
        if matches!(
            self.modal_aux.resize_drag,
            Some(WorkbenchResizeDrag::Sidebar { .. })
        ) {
            let width = geometry.editor_width.max(1.0);
            let mut height = content_height;
            if self.modal_aux.last_has_titlebar {
                height -= crate::chrome::WORKBENCH_TITLEBAR_HEIGHT;
            }
            if self.modal_aux.last_has_status_bar && status_bar_height > 0.0 {
                height -= status_bar_height;
            }
            return (width, height.max(1.0));
        }

        if let Some(bounds) = self.modal_aux.last_pane_tree_bounds.get() {
            let measured_w = f32::from(bounds.size.width);
            let measured_h = f32::from(bounds.size.height);
            return (measured_w.max(1.0), measured_h.max(1.0));
        }

        let width = geometry.editor_width.max(1.0);
        let mut height = content_height;
        if self.modal_aux.last_has_titlebar {
            height -= crate::chrome::WORKBENCH_TITLEBAR_HEIGHT;
        }
        if self.modal_aux.last_has_status_bar && status_bar_height > 0.0 {
            height -= status_bar_height;
        }
        (width, height.max(1.0))
    }

    /// Check the active drag's lifecycle validity: cancel immediately when window size, tree topology, modal state, window identity, or dock state changes.
    pub(super) fn validate_resize_drag_lifecycle(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.modal_aux.resize_drag.clone() else {
            return false;
        };
        let mut should_cancel = self.overlays.has_modal();
        if !should_cancel {
            let (content_width, content_height) = super::layout::workbench_content_size(window);
            let layout = self.responsive_layout(window);
            match &drag {
                WorkbenchResizeDrag::Sidebar {
                    side,
                    opposite_docked,
                    start_content_size,
                    topology_revision,
                    ..
                } => {
                    if (content_width - start_content_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        || (content_height - start_content_size.1).abs()
                            > DRAG_LIFECYCLE_SIZE_EPSILON
                        || self.pane_tree.topology_revision() != *topology_revision
                        || layout.is_compact
                    {
                        should_cancel = true;
                    } else {
                        let still_docked = match side {
                            SidebarSide::Workspace => layout.workspace_sidebar.is_docked(),
                            SidebarSide::Document => layout.document_sidebar.is_docked(),
                        };
                        let current_opposite_docked = match side {
                            SidebarSide::Workspace => layout.document_sidebar.is_docked(),
                            SidebarSide::Document => layout.workspace_sidebar.is_docked(),
                        };
                        if !still_docked || current_opposite_docked != *opposite_docked {
                            should_cancel = true;
                        }
                    }
                }
                WorkbenchResizeDrag::PaneSplit {
                    path,
                    axis,
                    start_content_size,
                    start_pane_size,
                    start_is_compact,
                    topology_revision,
                    ..
                } => {
                    if (content_width - start_content_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        || (content_height - start_content_size.1).abs()
                            > DRAG_LIFECYCLE_SIZE_EPSILON
                        || self.pane_tree.topology_revision() != *topology_revision
                        || layout.is_compact != *start_is_compact
                    {
                        should_cancel = true;
                    } else {
                        let (pane_w, pane_h) = self.pane_tree_container_size(window, cx);
                        if (pane_w - start_pane_size.0).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                            || (pane_h - start_pane_size.1).abs() > DRAG_LIFECYCLE_SIZE_EPSILON
                        {
                            should_cancel = true;
                        } else {
                            match find_split_node_at_path(self.pane_tree.root(), path) {
                                Some((current_axis, _, _)) if current_axis == *axis => {}
                                _ => should_cancel = true,
                            }
                        }
                    }
                }
            }
        }
        let (drag_window_id, _) = drag.owner();
        if should_cancel || window.window_handle().window_id() != drag_window_id {
            self.clear_resize_drag_state(cx);
            return false;
        }
        true
    }

    /// Acquire the window-level resize drag token and bind the cancellation callback.
    pub(super) fn acquire_resize_drag_owner(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> ResizeDragToken {
        let weak = cx.entity().downgrade();
        ResizeDragCoordinator::begin(window, cx, move |app| {
            let _ = weak.update(app, |this, cx| {
                if this.modal_aux.resize_drag.take().is_some() {
                    cx.notify();
                }
            });
        })
    }

    /// Clear the active drag state and release the coordinator token: the preview values are discarded and never committed.
    pub(super) fn clear_resize_drag_state(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(drag) = self.modal_aux.resize_drag.take() else {
            return false;
        };
        let (window_id, token) = drag.owner();
        ResizeDragCoordinator::end(window_id, token, cx);
        cx.notify();
        true
    }

    /// Cancel the current resize drag (also clearing any active drag in the coordinator that may belong to an embedded plugin split view).
    pub fn cancel_resize_drag(&mut self, cx: &mut Context<Self>) -> bool {
        self.clear_resize_drag_state(cx)
    }

    /// Cancel any active resize drag on the given window (workbench or plugin-embedded split).
    pub(super) fn cancel_all_window_resize_drags(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.clear_resize_drag_state(cx);
        ResizeDragCoordinator::cancel_window(window.window_handle().window_id(), cx);
    }

    /// Update the preview value from the current pointer coordinates, returning whether the preview changed.
    fn update_resize_preview_at(&mut self, position: Point<Pixels>, window: &Window) -> bool {
        let Some(drag) = self.modal_aux.resize_drag.clone() else {
            return false;
        };
        match drag {
            WorkbenchResizeDrag::Sidebar {
                side,
                start_x,
                start_effective_width,
                opposite_effective_width,
                preview_width,
                ..
            } => {
                let delta = match side {
                    SidebarSide::Workspace => f32::from(position.x) - start_x,
                    SidebarSide::Document => start_x - f32::from(position.x),
                };
                let (content_width, _) = super::layout::workbench_content_size(window);
                let layout = self.responsive_layout(window);
                let geometry = self.sidebar_geometry_for_layout(window, layout);
                let next = resolve_sidebar_drag_width(
                    side,
                    start_effective_width,
                    delta,
                    opposite_effective_width,
                    content_width,
                    geometry.editor_reserve,
                );
                if (next - preview_width).abs() > PREVIEW_EPSILON {
                    if let Some(WorkbenchResizeDrag::Sidebar {
                        preview_width: current,
                        ..
                    }) = &mut self.modal_aux.resize_drag
                    {
                        *current = next;
                    }
                    return true;
                }
            }
            WorkbenchResizeDrag::PaneSplit {
                path,
                axis,
                start_pos,
                start_ratio,
                preview_ratio,
                span,
                ..
            } => {
                let current_pos = match axis {
                    SplitAxis::Horizontal => f32::from(position.x),
                    SplitAxis::Vertical => f32::from(position.y),
                };
                let raw_ratio = start_ratio + (current_pos - start_pos) / span.max(1.0);
                let next_ratio = match find_split_node_at_path(self.pane_tree.root(), &path) {
                    Some((node_axis, first, second)) => resolve_effective_split_ratio(
                        node_axis,
                        raw_ratio,
                        first,
                        second,
                        span + 1.0,
                    ),
                    None => raw_ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO),
                };
                if (next_ratio - preview_ratio).abs() > 0.0001 {
                    if let Some(WorkbenchResizeDrag::PaneSplit {
                        preview_ratio: current,
                        ..
                    }) = &mut self.modal_aux.resize_drag
                    {
                        *current = next_ratio;
                    }
                    return true;
                }
            }
        }
        false
    }

    /// Handle drag movement: key loss (`!event.dragging()`) is treated as cancellation; focus-loss/key-drop events are never mis-committed.
    pub(super) fn apply_resize_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.validate_resize_drag_lifecycle(window, cx) {
            return;
        }
        if !event.dragging() {
            self.clear_resize_drag_state(cx);
            return;
        }
        if self.update_resize_preview_at(event.position, window) {
            cx.notify();
        }
    }

    /// End the drag: first substitute the release-point coordinates into the preview calculation (preventing fast drags/out-of-window releases from losing the final displacement), then commit by the net-change threshold.
    pub(super) fn finish_resize_drag(
        &mut self,
        release_position: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.validate_resize_drag_lifecycle(window, cx) {
            return;
        }
        if let Some(pos) = release_position {
            let _ = self.update_resize_preview_at(pos, window);
        }
        let Some(drag) = self.modal_aux.resize_drag.take() else {
            return;
        };
        let (window_id, token) = drag.owner();
        ResizeDragCoordinator::end(window_id, token, cx);
        match drag {
            WorkbenchResizeDrag::Sidebar {
                side,
                start_effective_width,
                opposite_effective_width,
                opposite_docked,
                opposite_was_compressed,
                preview_width,
                ..
            } => {
                if (preview_width - start_effective_width).abs() > SIDEBAR_DRAG_COMMIT_EPSILON {
                    match side {
                        SidebarSide::Workspace => {
                            self.workspace_slot.set_sidebar_width(preview_width, cx);
                            if opposite_was_compressed && opposite_docked {
                                self.chrome_slot
                                    .set_document_sidebar_width(opposite_effective_width);
                            }
                        }
                        SidebarSide::Document => {
                            self.chrome_slot.set_document_sidebar_width(preview_width);
                            if opposite_was_compressed && opposite_docked {
                                self.workspace_slot
                                    .set_sidebar_width(opposite_effective_width, cx);
                            }
                        }
                    }
                }
            }
            WorkbenchResizeDrag::PaneSplit {
                path,
                start_ratio,
                preview_ratio,
                ..
            } => {
                if (preview_ratio - start_ratio).abs() > SPLIT_DRAG_COMMIT_EPSILON {
                    let _ = self.pane_tree.set_split_ratio_at_path(&path, preview_ratio);
                }
            }
        }
        cx.notify();
    }

    /// Reset the corresponding sidebar's preferred width and cancel the active drag when its handle is double-clicked.
    pub(super) fn reset_sidebar_width_to_default(
        &mut self,
        side: SidebarSide,
        cx: &mut Context<Self>,
    ) {
        match side {
            SidebarSide::Workspace => {
                self.workspace_slot
                    .set_sidebar_width(WORKSPACE_SIDEBAR_DEFAULT_WIDTH, cx);
            }
            SidebarSide::Document => {
                self.chrome_slot
                    .set_document_sidebar_width(DOCUMENT_SIDEBAR_DEFAULT_WIDTH);
            }
        }
        self.clear_resize_drag_state(cx);
        cx.notify();
    }
}
