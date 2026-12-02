// @author kongweiguang

//! 窗口级模态弹窗交互闭环实现：冲突解决、编码转换、拖放替换、表格插入/合并、资源标题、Mermaid 大图与导出取消。

use std::path::PathBuf;

use gmark_application::workflows::{EncodingConversionDecision, ExternalConflictDecision};
use gmark_document_core::TextEncoding;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputOptions};
use gpui::{App, AppContext as _, Context, SharedString, Window};

use crate::chrome::ChromeSnapshot;
use crate::contracts::{CommandDispatchResult, DocumentCommand, NoticeLevel};
use crate::i18n::current_i18n;
use crate::overlay::{
    CustomModal, EncodingConversionModal, ExternalConflictModal, ModalDialogState,
    OverlayRenderCallbacks, ResourceTitleModal, TableFragmentMergeModal, TableInsertModal,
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
            self.push_notice(NoticeLevel::Error, SharedString::from(error.to_string()), cx);
        }
    }

    /// 外部文件冲突弹窗：「强制覆盖磁盘」。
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
            self.push_notice(NoticeLevel::Error, SharedString::from(error.to_string()), cx);
        }
    }

    /// 外部文件冲突弹窗：「另存为…」。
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
        self.close_modal_and_cleanup(window, cx);
        let _ = self.dispatch_document_command(DocumentCommand::SaveAs, window, cx);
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
        self.close_modal_and_cleanup(window, cx);
        let _ = self.dispatch_document_command(
            DocumentCommand::Custom("document:convert_encoding_utf8".to_owned()),
            window,
            cx,
        );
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
        self.close_modal_and_cleanup(window, cx);
    }

    /// 拖放替换确认弹窗：「替换当前标签」或「在新标签打开」。
    pub fn handle_drop_replace_choice(
        &mut self,
        replace_current: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let payload = match self.overlays.modal() {
            Some(ModalDialogState::DropReplace(data)) => {
                Some((data.target_pane, data.incoming_paths.clone()))
            }
            _ => None,
        };
        self.close_modal_and_cleanup(window, cx);
        if let Some((pane_id, paths)) = payload
            && let Some(handler) = self.host_hooks.on_external_drop.clone()
        {
            handler(paths, replace_current, pane_id, window, cx);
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
                Some(ModalDialogState::ResourceTitle(data)) => {
                    Some(data.default_title.to_string())
                }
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

    pub(super) fn close_modal_and_cleanup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.modal_aux.clear();
        let _ = self.overlays.close_modal(window, cx);
        cx.notify();
    }

    pub(super) fn build_overlay_callbacks(
        &self,
        snapshot: &ChromeSnapshot,
        cx: &Context<Self>,
    ) -> OverlayRenderCallbacks {
        let weak = cx.entity().downgrade();
        let make = |f: fn(&mut Workbench, &mut Window, &mut Context<Workbench>)| {
            let entity = weak.clone();
            Some(Box::new(move |window: &mut Window, cx: &mut App| {
                let _ = entity.update(cx, |this, cx| f(this, window, cx));
            }) as Box<dyn Fn(&mut Window, &mut App) + 'static>)
        };

        let weak_dismiss_transient = weak.clone();
        let weak_command = weak.clone();
        let weak_table_adj = weak.clone();
        let weak_drop_replace = weak.clone();
        let weak_drop_new = weak.clone();
        let weak_zoom = weak.clone();

        OverlayRenderCallbacks {
            on_unsaved_save: make(|this, window, cx| {
                let _ = this.confirm_close_save(window, cx);
            }),
            on_unsaved_discard: make(|this, window, cx| {
                let _ = this.confirm_close_discard(window, cx);
            }),
            on_dismiss_modal: make(Workbench::cancel_close_workflow),
            on_dismiss_transient: Some(Box::new(move |window, cx| {
                let _ = weak_dismiss_transient.update(cx, |this, cx| {
                    let _ = this.overlays.close_transient(window, cx);
                    cx.notify();
                });
            })),
            on_execute_command: Some(Box::new(move |command, window, cx| {
                let _ = weak_command.update(cx, |this, cx| {
                    let _ = this.overlays.close_transient(window, cx);
                    let _ = this.dispatch_document_command(command, window, cx);
                });
            })),
            on_external_conflict_reload: make(Workbench::handle_external_conflict_reload),
            on_external_conflict_overwrite: make(Workbench::handle_external_conflict_overwrite),
            on_external_conflict_save_as: make(Workbench::handle_external_conflict_save_as),
            on_encoding_convert_utf8: make(Workbench::handle_encoding_convert_utf8),
            on_encoding_keep_original: make(Workbench::handle_encoding_keep_original),
            on_drop_replace_tab: Some(Box::new(move |window, cx| {
                let _ = weak_drop_replace.update(cx, |this, cx| {
                    this.handle_drop_replace_choice(true, window, cx);
                });
            })),
            on_drop_open_new_tab: Some(Box::new(move |window, cx| {
                let _ = weak_drop_new.update(cx, |this, cx| {
                    this.handle_drop_replace_choice(false, window, cx);
                });
            })),
            on_table_insert_adjust: Some(Box::new(move |dr, dc, _window, cx| {
                let _ = weak_table_adj.update(cx, |this, cx| {
                    this.adjust_table_insert_dimensions(dr, dc, cx);
                });
            })),
            on_table_insert_confirm: make(Workbench::confirm_table_insert),
            on_table_fragment_merge_confirm: make(Workbench::confirm_table_fragment_merge),
            on_resource_title_confirm: make(Workbench::confirm_resource_title),
            resource_title_input: self.modal_aux.resource_title_input.clone(),
            diagram_zoom: self.modal_aux.diagram_zoom,
            diagram_svg_path: self.modal_aux.diagram_svg_path.clone(),
            on_diagram_zoom: Some(Box::new(move |action, _window, cx| {
                let _ = weak_zoom.update(cx, |this, cx| {
                    this.adjust_diagram_zoom(action, cx);
                });
            })),
            on_diagram_save_svg: make(Workbench::save_diagram_svg),
            on_export_cancel: make(Workbench::cancel_active_export),
            active_status_mode: snapshot
                .active_mode
                .map(|mode| SharedString::from(mode.as_str()))
                .or_else(|| snapshot.status_bar.mode_label.clone()),
            active_status_line_ending: snapshot.status_bar.line_ending_label.clone(),
            status_picker_selected: self.modal_aux.status_picker_selected,
        }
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
