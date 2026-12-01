// @author kongweiguang

//! 工作区上下文菜单与文件操作弹窗（新建、重命名、移动、删除确认）渲染器。
//!
//! 统一复用 `gmark-ui` 标准控件（`PopupMenu`, `Dialog`, `Button`, `text_input_host`），
//! 零裸色、零 `Entity<Block>`，所有输入框在水平 `flex()` 中受 `text_input_host` 保护不塌缩。

use gmark_ui::{
    controls::{
        Button, ButtonVariant, Dialog, DialogFooter, DialogHeader, PopupMenu, PopupMenuItem,
    },
    text::text_input_host,
    theme::Theme,
};
use gpui::{prelude::FluentBuilder, *};

use super::view::{WorkspaceContextMenuItem, WorkspaceOperationKind, WorkspaceSidebarView};

const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";
const FILES_ICON: &str = "icon/ui/files.svg";

/// 渲染工作区右键上下文菜单浮层（如打开）。
pub(super) fn render_context_menu_layer(
    view: &WorkspaceSidebarView,
    _theme: &Theme,
    cx: &Context<WorkspaceSidebarView>,
) -> Option<AnyElement> {
    let menu = view.context_menu.as_ref()?;
    let mut popup =
        PopupMenu::new("wb-workspace-context-menu").debug_selector("wb-workspace-context-menu");
    for (idx, item) in menu.items.iter().copied().enumerate() {
        let label = context_menu_label(item);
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

    let anchor_x = f32::from(menu.anchor.x).max(0.0);
    let anchor_y = f32::from(menu.anchor.y).max(0.0);
    Some(
        div()
            .id("wb-workspace-context-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.dismiss_context_menu(cx);
                }),
            )
            .child(
                div()
                    .absolute()
                    .left(px(anchor_x))
                    .top(px(anchor_y))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(popup),
            )
            .into_any_element(),
    )
}

/// 渲染工作区新建/重命名/移动/删除确认弹窗（全部输入框采用 `TextInput`）。
pub(super) fn render_operation_dialog_layer(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    cx: &Context<WorkspaceSidebarView>,
) -> Option<AnyElement> {
    let dialog = view.operation_dialog.as_ref()?;
    let wb = &theme.colors.workbench;
    let t = &theme.typography;

    let (title, icon, is_warning, primary_label, primary_variant) = match dialog.kind {
        WorkspaceOperationKind::NewFile => (
            "New File",
            FILES_ICON,
            false,
            "Create",
            ButtonVariant::Primary,
        ),
        WorkspaceOperationKind::NewFolder => (
            "New Folder",
            FILES_ICON,
            false,
            "Create",
            ButtonVariant::Primary,
        ),
        WorkspaceOperationKind::Rename => (
            "Rename",
            FILES_ICON,
            false,
            "Rename",
            ButtonVariant::Primary,
        ),
        WorkspaceOperationKind::Move => ("Move", FILES_ICON, false, "Move", ButtonVariant::Primary),
        WorkspaceOperationKind::Delete => (
            "Move to Trash",
            WARNING_ICON,
            true,
            "Move to Trash",
            ButtonVariant::Danger,
        ),
    };

    let body: AnyElement = if dialog.kind == WorkspaceOperationKind::Delete {
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(t.text_size * 0.9))
                    .text_color(wb.text_secondary)
                    .child("Move this workspace item to the trash?"),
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
                    .text_size(px(t.text_size * 0.88))
                    .text_color(wb.text_primary)
                    .child(dialog.source_path.display().to_string()),
            )
            .into_any_element()
    } else {
        div()
            .id("wb-workspace-op-input-box")
            .debug_selector(|| "wb-workspace-op-input-box".to_owned())
            .w_full()
            .min_h(px(34.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .border(px(1.0))
            .border_color(wb.border_subtle)
            .bg(wb.input_surface)
            .flex()
            .items_center()
            .child(text_input_host(&dialog.input))
            .into_any_element()
    };

    let status_el = if dialog.running {
        Some(
            div()
                .text_size(px(t.text_size * 0.85))
                .text_color(wb.accent)
                .child("Working..."),
        )
    } else {
        dialog.error.as_ref().map(|err| {
            div()
                .text_size(px(t.text_size * 0.85))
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
                .label("Cancel")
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

    Some(
        Dialog::new("wb-workspace-op-dialog")
            .width(420.0)
            .child(DialogHeader::new(title).icon(icon).warning(is_warning))
            .child(body)
            .when_some(status_el, |dlg, status| dlg.child(status))
            .child(footer)
            .into_any_element(),
    )
}

const fn context_menu_label(item: WorkspaceContextMenuItem) -> &'static str {
    match item {
        WorkspaceContextMenuItem::Open => "Open",
        WorkspaceContextMenuItem::NewFile => "New File",
        WorkspaceContextMenuItem::NewFolder => "New Folder",
        WorkspaceContextMenuItem::Rename => "Rename",
        WorkspaceContextMenuItem::Move => "Move",
        WorkspaceContextMenuItem::CopyPath => "Copy Path",
        WorkspaceContextMenuItem::CopyRelativePath => "Copy Relative Path",
        WorkspaceContextMenuItem::Refresh => "Refresh",
        WorkspaceContextMenuItem::Delete => "Move to Trash",
    }
}
