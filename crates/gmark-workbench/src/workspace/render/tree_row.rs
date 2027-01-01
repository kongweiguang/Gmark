// @author kongweiguang

//! Implementation of GPUI render with a compact toolbar consisting of five buttons for single-line nodes and the root node in the file tree.
//!
//! Extract from `workspace/render.rs`, centrally maintain the maximum indent level, `.gitignore`
//! lowering style, compact segment path labels, highlight external drag-and-drop targets, and
//! anti-bubble interaction for the root row toolbar.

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

/// Render the nodes of single-line file trees; the root row (depth == 0) is additionally mounted
/// with a compact five-button toolbar. The rows hit by `.gitignore` have their text and icon
/// contrast reduced to `text_tertiary`. When hovering over external drag-and-drop items: directory
/// rows are highlighted (the target is that directory itself), and file rows are indicated in a
/// softer style to indicate that they are the parent directory, thereby avoiding misleading users
/// into thinking that the file itself will be overwritten.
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

    // `.gitignore` The entire hit row is downcased: both the text and icons are changed to
    // text_tertiary. The selected/focused state still retains the primary color to maintain
    // readability and status feedback.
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
        // During lazy loading, a rotation/refresh icon is displayed in the arrow slot to inform users of the progress of background processing.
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

    // The maximum indent should be based on the actual drawing width of this frame (rather than the preferred width), to avoid overflowing the sidebar when the budget is compressed.
    let max_indent = (view.effective_render_width() - 116.0).max(0.0);
    let indent_px = (row.depth as f32 * TREE_INDENT_PX).min(max_indent);
    let (pad_left, pad_right, gap_px) = if is_root_row {
        (4.0, 4.0, 4.0)
    } else {
        (6.0 + indent_px, 8.0, 6.0)
    };
    let label_element: AnyElement = if row.is_compact() && !is_root_row {
        // deduct the left and right margins of the inline element (16px), the inline margin, the expansion arrow (14px), the folder icon (15px), and the spacing between the two sections.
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

    // On the right side of the root row, there is a compact toolbar with five buttons: create a new file/folder, refresh, collapse all items, and locate the current file.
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

/// On the right side of the render workspace root row, there is a compact toolbar with five buttons: create a new file, create a new folder, refresh, fold all items, and locate.
///
/// Buttons should be uniformly sized at 20×20px, with icons of 13px in size, and a gap of 1px
/// between them. Enough space should still be reserved under the 200px narrow sidebar for the root
/// folder name. The hover background color and tooltips in both Chinese and English should be
/// properly displayed. All mouse clicks should trigger `stop_propagation`, to avoid accidentally
/// folding the root directory. Buttons should be disabled when no active files can be located. All
/// `svg()` values should be explicitly set to `.text_color(...)`.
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
