// @author kongweiguang

//! End-to-end interaction implementation of window-level modal pop-ups: conflict resolution, code conversion, drag-and-drop replacement, table insertion/merging, resource heading management, Mermaid large image display, and export cancellation.

use std::path::PathBuf;

use gmark_application::workflows::{
    CloseWorkflowPhase, EncodingConversionDecision, ExternalConflictDecision,
};
use gmark_document_core::TextEncoding;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions};
use gpui::{App, AppContext as _, Context, SharedString, Window};

use crate::contracts::{AnyPaneItem, CommandDispatchResult, DocumentCommand, NoticeLevel};
use crate::i18n::current_i18n;
use crate::overlay::{
    CustomModal, EncodingConversionModal, ExternalConflictModal, ModalDialogState,
    ResourceTitleModal, TableFragmentMergeModal, TableInsertModal,
};

use super::Workbench;
use super::hooks::EncodingConfirmationBinding;

/// Review results before encoding confirmation: Only branches that are in the "Ready" state can be saved. All other branches have been refreshed or their modal states have been changed.
pub(super) enum EncodingConfirmationCheck {
    Ready {
        item: AnyPaneItem,
        binding: EncodingConfirmationBinding,
    },
    StaleRefreshed,
    Invalid,
}

/// It is important to ensure that the prompts for target changes are consistent in both Chinese and English, thereby avoiding the risk of mistakenly modifying other documents during the coding process.
pub(super) fn encoding_confirmation_notice(cx: &App, chinese: &str, english: &str) -> SharedString {
    if crate::i18n::is_chinese_strings(&current_i18n(cx)) {
        SharedString::from(chinese)
    } else {
        SharedString::from(english)
    }
}

const MIN_TABLE_DIM: usize = 1;
const MAX_TABLE_DIM: usize = 20;

/// In older versions, external conflict pop-ups could trigger certain actions. These pop-ups used both Chinese and English texts to provide feedback that was semantically consistent with the buttons themselves.
#[derive(Clone, Copy)]
enum ExternalConflictAction {
    Reload,
    Overwrite,
    SaveAs,
}

impl ExternalConflictAction {
    /// Provide complete bilingual descriptions for each action, avoiding using English action names in combination with Chinese phrases.
    fn unavailable_message(self, cx: &App) -> SharedString {
        match self {
            Self::Reload => encoding_confirmation_notice(
                cx,
                "找不到冲突所属文档视图，无法重新加载",
                "Conflict target document view is unavailable; cannot reload",
            ),
            Self::Overwrite => encoding_confirmation_notice(
                cx,
                "找不到冲突所属文档视图，无法覆盖保存到磁盘",
                "Conflict target document view is unavailable; cannot overwrite the file on disk",
            ),
            Self::SaveAs => encoding_confirmation_notice(
                cx,
                "找不到冲突所属文档视图，无法另存为",
                "Conflict target document view is unavailable; cannot Save As",
            ),
        }
    }
}

impl Workbench {
    /// When the modal window is opened, the corresponding interactive controls (such as resource title `TextInput`, Mermaid SVG preview source) are initialized simultaneously.
    pub(super) fn prepare_modal_aux_state(
        &mut self,
        modal: &ModalDialogState,
        cx: &mut Context<Self>,
    ) {
        self.modal_aux.clear();
        match modal {
            ModalDialogState::ResourceTitle(data) => {
                let strings = current_i18n(cx);
                let default_title = data.default_title.to_string();
                let placeholder: SharedString =
                    strings.shell.resource_title_placeholder.clone().into();
                let input = cx.new(|cx| {
                    let mut field = TextInput::new(
                        cx,
                        TextInputOptions {
                            placeholder,
                            select_all_on_focus: true,
                            ..TextInputOptions::default()
                        },
                    );
                    if !default_title.is_empty() {
                        field.set_text_silent(default_title, cx);
                    }
                    field
                });
                let weak = cx.entity().downgrade();
                cx.subscribe(&input, move |this, _, event: &TextInputEvent, cx| {
                    match event {
                        TextInputEvent::Changed(_) => cx.notify(),
                        // The single-line input box will consume the Tab action without triggering
                        // any modal keyboard notifications. Here, the intention for traversing is
                        // returned to the unified modal focus state, and the focus is adjusted in
                        // the next frame.
                        TextInputEvent::HostAction(TextInputHostAction::Tab) => {
                            this.overlays.request_modal_focus_cycle(false);
                            cx.notify();
                        }
                        TextInputEvent::HostAction(TextInputHostAction::BackTab) => {
                            this.overlays.request_modal_focus_cycle(true);
                            cx.notify();
                        }
                        _ => {}
                    }
                })
                .detach();
                input.update(cx, |field, _| {
                    let weak_submit = weak.clone();
                    field.on_submit(move |_, window, cx| {
                        let _ = weak_submit.update(cx, |this, cx| {
                            this.confirm_resource_title(window, cx);
                        });
                    });
                    let weak_cancel = weak;
                    field.on_cancel(move |window, cx| {
                        let _ = weak_cancel.update(cx, |this, cx| {
                            this.cancel_close_workflow(window, cx);
                        });
                    });
                });
                self.modal_aux.resource_title_input = Some(input);
            }
            ModalDialogState::DiagramOverlay(data) => {
                self.prepare_diagram_payload(data.diagram_kind.as_ref());
            }
            ModalDialogState::Custom(data)
                if matches!(data.kind.as_ref(), "mermaid_svg" | "diagram_overlay") =>
            {
                self.prepare_diagram_payload(data.detail.as_ref());
            }
            _ => {}
        }
    }

    /// The canonical plugin submits semantic pop-up categories through `OverlayRequest::OpenCustomModal`.
    pub(super) fn normalize_custom_modal(
        &self,
        kind: SharedString,
        title: SharedString,
        detail: SharedString,
        cx: &App,
    ) -> ModalDialogState {
        match kind.as_ref() {
            "external_conflict" => {
                let item = self.focused_item();
                let document_id = item
                    .as_ref()
                    .and_then(|it| it.shared_document_id(cx))
                    .unwrap_or_default();
                let target_path = item
                    .as_ref()
                    .and_then(|it| it.file_path(cx))
                    .unwrap_or_default();
                let message = if detail.trim().is_empty() {
                    SharedString::from(
                        current_i18n(cx)
                            .shell
                            .external_change_disk_modified_template
                            .replace("{path}", &target_path.display().to_string()),
                    )
                } else {
                    detail
                };
                ModalDialogState::ExternalConflict(ExternalConflictModal {
                    document_id,
                    target_path,
                    message,
                })
            }
            "table_insert" => {
                let (rows, columns) = parse_table_dimensions(detail.as_ref()).unwrap_or((3, 3));
                ModalDialogState::TableInsert(TableInsertModal {
                    rows: rows.clamp(MIN_TABLE_DIM, MAX_TABLE_DIM),
                    columns: columns.clamp(MIN_TABLE_DIM, MAX_TABLE_DIM),
                })
            }
            "table_fragment_merge" => {
                ModalDialogState::TableFragmentMerge(TableFragmentMergeModal {
                    fragment_count: 2,
                    summary: detail,
                })
            }
            "resource_title" => {
                let (default_title, source_path) = parse_resource_title_detail(detail.as_ref());
                ModalDialogState::ResourceTitle(ResourceTitleModal {
                    source_path,
                    default_title: default_title.into(),
                })
            }
            _ => ModalDialogState::Custom(CustomModal {
                kind,
                title,
                detail,
            }),
        }
    }

    /// Parse the stable target entries bound to the old-style external conflict pop-up: The
    /// document ID is constrained together with the target path. If it cannot be found, or the path
    /// conflicts with the document, or the path is not unique, None will be returned. In no case
    /// will the current focus item be dropped.
    fn resolve_external_conflict_target_item(
        &self,
        modal: &ExternalConflictModal,
        cx: &App,
    ) -> Option<AnyPaneItem> {
        let tabs = self.pane_tree.all_tabs();
        let has_target_path = !modal.target_path.as_os_str().is_empty();
        let doc_matches: Vec<AnyPaneItem> = tabs
            .iter()
            .filter(|(_, entry)| entry.item.shared_document_id(cx) == Some(modal.document_id))
            .map(|(_, entry)| entry.item.clone())
            .collect();
        let path_matches: Vec<AnyPaneItem> = if has_target_path {
            tabs.iter()
                .filter(|(_, entry)| {
                    entry
                        .item
                        .file_path(cx)
                        .is_some_and(|path| path.as_path() == modal.target_path.as_path())
                })
                .map(|(_, entry)| entry.item.clone())
                .collect()
        } else {
            Vec::new()
        };
        let focused_id = self.focused_item().map(|item| item.item_id());
        let pick = |mut matches: Vec<AnyPaneItem>| -> Option<AnyPaneItem> {
            if let Some(index) = matches
                .iter()
                .position(|item| Some(item.item_id()) == focused_id)
            {
                return Some(matches.swap_remove(index));
            }
            matches.into_iter().next()
        };
        if !doc_matches.is_empty() {
            if has_target_path {
                let intersections: Vec<AnyPaneItem> = doc_matches
                    .into_iter()
                    .filter(|doc_item| {
                        path_matches
                            .iter()
                            .any(|path_item| path_item.item_id() == doc_item.item_id())
                    })
                    .collect();
                return pick(intersections);
            }
            return pick(doc_matches);
        }
        if path_matches.len() == 1 {
            return path_matches.into_iter().next();
        }
        None
    }

    /// The old-style conflict pop-up cannot parse the security rejection message when a stable target is not available, and no action is performed on the focus item.
    fn refuse_missing_external_conflict_target(
        &mut self,
        action: ExternalConflictAction,
        cx: &mut Context<Self>,
    ) {
        let message = action.unavailable_message(cx);
        self.push_notice(NoticeLevel::Error, message, cx);
    }

    /// External file conflict message appears: "Load from disk".
    pub fn handle_external_conflict_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let conflict = match self.overlays.modal() {
            Some(ModalDialogState::ExternalConflict(data)) => Some(data.clone()),
            _ => None,
        };
        let target_item = conflict
            .as_ref()
            .and_then(|data| self.resolve_external_conflict_target_item(data, cx));
        let was_close = self.active_close.is_some();
        if was_close {
            self.cancel_close_workflow(window, cx);
        } else {
            self.close_modal_and_cleanup(window, cx);
        }
        let Some(item) = target_item else {
            self.refuse_missing_external_conflict_target(ExternalConflictAction::Reload, cx);
            return;
        };
        let dispatched = item.dispatch_command(
            DocumentCommand::Custom("document:reload_from_disk".to_owned()),
            window,
            cx,
        );
        if matches!(dispatched, CommandDispatchResult::Unsupported(_))
            && let Err(error) = item.reload_from_disk(cx)
        {
            self.push_notice(
                NoticeLevel::Error,
                SharedString::from(error.to_string()),
                cx,
            );
        }
    }

    /// External file conflict pop-up window: "Force overwriting of the disk".
    pub fn handle_external_conflict_overwrite(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_close.is_some() {
            let _ = self.resolve_close_external_conflict(
                ExternalConflictDecision::OverwriteDisk,
                window,
                cx,
            );
            return;
        }
        let conflict = match self.overlays.modal() {
            Some(ModalDialogState::ExternalConflict(data)) => Some(data.clone()),
            _ => None,
        };
        let target_path = conflict
            .as_ref()
            .map(|data| data.target_path.clone())
            .filter(|path| !path.as_os_str().is_empty());
        let target_item = conflict
            .as_ref()
            .and_then(|data| self.resolve_external_conflict_target_item(data, cx));
        self.close_modal_and_cleanup(window, cx);
        let (Some(item), Some(path)) = (target_item, target_path) else {
            self.refuse_missing_external_conflict_target(ExternalConflictAction::Overwrite, cx);
            return;
        };
        let dispatched = item.dispatch_command(
            DocumentCommand::Custom("document:overwrite_disk".to_owned()),
            window,
            cx,
        );
        if matches!(dispatched, CommandDispatchResult::Unsupported(_))
            && let Err(error) = item.execute_save(&path, false, window, cx)
        {
            self.push_notice(
                NoticeLevel::Error,
                SharedString::from(error.to_string()),
                cx,
            );
        }
    }

    /// External file conflict message box: "Save as..."
    pub fn handle_external_conflict_save_as(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_close.is_some() {
            let _ = self.resolve_close_external_conflict(
                ExternalConflictDecision::SaveAsCopy,
                window,
                cx,
            );
            return;
        }
        let conflict = match self.overlays.modal() {
            Some(ModalDialogState::ExternalConflict(data)) => Some(data.clone()),
            _ => None,
        };
        let target_item = conflict
            .as_ref()
            .and_then(|data| self.resolve_external_conflict_target_item(data, cx));
        let document_id = target_item
            .as_ref()
            .and_then(|item| item.shared_document_id(cx))
            .or_else(|| conflict.as_ref().map(|data| data.document_id));
        self.close_modal_and_cleanup(window, cx);
        let Some(item) = target_item else {
            self.refuse_missing_external_conflict_target(ExternalConflictAction::SaveAs, cx);
            return;
        };
        if self.host_hooks.on_save_as_request.is_some() {
            if !self.trigger_host_save_as_for_item(&item, false, document_id, window, cx) {
                self.push_notice(
                    NoticeLevel::Error,
                    encoding_confirmation_notice(
                        cx,
                        "找不到冲突所属文档视图，无法另存为",
                        "Conflict target document view is unavailable; cannot Save As",
                    ),
                    cx,
                );
            }
            return;
        }
        if self
            .focused_item()
            .is_some_and(|focused| focused.item_id() == item.item_id())
        {
            let _ = self.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
        } else {
            self.push_notice(
                NoticeLevel::Error,
                encoding_confirmation_notice(
                    cx,
                    "后台冲突文档另存为需要宿主文件对话框",
                    "Save As for a background conflict requires the host file dialog",
                ),
                cx,
            );
        }
    }

    /// A pop-up window appears for non-UTF-8 encoding conversions: "Convert to UTF-8 and save."
    pub fn handle_encoding_convert_utf8(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_close.is_some() {
            let _ = self.confirm_close_encoding_conversion(
                EncodingConversionDecision::ConvertToUtf8,
                window,
                cx,
            );
            return;
        }
        let EncodingConfirmationCheck::Ready { item, binding } =
            self.check_encoding_confirmation(window, cx)
        else {
            return;
        };
        self.close_modal_and_cleanup(window, cx);
        let dispatched = item.dispatch_command(
            DocumentCommand::Custom("document:convert_encoding_utf8".to_owned()),
            window,
            cx,
        );
        if !matches!(dispatched, CommandDispatchResult::Ignored) {
            self.save_item_in_place_for_item(&item, Some(binding.target_path), true, window, cx);
        }
    }

    /// A pop-up window appears for non-UTF-8 encoding conversions: "Keep the original encoding".
    pub fn handle_encoding_keep_original(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_close.is_some() {
            let _ = self.confirm_close_encoding_conversion(
                EncodingConversionDecision::KeepOriginalEncoding,
                window,
                cx,
            );
            return;
        }
        let EncodingConfirmationCheck::Ready { item, binding } =
            self.check_encoding_confirmation(window, cx)
        else {
            return;
        };
        self.close_modal_and_cleanup(window, cx);
        let _ = item.dispatch_command(
            DocumentCommand::Custom("document:keep_original_encoding".to_owned()),
            window,
            cx,
        );
        self.save_item_in_place_for_item(&item, Some(binding.target_path), false, window, cx);
    }

    /// When the host saves the file under a gate that does not support UTF-8 encoding, it will prompt for confirmation of the encoding. The target file will then be bound to the selected entry and the new path.
    ///
    /// The default save path is different from the current file path. Therefore, only the entry ID,
    /// source path, target path, and revision are frozen. After confirmation, the write operation
    /// will still be performed on this entry, and the write location will not change when the focus
    /// switches to another pane.
    pub fn open_encoding_confirmation_for_item(
        &mut self,
        item: AnyPaneItem,
        target_path: PathBuf,
        encoding: TextEncoding,
        cx: &mut Context<Self>,
    ) {
        let modal = ModalDialogState::EncodingConversion(EncodingConversionModal {
            document_id: item.shared_document_id(cx).unwrap_or_default(),
            target_path,
            encoding,
        });
        self.open_modal_bound(modal, Some(item.item_id()), cx);
    }
}

mod confirmation;
use confirmation::*;
