// @author kongweiguang

//! 窗口级唯一浮层与模态弹窗渲染器。
//!
//! 所有视觉表面均通过 `gmark-ui` 统一控件原语（`Dialog`, `PopupMenu`, `Popover`, `Button`）
//! 及 `WorkbenchThemeTokens::material(...)` 解析，严格遵守零裸色与显式 SVG `.text_color(...)`。

use gmark_ui::{
    controls::{
        Button, ButtonVariant, Dialog, DialogFooter, DialogHeader, Popover, PopoverSurfaceKind,
        PopupMenu, PopupMenuItem,
    },
    i18n::I18nStrings,
    theme::{Theme, ThemeManager},
};
use gpui::{prelude::FluentBuilder, *};

use super::{ModalDialogState, OverlayStack, TransientOverlayState};
use crate::contracts::DocumentCommand;
use crate::i18n::current_i18n;

type ActionHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;
type CommandHandler = Box<dyn Fn(DocumentCommand, &mut Window, &mut App) + 'static>;

/// 渲染窗口级浮层时注入的宿主交互回调集合。
#[derive(Default)]
pub struct OverlayRenderCallbacks {
    pub on_unsaved_save: Option<ActionHandler>,
    pub on_unsaved_discard: Option<ActionHandler>,
    pub on_dismiss_modal: Option<ActionHandler>,
    pub on_dismiss_transient: Option<ActionHandler>,
    pub on_execute_command: Option<CommandHandler>,
}

/// 在窗口根部单点渲染当前激活的瞬态浮层或模态弹窗。
///
/// 由 `OverlayStack` 保证模态与瞬态不会冲突叠加，且全窗口只会调用本函数一次，
/// 彻底杜绝多窗格下弹窗重复渲染（BUG-08）。
pub fn render_overlay_stack(
    stack: &OverlayStack,
    mut callbacks: OverlayRenderCallbacks,
    cx: &App,
) -> Option<AnyElement> {
    let theme = cx.global::<ThemeManager>().current_arc();

    if let Some(modal) = stack.modal() {
        return Some(render_modal(modal, &mut callbacks, &theme));
    }
    if let Some(transient) = stack.transient() {
        let strings = current_i18n(cx);
        return Some(render_transient(
            transient,
            &mut callbacks,
            &theme,
            &strings,
        ));
    }
    None
}

fn render_modal(
    modal: &ModalDialogState,
    callbacks: &mut OverlayRenderCallbacks,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.text_size * 0.92;
    let dismiss = callbacks.on_dismiss_modal.take();

    match modal {
        ModalDialogState::UnsavedChanges(data) => {
            let mut footer = DialogFooter::new();
            if let Some(on_cancel) = dismiss {
                footer = footer.child(
                    Button::new("wb-modal-unsaved-cancel")
                        .debug_selector("wb-modal-unsaved-cancel")
                        .label("Cancel")
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| on_cancel(window, cx)),
                );
            }
            if let Some(on_discard) = callbacks.on_unsaved_discard.take() {
                footer = footer.child(
                    Button::new("wb-modal-unsaved-discard")
                        .debug_selector("wb-modal-unsaved-discard")
                        .label("Don't Save")
                        .variant(ButtonVariant::Danger)
                        .on_click(move |_, window, cx| on_discard(window, cx)),
                );
            }
            if let Some(on_save) = callbacks.on_unsaved_save.take() {
                footer = footer.child(
                    Button::new("wb-modal-unsaved-save")
                        .debug_selector("wb-modal-unsaved-save")
                        .label("Save")
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, window, cx| on_save(window, cx)),
                );
            }

            Dialog::new("wb-modal-unsaved-changes")
                .child(DialogHeader::new("Unsaved Changes").warning(true))
                .child(
                    div()
                        .text_size(px(body_size))
                        .text_color(wb.text_secondary)
                        .child(data.summary.clone()),
                )
                .child(footer)
                .into_any_element()
        }
        ModalDialogState::ExportProgress(data) => {
            let mut dialog = Dialog::new("wb-modal-export-progress")
                .child(DialogHeader::new(data.label.clone()))
                .child(
                    div()
                        .text_size(px(body_size))
                        .text_color(wb.text_secondary)
                        .child(match data.progress {
                            Some(pct) => {
                                format!("Progress: {}%", (pct.clamp(0.0, 1.0) * 100.0) as u32)
                            }
                            None => "Working...".to_owned(),
                        }),
                );
            if data.cancellable
                && let Some(on_cancel) = dismiss
            {
                dialog = dialog.child(
                    DialogFooter::new().child(
                        Button::new("wb-modal-export-cancel")
                            .label("Cancel")
                            .variant(ButtonVariant::Secondary)
                            .on_click(move |_, window, cx| on_cancel(window, cx)),
                    ),
                );
            }
            dialog.into_any_element()
        }
        ModalDialogState::Info(data) => {
            let mut footer = DialogFooter::new();
            if let Some(on_close) = dismiss {
                footer = footer.child(
                    Button::new("wb-modal-info-ok")
                        .label("OK")
                        .variant(ButtonVariant::Primary)
                        .on_click(move |_, window, cx| on_close(window, cx)),
                );
            }
            Dialog::new("wb-modal-info")
                .child(DialogHeader::new(data.title.clone()).warning(data.warning))
                .child(
                    div()
                        .text_size(px(body_size))
                        .text_color(wb.text_secondary)
                        .child(data.body.clone()),
                )
                .child(footer)
                .into_any_element()
        }
        other => {
            let (title, detail, warning) = generic_modal_copy(other);
            let mut footer = DialogFooter::new();
            if let Some(on_close) = dismiss {
                footer = footer.child(
                    Button::new("wb-modal-generic-close")
                        .label("Close")
                        .variant(ButtonVariant::Secondary)
                        .on_click(move |_, window, cx| on_close(window, cx)),
                );
            }
            Dialog::new("wb-modal-generic")
                .child(DialogHeader::new(title).warning(warning))
                .child(
                    div()
                        .text_size(px(body_size))
                        .text_color(wb.text_secondary)
                        .child(detail),
                )
                .child(footer)
                .into_any_element()
        }
    }
}

fn generic_modal_copy(modal: &ModalDialogState) -> (SharedString, SharedString, bool) {
    match modal {
        ModalDialogState::ExternalConflict(data) => {
            ("External File Conflict".into(), data.message.clone(), true)
        }
        ModalDialogState::EncodingConversion(data) => (
            "Encoding Conversion".into(),
            format!(
                "File '{}' uses {:?}. Confirm encoding before saving.",
                data.target_path.display(),
                data.encoding
            )
            .into(),
            true,
        ),
        ModalDialogState::DropReplace(data) => (
            "Replace Open Document".into(),
            format!("Open {} dropped file(s)?", data.incoming_paths.len()).into(),
            false,
        ),
        ModalDialogState::WorkspaceOp(data) => (
            data.operation.clone(),
            data.detail.clone(),
            data.destructive,
        ),
        ModalDialogState::ResourceTitle(data) => {
            ("Resource Title".into(), data.default_title.clone(), false)
        }
        ModalDialogState::TableInsert(data) => (
            "Insert Table".into(),
            format!("{} rows x {} columns", data.rows, data.columns).into(),
            false,
        ),
        ModalDialogState::TableFragmentMerge(data) => {
            ("Merge Table Fragments".into(), data.summary.clone(), false)
        }
        ModalDialogState::DiagramOverlay(data) => {
            (data.title.clone(), data.diagram_kind.clone(), false)
        }
        ModalDialogState::Custom(data) => (data.title.clone(), data.detail.clone(), false),
        ModalDialogState::UnsavedChanges(data) => {
            ("Unsaved Changes".into(), data.summary.clone(), true)
        }
        ModalDialogState::ExportProgress(data) => (data.label.clone(), "Exporting".into(), false),
        ModalDialogState::Info(data) => (data.title.clone(), data.body.clone(), data.warning),
    }
}

fn render_transient(
    transient: &TransientOverlayState,
    callbacks: &mut OverlayRenderCallbacks,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let dismiss = callbacks.on_dismiss_transient.take();
    let on_command = callbacks.on_execute_command.take().map(std::rc::Rc::new);

    let panel: AnyElement = match transient {
        TransientOverlayState::ContextMenu(menu) => {
            let mut popup = PopupMenu::new("wb-transient-context-menu")
                .debug_selector("wb-transient-context-menu");
            for (index, item) in menu.items.iter().enumerate() {
                let mut row = PopupMenuItem::new(("wb-ctx-item", index), item.label.clone())
                    .disabled(item.disabled)
                    .danger(item.danger);
                if let Some(shortcut) = &item.shortcut {
                    row = row.shortcut(shortcut.clone());
                }
                if let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone()) {
                    row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
                }
                popup = popup.child(row);
            }
            div()
                .absolute()
                .left(px(menu.anchor_x.max(0.0)))
                .top(px(menu.anchor_y.max(0.0)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(popup)
                .into_any_element()
        }
        TransientOverlayState::CommandPalette(palette) => {
            let mut container = Popover::new("wb-transient-command-palette")
                .debug_selector("wb-transient-command-palette")
                .surface(PopoverSurfaceKind::GlassStrong)
                .width(520.0)
                .child(
                    div()
                        .pb(px(6.0))
                        .text_size(px(theme.typography.text_size * 0.9))
                        .text_color(wb.text_secondary)
                        .child(if palette.query.is_empty() {
                            SharedString::from(strings.command_palette_title.clone())
                        } else {
                            palette.query.clone()
                        }),
                );
            for (index, item) in palette.commands.iter().enumerate() {
                let mut row = PopupMenuItem::new(("wb-palette-item", index), item.label.clone())
                    .highlighted(index == palette.selected_index)
                    .disabled(item.disabled)
                    .danger(item.danger);
                if let Some(shortcut) = &item.shortcut {
                    row = row.shortcut(shortcut.clone());
                }
                if let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone()) {
                    row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
                }
                container = container.child(row);
            }
            // 仅在紧贴可见面板的包裹层阻止事件冒泡，确保点击外部空白区域仍能关闭浮层。
            div()
                .w_full()
                .pt(px(56.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(container),
                )
                .into_any_element()
        }
        TransientOverlayState::StatusPicker(picker) => {
            let mut popup = PopupMenu::new("wb-transient-status-picker")
                .debug_selector("wb-transient-status-picker");
            for (index, item) in picker.options.iter().enumerate() {
                let mut row =
                    PopupMenuItem::new(("wb-status-picker-item", index), item.label.clone())
                        .disabled(item.disabled)
                        .danger(item.danger);
                if let Some(shortcut) = &item.shortcut {
                    row = row.shortcut(shortcut.clone());
                }
                if !item.disabled
                    && let (Some(command), Some(handler)) =
                        (item.command.clone(), on_command.clone())
                {
                    row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
                }
                popup = popup.child(row);
            }
            div()
                .size_full()
                .pb(px(36.0))
                .pr(px(12.0))
                .flex()
                .items_end()
                .justify_end()
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(popup),
                )
                .into_any_element()
        }
        TransientOverlayState::QuickOpen(quick_open) => div()
            .w_full()
            .pt(px(56.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Popover::new("wb-transient-quick-open")
                            .debug_selector("wb-transient-quick-open")
                            .surface(PopoverSurfaceKind::GlassStrong)
                            .width(480.0)
                            .child(
                                div()
                                    .text_size(px(theme.typography.text_size * 0.9))
                                    .text_color(wb.text_primary)
                                    .child(if quick_open.query.is_empty() {
                                        SharedString::from(strings.quick_open_title.clone())
                                    } else {
                                        quick_open.query.clone()
                                    }),
                            ),
                    ),
            )
            .into_any_element(),
        other => {
            let selector = format!("wb-transient-{}", other.kind_name());
            div()
                .w_full()
                .pt(px(56.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Popover::new(SharedString::from(selector.clone()))
                                .debug_selector(selector)
                                .surface(PopoverSurfaceKind::GlassStrong)
                                .width(320.0)
                                .child(
                                    div()
                                        .text_size(px(theme.typography.text_size * 0.9))
                                        .text_color(wb.text_primary)
                                        .child(other.kind_name()),
                                ),
                        ),
                )
                .into_any_element()
        }
    };

    div()
        .id("wb-transient-layer")
        .debug_selector(|| "wb-transient-layer".to_owned())
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .when_some(dismiss, |this, on_dismiss| {
            this.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_dismiss(window, cx);
            })
        })
        .child(panel)
        .into_any_element()
}
