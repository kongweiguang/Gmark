// @author kongweiguang

//! `WorkspaceSidebarView` 的 GPUI 渲染实现（极简清爽文件树与外部拖放）。
//!
//! 视觉与交互约束：
//! - 严格对齐原版 `main` 与 Zed：绝不渲染常驻顶部切换/刷新栏或常驻文件名过滤框，内容从顶部边缘齐平开始；
//! - 文件树与搜索切换唯一由底部状态栏左下角 `panel-left` / `search` 图标控制，刷新保留在右键菜单与命令面板；
//! - 全部表面背景与边框通过 `WorkbenchThemeTokens::material(...)` 解析，零裸色，所有 `svg()` 显式 `.text_color(...)`；
//! - 树节点右键调用 `cx.stop_propagation()`，滚动区空白处右键单独进入 `open_blank_area_context_menu`。

mod file_icons;
mod tree_status;

pub use file_icons::{
    FileIconCategory, workspace_file_icon_category_for_path, workspace_file_icon_color_for_path,
    workspace_file_icon_for_path,
};
use tree_status::render_scan_truncation_notice;

use gmark_ui::{
    actions::DismissTransientUi,
    controls::ui_tooltip,
    theme::{SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::current_i18n;

use super::paths::{path_identity_eq, relative_display, stable_node_hash};
use super::render_dialogs::{
    render_context_menu_layer, render_empty_workspace_state, render_operation_dialog_layer,
    render_status_message,
};
use super::render_search::render_search_body;
use super::render_search_banners::render_replace_confirm_dialog_layer;
use super::tree::{VisibleTreeRow, WorkspaceScanState, WorkspaceTreeKind};
use super::view::{WorkspaceOperationKind, WorkspaceSidebarTab, WorkspaceSidebarView};

const FOLDER_ICON: &str = "icon/workspace/folder.svg";
const FILES_TAB_ICON: &str = "icon/ui/files.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CHECK_ICON: &str = "icon/ui/check.svg";
const CLOSE_ICON: &str = "icon/ui/close.svg";
const REFRESH_ICON: &str = "icon/ui/refresh.svg";
const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";
const NEW_FILE_ICON: &str = "icon/ui/plus.svg";
const NEW_FOLDER_ICON: &str = "icon/ui/folder-plus.svg";
const COLLAPSE_ALL_ICON: &str = "icon/ui/collapse-all.svg";
const LOCATE_ICON: &str = "icon/ui/locate.svg";

const TREE_ROW_HEIGHT: f32 = 28.0;
const TREE_INDENT_PX: f32 = 16.0;
const ROOT_TOOLBAR_BUTTON_SIZE: f32 = 20.0;
const ROOT_TOOLBAR_ICON_SIZE: f32 = 13.0;

/// Names the root-toolbar callback so the local button factory keeps a readable signature.
type RootToolbarClickHandler =
    Box<dyn Fn(&mut WorkspaceSidebarView, &mut Window, &mut Context<WorkspaceSidebarView>)>;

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

        div()
            .id("wb-workspace-sidebar")
            .debug_selector(|| "wb-workspace-sidebar".to_owned())
            .track_focus(&self.focus_handle)
            .relative()
            .h_full()
            .w(px(self.effective_render_width()))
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
            .drag_over::<ExternalPaths>(|s, _, _, cx| {
                let theme = cx.global::<ThemeManager>().current_arc();
                s.bg(theme.colors.workbench.accent_soft)
            })
            // 对齐原版与 Zed：左侧工作区内容直接从顶部边缘展开，绝不叠加常驻切换/刷新头栏。
            .child(body)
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
        if self.context_menu.is_some() {
            if event.keystroke.key == "escape" {
                self.dismiss_context_menu(cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.active_tab != WorkspaceSidebarTab::Files {
            return;
        }
        let m = &event.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => {
                self.move_selection(1, cx);
                cx.stop_propagation();
            }
            "up" => {
                self.move_selection(-1, cx);
                cx.stop_propagation();
            }
            "left" => {
                self.collapse_or_select_parent(cx);
                cx.stop_propagation();
            }
            "right" => {
                self.expand_or_select_first_child(cx);
                cx.stop_propagation();
            }
            "home" => {
                self.select_edge(true, cx);
                cx.stop_propagation();
            }
            "end" => {
                self.select_edge(false, cx);
                cx.stop_propagation();
            }
            "enter" => {
                self.activate_selected(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn render_files_body(&self, theme: &Theme, content_bg: Hsla, cx: &Context<Self>) -> AnyElement {
        let wb = &theme.colors.workbench;
        let t = &theme.typography;
        let strings = current_i18n(cx);
        let rows = self.cached_visible_rows();
        let row_count = rows.len();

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
                // Virtualized uniform list: only visible rows are rendered each frame,
                // slicing the O(1) cached flat row list instead of re-flattening the tree.
                uniform_list(
                    "wb-workspace-tree-list",
                    row_count,
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        let theme = cx.global::<ThemeManager>().current_arc();
                        let rows = this.cached_visible_rows();
                        range
                            .filter_map(|idx| rows.get(idx))
                            .map(|row| this.render_tree_row(row, &theme, cx))
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.tree_scroll_handle)
                .size_full()
                .into_any_element()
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
                        .flex_shrink_0()
                        .mx(px(8.0))
                        .mt(px(6.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(wb.control_surface)
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(div().flex_1().min_w(px(0.0)).child(render_status_message(
                            "wb-workspace-op-error",
                            WARNING_ICON,
                            error,
                            wb.danger,
                            (shell_text_size - 1.0).clamp(12.0, 13.0),
                        )))
                        .child(
                            div()
                                .id("wb-workspace-op-error-dismiss")
                                .w(px(18.0))
                                .h(px(18.0))
                                .flex_shrink_0()
                                .rounded(px(4.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|h| h.bg(wb.control_hover))
                                .child(
                                    svg()
                                        .path(CLOSE_ICON)
                                        .size(px(11.0))
                                        .text_color(wb.text_tertiary),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_operation_error(cx);
                                    cx.stop_propagation();
                                })),
                        ),
                )
            })
            .when_some(
                self.drop_copy_notice.as_ref(),
                |this, (is_warning, message)| {
                    let (icon, color) = if *is_warning {
                        (WARNING_ICON, wb.warning)
                    } else {
                        (CHECK_ICON, wb.text_secondary)
                    };
                    this.child(
                        div()
                            .id("wb-workspace-drop-copy-notice")
                            .debug_selector(|| "wb-workspace-drop-copy-notice".to_owned())
                            .flex_shrink_0()
                            .mx(px(8.0))
                            .mt(px(6.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(wb.control_surface)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(div().flex_1().min_w(px(0.0)).child(render_status_message(
                                "wb-workspace-drop-copy-notice-text",
                                icon,
                                message,
                                color,
                                (shell_text_size - 1.0).clamp(12.0, 13.0),
                            )))
                            .child(
                                div()
                                    .id("wb-workspace-drop-copy-notice-dismiss")
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .flex_shrink_0()
                                    .rounded(px(4.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|h| h.bg(wb.control_hover))
                                    .child(
                                        svg()
                                            .path(CLOSE_ICON)
                                            .size(px(11.0))
                                            .text_color(wb.text_tertiary),
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dismiss_drop_copy_notice(cx);
                                        cx.stop_propagation();
                                    })),
                            ),
                    )
                },
            )
            .child(
                div()
                    .id("wb-workspace-tree-scroll")
                    .debug_selector(|| "wb-workspace-tree-scroll".to_owned())
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .flex_col()
                    .px(px(8.0))
                    .py(px(10.0))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                            this.open_blank_area_context_menu(event.position, cx);
                            cx.stop_propagation();
                        }),
                    )
                    // 截断警告横幅作为兄弟节点直接挂在滚动容器内，绝不包裹虚拟化 `uniform_list`，
                    // 防止无高度约束的中间容器把 `uniform_list` 压缩为 0px 导致整棵文件树空白。
                    .when(self.scan_truncated(), |this| {
                        this.child(render_scan_truncation_notice(self, theme, cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.0))
                            .w_full()
                            .overflow_hidden()
                            .child(tree_content),
                    ),
            )
            .into_any_element()
    }

    /// 渲染单行文件树节点；根行（depth == 0）额外挂载紧凑五按钮工具栏，
    /// 被 `.gitignore` 命中的行以 text_tertiary 降低文本与图标对比度，
    /// 外部拖放悬停时：目录行高亮自身（目标即该目录），文件行以更柔和的样式
    /// 提示目标为其父目录，避免误导用户以为会覆盖文件本身。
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
        let is_root_row = row.depth == 0;
        let is_selected = self
            .selected_path
            .as_deref()
            .is_some_and(|sel| path_identity_eq(sel, &row_path));
        let is_focused_doc = self
            .focused_file_path
            .as_deref()
            .is_some_and(|focused| path_identity_eq(focused, &row_path));

        // `.gitignore` 命中行整体降调：文本与图标均回落到 text_tertiary，
        // 选中/焦点态仍保留主色以维持可读性与状态反馈。
        let (icon_path, icon_color) = if is_dir {
            (
                FOLDER_ICON,
                if row.ignored && !is_selected && !is_focused_doc {
                    wb.text_tertiary
                } else {
                    wb.text_secondary
                },
            )
        } else {
            let base = workspace_file_icon_color_for_path(&row_path, theme);
            (
                workspace_file_icon_for_path(&row_path),
                if row.ignored && !is_selected && !is_focused_doc {
                    wb.text_tertiary
                } else {
                    base
                },
            )
        };

        let chevron = if is_dir && self.is_dir_loading(&row_path) {
            // 惰性加载中在箭头槽位展示旋转/刷新图标，向用户反馈后台读取进度。
            div()
                .w(px(14.0))
                .h(px(18.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(REFRESH_ICON)
                        .size(px(12.0))
                        .text_color(wb.accent),
                )
                .into_any_element()
        } else if is_dir && row.has_children {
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
                .child(svg().path(path).size(px(12.0)).text_color(
                    if row.ignored && !is_selected && !is_focused_doc {
                        wb.text_tertiary
                    } else {
                        wb.icon
                    },
                ))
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
        let drop_path = row_path.clone();
        let row_hash = stable_node_hash(&row.id);
        let text_color = if is_selected || is_focused_doc {
            wb.text_primary
        } else if row.ignored {
            wb.text_tertiary
        } else {
            wb.text_secondary
        };

        let tooltip_text: SharedString = self
            .root
            .as_deref()
            .map(|root| relative_display(root, &row_path))
            .unwrap_or_else(|| row_path.to_string_lossy().replace('\\', "/"))
            .into();
        let label_element = div()
            .id(("wb-tree-label", row_hash))
            .flex_1()
            .min_w(px(if is_root_row { 24.0 } else { 36.0 }))
            .overflow_hidden()
            .truncate()
            .text_size(px(t.dialog_body_size.clamp(12.0, 13.5)))
            .text_color(text_color)
            .child(row.label.clone());
        let label_element = if is_root_row {
            label_element
        } else {
            label_element.tooltip(move |_window, cx| ui_tooltip(tooltip_text.clone(), cx))
        };

        // 缩进上限必须基于本帧实际绘制宽度（而非偏好宽度），避免被预算压缩时行内容溢出侧栏。
        let max_indent = (self.effective_render_width() - 116.0).max(0.0);
        let indent_px = (row.depth as f32 * TREE_INDENT_PX).min(max_indent);
        let (pad_left, pad_right, gap_px) = if is_root_row {
            (4.0, 4.0, 4.0)
        } else {
            (6.0 + indent_px, 8.0, 6.0)
        };
        let mut row_element = div()
            .id(("wb-tree-row", row_hash))
            .debug_selector(|| format!("wb-tree-row-{row_hash}"))
            .w_full()
            .h(px(TREE_ROW_HEIGHT))
            .pl(px(pad_left))
            .pr(px(pad_right))
            .rounded(px(6.0))
            .flex()
            .items_center()
            .gap(px(gap_px))
            .cursor_pointer()
            .bg(if is_selected {
                wb.selection
            } else if is_focused_doc {
                wb.accent_soft
            } else {
                transparent
            })
            .when(!is_selected, |s| s.hover(|h| h.bg(wb.control_hover)))
            .child(chevron)
            .child(
                svg()
                    .path(icon_path)
                    .size(px(15.0))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .child(label_element);

        // 根行右侧紧凑五按钮工具栏：新建文件/文件夹、刷新、全部折叠、定位当前文件。
        if is_root_row {
            row_element = row_element.child(self.render_root_toolbar(theme, cx));
        }

        row_element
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
            .drag_over::<ExternalPaths>(move |s, _, _, cx| {
                let theme = cx.global::<ThemeManager>().current_arc();
                let wb = &theme.colors.workbench;
                // Destination-accurate hover: directory rows highlight strongly (the drop
                // target IS this directory); file rows highlight subtly since the resolved
                // target is their parent directory, not the file itself.
                if is_dir {
                    s.bg(wb.accent_soft)
                } else {
                    s.bg(wb.control_hover)
                }
            })
            .on_drop::<ExternalPaths>(cx.listener(
                move |this, paths: &ExternalPaths, _window, cx| {
                    this.handle_external_drop_on_row(
                        paths.paths().to_vec(),
                        Some(&drop_path),
                        is_dir,
                        cx,
                    );
                    cx.stop_propagation();
                },
            ))
            .into_any_element()
    }

    /// 渲染工作区根行右侧的紧凑五按钮工具栏（新建文件、新建文件夹、刷新、全部折叠、定位）。
    ///
    /// 按钮统一 20×20px、13px 图标、gap 1px，在 200px 窄侧栏下仍为项目根文件夹名称
    /// 保留足够腿部空间；悬停底色与中英双语 tooltip；所有鼠标按下/点击均
    /// `stop_propagation`，避免误触发根目录折叠。定位按钮在无可定位活动文件时置灰禁用。
    /// 所有 `svg()` 显式设置 `.text_color(...)`。
    fn render_root_toolbar(&self, theme: &Theme, cx: &Context<Self>) -> AnyElement {
        let wb = &theme.colors.workbench;
        let strings = current_i18n(cx);
        let zh = crate::i18n::is_chinese_strings(&strings);
        let can_reveal = self.has_revealable_active_file();

        let button = |id: &'static str,
                      icon: &'static str,
                      tooltip: SharedString,
                      enabled: bool,
                      on_click: RootToolbarClickHandler| {
            let icon_color = if enabled {
                wb.text_secondary
            } else {
                wb.text_tertiary.opacity(0.5)
            };
            let mut el = div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .w(px(ROOT_TOOLBAR_BUTTON_SIZE))
                .h(px(ROOT_TOOLBAR_BUTTON_SIZE))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .when(enabled, |s| {
                    s.cursor_pointer().hover(|h| h.bg(wb.control_hover))
                })
                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                .child(
                    svg()
                        .path(icon)
                        .size(px(ROOT_TOOLBAR_ICON_SIZE))
                        .text_color(icon_color),
                );
            if enabled {
                el = el
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_click(this, window, cx);
                        cx.stop_propagation();
                    }));
            } else {
                el = el
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            cx.stop_propagation();
                        }),
                    )
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                    }));
            }
            el.into_any_element()
        };

        div()
            .id("wb-workspace-root-toolbar")
            .debug_selector(|| "wb-workspace-root-toolbar".to_owned())
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(1.0))
            .child(button(
                "wb-root-toolbar-new-file",
                NEW_FILE_ICON,
                if zh {
                    "新建文件".into()
                } else {
                    "New File".into()
                },
                true,
                Box::new(|this, window, cx| this.trigger_new_file_in_root(window, cx)),
            ))
            .child(button(
                "wb-root-toolbar-new-folder",
                NEW_FOLDER_ICON,
                if zh {
                    "新建文件夹".into()
                } else {
                    "New Folder".into()
                },
                true,
                Box::new(|this, window, cx| this.trigger_new_folder_in_root(window, cx)),
            ))
            .child(button(
                "wb-root-toolbar-refresh",
                REFRESH_ICON,
                if zh {
                    "刷新文件树".into()
                } else {
                    "Refresh Explorer".into()
                },
                true,
                Box::new(|this, _window, cx| this.trigger_refresh_tree(cx)),
            ))
            .child(button(
                "wb-root-toolbar-collapse-all",
                COLLAPSE_ALL_ICON,
                if zh {
                    "全部折叠".into()
                } else {
                    "Collapse All Folders".into()
                },
                true,
                Box::new(|this, _window, cx| this.collapse_all_folders(cx)),
            ))
            .child(button(
                "wb-root-toolbar-locate",
                LOCATE_ICON,
                if zh {
                    "定位当前文件".into()
                } else {
                    "Reveal Active File".into()
                },
                can_reveal,
                Box::new(|this, _window, cx| {
                    this.reveal_active_file(cx);
                }),
            ))
            .into_any_element()
    }
}
