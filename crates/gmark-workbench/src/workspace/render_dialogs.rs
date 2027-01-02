// @author kongweiguang

//! Workspace context menu and file operation pop-ups (create, rename, move, delete confirmation) for renderers.
//!
//! The `gmark-ui` standard controls (`PopupMenu`, `Dialog`, `Button`, `text_input_host`) are used
//! for unified reuse. There are no raw colors, and no `Entity<Block>` elements. All input fields
//! are protected by `text_input_host` at the horizontal position `flex()`, preventing them from
//! collapsing.

use std::sync::Arc;

use gmark_ui::{
    controls::{
        Button, ButtonVariant, Dialog, DialogFooter, DialogHeader, PopupMenu, PopupMenuItem,
    },
    text::{TextInputSlot, text_input_host},
    theme::{Theme, ThemeManager},
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::current_i18n;

use super::context_menu::workspace_context_menu_label;
use super::view::{WorkspaceContextMenuItem, WorkspaceOperationKind, WorkspaceSidebarView};

const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";
const FILES_ICON: &str = "icon/ui/files.svg";
const FOLDER_ICON: &str = "icon/workspace/folder.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";

/// Right-click the workspace context menu to open the overlay.
///
/// Through `deferred(...)`, detach from the `overflow_hidden()` clip layer of the 256px sidebar.
/// Use a full window mask and `anchored().position(menu.anchor).snap_to_window_with_margin(...)` to
/// prevent overflow by positioning based on window coordinates. The external mask collapses the
/// menu when the left and right keys are pressed, and prevents bubbling within the menu panel.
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
        let label = workspace_context_menu_label(item, &strings);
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

/// Pop-up window for confirming creation, renaming, moving, or deleting the render workspace (all input fields are marked with `TextInput`).
///
/// Through `deferred(...)` and the full-window container anchored by `window.viewport_size()`, the
/// sidebar clip layer is removed. This allows the `modal_overlay` of `Dialog` to overwrite the
/// entire window, ensuring that the 420px pop-up appears centered within the window, rather than
/// being compressed by the sidebar.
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
                .disabled(dialog.executing)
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

/// Render the empty workspace status ("Folder not opened"), along with the main "Open Folder" button.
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

/// The input box for filtering/searching the workspace provides built-in search icons in front of the slots, avoiding the need for double borders on the outer layer.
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

/// Renders an actionable scan-failure recovery state with the full wrapped error reason plus Retry and Open Folder buttons.
pub(super) fn render_scan_error_state(
    error: &str,
    theme: &Theme,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let t = &theme.typography;
    let strings = current_i18n(cx);
    let weak_retry = cx.entity().downgrade();
    let weak_open = cx.entity().downgrade();
    div()
        .id("wb-workspace-scan-error")
        .debug_selector(|| "wb-workspace-scan-error".to_owned())
        .w_full()
        .px(px(12.0))
        .py(px(20.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(10.0))
        .child(
            svg()
                .path(WARNING_ICON)
                .size(px(22.0))
                .text_color(wb.danger),
        )
        .child(
            div()
                .w_full()
                .text_size(px((t.dialog_body_size - 1.0).clamp(12.0, 13.5)))
                .text_color(wb.danger)
                .text_center()
                .child(error.to_owned()),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .justify_center()
                .gap(px(8.0))
                .child(
                    Button::new("wb-workspace-scan-retry-btn")
                        .debug_selector("wb-workspace-scan-retry-btn")
                        .label(strings.shell.update_panel_retry.clone())
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, _, cx| {
                            let _ = weak_retry.update(cx, |this, cx| {
                                this.trigger_refresh_tree(cx);
                            });
                        }),
                )
                .child(
                    Button::new("wb-workspace-scan-open-folder-btn")
                        .debug_selector("wb-workspace-scan-open-folder-btn")
                        .label(strings.menu_open_folder.clone())
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| {
                            let _ = weak_open.update(cx, |this, cx| {
                                let _ = this.trigger_open_folder(window, cx);
                            });
                        }),
                ),
        )
        .into_any_element()
}

/// Render the single-line status prompts for the sidebar (such as empty directory, scanning in progress, operation error, etc.). Ensure that the SVG icon explicitly sets `.text_color(...)`.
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
