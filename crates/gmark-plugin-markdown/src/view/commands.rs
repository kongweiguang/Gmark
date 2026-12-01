// @author kongweiguang

//! `MarkdownView` 语义文档命令路由、折叠命令与自定义浮层命令分发。

use std::path::PathBuf;

use gmark_document::LineEnding;
use gmark_workbench::workspace::parse_outline_jump_command;
use gmark_workbench::{CommandDispatchResult, DocumentCommand, NoticeLevel, PaneItemEvent};
use gpui::{Context, Window};

use crate::link_completion::parse_link_complete_command;

use super::{MarkdownView, MarkdownViewMode};

const TABLE_INSERT_PREFIX: &str = "markdown:table_insert:";
const RESOURCE_TITLE_PREFIX: &str = "markdown:resource_title:";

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
                self.emit_notice_deferred(
                    NoticeLevel::Info,
                    "Save As requested for Markdown document.",
                    window,
                    cx,
                );
                CommandDispatchResult::Handled
            }
            DocumentCommand::Undo => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                match self.document.undo() {
                    Ok(true) => {
                        let _ = self.sync_from_shared_document(cx);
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
                match self.document.redo() {
                    Ok(true) => {
                        let _ = self.sync_from_shared_document(cx);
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
                let next = self.view_mode.next_toggle();
                self.set_view_mode(next, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(raw) => {
                let Some(mode) = MarkdownViewMode::from_mode_str(&raw) else {
                    return CommandDispatchResult::Unsupported(format!(
                        "unsupported markdown view mode: {raw}"
                    ));
                };
                self.set_view_mode(mode, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::CollapseFold => {
                if self.set_active_fold_collapsed(true, cx) {
                    self.emit_accessibility_changed_deferred(window, cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            DocumentCommand::ExpandFold => {
                if self.set_active_fold_collapsed(false, cx) {
                    self.emit_accessibility_changed_deferred(window, cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            DocumentCommand::CollapseAllFolds => {
                self.set_all_folds_collapsed(true, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ExpandAllFolds => {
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
                    Ok(_) => {
                        self.last_observed_revision = self.document.revision();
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
                let path = self
                    .file_path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("resource.bin"));
                self.request_resource_title_overlay(&path, "Resource", window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ShowDocumentInfo => {
                let (line, col) = self.cursor_line_and_column();
                let body = format!(
                    "Mode: {}\nLines: {}\nCursor: Ln {}, Col {}\nDirty: {}",
                    self.view_mode.status_label(),
                    self.document.line_count(),
                    line,
                    col,
                    self.is_dirty(),
                );
                self.emit_pane_event(
                    PaneItemEvent::RequestOverlay {
                        item_id: self.item_id,
                        request: gmark_workbench::OverlayRequest::OpenInfoModal {
                            title: self.title(),
                            body: body.into(),
                        },
                    },
                    window,
                    cx,
                );
                CommandDispatchResult::Handled
            }
            DocumentCommand::ShowDocumentOutline => CommandDispatchResult::Handled,
            DocumentCommand::Custom(custom) => self.dispatch_custom_command(&custom, window, cx),
            other => CommandDispatchResult::Unsupported(format!(
                "markdown view does not handle command: {other:?}"
            )),
        }
    }

    fn dispatch_custom_command(
        &mut self,
        custom: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let wrapped = DocumentCommand::Custom(custom.to_owned());
        if let Some(target) = parse_outline_jump_command(&wrapped) {
            self.jump_to_source_line(
                target.source_line.saturating_sub(1),
                Some(target.entry_id.to_string()),
                cx,
            );
            return CommandDispatchResult::Handled;
        }
        if let Some(index) = parse_link_complete_command(&wrapped) {
            return if self.accept_workspace_link_completion(index, cx) {
                self.dismiss_transient_overlay(window, cx);
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            };
        }
        if let Some(dims) = custom.strip_prefix(TABLE_INSERT_PREFIX) {
            let (rows, cols) = parse_table_dimensions(dims).unwrap_or((3, 3));
            self.request_table_insert_overlay(rows, cols, window, cx);
            return CommandDispatchResult::Handled;
        }
        if custom == "markdown:table_merge" {
            self.request_table_fragment_merge_overlay(
                2,
                "Merge adjacent table fragments into one GFM table",
                window,
                cx,
            );
            return CommandDispatchResult::Handled;
        }
        if custom == "markdown:diagram_overlay" {
            self.request_diagram_overlay("Mermaid Diagram", "mermaid", window, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(path_str) = custom.strip_prefix(RESOURCE_TITLE_PREFIX) {
            let path = PathBuf::from(path_str);
            let default_title = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Resource".to_owned());
            self.request_resource_title_overlay(&path, default_title, window, cx);
            return CommandDispatchResult::Handled;
        }
        if custom == "markdown:convert_utf8" {
            return match self.unlock_encoding_convert_to_utf8(cx) {
                Ok(()) => {
                    self.emit_dirty_changed(window, cx);
                    CommandDispatchResult::Handled
                }
                Err(error) => {
                    self.emit_notice_deferred(NoticeLevel::Error, error.to_string(), window, cx);
                    CommandDispatchResult::Ignored
                }
            };
        }
        CommandDispatchResult::Unsupported(format!("unknown markdown custom command: {custom}"))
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

    fn emit_dirty_changed(&self, window: &mut Window, cx: &mut Context<Self>) {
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

fn parse_table_dimensions(raw: &str) -> Option<(usize, usize)> {
    let (rows_str, cols_str) = raw.split_once('x')?;
    let rows = rows_str.trim().parse::<usize>().ok()?;
    let cols = cols_str.trim().parse::<usize>().ok()?;
    Some((rows.max(1), cols.max(1)))
}
