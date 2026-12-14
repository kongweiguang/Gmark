// @author kongweiguang

//! `MarkdownView` 语义文档命令路由、折叠命令与自定义浮层命令分发。

use gmark_document::LineEnding;
use gmark_document_core::SourceSelection;
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, NoticeLevel, PaneItemEvent};
use gpui::{Context, Focusable as _, PathPromptOptions, SharedString, Window};

use crate::i18n::markdown_strings;

use super::{MarkdownView, MarkdownViewMode};

impl MarkdownView {
    /// 消费由 `Workbench` 精准路由至当前焦点 Markdown 窗格的语义文档命令（根治 BUG-05）。
    pub fn dispatch_document_command(
        &mut self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        match cmd {
            DocumentCommand::Find => {
                self.open_find(false, window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Replace => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                self.open_find(true, window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindNext => {
                if !self.find_state.visible {
                    self.open_find(false, window, cx);
                }
                let _ = self.step_find(true, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindPrevious => {
                if !self.find_state.visible {
                    self.open_find(false, window, cx);
                }
                let _ = self.step_find(false, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::GoToLine => {
                self.open_go_to_line(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Save => {
                self.handle_save_command(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SaveAs => {
                let ui = markdown_strings(cx);
                self.emit_notice_deferred(NoticeLevel::Info, ui.save_as_requested, window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Undo => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                if self.has_active_ime_composition(cx) {
                    let _ = window.finish_ime_composition();
                    return CommandDispatchResult::Handled;
                }
                match self.document.undo() {
                    Ok(true) => {
                        let restored_selection = self.document.selection();
                        let _ = self.sync_from_shared_document(cx);
                        self.restore_focus_after_history_change(restored_selection, window, cx);
                        self.emit_dirty_changed(window, cx);
                        CommandDispatchResult::Handled
                    }
                    Ok(false) => CommandDispatchResult::Ignored,
                    Err(error) => {
                        self.emit_notice_deferred(
                            NoticeLevel::Error,
                            error.to_string(),
                            window,
                            cx,
                        );
                        CommandDispatchResult::Ignored
                    }
                }
            }
            DocumentCommand::Redo => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                if self.has_active_ime_composition(cx) {
                    let _ = window.finish_ime_composition();
                    return CommandDispatchResult::Handled;
                }
                match self.document.redo() {
                    Ok(true) => {
                        let restored_selection = self.document.selection();
                        let _ = self.sync_from_shared_document(cx);
                        self.restore_focus_after_history_change(restored_selection, window, cx);
                        self.emit_dirty_changed(window, cx);
                        CommandDispatchResult::Handled
                    }
                    Ok(false) => CommandDispatchResult::Ignored,
                    Err(error) => {
                        self.emit_notice_deferred(
                            NoticeLevel::Error,
                            error.to_string(),
                            window,
                            cx,
                        );
                        CommandDispatchResult::Ignored
                    }
                }
            }
            DocumentCommand::ToggleViewMode => {
                if self.has_pending_recovery_input() {
                    return CommandDispatchResult::Ignored;
                }
                let next = self.view_mode.next_toggle();
                self.set_view_mode(next, cx);
                self.restore_focus_for_view_mode(next, window, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(raw) => {
                if self.has_pending_recovery_input() {
                    return CommandDispatchResult::Ignored;
                }
                let Some(mode) = MarkdownViewMode::from_mode_str(&raw) else {
                    return CommandDispatchResult::Unsupported(format!(
                        "unsupported markdown view mode: {raw}"
                    ));
                };
                self.set_view_mode(mode, cx);
                self.restore_focus_for_view_mode(mode, window, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::CollapseFold => {
                if self.view_mode == MarkdownViewMode::Source {
                    return self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(DocumentCommand::CollapseFold, window, cx)
                    });
                }
                if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
                    return CommandDispatchResult::Ignored;
                }
                if self.set_active_fold_collapsed(true, cx) {
                    self.emit_accessibility_changed_deferred(window, cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            DocumentCommand::ExpandFold => {
                if self.view_mode == MarkdownViewMode::Source {
                    return self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(DocumentCommand::ExpandFold, window, cx)
                    });
                }
                if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
                    return CommandDispatchResult::Ignored;
                }
                if self.set_active_fold_collapsed(false, cx) {
                    self.emit_accessibility_changed_deferred(window, cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            DocumentCommand::CollapseAllFolds => {
                if self.view_mode == MarkdownViewMode::Source {
                    return self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(
                            DocumentCommand::CollapseAllFolds,
                            window,
                            cx,
                        )
                    });
                }
                if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
                    return CommandDispatchResult::Ignored;
                }
                self.set_all_folds_collapsed(true, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ExpandAllFolds => {
                if self.view_mode == MarkdownViewMode::Source {
                    return self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(
                            DocumentCommand::ExpandAllFolds,
                            window,
                            cx,
                        )
                    });
                }
                if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
                    return CommandDispatchResult::Ignored;
                }
                self.set_all_folds_collapsed(false, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::NormalizeLineEndings(raw) => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                let ending = match raw.trim().to_ascii_uppercase().as_str() {
                    "LF" => LineEnding::Lf,
                    "CRLF" => LineEnding::CrLf,
                    "CR" => LineEnding::Cr,
                    _ => {
                        return CommandDispatchResult::Unsupported(format!(
                            "unknown line ending: {raw}"
                        ));
                    }
                };
                match self.document.normalize_line_endings(ending) {
                    Ok(changed) => {
                        if changed {
                            // 从共享事件与快照重同步投影/派生/恢复，避免只改会话格式留下旧恢复日志。
                            let _ = self.sync_from_shared_document(cx);
                            self.sync_source_surface_from_shared(cx);
                            self.schedule_recovery_persist(cx);
                        }
                        self.emit_dirty_changed(window, cx);
                        cx.notify();
                        CommandDispatchResult::Handled
                    }
                    Err(error) => {
                        self.emit_notice_deferred(
                            NoticeLevel::Error,
                            error.to_string(),
                            window,
                            cx,
                        );
                        CommandDispatchResult::Ignored
                    }
                }
            }
            DocumentCommand::InsertResource => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                self.prompt_insert_resource(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ShowDocumentInfo => {
                let ui = markdown_strings(cx);
                let (line, col) = self.cursor_line_and_column();
                let mode_label = match self.view_mode {
                    MarkdownViewMode::Live => ui.mode_live.as_str(),
                    MarkdownViewMode::Source => ui.mode_source.as_str(),
                    MarkdownViewMode::Split => ui.mode_split.as_str(),
                    MarkdownViewMode::Preview => ui.mode_preview.as_str(),
                };
                let body = ui.format_document_info(
                    mode_label,
                    self.document.line_count(),
                    line,
                    col,
                    self.is_dirty(),
                );
                self.emit_pane_event(
                    PaneItemEvent::RequestOverlay {
                        item_id: self.item_id,
                        request: gmark_plugin_sdk::OverlayRequest::OpenInfoModal {
                            title: self.localized_title(cx),
                            body,
                        },
                    },
                    window,
                    cx,
                );
                CommandDispatchResult::Handled
            }
            DocumentCommand::ShowDocumentOutline => CommandDispatchResult::Unsupported(
                "document outline sidebar is owned by workbench shell".to_owned(),
            ),
            DocumentCommand::Custom(custom) => self.dispatch_custom_command(&custom, window, cx),
            other => CommandDispatchResult::Unsupported(format!(
                "markdown view does not handle command: {other:?}"
            )),
        }
    }

    fn restore_focus_after_history_change(
        &mut self,
        restored_selection: SourceSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.view_mode {
            MarkdownViewMode::Live => {
                if let Some(block) =
                    self.restore_live_selection_from_document(restored_selection, cx)
                {
                    let handle = block.read(cx).focus_handle.clone();
                    window.focus(&handle, cx);
                } else {
                    self.restore_focus_for_view_mode(MarkdownViewMode::Live, window, cx);
                }
            }
            MarkdownViewMode::Source => {
                self.source_surface.update(cx, |source, cx| {
                    source.focus_active_selection_line(window, cx);
                });
            }
            MarkdownViewMode::Preview | MarkdownViewMode::Split => {}
        }
    }

    /// 切换视图模式后立即恢复键盘焦点：
    /// - `Source` 聚焦内嵌源码编辑表面；
    /// - `Live` 聚焦当前活动块（缺省首个可见块），确保方向键、`Ctrl+F`、`Ctrl+C` 与输入立即可用；
    /// - `Preview` / `Split` 聚焦渲染容器主焦点句柄，避免焦点遗留在未挂载的源码表面上。
    fn restore_focus_for_view_mode(
        &mut self,
        mode: MarkdownViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_focus_block = None;
        match mode {
            MarkdownViewMode::Source => {
                let handle = self.source_surface.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            MarkdownViewMode::Live => {
                let target = self
                    .active_block_id
                    .and_then(|id| self.tree.block_entity_by_id(id))
                    .or_else(|| {
                        self.visible_blocks_after_folds(cx)
                            .first()
                            .map(|visible| visible.entity.clone())
                    })
                    .or_else(|| {
                        self.tree
                            .visible_blocks()
                            .first()
                            .map(|visible| visible.entity.clone())
                    });
                if let Some(block) = target {
                    self.active_block_id = Some(block.entity_id());
                    let handle = block.read(cx).focus_handle.clone();
                    window.focus(&handle, cx);
                } else {
                    window.focus(&self.focus_handle, cx);
                }
            }
            MarkdownViewMode::Preview | MarkdownViewMode::Split => {
                window.focus(&self.focus_handle, cx);
            }
        }
    }

    fn set_active_fold_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) -> bool {
        let candidate = self
            .active_block_id
            .and_then(|id| self.tree.block_entity_by_id(id))
            .and_then(|block| {
                let blk = block.read(cx);
                blk.presentation_fold_key
                    .clone()
                    .map(|key| (key, blk.presentation_fold_heading))
            })
            .or_else(|| {
                self.tree.visible_blocks().iter().find_map(|visible| {
                    let blk = visible.entity.read(cx);
                    blk.presentation_fold_key
                        .clone()
                        .map(|key| (key, blk.presentation_fold_heading))
                })
            });
        let Some((key, heading)) = candidate else {
            return false;
        };
        if heading {
            self.view_state
                .collapsed_headings
                .insert(key.to_string(), collapsed);
        } else {
            self.view_state
                .collapsed_callouts
                .insert(key.to_string(), collapsed);
        }
        self.apply_presentation_state_to_blocks(cx);
        self.bump_accessibility_revision();
        cx.notify();
        true
    }

    fn set_all_folds_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        let keys: Vec<(String, bool)> = self
            .tree
            .visible_blocks()
            .iter()
            .filter_map(|visible| {
                let blk = visible.entity.read(cx);
                blk.presentation_fold_key
                    .as_ref()
                    .map(|key| (key.to_string(), blk.presentation_fold_heading))
            })
            .collect();
        for (key, heading) in keys {
            if heading {
                self.view_state.collapsed_headings.insert(key, collapsed);
            } else {
                self.view_state.collapsed_callouts.insert(key, collapsed);
            }
        }
        self.apply_presentation_state_to_blocks(cx);
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// 调起系统文件选择器选取待插入的本地资源文件，选中后再携带真实路径打开资源标题编辑弹窗。
    /// 用户取消选择时保持零副作用退出，绝不将当前 `.md` 文档自身作为资源目标。
    pub(super) fn prompt_insert_resource(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_editing_blocked() {
            return;
        }
        let ui = markdown_strings(cx);
        let prompt_title = SharedString::from(ui.insert_resource_prompt);
        let default_label = ui.resource_default_label.to_owned();
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt_title),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(selected_path) = paths.into_iter().next() else {
                return;
            };
            let default_title = selected_path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .filter(|stem| !stem.trim().is_empty())
                .unwrap_or(default_label);
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.is_editing_blocked() {
                    this.request_resource_title_overlay(&selected_path, default_title, window, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn emit_dirty_changed(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.emit_pane_event(
            PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty: self.is_dirty(),
            },
            window,
            cx,
        );
    }
}
