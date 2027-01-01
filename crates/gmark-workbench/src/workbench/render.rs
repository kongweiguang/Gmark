// @author kongweiguang

//! `Workbench`'s single-track `PaneTree` recursive rendering and window-level single-point overlay mounting.
//!
//! Key invariants:
//! - Single-leaf and multi-leaf panes share the same `render_pane_node` and `render_pane_tab_strip`; no persistent bar is added between the tab strip and the content;
//! - The render loop never broadcasts or rewrites `view_mode` to any child `PaneItem` (permanent fix for BUG-07);
//! - `render_overlay_stack` is mounted exactly once on the `Workbench` root container; child panes never re-render popups (permanent fix for BUG-08);
//! - All surface backgrounds and dividers are resolved through `ThemeManager` + `WorkbenchThemeTokens::material(...)`; zero raw colors.

use std::rc::Rc;

use gmark_ui::{
    actions::{
        BalancePanes, CODE_READING_KEY_CONTEXT, CancelFormatting, CloseTab, CloseWindow,
        CollapseAllFolds, CollapseFold, DismissTransientUi, ExpandAllFolds, ExpandFold,
        FindInDocument, FindNext, FindPrevious, FocusPaneDown, FocusPaneLeft, FocusPaneRight,
        FocusPaneUp, FormatDocument, FormatSelection, GoToLine, JumpToTypstPreview, NewTab, Redo,
        ReplaceInDocument, SaveDocument, SaveDocumentAs, SplitDown, SplitRight, ToggleViewMode,
        Undo,
    },
    theme::{SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::WorkbenchChromeSlot;
use crate::contracts::DocumentCommand;
use crate::overlay::render_overlay_stack;
use crate::pane_tree::{FocusDirection, PaneId, PaneNode, PaneSplitDirection, SplitAxis};
use crate::tabs::{PaneTabStripCallbacks, render_pane_tab_strip};

use super::Workbench;
use super::layout::COMPACT_DRAWER_BORDER_PX;

impl Render for Workbench {
    /// Linux client-side decorations reuse the frame border to keep snapping, resize hit areas, and platform insets consistent.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Validate the drag lifecycle at the render entry point: stale drags are auto-cancelled when window size, tree topology, or modal state changes.
        self.validate_resize_drag_lifecycle(window, cx);
        self.sync_tab_scroll_handles();
        // Staleness detection for comparison tabs reads only in-memory state: notify C to keep the draft when the source document revision/conflict observation changes,
        // without performing any disk queries or full-text digests on the render path.
        self.sync_conflict_diff_staleness(cx);
        if self.pane_tree.pane_count() == 1 && self.pane_tree.focused_item().is_none() {
            self.refresh_recent_files_after_render(window, cx);
        }
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let wb = &theme.colors.workbench;
        let divider_color = wb.material(SurfaceKind::Solid, visual_prefs).border;

        let vp = window.viewport_size();
        self.modal_aux.last_window_viewport = Some((f32::from(vp.width), f32::from(vp.height)));
        self.modal_aux.last_window_id = Some(window.window_handle().window_id());
        let layout = self.sync_and_resolve_layout(window);
        let sidebar_geometry = self.effective_sidebar_geometry(window, layout);
        let mut chrome_snapshot = self.chrome_snapshot(cx);
        chrome_snapshot.effective_workspace_sidebar_open =
            Some(layout.workspace_sidebar != super::SidebarPresentation::Hidden);
        chrome_snapshot.effective_document_sidebar_open =
            Some(layout.document_sidebar != super::SidebarPresentation::Hidden);
        let workspace_snapshot = self.workspace_slot_snapshot(cx);
        let titlebar = self
            .chrome_slot
            .render_titlebar(&chrome_snapshot, window, cx);
        self.modal_aux.last_has_titlebar = titlebar.is_some();
        // The drawer outer container carries its own 1px border: inner components draw at effective - border so the total width strictly equals the effective budget.
        let workspace_render_width = if layout.workspace_sidebar.is_drawer() {
            (sidebar_geometry.effective.workspace - COMPACT_DRAWER_BORDER_PX).max(0.0)
        } else {
            sidebar_geometry.effective.workspace
        };
        let document_render_width = if layout.document_sidebar.is_drawer() {
            (sidebar_geometry.effective.document - COMPACT_DRAWER_BORDER_PX).max(0.0)
        } else {
            sidebar_geometry.effective.document
        };
        let workspace_sidebar = if layout.workspace_sidebar != super::SidebarPresentation::Hidden {
            self.workspace_slot.render_sidebar_with_width(
                &workspace_snapshot,
                workspace_render_width,
                window,
                cx,
            )
        } else {
            None
        };
        let document_sidebar = if layout.document_sidebar != super::SidebarPresentation::Hidden {
            self.chrome_slot.render_document_sidebar_with_width(
                &chrome_snapshot,
                document_render_width,
                window,
                cx,
            )
        } else {
            None
        };
        let (docked_workspace, drawer_workspace) = if layout.workspace_sidebar.is_drawer() {
            (None, workspace_sidebar)
        } else {
            (workspace_sidebar, None)
        };
        let (docked_document, drawer_document) = if layout.document_sidebar.is_drawer() {
            (None, document_sidebar)
        } else {
            (document_sidebar, None)
        };
        // The docked handle must be mounted last as an absolute overlay on the main row: if wrapped inside a sidebar flex child,
        // its border-crossing right/left 4px hit area and accent bar would be occluded by the subsequent pane container.
        let workspace_resize_handle = (layout.workspace_sidebar.is_docked()
            && docked_workspace.is_some())
        .then(|| {
            self.render_workspace_sidebar_resize_handle(sidebar_geometry.effective.workspace, cx)
        });
        let document_resize_handle =
            (layout.document_sidebar.is_docked() && docked_document.is_some()).then(|| {
                self.render_document_sidebar_resize_handle(sidebar_geometry.effective.document, cx)
            });
        let drawer_layers = self.render_compact_drawer_layers(
            drawer_workspace,
            drawer_document,
            sidebar_geometry.effective,
            &theme,
            visual_prefs,
            cx,
        );
        let status_bar = self
            .chrome_slot
            .render_status_bar(&chrome_snapshot, window, cx);
        self.modal_aux.last_has_status_bar = status_bar.is_some();
        let resize_backdrop = self.render_resize_drag_backdrop(window, cx);

        let (pane_width, pane_height) = self.pane_tree_container_size(window, cx);
        let pane_tree_element = self.render_pane_node(
            self.pane_tree.root(),
            Vec::new(),
            (pane_width, pane_height),
            &theme,
            divider_color,
            cx,
        );

        // Mount a canvas bounds probe inside `wb-pane-tree-container`: sync the latest origin/size every frame,
        // and request a next-frame redraw only outside sidebar drags when the size changes by more than 0.5px, avoiding double-frame redundancy during drags.
        let bounds_slot = Rc::clone(&self.modal_aux.last_pane_tree_bounds);
        let is_sidebar_drag = matches!(
            self.modal_aux.resize_drag,
            Some(super::resize_drag::WorkbenchResizeDrag::Sidebar { .. })
        );
        let bounds_probe = canvas(
            move |bounds, window, _| {
                let size_changed = match bounds_slot.get() {
                    None => true,
                    Some(previous) => {
                        (f32::from(bounds.size.width) - f32::from(previous.size.width)).abs() > 0.5
                            || (f32::from(bounds.size.height) - f32::from(previous.size.height))
                                .abs()
                                > 0.5
                    }
                };
                bounds_slot.set(Some(bounds));
                if size_changed && !is_sidebar_drag {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        self.sync_status_picker_runtime(window, cx);
        // Single source of truth for window-level overlays: modal popups are uniformly presented by OverlayStack; transient overlays are preferably presented by already-mounted
        // dedicated views (CommandPaletteView / QuickOpenView) at a single point, falling back to OverlayStack only when they do not take over,
        // completely preventing the same transient overlay from being drawn as two ghosting panels.
        let overlay_layer = if self.overlays.has_modal() {
            let overlay_callbacks = self.build_overlay_callbacks(&chrome_snapshot, cx);
            render_overlay_stack(&self.overlays, overlay_callbacks, cx)
        } else if let Some(transient) = self.overlays.transient() {
            self.chrome_slot
                .render_transient_overlay(transient, window, cx)
                .or_else(|| {
                    let overlay_callbacks = self.build_overlay_callbacks(&chrome_snapshot, cx);
                    render_overlay_stack(&self.overlays, overlay_callbacks, cx)
                })
        } else {
            None
        };
        // Modal content has finished control layout registration this frame; fixing focus now lets the first frame draw the correct focus ring.
        self.overlays.sync_modal_focus(window, cx);

        let root = div()
            .id("gmark-workbench-root")
            .debug_selector(|| "gmark-workbench-root".to_owned())
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .text_color(wb.text_primary)
            .on_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                let _ = this.dismiss_escape(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindInDocument, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::Find, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReplaceInDocument, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::Replace, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindNext, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::FindNext, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::FindPrevious, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoToLine, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::GoToLine, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveDocument, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::Save, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveDocumentAs, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Undo, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::Undo, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Redo, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::Redo, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FormatDocument, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::FormatDocument, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FormatSelection, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ =
                    this.dispatch_document_command(DocumentCommand::FormatSelection, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CancelFormatting, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ =
                    this.dispatch_document_command(DocumentCommand::CancelFormatting, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CollapseFold, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::CollapseFold, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ExpandFold, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::ExpandFold, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CollapseAllFolds, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ =
                    this.dispatch_document_command(DocumentCommand::CollapseAllFolds, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ExpandAllFolds, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::ExpandAllFolds, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleViewMode, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.dispatch_document_command(DocumentCommand::ToggleViewMode, window, cx);
            }))
            .on_action(cx.listener(|this, _: &JumpToTypstPreview, window, cx| {
                if !this.overlays.has_modal()
                    && this.focused_item().is_some_and(|item| {
                        item.format_id() == gmark_document_core::FormatId::TYPST
                    })
                {
                    let _ = this.dispatch_document_command(
                        DocumentCommand::Custom("typst.jump_to_preview".to_owned()),
                        window,
                        cx,
                    );
                }
            }))
            .on_action(cx.listener(|this, _: &SplitRight, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.split_focused(PaneSplitDirection::Right, true, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SplitDown, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.split_focused(PaneSplitDirection::Down, true, None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                this.open_new_untitled_tab_with_notice(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let pane_id = this.focused_pane_id();
                if let Some(tab_id) = this
                    .pane_tree
                    .pane(pane_id)
                    .and_then(|leaf| leaf.active_tab_id())
                {
                    let _ = this.request_close_tab(pane_id, tab_id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CloseWindow, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.request_close_window(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneLeft, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.focus_adjacent(FocusDirection::Left, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneRight, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.focus_adjacent(FocusDirection::Right, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneUp, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.focus_adjacent(FocusDirection::Up, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusPaneDown, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                let _ = this.focus_adjacent(FocusDirection::Down, window, cx);
            }))
            .on_action(cx.listener(|this, _: &BalancePanes, _window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                this.balance_panes(cx);
            }))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                let direction = match event.button {
                    MouseButton::Navigate(NavigationDirection::Back) => NavigationDirection::Back,
                    MouseButton::Navigate(NavigationDirection::Forward) => {
                        NavigationDirection::Forward
                    }
                    _ => return,
                };
                // Root capture keeps editor children from swallowing native side buttons.
                cx.stop_propagation();
                let _ = this.handle_mouse_navigation_button(direction, window, cx);
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                // An active resize drag is cancelled by Escape first, ahead of later key handling such as the status picker.
                // The drag-scope interceptor (intercept_keystrokes) is the fallback; this is kept as a fast path when focus is
                // inside the Workbench.
                if event.keystroke.key == "escape" && this.cancel_resize_drag(cx) {
                    cx.stop_propagation();
                    return;
                }
                if this.handle_status_picker_key_down(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if this.overlays.has_modal() {
                    return;
                }
                this.handle_external_drop(paths.paths().to_vec(), window, cx);
            }));

        // Ancestor context is useful only when no deeper text-input context or overlay owns keys.
        // This preserves empty-workspace OpenFolder/tab bindings and modal/input editing behavior.
        let attach_code_reader = super::code_reading_actions::should_attach_code_reading_context(
            self.pane_tree.focused_item().is_some(),
            self.overlays.has_modal() || self.overlays.transient().is_some(),
            self.has_approved_code_reading_focus(window, cx),
        );
        let root = root.when(attach_code_reader, |root| {
            root.key_context(CODE_READING_KEY_CONTEXT)
        });
        let root = super::code_reading_actions::with_code_reading_actions!(root, cx);

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let root = root.child(super::client_window_decoration::resize_capture());

        let content = root
            .when_some(titlebar, |this, element| this.child(element))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .overflow_hidden()
                    .when_some(docked_workspace, |this, element| this.child(element))
                    .child(
                        // Must remain a Flex container instead of the default Display::Block: Taffy 0.9.0 in a Block container
                        // runs `RunMode::PerformLayout` on children during width measurement (with `known_dimensions.width = None`),
                        // and when the content's natural width equals the viewport width it hits the `final_layout_entry` cache and skips the final reflow,
                        // leaving the sibling tab strip with `w_full()` frozen at its first-pass intrinsic width (~257px).
                        div()
                            .id("wb-pane-tree-container")
                            .debug_selector(|| "wb-pane-tree-container".to_owned())
                            .flex_1()
                            .min_w(px(0.0))
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(pane_tree_element)
                            .child(bounds_probe),
                    )
                    .when_some(docked_document, |this, element| this.child(element))
                    .when_some(workspace_resize_handle, |this, element| this.child(element))
                    .when_some(document_resize_handle, |this, element| this.child(element))
                    .children(drawer_layers),
            )
            .when_some(status_bar, |this, element| this.child(element))
            .when_some(resize_backdrop, |this, element| this.child(element))
            .when_some(overlay_layer, |this, element| this.child(element));

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            // Specify the size explicitly: the upstream component's default shadow on FreeBSD is zero and cannot form a resizable edge.
            gpui_kit::component::window_border()
                .shadow_size(super::layout::CLIENT_WINDOW_SHADOW_SIZE)
                .resize_hit_size(super::client_window_decoration::RESIZE_HIT_SIZE)
                .child(content)
                .into_any_element()
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            content.into_any_element()
        }
    }
}

impl Workbench {
    /// Recursively render the `PaneTree`: each level resolves the effective ratio under pixel-minimum constraints and uses `flex_grow` to evenly split space excluding the 1px dividers.
    ///
    /// Passing the current node `node_size: (width, height)` lets render geometry and drag geometry share the same available-span math,
    /// avoiding ratio drift caused by `.w(relative(ratio))` + 1px; actively dragged nodes prefer `preview_ratio`.
    /// Sizes are passed as a pair tuple matching the return type of `pane_tree_container_size`, avoiding parameter-list bloat.
    fn render_pane_node(
        &self,
        node: &PaneNode,
        path: Vec<bool>,
        node_size: (f32, f32),
        theme: &Theme,
        divider_color: Hsla,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (node_width, node_height) = node_size;
        match node {
            PaneNode::Leaf(pane_id) => self.render_pane_leaf(*pane_id, theme, cx),
            PaneNode::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let active_ratio = match &self.modal_aux.resize_drag {
                    Some(super::resize_drag::WorkbenchResizeDrag::PaneSplit {
                        path: drag_path,
                        preview_ratio,
                        ..
                    }) if *drag_path == path => *preview_ratio,
                    _ => *ratio,
                };
                let span = match axis {
                    SplitAxis::Horizontal => node_width,
                    SplitAxis::Vertical => node_height,
                };
                let effective_ratio = super::sidebar_layout::resolve_effective_split_ratio(
                    *axis,
                    active_ratio,
                    first,
                    second,
                    span,
                );
                let available = (span - 1.0).max(1.0);
                let first_span = available * effective_ratio;
                let second_span = available * (1.0 - effective_ratio);
                let (first_w, first_h, second_w, second_h) = match axis {
                    SplitAxis::Horizontal => (first_span, node_height, second_span, node_height),
                    SplitAxis::Vertical => (node_width, first_span, node_width, second_span),
                };
                let mut first_path = path.clone();
                first_path.push(false);
                let mut second_path = path.clone();
                second_path.push(true);
                let first_el = self.render_pane_node(
                    first,
                    first_path,
                    (first_w, first_h),
                    theme,
                    divider_color,
                    cx,
                );
                let second_el = self.render_pane_node(
                    second,
                    second_path,
                    (second_w, second_h),
                    theme,
                    divider_color,
                    cx,
                );
                let divider = self.render_split_divider(*axis, divider_color);
                // The interactive handle must be mounted last in the split container: as an absolute overlay child it sits above both panes,
                // otherwise the other half of the hit area and accent bar crossing the 1px divider would be occluded by the second pane.
                let split_handle = self.render_split_handle(*axis, path, first_span, cx);
                match axis {
                    SplitAxis::Horizontal => div()
                        .relative()
                        .size_full()
                        .flex()
                        .flex_row()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_grow(effective_ratio)
                                .flex_basis(px(0.0))
                                .h_full()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(first_el),
                        )
                        .child(divider)
                        .child(
                            div()
                                .flex_grow((1.0 - effective_ratio).max(0.0))
                                .flex_basis(px(0.0))
                                .h_full()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(second_el),
                        )
                        .child(split_handle)
                        .into_any_element(),
                    SplitAxis::Vertical => div()
                        .relative()
                        .size_full()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex_grow(effective_ratio)
                                .flex_basis(px(0.0))
                                .w_full()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(first_el),
                        )
                        .child(divider)
                        .child(
                            div()
                                .flex_grow((1.0 - effective_ratio).max(0.0))
                                .flex_basis(px(0.0))
                                .w_full()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .flex()
                                .flex_col()
                                .overflow_hidden()
                                .child(second_el),
                        )
                        .child(split_handle)
                        .into_any_element(),
                }
            }
        }
    }

    fn render_pane_leaf(&self, pane_id: PaneId, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let Some(leaf) = self.pane_tree.pane(pane_id) else {
            return div().size_full().into_any_element();
        };
        let is_focused = self.pane_tree.focused_pane() == pane_id;
        let wb = &theme.colors.workbench;
        let weak_select = cx.entity().downgrade();
        let weak_conflict = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let weak_tab_ctx = cx.entity().downgrade();
        let weak_tab_drop = cx.entity().downgrade();
        let weak_new_tab = cx.entity().downgrade();
        let weak_split = cx.entity().downgrade();

        let show_tab_bar_actions = self.chrome_slot.show_tab_bar_actions(cx);
        let tab_scroll_handle = self.modal_aux.tab_scroll_handles.get(&pane_id).cloned();
        let weak_quick_open = cx.entity().downgrade();
        let weak_find = cx.entity().downgrade();
        let weak_palette = cx.entity().downgrade();

        let callbacks = PaneTabStripCallbacks {
            on_select_tab: Rc::new(move |pid, tid, window, cx| {
                let _ = weak_select.update(cx, |this, cx| {
                    let _ = this.set_active_tab(pid, tid, window, cx);
                });
            }),
            on_open_conflict: Some(Rc::new(move |pid, tid, window, cx| {
                let _ = weak_conflict.update(cx, |this, cx| {
                    let _ = this.open_conflict_diff_for_tab(pid, tid, window, cx);
                });
            })),
            on_close_tab: Rc::new(move |pid, tid, window, cx| {
                let _ = weak_close.update(cx, |this, cx| {
                    let _ = this.request_close_tab(pid, tid, window, cx);
                });
            }),
            on_tab_context_menu: Some(Rc::new(move |pid, tid, anchor, _window, cx| {
                let _ = weak_tab_ctx.update(cx, |this, cx| {
                    let _ = this.open_tab_context_menu(pid, tid, anchor, cx);
                });
            })),
            on_drop_tab: Some(Rc::new(move |src, tid, dst, idx, window, cx| {
                let _ = weak_tab_drop.update(cx, |this, cx| {
                    this.handle_tab_drop(src, tid, dst, idx, window, cx);
                });
            })),
            on_new_tab: Some(Rc::new(move |pid, window, cx| {
                let _ = weak_new_tab.update(cx, |this, cx| {
                    this.open_new_untitled_tab_with_notice(Some(pid), window, cx);
                });
            })),
            on_split_right: Some(Rc::new(move |pid, window, cx| {
                let _ = weak_split.update(cx, |this, cx| {
                    let _ = this.focus_pane(pid, window, cx);
                    let _ = this.split_focused(PaneSplitDirection::Right, true, None, window, cx);
                });
            })),
            on_quick_open: show_tab_bar_actions.then(|| {
                Rc::new(move |pid, window: &mut Window, cx: &mut App| {
                    let _ = weak_quick_open.update(cx, |this, cx| {
                        let _ = this.focus_pane(pid, window, cx);
                    });
                    window.dispatch_action(Box::new(gmark_ui::actions::QuickOpen), cx);
                }) as crate::tabs::PaneAction
            }),
            on_find: show_tab_bar_actions.then(|| {
                Rc::new(move |pid, window: &mut Window, cx: &mut App| {
                    let _ = weak_find.update(cx, |this, cx| {
                        let _ = this.focus_pane(pid, window, cx);
                        let _ = this.dispatch_document_command(DocumentCommand::Find, window, cx);
                    });
                }) as crate::tabs::PaneAction
            }),
            on_command_palette: show_tab_bar_actions.then(|| {
                Rc::new(move |pid, window: &mut Window, cx: &mut App| {
                    let _ = weak_palette.update(cx, |this, cx| {
                        let _ = this.focus_pane(pid, window, cx);
                    });
                    window.dispatch_action(Box::new(gmark_ui::actions::CommandPalette), cx);
                }) as crate::tabs::PaneAction
            }),
            scroll_handle: tab_scroll_handle,
        };

        let active_view = leaf.active_tab().map(|entry| entry.item.view());
        let is_single_empty_root = self.pane_tree.pane_count() == 1 && leaf.is_empty();
        let empty_view = (is_single_empty_root && active_view.is_none())
            .then(|| self.render_empty_workbench_view(theme, cx));
        let weak_focus = cx.entity().downgrade();
        let leaf_selector = format!("wb-pane-leaf-{}", pane_id.as_uuid());

        // Strictly follow AGENTS.md:
        // 1. The content surface connects directly below the tab strip; never insert any persistent status/hint bar; a single empty root leaf hides the empty tab strip;
        // 2. The focused state is never expressed via a full-pane outline that changes box dimensions;
        // 3. The content background matches the active tab surface (workbench.editor_surface), seamlessly connected without dipping downward.
        div()
            .id(SharedString::from(leaf_selector.clone()))
            .debug_selector(move || leaf_selector.clone())
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            // Switch multi-pane focus in the capture phase, ensuring that even if a child SourceLine/TextInput calls `cx.stop_propagation()`,
            // clicking any text or control inside a non-focused pane still switches `focused_pane_id` 100% of the time.
            .capture_any_mouse_down(move |event, window, cx| {
                if matches!(event.button, MouseButton::Left | MouseButton::Right) {
                    let _ = weak_focus.update(cx, |this, cx| {
                        if this.focused_pane_id() != pane_id {
                            let _ = this.focus_pane(pane_id, window, cx);
                        }
                    });
                }
            })
            .when(!is_single_empty_root, |this| {
                this.child(render_pane_tab_strip(
                    pane_id, leaf, is_focused, callbacks, cx,
                ))
            })
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .min_w(px(0.0))
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .bg(wb.editor_surface)
                    .when_some(active_view, |this, view| this.child(view))
                    .when_some(empty_view, |this, empty| this.child(empty)),
            )
            .into_any_element()
    }
}
