// @author kongweiguang

//! 工作区上下文菜单与文件操作弹窗（新建、重命名、移动、删除确认）渲染器。
//!
//! 统一复用 `gmark-ui` 标准控件（`PopupMenu`, `Dialog`, `Button`, `text_input_host`），
//! 零裸色、零 `Entity<Block>`，所有输入框在水平 `flex()` 中受 `text_input_host` 保护不塌缩。

use std::sync::Arc;

use gmark_ui::{
    controls::{
        Button, ButtonVariant, Dialog, DialogFooter, DialogHeader, PopupMenu, PopupMenuItem,
    },
    i18n::I18nStrings,
    text::{TextInputSlot, text_input_host},
    theme::{Theme, ThemeManager},
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::current_i18n;

use super::view::{WorkspaceContextMenuItem, WorkspaceOperationKind, WorkspaceSidebarView};

const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";
const FILES_ICON: &str = "icon/ui/files.svg";
const FOLDER_ICON: &str = "icon/workspace/folder.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";

/// 渲染工作区右键上下文菜单浮层（如打开）。
///
/// 通过 `deferred(...)` 脱离 256px 侧栏的 `overflow_hidden()` 裁剪层，并使用全窗口遮罩与
/// `anchored().position(menu.anchor).snap_to_window_with_margin(...)` 按窗口坐标防溢出定位；
/// 外部遮罩对左右键按下均收起菜单，菜单面板内部阻止冒泡。
pub(super) fn render_context_menu_layer(
    view: &WorkspaceSidebarView,
    _theme: &Theme,
    window: &Window,
    cx: &Context<WorkspaceSidebarView>,
) -> Option<AnyElement> {
    let menu = view.context_menu.as_ref()?;
    let viewport = window.viewport_size();
    let strings = current_i18n(cx);
    let mut popup =
        PopupMenu::new("wb-workspace-context-menu").debug_selector("wb-workspace-context-menu");
    for (idx, item) in menu.items.iter().copied().enumerate() {
        let label = context_menu_label(item, &strings);
        let danger = item == WorkspaceContextMenuItem::Delete;
        let weak = cx.entity().downgrade();
        let row = PopupMenuItem::new(("wb-ws-ctx-item", idx), label)
            .danger(danger)
            .on_click(move |_, window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.trigger_context_menu_item(item, window, cx);
                });
            });
        popup = popup.child(row);
    }

    let overlay = anchored()
        .position(point(px(0.0), px(0.0)))
        .snap_to_window()
        .child(
            div()
                .id("wb-workspace-context-backdrop")
                .debug_selector(|| "wb-workspace-context-backdrop".to_owned())
                .relative()
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.dismiss_context_menu(cx);
                        cx.stop_propagation();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.dismiss_context_menu(cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    anchored()
                        .position(menu.anchor)
                        .snap_to_window_with_margin(px(8.0))
                        .child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                                .child(popup),
                        ),
                ),
        );
    Some(deferred(overlay).with_priority(50).into_any_element())
}

/// 渲染工作区新建/重命名/移动/删除确认弹窗（全部输入框采用 `TextInput`）。
///
/// 通过 `deferred(...)` 与按 `window.viewport_size()` 锚定的全窗口容器脱离侧栏裁剪层，
/// 使 `Dialog` 的 `modal_overlay` 覆盖整窗并让 420px 弹窗在窗口内居中呈现而非被侧栏压扁。
pub(super) fn render_operation_dialog_layer(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    window: &Window,
    cx: &Context<WorkspaceSidebarView>,
) -> Option<AnyElement> {
    let dialog = view.operation_dialog.as_ref()?;
    let viewport = window.viewport_size();
    let strings = current_i18n(cx);
    let wb = &theme.colors.workbench;
    let t = &theme.typography;

    let (title, icon, is_warning, primary_label, primary_variant) = match dialog.kind {
        WorkspaceOperationKind::NewFile => (
            strings.workspace_new_file_title.clone(),
            FILES_ICON,
            false,
            strings.workspace_apply_operation.clone(),
            ButtonVariant::Primary,
        ),
        WorkspaceOperationKind::NewFolder => (
            strings.workspace_new_folder_title.clone(),
            FILES_ICON,
            false,
            strings.workspace_apply_operation.clone(),
            ButtonVariant::Primary,
        ),
        WorkspaceOperationKind::Rename => (
            strings.workspace_rename_title.clone(),
            FILES_ICON,
            false,
            strings.workspace_rename.clone(),
            ButtonVariant::Primary,
        ),
        WorkspaceOperationKind::Move => (
            strings.workspace_move_title.clone(),
            FILES_ICON,
            false,
            strings.workspace_move.clone(),
            ButtonVariant::Primary,
        ),
        WorkspaceOperationKind::Delete => (
            strings.workspace_delete_title.clone(),
            WARNING_ICON,
            true,
            strings.workspace_delete_confirm.clone(),
            ButtonVariant::Danger,
        ),
    };

    let body: AnyElement = if dialog.kind == WorkspaceOperationKind::Delete {
        let target_name = dialog
            .source_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| dialog.source_path.display().to_string());
        let delete_prompt = strings
            .workspace_delete_message_template
            .replace("{name}", &target_name);
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(t.dialog_body_size.clamp(12.0, 14.0)))
                    .text_color(wb.text_secondary)
                    .child(delete_prompt),
            )
            .child(
                div()
                    .id("wb-workspace-delete-target")
                    .debug_selector(|| "wb-workspace-delete-target".to_owned())
                    .w_full()
                    .h(px(36.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .border(px(1.0))
                    .border_color(wb.border_subtle)
                    .bg(wb.control_surface)
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .truncate()
                    .text_size(px(t.dialog_body_size.clamp(12.0, 13.5)))
                    .text_color(wb.text_primary)
                    .child(dialog.source_path.display().to_string()),
            )
            .into_any_element()
    } else {
        div()
            .id("wb-workspace-op-input-box")
            .debug_selector(|| "wb-workspace-op-input-box".to_owned())
            .w_full()
            .flex()
            .items_center()
            .child(text_input_host(&dialog.input))
            .into_any_element()
    };

    let status_el = if dialog.running {
        Some(
            div()
                .text_size(px((t.dialog_body_size - 1.0).clamp(12.0, 13.0)))
                .text_color(wb.accent)
                .child(strings.workspace_operation_busy.clone()),
        )
    } else {
        dialog.error.as_ref().map(|err| {
            div()
                .text_size(px((t.dialog_body_size - 1.0).clamp(12.0, 13.0)))
                .text_color(wb.danger)
                .child(err.clone())
        })
    };

    let primary_disabled = dialog.running
        || (dialog.kind == WorkspaceOperationKind::Delete && dialog.pending_delete.is_none());

    let weak_cancel = cx.entity().downgrade();
    let weak_confirm = cx.entity().downgrade();
    let footer = DialogFooter::new()
        .child(
            Button::new("wb-workspace-op-cancel")
                .debug_selector("wb-workspace-op-cancel")
                .label(strings.preferences_cancel.clone())
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, window, cx| {
                    let _ = weak_cancel.update(cx, |this, cx| {
                        this.cancel_operation_dialog(window, cx);
                    });
                }),
        )
        .child(
            Button::new("wb-workspace-op-confirm")
                .debug_selector("wb-workspace-op-confirm")
                .label(primary_label)
                .variant(primary_variant)
                .disabled(primary_disabled)
                .on_click(move |_, window, cx| {
                    let _ = weak_confirm.update(cx, |this, cx| {
                        this.submit_operation_dialog(window, cx);
                    });
                }),
        );

    let overlay = anchored()
        .position(point(px(0.0), px(0.0)))
        .snap_to_window()
        .child(
            div()
                .id("wb-workspace-op-dialog-viewport")
                .debug_selector(|| "wb-workspace-op-dialog-viewport".to_owned())
                .relative()
                .w(viewport.width)
                .h(viewport.height)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(
                    Dialog::new("wb-workspace-op-dialog")
                        .width(420.0)
                        .child(DialogHeader::new(title).icon(icon).warning(is_warning))
                        .child(body)
                        .when_some(status_el, |dlg, status| dlg.child(status))
                        .child(footer),
                ),
        );
    Some(deferred(overlay).with_priority(60).into_any_element())
}

/// 渲染空工作区状态（「未打开文件夹」）并附带「打开文件夹」主操作按钮。
pub(super) fn render_empty_workspace_state(
    theme: &Theme,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let t = &theme.typography;
    let strings = current_i18n(cx);
    let weak_open = cx.entity().downgrade();
    div()
        .id("wb-workspace-no-folder")
        .debug_selector(|| "wb-workspace-no-folder".to_owned())
        .w_full()
        .px(px(12.0))
        .py(px(20.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .child(
            svg()
                .path(FOLDER_ICON)
                .size(px(22.0))
                .text_color(wb.text_tertiary),
        )
        .child(
            div()
                .text_size(px(t.dialog_body_size.clamp(12.0, 14.0)))
                .text_color(wb.text_secondary)
                .child(strings.workspace_no_file_title.clone()),
        )
        .child(
            div()
                .text_size(px((t.dialog_body_size - 1.5).clamp(12.0, 13.0)))
                .text_color(wb.text_tertiary)
                .text_center()
                .child(strings.workspace_no_file_message.clone()),
        )
        .child(
            Button::new("wb-workspace-open-folder-btn")
                .debug_selector("wb-workspace-open-folder-btn")
                .label(strings.menu_open_folder.clone())
                .variant(ButtonVariant::Primary)
                .on_click(move |_, window, cx| {
                    let _ = weak_open.update(cx, |this, cx| {
                        let _ = this.trigger_open_folder(window, cx);
                    });
                }),
        )
        .into_any_element()
}

/// 为工作区过滤/搜索输入框提供内置搜索图标前置槽位，避免在外层叠加双层边框。
pub(super) fn search_input_prefix_slot() -> Option<TextInputSlot> {
    Some(TextInputSlot::Element(Arc::new(|_window, cx| {
        let wb = &cx.global::<ThemeManager>().current_arc().colors.workbench;
        svg()
            .path(SEARCH_ICON)
            .size(px(13.0))
            .flex_shrink_0()
            .text_color(wb.text_secondary)
            .into_any_element()
    })))
}

/// 渲染侧栏单行状态提示（空目录、扫描中、操作报错等），确保 SVG 图标显式设置 `.text_color(...)`。
pub(super) fn render_status_message(
    id: &'static str,
    icon: &'static str,
    message: &str,
    color: Hsla,
    font_size: f32,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .py(px(12.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(font_size))
        .text_color(color)
        .child(
            svg()
                .path(icon)
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(color),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .child(message.to_owned()),
        )
        .into_any_element()
}

fn context_menu_label(item: WorkspaceContextMenuItem, strings: &I18nStrings) -> SharedString {
    match item {
        WorkspaceContextMenuItem::Open => strings.workspace_open.clone().into(),
        WorkspaceContextMenuItem::NewFile => strings.workspace_new_file.clone().into(),
        WorkspaceContextMenuItem::NewFolder => strings.workspace_new_folder.clone().into(),
        WorkspaceContextMenuItem::Rename => strings.workspace_rename.clone().into(),
        WorkspaceContextMenuItem::Move => strings.workspace_move.clone().into(),
        WorkspaceContextMenuItem::CopyPath => strings.workspace_copy_path.clone().into(),
        WorkspaceContextMenuItem::CopyRelativePath => {
            strings.workspace_copy_relative_path.clone().into()
        }
        WorkspaceContextMenuItem::Refresh => strings.workspace_refresh.clone().into(),
        WorkspaceContextMenuItem::Delete => strings.workspace_delete.clone().into(),
    }
}
