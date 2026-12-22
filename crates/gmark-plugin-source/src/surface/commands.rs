// @author kongweiguang

//! Semantic `DocumentCommand` routing and workspace/conflict/SaveAs command handlers for `SourceSurfaceView`.

use std::path::PathBuf;

use gmark_document_core::FormatId;
use gmark_plugin_sdk::workspace_commands::{
    parse_jump_line_col_command, parse_outline_jump_command, parse_path_deleted_command,
    parse_path_renamed_command,
};
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, NoticeLevel, PaneItemEvent};
use gmark_source_tools::SourceLanguage;
use gpui::{Context, SharedString, Window};

use crate::highlight::resolve_source_language_with_content;
use crate::i18n;

use super::io::SourceSaveMode;
use super::{
    SOURCE_COPY_COMMAND, SOURCE_CUT_COMMAND, SOURCE_PASTE_COMMAND, SOURCE_SELECT_ALL_COMMAND,
    SourceSurfaceView,
};

/// Prefix for host-supplied Save As destination path commands (`DocumentCommand::Custom`).
pub const SAVE_AS_PATH_COMMAND_PREFIX: &str = "document:save_as_path:";
/// Custom command requesting disk reload after an external conflict.
pub const RELOAD_FROM_DISK_COMMAND: &str = "document:reload_from_disk";
/// Custom command requesting forced overwrite to disk after an external conflict.
pub const OVERWRITE_DISK_COMMAND: &str = "document:overwrite_disk";
/// Custom command requesting UTF-8 encoding conversion to lift read-only protection.
pub const CONVERT_ENCODING_UTF8_COMMAND: &str = "document:convert_encoding_utf8";
/// Custom command lifting encoding read-only protection while preserving original encoding.
pub const KEEP_ORIGINAL_ENCODING_COMMAND: &str = "document:keep_original_encoding";

impl SourceSurfaceView {
    pub(super) fn queue_pane_event(&mut self, event: PaneItemEvent) {
        self.pending_pane_events.push(event);
    }

    /// Returns `true` when background polling queued events awaiting a window frame to flush.
    #[must_use]
    pub fn has_pending_pane_events(&self) -> bool {
        !self.pending_pane_events.is_empty()
    }

    /// Drains queued background `PaneItemEvent`s into the workbench sink via `window.defer`.
    pub fn flush_pending_pane_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_pane_events.is_empty() {
            return;
        }
        let queued = std::mem::take(&mut self.pending_pane_events);
        for event in queued {
            self.emit_pane_event(event, window, cx);
        }
    }

    pub(super) fn emit_pane_event(
        &self,
        event: PaneItemEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(sink) = self.event_sink.clone() {
            window.defer(cx, move |window, cx| {
                sink(event, window, cx);
            });
        }
    }

    pub(crate) fn emit_notice_deferred(
        &self,
        level: NoticeLevel,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_pane_event(
            PaneItemEvent::Notice {
                item_id: self.item_id,
                level,
                message: message.into(),
            },
            window,
            cx,
        );
    }

    /// Routes semantic `DocumentCommand` values delivered by `Workbench` to this focused pane.
    pub fn dispatch_document_command(
        &mut self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        match cmd {
            DocumentCommand::Find => {
                self.open_find(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Replace => {
                self.open_replace(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindNext => {
                self.find_next(cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindPrevious => {
                self.find_previous(cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::GoToLine => {
                self.open_go_to_line(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::GoToDefinition => self.handle_go_to_definition(window, cx),
            DocumentCommand::FindUsages => self.handle_find_usages(window, cx),
            DocumentCommand::Undo => {
                if self.has_active_ime_composition(cx) {
                    let _ = window.finish_ime_composition();
                    return CommandDispatchResult::Handled;
                }
                if self.perform_undo(cx) {
                    self.focus_active_selection_line(window, cx);
                }
                CommandDispatchResult::Handled
            }
            DocumentCommand::Redo => {
                if self.has_active_ime_composition(cx) {
                    let _ = window.finish_ime_composition();
                    return CommandDispatchResult::Handled;
                }
                if self.perform_redo(cx) {
                    self.focus_active_selection_line(window, cx);
                }
                CommandDispatchResult::Handled
            }
            DocumentCommand::Save => {
                self.handle_save_command(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SaveAs => {
                self.emit_notice_deferred(
                    NoticeLevel::Info,
                    i18n::untitled_requires_save_as(cx),
                    window,
                    cx,
                );
                CommandDispatchResult::Handled
            }
            DocumentCommand::FormatDocument => {
                self.start_formatting(false, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FormatSelection => {
                self.start_formatting(true, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::CancelFormatting => {
                self.cancel_formatting(cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::CollapseFold => {
                self.set_fold_at_line(self.active_line, true, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ExpandFold => {
                self.set_fold_at_line(self.active_line, false, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::CollapseAllFolds => {
                self.collapse_all_folds(cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ExpandAllFolds => {
                self.expand_all_folds(cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::NormalizeLineEndings(ending) => {
                self.normalize_line_endings_by_name(&ending, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ToggleReadOnly => {
                if self.encoding_read_only_locked {
                    CommandDispatchResult::Ignored
                } else {
                    let next = !self.explicit_read_only;
                    self.set_read_only(next, cx);
                    CommandDispatchResult::Handled
                }
            }
            DocumentCommand::ToggleSoftWrap => {
                if self.is_paged() {
                    self.set_soft_wrap(false, cx);
                    let message = i18n::soft_wrap_unavailable_paged(cx);
                    self.status_message = Some(message.clone());
                    self.emit_notice_deferred(NoticeLevel::Info, message, window, cx);
                } else {
                    let next = !self.soft_wrap_enabled();
                    self.set_soft_wrap(next, cx);
                }
                cx.notify();
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetSourceLanguage(raw) => {
                // 非纯文本宿主（Structured/Typst/SVG）由目标格式固定语义，拒绝局部语法覆盖以免状态栏与内容格式错位。
                if self.format_id != FormatId::PLAIN_TEXT {
                    return CommandDispatchResult::Unsupported(
                        "source language override is only supported for plain text documents"
                            .to_owned(),
                    );
                }
                let language = SourceLanguage::from_canonical_name(&raw)
                    .or_else(|| SourceLanguage::from_alias(&raw));
                if let Some(language) = language {
                    // 切换语言前先取消进行中的格式化任务，避免旧语言的格式化结果回写覆盖正文。
                    self.cancel_formatting(cx);
                    self.set_source_language(language, cx);
                    if self.file_path.is_none()
                        && self.document.handle().is_resident()
                        && (self.recovery_dir.is_some()
                            || self.document.recovery_state().has_active_worker())
                    {
                        let language_payload = if language == SourceLanguage::JsonLines {
                            "jsonlines"
                        } else {
                            language.canonical_name()
                        };
                        if let Err(error) = self.rebind_source_recovery_format(
                            &self.format_id,
                            Some(language_payload),
                            "source",
                        ) {
                            eprintln!(
                                "gmark-plugin-source: failed to rebind recovery source language: {error}"
                            );
                            self.report_recovery_warning(i18n::recovery_record_failed_message(
                                cx,
                                &error.to_string(),
                            ));
                        }
                    }
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "source plugin does not recognize language '{raw}'"
                    ))
                }
            }
            DocumentCommand::ToggleViewMode => CommandDispatchResult::Handled,
            DocumentCommand::SetViewMode(mode) => {
                if mode.eq_ignore_ascii_case("source") {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "source plugin does not support view mode '{mode}'"
                    ))
                }
            }
            DocumentCommand::Custom(ref raw) => self.dispatch_custom_command(raw, &cmd, window, cx),
            other => CommandDispatchResult::Unsupported(format!(
                "source plugin does not support command {other:?}"
            )),
        }
    }

    fn dispatch_custom_command(
        &mut self,
        raw: &str,
        cmd: &DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if raw == SOURCE_CUT_COMMAND {
            self.cut_selection(cx);
            return CommandDispatchResult::Handled;
        }
        if raw == SOURCE_COPY_COMMAND {
            self.copy_selection(cx);
            return CommandDispatchResult::Handled;
        }
        if raw == SOURCE_PASTE_COMMAND {
            self.paste_from_clipboard(window, cx);
            return CommandDispatchResult::Handled;
        }
        if raw == SOURCE_SELECT_ALL_COMMAND {
            self.select_all_document(cx);
            return CommandDispatchResult::Handled;
        }
        if raw == RELOAD_FROM_DISK_COMMAND {
            self.handle_reload_from_disk_command(window, cx);
            return CommandDispatchResult::Handled;
        }
        if raw == OVERWRITE_DISK_COMMAND {
            self.handle_overwrite_disk_command(window, cx);
            return CommandDispatchResult::Handled;
        }
        if raw == CONVERT_ENCODING_UTF8_COMMAND {
            self.handle_convert_encoding_utf8_command(window, cx);
            return CommandDispatchResult::Handled;
        }
        if raw == KEEP_ORIGINAL_ENCODING_COMMAND {
            self.unlock_encoding_keep_original(cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(target_str) = raw.strip_prefix(SAVE_AS_PATH_COMMAND_PREFIX) {
            self.handle_save_as_path_command(target_str, window, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(qualified_id) = crate::parse_insert_snippet_command(raw) {
            let typst_only = raw.starts_with(crate::TYPST_INSERT_SNIPPET_COMMAND_PREFIX);
            return self.handle_insert_snippet_command(qualified_id, typst_only, window, cx);
        }
        if let Some((_old_path, new_path)) = parse_path_renamed_command(cmd) {
            self.handle_workspace_path_renamed(new_path, window, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(deleted_path) = parse_path_deleted_command(cmd) {
            self.handle_workspace_path_deleted(deleted_path, window, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(target) = parse_outline_jump_command(cmd) {
            let (line, column) = self.outline_target(target.entry_id.as_ref(), target.source_line);
            self.navigate_to_line_and_column(line, column, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some((one_based_line, one_based_column)) = parse_jump_line_col_command(cmd) {
            let line = one_based_line.saturating_sub(1);
            let column = one_based_column.saturating_sub(1);
            self.navigate_to_line_and_column(line, column, cx);
            return CommandDispatchResult::Handled;
        }
        CommandDispatchResult::Unsupported(format!(
            "source plugin does not support custom command '{raw}'"
        ))
    }

    fn handle_reload_from_disk_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.reload_from_disk(cx) {
            Ok(()) => {
                self.status_message = Some(i18n::reloaded_from_disk_notice(cx));
                self.emit_pane_event(
                    PaneItemEvent::DirtyChanged {
                        item_id: self.item_id,
                        dirty: self.is_dirty(),
                    },
                    window,
                    cx,
                );
                self.emit_notice_deferred(
                    NoticeLevel::Info,
                    i18n::reloaded_from_disk_notice(cx),
                    window,
                    cx,
                );
                cx.notify();
            }
            Err(error) => {
                self.emit_notice_deferred(NoticeLevel::Error, error.to_string(), window, cx);
            }
        }
    }

    fn handle_overwrite_disk_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target_path) = self.file_path.clone() else {
            self.emit_notice_deferred(
                NoticeLevel::Info,
                i18n::untitled_requires_save_as(cx),
                window,
                cx,
            );
            return;
        };
        match self.execute_save_with_mode(&target_path, false, SourceSaveMode::ForceOverwrite, cx) {
            Ok(()) => {
                self.emit_pane_event(
                    PaneItemEvent::DirtyChanged {
                        item_id: self.item_id,
                        dirty: self.is_dirty(),
                    },
                    window,
                    cx,
                );
                self.emit_notice_deferred(
                    NoticeLevel::Info,
                    i18n::saved_document_notice(cx, &target_path),
                    window,
                    cx,
                );
            }
            Err(error) => {
                self.emit_notice_deferred(NoticeLevel::Error, error.to_string(), window, cx);
            }
        }
    }

    fn handle_convert_encoding_utf8_command(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.unlock_encoding_convert_to_utf8(cx) {
            Ok(()) => {
                self.emit_pane_event(
                    PaneItemEvent::DirtyChanged {
                        item_id: self.item_id,
                        dirty: self.is_dirty(),
                    },
                    window,
                    cx,
                );
                self.emit_notice_deferred(
                    NoticeLevel::Info,
                    i18n::converted_utf8_status(cx),
                    window,
                    cx,
                );
            }
            Err(error) => {
                let message = i18n::convert_utf8_failed_message(cx, &error.to_string());
                self.error = Some(message.clone());
                self.emit_notice_deferred(NoticeLevel::Error, message, window, cx);
                cx.notify();
            }
        }
    }

    fn handle_save_as_path_command(
        &mut self,
        raw_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            self.emit_notice_deferred(
                NoticeLevel::Error,
                i18n::invalid_save_as_path(cx),
                window,
                cx,
            );
            return;
        }
        let target_path = PathBuf::from(trimmed);
        match self.execute_save_with_mode(&target_path, false, SourceSaveMode::SaveAs, cx) {
            Ok(()) => {
                self.emit_pane_event(
                    PaneItemEvent::DirtyChanged {
                        item_id: self.item_id,
                        dirty: self.is_dirty(),
                    },
                    window,
                    cx,
                );
                self.emit_pane_event(
                    PaneItemEvent::TitleChanged {
                        item_id: self.item_id,
                        title: self.title(),
                    },
                    window,
                    cx,
                );
                self.emit_notice_deferred(
                    NoticeLevel::Info,
                    i18n::saved_document_notice(cx, &target_path),
                    window,
                    cx,
                );
            }
            Err(error) => {
                self.emit_notice_deferred(NoticeLevel::Error, error.to_string(), window, cx);
            }
        }
    }

    fn handle_workspace_path_renamed(
        &mut self,
        new_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_path = Some(new_path.clone());
        let first_line = super::first_line_snapshot(&self.document);
        let next_language = resolve_source_language_with_content(
            Some(&new_path),
            self.format_id.as_str(),
            first_line.as_deref(),
        );
        self.apply_source_language(next_language, false, cx);
        self.highlight.invalidate();
        self.emit_pane_event(
            PaneItemEvent::PathChanged {
                item_id: self.item_id,
                file_path: Some(new_path.clone()),
            },
            window,
            cx,
        );
        self.emit_pane_event(
            PaneItemEvent::TitleChanged {
                item_id: self.item_id,
                title: self.title(),
            },
            window,
            cx,
        );
        cx.notify();
    }

    fn handle_workspace_path_deleted(
        &mut self,
        deleted_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let warning = i18n::file_deleted_on_disk_warning(cx, &deleted_path);
        self.has_external_conflict = true;
        self.external_conflict_reason =
            Some(gmark_document_runtime::ExternalConflictReason::DiskDeleted);
        self.status_message = Some(warning.clone());
        self.emit_notice_deferred(NoticeLevel::Warning, warning, window, cx);
        cx.notify();
    }
}
