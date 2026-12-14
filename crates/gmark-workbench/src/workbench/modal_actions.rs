// @author kongweiguang

//! 窗口级模态弹窗交互闭环实现：冲突解决、编码转换、拖放替换、表格插入/合并、资源标题、Mermaid 大图与导出取消。

use std::path::PathBuf;

use gmark_application::workflows::{EncodingConversionDecision, ExternalConflictDecision};
use gmark_document_core::TextEncoding;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputOptions};
use gpui::{App, AppContext as _, Context, SharedString, Window};

use crate::contracts::{CommandDispatchResult, DocumentCommand, NoticeLevel};
use crate::i18n::current_i18n;
use crate::overlay::{
    CustomModal, DocumentDiffAction, EncodingConversionModal, ExternalConflictModal,
    ModalDialogState, ResourceTitleModal, TableFragmentMergeModal, TableInsertModal,
};

use super::Workbench;

const MIN_TABLE_DIM: usize = 1;
const MAX_TABLE_DIM: usize = 20;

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
                    if let TextInputEvent::Changed(_) = event {
                        let _ = this;
                        cx.notify();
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
            "encoding_conversion" => {
                let item = self.focused_item();
                let document_id = item
                    .as_ref()
                    .and_then(|it| it.shared_document_id(cx))
                    .unwrap_or_default();
                let target_path = item
                    .as_ref()
                    .and_then(|it| it.file_path(cx))
                    .unwrap_or_default();
                let encoding = item
                    .as_ref()
                    .map(|it| it.encoding(cx))
                    .unwrap_or(TextEncoding::Utf8 { bom: false });
                ModalDialogState::EncodingConversion(EncodingConversionModal {
                    document_id,
                    target_path,
                    encoding,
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

    /// 外部文件冲突弹窗：「从磁盘重载」。
    pub fn handle_external_conflict_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.modal_aux.document_diff.is_some() {
            self.handle_document_diff_action(DocumentDiffAction::Reload, window, cx);
            return;
        }
        let was_close = self.active_close.is_some();
        if was_close {
            self.cancel_close_workflow(window, cx);
        } else {
            self.close_modal_and_cleanup(window, cx);
        }
        let dispatched = self.dispatch_document_command(
            DocumentCommand::Custom("document:reload_from_disk".to_owned()),
            window,
            cx,
        );
        if matches!(dispatched, CommandDispatchResult::Unsupported(_))
            && let Some(item) = self.focused_item()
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
        let target_path = match self.overlays.modal() {
            Some(ModalDialogState::ExternalConflict(data)) => Some(data.target_path.clone()),
            _ => None,
        };
        self.close_modal_and_cleanup(window, cx);
        let dispatched = self.dispatch_document_command(
            DocumentCommand::Custom("document:overwrite_disk".to_owned()),
            window,
            cx,
        );
        if matches!(dispatched, CommandDispatchResult::Unsupported(_))
            && let (Some(item), Some(path)) = (self.focused_item(), target_path)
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
        let document_id = match self.overlays.modal() {
            Some(ModalDialogState::ExternalConflict(data)) => Some(data.document_id),
            _ => None,
        };
        self.close_modal_and_cleanup(window, cx);
        self.request_conflict_save_as(document_id, window, cx);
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
        let target_path = self.modal_encoding_target_path();
        self.close_modal_and_cleanup(window, cx);
        let dispatched = self.dispatch_document_command(
            DocumentCommand::Custom("document:convert_encoding_utf8".to_owned()),
            window,
            cx,
        );
        if !matches!(dispatched, CommandDispatchResult::Ignored) {
            self.save_item_in_place(target_path, true, window, cx);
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
        let target_path = self.modal_encoding_target_path();
        self.close_modal_and_cleanup(window, cx);
        let _ = self.dispatch_document_command(
            DocumentCommand::Custom("document:keep_original_encoding".to_owned()),
            window,
            cx,
        );
        self.save_item_in_place(target_path, false, window, cx);
    }

    fn modal_encoding_target_path(&self) -> Option<PathBuf> {
        match self.overlays.modal() {
            Some(ModalDialogState::EncodingConversion(data))
                if !data.target_path.as_os_str().is_empty() =>
            {
                Some(data.target_path.clone())
            }
            _ => None,
        }
    }

    /// 非关闭流程确认编码弹窗后执行原地落盘；若文档尚未命名则转交 Save As。
    fn save_item_in_place(
        &mut self,
        target_path: Option<PathBuf>,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item) = self.focused_item() else {
            return;
        };
        let Some(path) = target_path.or_else(|| item.file_path(cx)) else {
            let _ = self.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
            return;
        };
        match item.execute_save(&path, convert_to_utf8, window, cx) {
            Ok(()) => {
                let template = current_i18n(cx).shell.save_as_completed_template.clone();
                let notice = template.replace("{path}", &path.display().to_string());
                self.push_notice(NoticeLevel::Info, SharedString::from(notice), cx);
                cx.notify();
            }
            Err(error) => {
                self.push_notice(
                    NoticeLevel::Error,
                    SharedString::from(error.to_string()),
                    cx,
                );
                cx.notify();
            }
        }
    }

    /// 关闭确认弹窗后再异步交付原始目标，允许宿主安全回写工作台。
    pub fn handle_drop_replace_choice(
        &mut self,
        replace_current: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let payload = match self.overlays.modal() {
            Some(ModalDialogState::DropReplace(data)) => Some((
                data.target_pane,
                data.target_tab,
                data.incoming_paths.clone(),
            )),
            _ => None,
        };
        self.close_modal_and_cleanup(window, cx);
        if let Some((pane_id, tab_id, paths)) = payload
            && let Some(handler) = self.host_hooks.on_external_drop.clone()
        {
            if replace_current
                && self
                    .pane_tree
                    .pane(pane_id)
                    .and_then(|pane| pane.active_tab_id())
                    != Some(tab_id)
            {
                self.show_notice(NoticeLevel::Warning, "拖放目标已变化，请重新操作", cx);
                return;
            }
            window.defer(cx, move |window, cx| {
                handler(paths, replace_current, pane_id, Some(tab_id), window, cx)
            });
        }
    }

    /// 调整表格插入弹窗的行列数（钳制在 `1..=20`）。
    pub fn adjust_table_insert_dimensions(
        &mut self,
        row_delta: isize,
        col_delta: isize,
        cx: &mut Context<Self>,
    ) {
        if let Some(ModalDialogState::TableInsert(data)) = self.overlays.modal_mut() {
            data.rows = data
                .rows
                .saturating_add_signed(row_delta)
                .clamp(MIN_TABLE_DIM, MAX_TABLE_DIM);
            data.columns = data
                .columns
                .saturating_add_signed(col_delta)
                .clamp(MIN_TABLE_DIM, MAX_TABLE_DIM);
            cx.notify();
        }
    }

    /// 确认插入表格并派发 `markdown:insert_table:{rows}x{cols}`。
    pub fn confirm_table_insert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dims = match self.overlays.modal() {
            Some(ModalDialogState::TableInsert(data)) => Some((
                data.rows.clamp(MIN_TABLE_DIM, MAX_TABLE_DIM),
                data.columns.clamp(MIN_TABLE_DIM, MAX_TABLE_DIM),
            )),
            _ => None,
        };
        self.close_modal_and_cleanup(window, cx);
        if let Some((rows, cols)) = dims {
            let _ = self.dispatch_document_command(
                DocumentCommand::Custom(format!("markdown:insert_table:{rows}x{cols}")),
                window,
                cx,
            );
        }
    }

    /// 确认合并表格碎片并派发 `markdown:merge_table_fragments`。
    pub fn confirm_table_fragment_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_modal_and_cleanup(window, cx);
        let _ = self.dispatch_document_command(
            DocumentCommand::Custom("markdown:merge_table_fragments".to_owned()),
            window,
            cx,
        );
    }

    /// 确认资源标题并派发 `markdown:insert_resource_with_title:{title}`。
    pub fn confirm_resource_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entered = self
            .modal_aux
            .resource_title_input
            .as_ref()
            .map(|input| input.read(cx).text().trim().to_owned())
            .filter(|text| !text.is_empty())
            .or_else(|| match self.overlays.modal() {
                Some(ModalDialogState::ResourceTitle(data)) => Some(data.default_title.to_string()),
                _ => None,
            })
            .unwrap_or_default();
        self.close_modal_and_cleanup(window, cx);
        let _ = self.dispatch_document_command(
            DocumentCommand::Custom(format!("markdown:insert_resource_with_title:{entered}")),
            window,
            cx,
        );
    }

    /// 按无障碍动作槽位分发当前活动模态弹窗的按钮语义（`0` 固定取消/关闭，`1`/`2` 按视觉顺序对应）。
    pub fn dispatch_modal_accessibility_action(
        &mut self,
        action_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use ModalDialogState as M;
        let Some(modal) = self.overlays.modal() else {
            return false;
        };
        let cancellable = matches!(modal, M::ExportProgress(p) if p.cancellable);
        match (modal, action_index) {
            (M::UnsavedChanges(_) | M::ExternalConflict(_) | M::EncodingConversion(_), 0) => {
                self.cancel_close_workflow(window, cx);
            }
            (M::UnsavedChanges(_), 1) => {
                let _ = self.confirm_close_discard(window, cx);
            }
            (M::UnsavedChanges(_), 2) => {
                let _ = self.confirm_close_save(window, cx);
            }
            (M::DropReplace(_), 1) => self.handle_drop_replace_choice(false, window, cx),
            (M::DropReplace(_), 2) => self.handle_drop_replace_choice(true, window, cx),
            (M::ExternalConflict(_), 1) => self.handle_external_conflict_reload(window, cx),
            (M::ExternalConflict(_), 2) => self.handle_external_conflict_overwrite(window, cx),
            (M::DocumentDiff(_), 1) => {
                self.handle_document_diff_action(DocumentDiffAction::SaveAs, window, cx)
            }
            (M::EncodingConversion(_), 1) => self.handle_encoding_keep_original(window, cx),
            (M::EncodingConversion(_), 2) => self.handle_encoding_convert_utf8(window, cx),
            (M::ExportProgress(_), 0) if cancellable => self.cancel_active_export(window, cx),
            (M::TableInsert(_), 1) => self.confirm_table_insert(window, cx),
            (M::TableFragmentMerge(_), 1) => self.confirm_table_fragment_merge(window, cx),
            (M::ResourceTitle(_), 1) => self.confirm_resource_title(window, cx),
            (
                M::DropReplace(_)
                | M::DocumentDiff(_)
                | M::TableInsert(_)
                | M::TableFragmentMerge(_)
                | M::ResourceTitle(_)
                | M::Info(_)
                | M::DiagramOverlay(_)
                | M::Custom(_)
                | M::WorkspaceOp(_),
                0,
            ) => self.close_modal_and_cleanup(window, cx),
            _ => return false,
        }
        true
    }

    pub(super) fn close_modal_and_cleanup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal_aux.clear();
        let _ = self.overlays.close_modal(window, cx);
        cx.notify();
    }
}

fn parse_table_dimensions(raw: &str) -> Option<(usize, usize)> {
    let lower = raw.to_ascii_lowercase();
    if let Some((left, right)) = lower.split_once('x') {
        let rows = left
            .split_whitespace()
            .find_map(|tok| tok.parse::<usize>().ok())?;
        let cols = right
            .split_whitespace()
            .find_map(|tok| tok.parse::<usize>().ok())?;
        return Some((rows, cols));
    }
    None
}

fn parse_resource_title_detail(detail: &str) -> (String, PathBuf) {
    let trimmed = detail.trim();
    if let Some(open) = trimmed.rfind(" (")
        && trimmed.ends_with(')')
    {
        let title = trimmed[..open].trim().to_owned();
        let path = trimmed[open + 2..trimmed.len() - 1].trim();
        return (title, PathBuf::from(path));
    }
    (trimmed.to_owned(), PathBuf::new())
}
