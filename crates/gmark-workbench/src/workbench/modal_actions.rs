// @author kongweiguang

//! 窗口级模态弹窗交互闭环实现：冲突解决、编码转换、拖放替换、表格插入/合并、资源标题、Mermaid 大图与导出取消。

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
    CustomModal, DocumentDiffAction, EncodingConversionModal, ExternalConflictModal,
    ModalDialogState, ResourceTitleModal, TableFragmentMergeModal, TableInsertModal,
};

use super::Workbench;
use super::hooks::EncodingConfirmationBinding;

/// 编码确认前复核结果：仅 Ready 允许推进保存，其余分支已刷新或关闭模态。
pub(super) enum EncodingConfirmationCheck {
    Ready {
        item: AnyPaneItem,
        binding: EncodingConfirmationBinding,
    },
    StaleRefreshed,
    Invalid,
}

/// 构造中英文一致的目标变化提示，避免编码确认失效时误写其他文档。
pub(super) fn encoding_confirmation_notice(cx: &App, chinese: &str, english: &str) -> SharedString {
    if crate::i18n::is_chinese_strings(&current_i18n(cx)) {
        SharedString::from(chinese)
    } else {
        SharedString::from(english)
    }
}

const MIN_TABLE_DIM: usize = 1;
const MAX_TABLE_DIM: usize = 20;

/// 旧式外部冲突弹窗可触发的动作，用于生成与按钮语义一致的中英文拒绝提示。
#[derive(Clone, Copy)]
enum ExternalConflictAction {
    Reload,
    Overwrite,
    SaveAs,
}

impl ExternalConflictAction {
    /// 按动作提供完整双语提示，避免把英文动作名拼进中文句式。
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
    /// 打开模态弹窗时同步初始化对应交互控件（如资源标题 `TextInput`、Mermaid SVG 预览源）。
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
                        // 单行输入框会消费 Tab 动作而不会冒泡到模态根键盘监听，
                        // 这里把遍历意图交回统一模态焦点状态，在下一帧修正焦点。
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

    /// 规范化插件经 `OverlayRequest::OpenCustomModal` 提交的语义弹窗类别。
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

    /// 解析旧式外部冲突弹窗绑定的稳定目标条目：文档 ID 与目标路径共同约束，
    /// 找不到、路径与文档冲突或仅路径不唯一时返回 None，绝不回退到当前焦点项。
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

    /// 旧式冲突弹窗无法解析稳定目标时的安全拒绝提示，不向焦点项派发操作。
    fn refuse_missing_external_conflict_target(
        &mut self,
        action: ExternalConflictAction,
        cx: &mut Context<Self>,
    ) {
        let message = action.unavailable_message(cx);
        self.push_notice(NoticeLevel::Error, message, cx);
    }

    /// 外部文件冲突弹窗：「从磁盘重载」。
    pub fn handle_external_conflict_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_aux.document_diff.is_some() {
            self.handle_document_diff_action(DocumentDiffAction::Reload, window, cx);
            return;
        }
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

    /// 外部文件冲突弹窗：「强制覆盖磁盘」。
    pub fn handle_external_conflict_overwrite(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_aux.document_diff.is_some() {
            self.handle_document_diff_action(DocumentDiffAction::Overwrite, window, cx);
            return;
        }
        if Self::document_diff_host(cx).is_some() {
            self.reject_unverified_overwrite(cx);
            return;
        }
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

    /// 外部文件冲突弹窗：「另存为…」。
    pub fn handle_external_conflict_save_as(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modal_aux.document_diff.is_some() {
            self.handle_document_diff_action(DocumentDiffAction::SaveAs, window, cx);
            return;
        }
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

    /// 非 UTF-8 编码转换弹窗：「转为 UTF-8 并保存」。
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

    /// 非 UTF-8 编码转换弹窗：「保留原编码」。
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

    /// 宿主另存为命中非 UTF-8 门禁时打开编码确认，并将目标绑定到所选条目与新路径。
    ///
    /// 普通另存路径不同于当前文件路径，因此只冻结条目身份、源路径、目标路径与修订，
    /// 确认后仍按该条目执行写入，不随焦点切换改写到其他窗格。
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
