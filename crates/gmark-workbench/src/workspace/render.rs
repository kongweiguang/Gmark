// @author kongweiguang

//! `WorkspaceSidebarView` 的 GPUI 渲染实现（极简清爽文件树与外部拖放）。
//!
//! 视觉与交互约束：
//! - 严格对齐原版 `main` 与 Zed：绝不渲染常驻顶部切换/刷新栏或常驻文件名过滤框，内容从顶部边缘齐平开始；
//! - 文件树与搜索切换唯一由底部状态栏左下角 `panel-left` / `search` 图标控制，刷新保留在右键菜单与命令面板；
//! - 全部表面背景与边框通过 `WorkbenchThemeTokens::material(...)` 解析，零裸色，所有 `svg()` 显式 `.text_color(...)`；
//! - 树节点右键调用 `cx.stop_propagation()`，滚动区空白处右键单独进入 `open_blank_area_context_menu`。

use std::path::Path;

use gmark_ui::{
    actions::DismissTransientUi,
    theme::{SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::current_i18n;

use super::paths::{paths_match, stable_node_hash};
use super::render_dialogs::{
    render_context_menu_layer, render_empty_workspace_state, render_operation_dialog_layer,
    render_status_message,
};
use super::render_search::render_search_body;
use super::render_search_banners::render_replace_confirm_dialog_layer;
use super::tree::{VisibleTreeRow, WorkspaceScanState, WorkspaceTreeKind};
use super::view::{WorkspaceOperationKind, WorkspaceSidebarTab, WorkspaceSidebarView};

const FOLDER_ICON: &str = "icon/workspace/folder.svg";
const MARKDOWN_ICON: &str = "icon/workspace/markdown.svg";
const TYPST_ICON: &str = "icon/ui/type.svg";
const IMAGE_ICON: &str = "icon/ui/image.svg";
const FILE_ICON: &str = "icon/ui/file.svg";
const FILES_TAB_ICON: &str = "icon/ui/files.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const REFRESH_ICON: &str = "icon/ui/refresh.svg";
const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";

const TREE_ROW_HEIGHT: f32 = 28.0;
const TREE_INDENT_PX: f32 = 16.0;

impl Render for WorkspaceSidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let wb = &theme.colors.workbench;
        let panel_material = wb.material(SurfaceKind::Navigation, visual_prefs);
        let content_material = wb.material(SurfaceKind::Solid, visual_prefs);

        let body = match self.active_tab {
            WorkspaceSidebarTab::Files => {
                self.render_files_body(&theme, content_material.background, cx)
            }
            WorkspaceSidebarTab::Search => {
                self.sync_localized_search_placeholders(cx);
                render_search_body(self, &theme, content_material.background, cx)
            }
        };
        if self.search_panel.pending_replace_needs_focus {
            self.search_panel.pending_replace_needs_focus = false;
            window.focus(&self.focus_handle, cx);
        }

        let context_menu = render_context_menu_layer(self, &theme, window, cx);
        let dialog_layer = render_operation_dialog_layer(self, &theme, window, cx);
        let replace_dialog_layer = render_replace_confirm_dialog_layer(self, &theme, window, cx);
        let resize_backdrop = self.resize_drag.map(|_| {
            let viewport = window.viewport_size();
            deferred(
                anchored().position(point(px(0.0), px(0.0))).child(
                    div()
                        .id("wb-workspace-resize-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .cursor_col_resize()
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                            if !event.dragging() {
                                this.resize_drag = None;
                                cx.notify();
                                return;
                            }
                            if let Some((start_x, start_width)) = this.resize_drag {
                                let delta = f32::from(event.position.x) - start_x;
                                this.set_width(start_width + delta, cx);
                            }
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                                this.resize_drag = None;
                                cx.notify();
                            }),
                        )
                        .on_mouse_up_out(
                            MouseButton::Left,
                            cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                                this.resize_drag = None;
                                cx.notify();
                            }),
                        ),
                ),
            )
            .with_priority(95)
            .into_any_element()
        });
        let resize_handle = div()
            .id("wb-workspace-resize-handle")
            .debug_selector(|| "wb-workspace-resize-handle".to_owned())
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(6.0))
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                    this.resize_drag = Some((f32::from(event.position.x), this.width));
                    cx.notify();
                    cx.stop_propagation();
                }),
            );

        div()
            .id("wb-workspace-sidebar")
            .debug_selector(|| "wb-workspace-sidebar".to_owned())
            .track_focus(&self.focus_handle)
            .relative()
            .h_full()
            .w(px(self.width))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(panel_material.background)
            .border_r(px(1.0))
            .border_color(panel_material.border)
            .on_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                this.handle_dismiss_action(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_key_down(event, window, cx);
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.handle_external_drop(paths.paths().to_vec(), window, cx);
            }))
            // 对齐原版与 Zed：左侧工作区内容直接从顶部边缘展开，绝不叠加常驻切换/刷新头栏。
            .child(body)
            .child(resize_handle)
            .when_some(resize_backdrop, |this, layer| this.child(layer))
            .when_some(context_menu, |this, layer| this.child(layer))
            .when_some(dialog_layer, |this, layer| this.child(layer))
            .when_some(replace_dialog_layer, |this, layer| this.child(layer))
    }
}

impl WorkspaceSidebarView {
    /// 响应全局 `DismissTransientUi`（`Escape` 快捷键绑定优先于 `on_key_down` 派发）。
    ///
    /// 侧栏存在操作弹窗或右键菜单时优先就地收起并阻断冒泡；无侧栏浮层时调用 `cx.propagate()`
    /// 交还给 `Workbench` 处理窗口级浮层。
    fn handle_dismiss_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.operation_dialog.is_some() {
            self.cancel_operation_dialog(window, cx);
        } else if self.context_menu.is_some() {
            self.dismiss_context_menu(cx);
        } else if self.search_panel.pending_replace.is_some() {
            self.cancel_pending_replace(cx);
        } else {
            cx.propagate();
        }
    }

    /// 处理侧栏键盘导航与操作弹窗快捷键：弹窗激活时拦截 `Escape` 取消，确认弹窗额外响应 `Enter`。
    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(kind) = self.operation_dialog.as_ref().map(|dialog| dialog.kind) {
            match event.keystroke.key.as_str() {
                "escape" => {
                    self.cancel_operation_dialog(window, cx);
                    cx.stop_propagation();
                }
                "enter" if kind == WorkspaceOperationKind::Delete => {
                    self.confirm_delete_operation(window, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        if let Some(can_confirm) = self
            .search_panel
            .pending_replace
            .as_ref()
            .map(|plan| !plan.targets.is_empty() && plan.total_matches > 0)
        {
            match event.keystroke.key.as_str() {
                "escape" => {
                    self.cancel_pending_replace(cx);
                    cx.stop_propagation();
                }
                "enter" if can_confirm => {
                    self.confirm_pending_replace(window, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
        }
        if self.context_menu.is_some() && event.keystroke.key == "escape" {
            self.dismiss_context_menu(cx);
            cx.stop_propagation();
            return;
        }
        if self.active_tab != WorkspaceSidebarTab::Files {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => self.move_selection(1, cx),
            "up" => self.move_selection(-1, cx),
            "enter" => self.activate_selected(window, cx),
            _ => {}
        }
    }

    fn render_files_body(&self, theme: &Theme, content_bg: Hsla, cx: &Context<Self>) -> AnyElement {
        let wb = &theme.colors.workbench;
        let t = &theme.typography;
        let strings = current_i18n(cx);
        let rows = self.visible_rows(cx);

        let shell_text_size = t.dialog_body_size.clamp(12.0, 14.0);
        let tree_content: AnyElement = match &self.scan_state {
            WorkspaceScanState::Failed { error, .. } => render_status_message(
                "wb-workspace-scan-error",
                WARNING_ICON,
                error,
                wb.danger,
                shell_text_size,
            ),
            WorkspaceScanState::Scanning { .. } if self.file_tree.is_none() => {
                render_status_message(
                    "wb-workspace-scanning",
                    REFRESH_ICON,
                    &strings.workspace_scanning_files,
                    wb.text_secondary,
                    shell_text_size,
                )
            }
            _ if self.root.is_none() => render_empty_workspace_state(theme, cx),
            _ if rows.is_empty() => render_status_message(
                "wb-workspace-empty",
                FILES_TAB_ICON,
                &strings.workspace_empty_files,
                wb.text_tertiary,
                shell_text_size,
            ),
            _ => {
                let mut list = div().w_full().flex().flex_col().gap(px(1.0));
                for row in rows {
                    list = list.child(self.render_tree_row(&row, theme, cx));
                }
                list.into_any_element()
            }
        };

        div()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .bg(content_bg)
            .when_some(self.operation_error.as_ref(), |this, error| {
                this.child(
                    div()
                        .mx(px(8.0))
                        .mt(px(6.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(wb.control_surface)
                        .child(render_status_message(
                            "wb-workspace-op-error",
                            WARNING_ICON,
                            error,
                            wb.danger,
                            (shell_text_size - 1.0).clamp(12.0, 13.0),
                        )),
                )
            })
            .child(
                div()
                    .id("wb-workspace-tree-scroll")
                    .debug_selector(|| "wb-workspace-tree-scroll".to_owned())
                    .track_scroll(&self.scroll_handle)
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_y_scroll()
                    .px(px(8.0))
                    .py(px(10.0))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                            this.open_blank_area_context_menu(event.position, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(tree_content),
            )
            .into_any_element()
    }

    fn render_tree_row(
        &self,
        row: &VisibleTreeRow,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let t = &theme.typography;
        let transparent = wb.control_surface.opacity(0.0);
        let row_path = match &row.kind {
            WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => p.clone(),
        };
        let is_dir = matches!(row.kind, WorkspaceTreeKind::Directory(_));
        let is_selected = self
            .selected_path
            .as_deref()
            .is_some_and(|sel| paths_match(sel, &row_path));
        let is_focused_doc = self
            .focused_file_path
            .as_deref()
            .is_some_and(|focused| paths_match(focused, &row_path));

        let (icon_path, icon_color) = if is_dir {
            (FOLDER_ICON, wb.text_secondary)
        } else {
            let icon = workspace_file_icon_for_path(&row_path);
            let color = if icon == MARKDOWN_ICON || icon == TYPST_ICON {
                wb.accent
            } else {
                wb.text_secondary
            };
            (icon, color)
        };

        let chevron = if is_dir && row.has_children {
            let path = if row.expanded {
                CHEVRON_DOWN_ICON
            } else {
                CHEVRON_RIGHT_ICON
            };
            let node_id = row.id.clone();
            div()
                .w(px(14.0))
                .h(px(18.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(svg().path(path).size(px(12.0)).text_color(wb.icon))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_directory(&node_id, cx);
                        cx.stop_propagation();
                    }),
                )
                .into_any_element()
        } else {
            div()
                .w(px(14.0))
                .h(px(18.0))
                .flex_shrink_0()
                .into_any_element()
        };

        let click_row = row.clone();
        let ctx_path = row_path.clone();
        let row_hash = stable_node_hash(&row.id);

        div()
            .id(("wb-tree-row", row_hash))
            .w_full()
            .h(px(TREE_ROW_HEIGHT))
            .pl(px(6.0 + row.depth as f32 * TREE_INDENT_PX))
            .pr(px(8.0))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .cursor_pointer()
            .bg(if is_selected {
                wb.selection
            } else if is_focused_doc {
                wb.accent_soft
            } else {
                transparent
            })
            .hover(|s| s.bg(wb.control_hover))
            .child(chevron)
            .child(
                svg()
                    .path(icon_path)
                    .size(px(15.0))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .text_size(px(t.dialog_body_size.clamp(12.0, 13.5)))
                    .text_color(if is_selected || is_focused_doc {
                        wb.text_primary
                    } else {
                        wb.text_secondary
                    })
                    .child(row.label.clone()),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.activate_row(&click_row, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    this.open_node_context_menu(ctx_path.clone(), is_dir, event.position, cx);
                    cx.stop_propagation();
                }),
            )
            .into_any_element()
    }
}

/// 按文件扩展名返回工作区文件树图标路径，保证 `.md`/`.typ`/`.svg`/位图与标签栏语义一致。
#[must_use]
pub fn workspace_file_icon_for_path(path: &Path) -> &'static str {
    if is_markdown_extension(path) {
        MARKDOWN_ICON
    } else if is_typst_extension(path) {
        TYPST_ICON
    } else if is_image_or_svg_extension(path) {
        IMAGE_ICON
    } else {
        FILE_ICON
    }
}

fn is_typst_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("typ"))
}

fn is_markdown_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
}

fn is_image_or_svg_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "svg" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
            )
        })
}
