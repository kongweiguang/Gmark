// @author kongweiguang

//! 文件树单行节点与根行紧凑五按钮工具栏的 GPUI 渲染实现。
//!
//! 从 `workspace/render.rs` 拆出，集中维护行缩进上限、`.gitignore` 降调样式、
//! 紧凑分段路径标签接入、外部拖放目标高亮及根行工具栏的防冒泡交互。

use gmark_ui::{
    controls::ui_tooltip,
    theme::{Theme, ThemeManager},
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::current_i18n;

use super::super::paths::{path_identity_eq, relative_display, stable_node_hash};
use super::super::tree::{VisibleTreeRow, WorkspaceTreeKind};
use super::super::view::WorkspaceSidebarView;
use super::compact_label;
use super::file_icons::{workspace_file_icon_color_for_path, workspace_file_icon_for_path};

const FOLDER_ICON: &str = "icon/workspace/folder.svg";
const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const REFRESH_ICON: &str = "icon/ui/refresh.svg";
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

/// 渲染单行文件树节点；根行（depth == 0）额外挂载紧凑五按钮工具栏，
/// 被 `.gitignore` 命中的行以 `text_tertiary` 降低文本与图标对比度，
/// 外部拖放悬停时：目录行高亮自身（目标即该目录），文件行以更柔和的样式
/// 提示目标为其父目录，避免误导用户以为会覆盖文件本身。
pub(super) fn render_tree_row(
    view: &WorkspaceSidebarView,
    row: &VisibleTreeRow,
    theme: &Theme,
    window: &Window,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let t = &theme.typography;
    let transparent = wb.control_surface.opacity(0.0);
    let row_path = match &row.kind {
        WorkspaceTreeKind::Directory(p) | WorkspaceTreeKind::File(p) => p.clone(),
    };
    let is_dir = matches!(row.kind, WorkspaceTreeKind::Directory(_));
    let is_root_row = row.depth == 0;
    let is_tail_selected = view
        .selected_path
        .as_deref()
        .is_some_and(|sel| path_identity_eq(sel, &row_path));
    let is_segment_selected = !is_tail_selected
        && view
            .selected_path
            .as_deref()
            .is_some_and(|sel| row.contains_path(sel));
    let is_any_selected = is_tail_selected || is_segment_selected;
    let is_focused_doc = view
        .focused_file_path
        .as_deref()
        .is_some_and(|focused| path_identity_eq(focused, &row_path));

    // `.gitignore` 命中行整体降调：文本与图标均回落到 text_tertiary，
    // 选中/焦点态仍保留主色以维持可读性与状态反馈。
    let (icon_path, icon_color) = if is_dir {
        (
            FOLDER_ICON,
            if row.ignored && !is_any_selected && !is_focused_doc {
                wb.text_tertiary
            } else {
                wb.text_secondary
            },
        )
    } else {
        let base = workspace_file_icon_color_for_path(&row_path, theme);
        (
            workspace_file_icon_for_path(&row_path),
            if row.ignored && !is_any_selected && !is_focused_doc {
                wb.text_tertiary
            } else {
                base
            },
        )
    };

    let chevron = if is_dir && view.is_dir_loading(&row_path) {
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
                if row.ignored && !is_any_selected && !is_focused_doc {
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
    let text_color = if is_any_selected || is_focused_doc {
        wb.text_primary
    } else if row.ignored {
        wb.text_tertiary
    } else {
        wb.text_secondary
    };

    let tooltip_text: SharedString = view
        .root
        .as_deref()
        .map(|root| relative_display(root, &row_path))
        .unwrap_or_else(|| row_path.to_string_lossy().replace('\\', "/"))
        .into();
    let font_size_px = t.dialog_body_size.clamp(12.0, 13.5);

    // 缩进上限必须基于本帧实际绘制宽度（而非偏好宽度），避免被预算压缩时行内容溢出侧栏。
    let max_indent = (view.effective_render_width() - 116.0).max(0.0);
    let indent_px = (row.depth as f32 * TREE_INDENT_PX).min(max_indent);
    let (pad_left, pad_right, gap_px) = if is_root_row {
        (4.0, 4.0, 4.0)
    } else {
        (6.0 + indent_px, 8.0, 6.0)
    };
    let label_element: AnyElement = if row.is_compact() && !is_root_row {
        // 扣除侧栏左右内边距（16px）、行内边距、展开箭头（14px）、文件夹图标（15px）与两段间距。
        let available_w = (view.effective_render_width()
            - 16.0
            - pad_left
            - pad_right
            - 14.0
            - 15.0
            - gap_px * 2.0)
            .max(36.0);
        compact_label::render_compact_label(
            view,
            compact_label::CompactLabelSpec {
                row,
                row_hash,
                available_width_px: available_w,
                font_size_px,
                text_color,
                is_tail_selected,
                full_tooltip: tooltip_text,
            },
            theme,
            window,
            cx,
        )
    } else {
        let base = div()
            .id(("wb-tree-label", row_hash))
            .flex_1()
            .min_w(px(if is_root_row { 24.0 } else { 36.0 }))
            .overflow_hidden()
            .truncate()
            .text_size(px(font_size_px))
            .text_color(text_color)
            .child(row.label.clone());
        if is_root_row {
            base.into_any_element()
        } else {
            base.tooltip(move |_window, cx| ui_tooltip(tooltip_text.clone(), cx))
                .into_any_element()
        }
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
        .bg(if is_tail_selected {
            wb.selection
        } else if is_segment_selected {
            wb.control_hover
        } else if is_focused_doc {
            wb.accent_soft
        } else {
            transparent
        })
        .when(!is_any_selected, |s| s.hover(|h| h.bg(wb.control_hover)))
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
        row_element = row_element.child(render_root_toolbar(view, theme, cx));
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
        .on_drop::<ExternalPaths>(
            cx.listener(move |this, paths: &ExternalPaths, _window, cx| {
                this.handle_external_drop_on_row(
                    paths.paths().to_vec(),
                    Some(&drop_path),
                    is_dir,
                    cx,
                );
                cx.stop_propagation();
            }),
        )
        .into_any_element()
}

/// 渲染工作区根行右侧的紧凑五按钮工具栏（新建文件、新建文件夹、刷新、全部折叠、定位）。
///
/// 按钮统一 20×20px、13px 图标、gap 1px，在 200px 窄侧栏下仍为项目根文件夹名称
/// 保留足够腿部空间；悬停底色与中英双语 tooltip；所有鼠标按下/点击均
/// `stop_propagation`，避免误触发根目录折叠。定位按钮在无可定位活动文件时置灰禁用。
/// 所有 `svg()` 显式设置 `.text_color(...)`。
fn render_root_toolbar(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let strings = current_i18n(cx);
    let zh = crate::i18n::is_chinese_strings(&strings);
    let can_reveal = view.has_revealable_active_file();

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
