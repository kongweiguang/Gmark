// @author kongweiguang

//! 窗口级全量交互式模态弹窗渲染器（100% 消费 `I18nStrings` 与 `gmark-ui` 标准原语）。

use gmark_ui::{
    controls::{ButtonVariant, Dialog, DialogFooter, DialogHeader},
    i18n::I18nStrings,
    theme::Theme,
};
use gpui::*;

use super::ModalDialogState;
use super::conflict_chooser::{render_conflict_chooser_dialog, render_conflict_draft_close_dialog};
use super::modal_focus::{ModalFocusControl, modal_button};
use super::render::OverlayRenderCallbacks;
use super::render_modals_content::{
    render_diagram_modal, render_resource_title_modal, render_table_insert_modal,
    render_table_merge_modal,
};
use super::render_modals_diff::render_document_diff_dialog;

/// 模态按钮无参交互回调类型别名。
pub(super) type ModalActionCallback = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// 渲染窗口级唯一模态弹窗，覆盖全部业务模态的真实交互闭环。
pub(super) fn render_modal(
    modal: &ModalDialogState,
    callbacks: &mut OverlayRenderCallbacks,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let dismiss = callbacks.on_dismiss_modal.take();

    match modal {
        ModalDialogState::UnsavedChanges(data) => {
            render_unsaved_changes_modal(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::ExternalConflict(data) => {
            if let Some(state) = callbacks.document_diff.take() {
                return render_document_diff_dialog(state, callbacks, dismiss, theme, strings);
            }
            render_external_conflict_modal(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::DocumentDiff(data) => {
            if let Some(state) = callbacks.document_diff.take() {
                render_document_diff_dialog(state, callbacks, dismiss, theme, strings)
            } else {
                let focus = callbacks.modal_focus.clone();
                let wb = &theme.colors.workbench;
                let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
                let mut footer = DialogFooter::new();
                if let Some(on_cancel) = dismiss {
                    footer = footer.child(modal_button(
                        "wb-modal-diff-cancel",
                        strings.preferences_cancel.clone(),
                        ButtonVariant::Secondary,
                        false,
                        ModalFocusControl::Cancel,
                        focus.as_ref(),
                        move |window, cx| on_cancel(window, cx),
                    ));
                }
                Dialog::new("wb-modal-document-diff")
                    .width(760.0)
                    .child(DialogHeader::new(SharedString::from(format!(
                        "{} / {}",
                        data.left_path.display(),
                        data.right_path.display()
                    ))))
                    .child(
                        div()
                            .text_size(px(body_size))
                            .text_color(wb.text_secondary)
                            .child(strings.external_change_metadata_only.clone()),
                    )
                    .child(footer)
                    .into_any_element()
            }
        }
        ModalDialogState::EncodingConversion(data) => {
            render_encoding_conversion_modal(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::DropReplace(data) => {
            render_drop_replace_modal(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::TableInsert(data) => {
            render_table_insert_modal(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::TableFragmentMerge(data) => {
            render_table_merge_modal(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::ResourceTitle(data) => {
            render_resource_title_modal(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::DiagramOverlay(data) => {
            render_diagram_modal(data.title.clone(), callbacks, dismiss, theme, strings)
        }
        ModalDialogState::Custom(data)
            if matches!(data.kind.as_ref(), "mermaid_svg" | "diagram_overlay") =>
        {
            render_diagram_modal(data.title.clone(), callbacks, dismiss, theme, strings)
        }
        ModalDialogState::ExportProgress(data) => {
            render_export_progress_modal(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::ConflictChooser(data) => {
            render_conflict_chooser_dialog(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::ConflictDraftClose(data) => {
            render_conflict_draft_close_dialog(data, callbacks, dismiss, theme, strings)
        }
        ModalDialogState::Info(data) => {
            let focus = callbacks.modal_focus.clone();
            let mut footer = DialogFooter::new();
            if let Some(on_close) = dismiss {
                footer = footer.child(modal_button(
                    "wb-modal-info-ok",
                    strings.info_dialog_ok.clone(),
                    ButtonVariant::Primary,
                    false,
                    ModalFocusControl::Close,
                    focus.as_ref(),
                    move |window, cx| on_close(window, cx),
                ));
            }
            Dialog::new("wb-modal-info")
                .child(DialogHeader::new(data.title.clone()).warning(data.warning))
                .child(
                    div()
                        .text_size(px(body_size))
                        .text_color(wb.text_secondary)
                        .children(data.body.lines().map(|line| div().child(line.to_owned()))),
                )
                .child(footer)
                .into_any_element()
        }
        ModalDialogState::WorkspaceOp(data) => render_simple_close_modal(
            "wb-modal-workspace-op",
            data.operation.clone(),
            data.detail.clone(),
            data.destructive,
            dismiss,
            callbacks.modal_focus.as_ref(),
            theme,
            strings,
        ),
        ModalDialogState::Custom(data) => render_simple_close_modal(
            "wb-modal-custom",
            data.title.clone(),
            data.detail.clone(),
            false,
            dismiss,
            callbacks.modal_focus.as_ref(),
            theme,
            strings,
        ),
    }
}

fn render_unsaved_changes_modal(
    data: &super::UnsavedChangesModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(modal_button(
            "wb-modal-unsaved-cancel",
            strings.unsaved_changes_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Cancel,
            focus.as_ref(),
            move |window, cx| on_cancel(window, cx),
        ));
    }
    if let Some(on_discard) = callbacks.on_unsaved_discard.take() {
        footer = footer.child(modal_button(
            "wb-modal-unsaved-discard",
            strings.unsaved_changes_discard_and_close.clone(),
            ButtonVariant::Danger,
            false,
            ModalFocusControl::Discard,
            focus.as_ref(),
            move |window, cx| on_discard(window, cx),
        ));
    }
    if let Some(on_save) = callbacks.on_unsaved_save.take() {
        footer = footer.child(modal_button(
            "wb-modal-unsaved-save",
            strings.unsaved_changes_save_and_close.clone(),
            ButtonVariant::Primary,
            false,
            ModalFocusControl::Save,
            focus.as_ref(),
            move |window, cx| on_save(window, cx),
        ));
    }
    Dialog::new("wb-modal-unsaved-changes")
        .child(DialogHeader::new(strings.unsaved_changes_title.clone()).warning(true))
        .child(
            div()
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(data.summary.clone()),
        )
        .child(footer)
        .into_any_element()
}

fn render_external_conflict_modal(
    data: &super::ExternalConflictModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(modal_button(
            "wb-modal-conflict-cancel",
            strings.external_change_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Cancel,
            focus.as_ref(),
            move |window, cx| on_cancel(window, cx),
        ));
    }
    if let Some(on_reload) = callbacks.on_external_conflict_reload.take() {
        footer = footer.child(modal_button(
            "wb-modal-conflict-reload",
            strings.external_change_reload.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Reload,
            focus.as_ref(),
            move |window, cx| on_reload(window, cx),
        ));
    }
    if let Some(on_save_as) = callbacks.on_external_conflict_save_as.take() {
        footer = footer.child(modal_button(
            "wb-modal-conflict-save-as",
            strings.external_change_save_as.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::SaveAs,
            focus.as_ref(),
            move |window, cx| on_save_as(window, cx),
        ));
    }
    if let Some(on_overwrite) = callbacks.on_external_conflict_overwrite.take() {
        footer = footer.child(modal_button(
            "wb-modal-conflict-overwrite",
            strings.external_change_overwrite.clone(),
            ButtonVariant::Danger,
            false,
            ModalFocusControl::Overwrite,
            focus.as_ref(),
            move |window, cx| on_overwrite(window, cx),
        ));
    }
    Dialog::new("wb-modal-external-conflict")
        .width(500.0)
        .child(DialogHeader::new(strings.external_change_title.clone()).warning(true))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(data.message.clone())
                .child(
                    div()
                        .text_size(px(body_size * 0.9))
                        .text_color(wb.text_tertiary)
                        .child(data.target_path.display().to_string()),
                ),
        )
        .child(footer)
        .into_any_element()
}

fn render_encoding_conversion_modal(
    data: &super::EncodingConversionModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let encoding_label = format_text_encoding_label(&data.encoding);
    let message = strings
        .encoding_conversion_message_template
        .replace("{encoding}", &encoding_label)
        .replace("{path}", &data.target_path.display().to_string());
    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(modal_button(
            "wb-modal-encoding-cancel",
            strings.preferences_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Cancel,
            focus.as_ref(),
            move |window, cx| on_cancel(window, cx),
        ));
    }
    if let Some(on_keep) = callbacks.on_encoding_keep_original.take() {
        footer = footer.child(modal_button(
            "wb-modal-encoding-keep",
            strings.shell.encoding_keep_original.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::EncodingKeepOriginal,
            focus.as_ref(),
            move |window, cx| on_keep(window, cx),
        ));
    }
    if let Some(on_convert) = callbacks.on_encoding_convert_utf8.take() {
        footer = footer.child(modal_button(
            "wb-modal-encoding-utf8",
            strings.encoding_convert_utf8.clone(),
            ButtonVariant::Primary,
            false,
            ModalFocusControl::EncodingConvertUtf8,
            focus.as_ref(),
            move |window, cx| on_convert(window, cx),
        ));
    }
    Dialog::new("wb-modal-encoding-conversion")
        .width(480.0)
        .child(DialogHeader::new(strings.encoding_conversion_title.clone()).warning(true))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(message)
                .child(
                    div()
                        .text_size(px(body_size * 0.9))
                        .text_color(wb.text_tertiary)
                        .child(data.target_path.display().to_string()),
                ),
        )
        .child(footer)
        .into_any_element()
}

fn render_drop_replace_modal(
    data: &super::DropReplaceModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let message = strings
        .shell
        .drop_replace_confirm_template
        .replace("{count}", &data.incoming_paths.len().to_string());
    let mut footer = DialogFooter::new();
    if let Some(on_cancel) = dismiss {
        footer = footer.child(modal_button(
            "wb-modal-drop-cancel",
            strings.drop_replace_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Cancel,
            focus.as_ref(),
            move |window, cx| on_cancel(window, cx),
        ));
    }
    if let Some(on_new_tab) = callbacks.on_drop_open_new_tab.take() {
        footer = footer.child(modal_button(
            "wb-modal-drop-new-tab",
            strings.shell.drop_replace_open_new_tab.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::DropOpenNewTab,
            focus.as_ref(),
            move |window, cx| on_new_tab(window, cx),
        ));
    }
    if let Some(on_replace) = callbacks.on_drop_replace_tab.take() {
        footer = footer.child(modal_button(
            "wb-modal-drop-replace",
            strings.shell.drop_replace_replace_tab.clone(),
            ButtonVariant::Primary,
            false,
            ModalFocusControl::DropReplaceTab,
            focus.as_ref(),
            move |window, cx| on_replace(window, cx),
        ));
    }
    Dialog::new("wb-modal-drop-replace")
        .width(460.0)
        .child(DialogHeader::new(strings.drop_replace_title.clone()))
        .child(
            div()
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(message),
        )
        .child(footer)
        .into_any_element()
}

fn render_export_progress_modal(
    data: &super::ExportProgressModal,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let focus = callbacks.modal_focus.clone();
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let progress_text = match data.progress {
        Some(pct) => strings.shell.export_progress_percent_template.replace(
            "{percent}",
            &((pct.clamp(0.0, 1.0) * 100.0) as u32).to_string(),
        ),
        None => strings.export_in_progress.clone(),
    };
    let bar_fraction = data.progress.unwrap_or(0.35).clamp(0.05, 1.0);
    let mut dialog = Dialog::new("wb-modal-export-progress")
        .child(DialogHeader::new(data.label.clone()))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(body_size))
                        .text_color(wb.text_secondary)
                        .child(progress_text),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(6.0))
                        .rounded(px(999.0))
                        .overflow_hidden()
                        .bg(wb.control_surface)
                        .child(
                            div()
                                .h_full()
                                .w(relative(bar_fraction))
                                .rounded(px(999.0))
                                .bg(wb.accent),
                        ),
                ),
        );
    if data.cancellable
        && let Some(on_cancel) = callbacks.on_export_cancel.take().or(dismiss)
    {
        dialog = dialog.child(DialogFooter::new().child(modal_button(
            "wb-modal-export-cancel",
            strings.export_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Cancel,
            focus.as_ref(),
            move |window, cx| on_cancel(window, cx),
        )));
    }
    dialog.into_any_element()
}

fn format_text_encoding_label(encoding: &gmark_document_core::TextEncoding) -> String {
    match encoding {
        gmark_document_core::TextEncoding::Utf8 { bom: true } => "UTF-8 BOM".to_owned(),
        gmark_document_core::TextEncoding::Utf8 { bom: false } => "UTF-8".to_owned(),
        gmark_document_core::TextEncoding::Utf16Le => "UTF-16 LE".to_owned(),
        gmark_document_core::TextEncoding::Utf16Be => "UTF-16 BE".to_owned(),
        gmark_document_core::TextEncoding::Legacy(name) => name.clone(),
    }
}

// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
#[allow(clippy::too_many_arguments)]
fn render_simple_close_modal(
    id: &'static str,
    title: SharedString,
    detail: SharedString,
    warning: bool,
    dismiss: Option<ModalActionCallback>,
    focus: Option<&super::ModalFocusState>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let mut footer = DialogFooter::new();
    if let Some(on_close) = dismiss {
        footer = footer.child(modal_button(
            "wb-modal-generic-close",
            strings.ui_close.clone(),
            ButtonVariant::Secondary,
            false,
            ModalFocusControl::Close,
            focus,
            move |window, cx| on_close(window, cx),
        ));
    }
    Dialog::new(id)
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
