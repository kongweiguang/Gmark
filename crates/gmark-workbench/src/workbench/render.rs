// @author kongweiguang

//! `Workbench` 的单轨 `PaneTree` 递归渲染与窗口级单点浮层挂载。
//!
//! 关键不变量：
//! - 单叶子与多叶子共用同一 `render_pane_node` 与 `render_pane_tab_strip`，不在 Tab 栏与正文之间增加常驻条；
//! - 渲染循环绝不向任何子 `PaneItem` 广播或改写 `view_mode`（根治 BUG-07）；
//! - `render_overlay_stack` 仅在 `Workbench` 根容器挂载一次，子窗格绝不重复渲染弹窗（根治 BUG-08）；
//! - 全部表面背景与分隔线经 `ThemeManager` + `WorkbenchThemeTokens::material(...)` 解析，零裸色。

use std::rc::Rc;

use gmark_ui::{
    actions::{
        BalancePanes, CODE_READING_KEY_CONTEXT, CancelFormatting, CloseTab, CloseWindow,
        CollapseAllFolds, CollapseFold, DismissTransientUi, ExpandAllFolds, ExpandFold,
        FindInDocument, FindNext, FindPrevious, FocusPaneDown, FocusPaneLeft, FocusPaneRight,
        FocusPaneUp, FormatDocument, FormatSelection, GoToLine, NewTab, Redo, ReplaceInDocument,
        SaveDocument, SaveDocumentAs, SplitDown, SplitRight, ToggleViewMode, Undo,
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
    /// Linux 客户端装饰复用框架边框以保持贴靠、缩放命中区及平台 inset 一致。
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 渲染起点验证拖拽生命周期：窗口尺寸/树拓扑/模态变化时自动取消陈旧拖拽。
        self.validate_resize_drag_lifecycle(window, cx);
        self.sync_tab_scroll_handles();
        // 比较标签的陈旧检测只读内存状态：原文档修订/冲突观测变化时通知 C 保留草稿，
        // 不在渲染路径做任何磁盘查询或全文摘要。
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
        let layout = self.sync_and_resolve_layout(window);
        let mut sidebar_geometry = self.sidebar_geometry_for_layout(window, layout);
        // 侧栏拖拽预览期间：拖拽侧用 preview_width、对侧冻结在 opposite_effective_width，
        // 编辑区宽度按起点绝对几何推导（start_editor_width + start_effective_width - preview_width），
        // 绝不写回插槽偏好，保证 Escape 可干净取消且对侧不跳动、无累积漂移。
        if let Some(super::resize_drag::WorkbenchResizeDrag::Sidebar {
            side,
            preview_width,
            opposite_effective_width,
            start_effective_width,
            start_editor_width,
            ..
        }) = &self.modal_aux.resize_drag
        {
            match side {
                super::sidebar_layout::SidebarSide::Workspace => {
                    sidebar_geometry.effective.workspace = *preview_width;
                    sidebar_geometry.effective.document = *opposite_effective_width;
                }
                super::sidebar_layout::SidebarSide::Document => {
                    sidebar_geometry.effective.workspace = *opposite_effective_width;
                    sidebar_geometry.effective.document = *preview_width;
                }
            }
            sidebar_geometry.editor_width =
                (start_editor_width + start_effective_width - preview_width).max(1.0);
        }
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
        // 抽屉外层容器自带 1px 边框：内部组件按 effective - border 绘制，保证总占宽严格等于有效预算。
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
        // 停靠手柄必须作为主行最后挂载的绝对覆盖层：若包裹在侧栏 flex 子项内，
        // 其跨越边界的右/左 4px 命中区与强调条会被后续的 pane 容器遮挡。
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

        let (pane_width, pane_height) =
            self.pane_tree_container_size(window, theme.dimensions.status_bar_height);
        let pane_tree_element = self.render_pane_node(
            self.pane_tree.root(),
            Vec::new(),
            (pane_width, pane_height),
            &theme,
            divider_color,
            cx,
        );

        // 在 `wb-pane-tree-container` 内挂载 canvas 边界探针：
        // 将实测 bounds 写入 `last_pane_tree_bounds`，供 `pane_tree_container_size`
        // 与方向键焦点导航共享同一份几何真值；仅在尺寸实际变化 > 0.5px 时请求重绘，
        // 绝不形成无限重绘循环。
        let bounds_slot = Rc::clone(&self.modal_aux.last_pane_tree_bounds);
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
                if size_changed {
                    bounds_slot.set(Some(bounds));
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        // 窗口级浮层单一真值：模态弹窗由 OverlayStack 统一呈现；瞬态浮层优先交由已挂载的
        // 专用视图（CommandPaletteView / QuickOpenView）单点呈现，未接管时再回退至 OverlayStack，
        // 彻底杜绝同一瞬态被绘制两套重影面板。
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
        // 模态内容已在本帧完成控件布局注册，此时修正焦点可让首帧即绘制正确的焦点环。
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
                // 活动缩放拖拽优先由 Escape 取消，先于状态选择器等后续按键处理。
                // 拖拽作用域拦截器（intercept_keystrokes）已兜底；此处保留为焦点在
                // Workbench 内时的快速路径。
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
                        // 必须保持 Flex 容器而非默认的 Display::Block：Taffy 0.9.0 在 Block 容器
                        // 测宽阶段会对子节点执行 `RunMode::PerformLayout`（且 `known_dimensions.width = None`），
                        // 当正文自然宽度等于视口宽度时会命中 `final_layout_entry` 缓存并跳过终轮重排，
                        // 导致带 `w_full()` 的同级 Tab 栏被冻结在首轮固有宽度（~257px）。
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
            // 显式指定尺寸：上游组件在 FreeBSD 的默认阴影为零，无法形成可缩放边缘。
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
    /// 递归渲染 `PaneTree`：每一层按像素最小约束解析有效比例，使用 `flex_grow` 均分除 1px 分隔线外的空间。
    ///
    /// 传入当前节点 `node_size: (width, height)` 使渲染几何与拖拽几何共享同一份可用跨度数学，
    /// 避免 `.w(relative(ratio))` + 1px 产生的比例漂移；活动拖拽节点优先使用 `preview_ratio`。
    /// 尺寸以元组成对传入，与 `pane_tree_container_size` 的返回值类型一致，避免参数列表膨胀。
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
                // 交互手柄必须挂在分割容器最后：作为绝对覆盖子项压在两块窗格之上，
                // 否则跨越 1px 分隔线的另一半命中区与强调条会被 second 窗格遮挡。
                let split_handle = self.render_split_handle(
                    *axis,
                    path,
                    first_span,
                    theme.dimensions.status_bar_height,
                    cx,
                );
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

        // 严格遵守 AGENTS.md：
        // 1. Tab 栏下方直接衔接正文表面，绝不插入任何常驻状态/提示条；单根空叶子隐藏空 Tab 栏；
        // 2. 聚焦态不通过改变盒尺寸的整窗格描边表达；
        // 3. 正文背景与活动 Tab 表面一致（workbench.editor_surface），无缝连接且不下探。
        div()
            .id(SharedString::from(leaf_selector.clone()))
            .debug_selector(move || leaf_selector.clone())
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            // 捕获阶段切换多窗格焦点，确保即使子级 SourceLine/TextInput 调用 `cx.stop_propagation()`，
            // 点击非焦点窗格内任意文本或控件也能 100% 切换 `focused_pane_id`。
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
