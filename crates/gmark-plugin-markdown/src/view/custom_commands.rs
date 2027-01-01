// @author kongweiguang

//! `MarkdownView` extended commands (`DocumentCommand::Custom`) distributor: overwrites external
//! conflict resolution, SaveAs, workspace path/line number/outline synchronization, block type
//! conversion, focus/typist mode, table axis insertion and deletion/modification alignment, table
//! fragment merging, resource heading insertion, and persistence to disk of Mermaid SVG.

use std::path::PathBuf;

use gmark_config::SnippetScope;
use gmark_plugin_sdk::workspace_commands::{
    parse_jump_heading_anchor_command, parse_jump_line_command, parse_outline_jump_command,
    parse_path_deleted_command, parse_path_renamed_command,
};
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, NoticeLevel, PaneItemEvent};
use gmark_plugin_source::{
    SOURCE_COPY_COMMAND, SOURCE_CUT_COMMAND, SOURCE_PASTE_COMMAND, SOURCE_SELECT_ALL_COMMAND,
    parse_insert_snippet_command,
};
use gpui::{Context, Window};

use crate::blocks::{MarkdownSnippetProvider, clamp_utf8_boundary};
use crate::i18n::markdown_strings;
use crate::link_completion::parse_link_complete_command;
use crate::markdown::table::TableColumnAlignment;
use crate::view_state::{MarkdownTabIdentity, SharedMarkdownViewState};

use super::MarkdownView;
use super::io::MarkdownSaveMode;
use super::mode::MarkdownViewMode;

const TABLE_INSERT_MODAL_PREFIX: &str = "markdown:table_insert:";
const TABLE_INSERT_EXEC_PREFIX: &str = "markdown:insert_table:";
const RESOURCE_TITLE_MODAL_PREFIX: &str = "markdown:resource_title:";
const RESOURCE_INSERT_EXEC_PREFIX: &str = "markdown:insert_resource_with_title:";
const DROPPED_IMAGE_INSERT_PREFIX: &str = "markdown:insert_dropped_image:";
const SET_BLOCK_PREFIX: &str = "markdown:set_block:";
const SAVE_AS_PATH_PREFIX: &str = "document:save_as_path:";
const EXPORT_MERMAID_SVG_PREFIX: &str = "document:export_mermaid_svg:";
const MARKDOWN_MERMAID_SVG_PREFIX: &str = "markdown:mermaid_export_svg:";
const WORKSPACE_OUTLINE_JUMP_PREFIX: &str = "workspace:outline_jump:";

impl MarkdownView {
    /// Analyze the target of the double-prefix outline jump between `outline:jump:<line>:<id>` and `workspace:outline_jump:<line>[:<id>]|<id>`.
    fn resolve_outline_jump_target(
        &self,
        custom: &str,
        cx: &Context<Self>,
    ) -> Option<(usize, Option<String>)> {
        let wrapped = DocumentCommand::Custom(custom.to_owned());
        if let Some(target) = parse_outline_jump_command(&wrapped) {
            return Some((target.source_line, Some(target.entry_id.to_string())));
        }
        let rest = custom.strip_prefix(WORKSPACE_OUTLINE_JUMP_PREFIX)?.trim();
        if rest.is_empty() {
            return None;
        }
        if let Some((line_str, id_str)) = rest.split_once(':')
            && let Ok(line) = line_str.trim().parse::<usize>()
        {
            let entry_id = (!id_str.trim().is_empty()).then(|| id_str.trim().to_owned());
            return Some((line, entry_id));
        }
        if let Ok(line) = rest.parse::<usize>() {
            return Some((line, None));
        }
        self.outline_contribution(cx)
            .entries
            .into_iter()
            .find(|entry| entry.id.as_ref() == rest || entry.title.as_ref() == rest)
            .map(|entry| (entry.source_line, Some(entry.id.to_string())))
    }

    /// Distribute all `DocumentCommand::Custom` protocol commands to ensure no interruption in communication with `Workbench` / native menu / overlay pop-ups.
    pub(super) fn dispatch_custom_command(
        &mut self,
        custom: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if matches!(
            custom,
            SOURCE_COPY_COMMAND
                | SOURCE_CUT_COMMAND
                | SOURCE_PASTE_COMMAND
                | SOURCE_SELECT_ALL_COMMAND
        ) {
            return self.source_surface.update(cx, |source, cx| {
                source.dispatch_document_command(
                    DocumentCommand::Custom(custom.to_owned()),
                    window,
                    cx,
                )
            });
        }
        if let Some(qualified_id) = parse_insert_snippet_command(custom) {
            return self.dispatch_insert_snippet_command(custom, qualified_id, window, cx);
        }
        let wrapped = DocumentCommand::Custom(custom.to_owned());
        if let Some((source_line, entry_id)) = self.resolve_outline_jump_target(custom, cx) {
            self.jump_to_source_line(source_line.saturating_sub(1), entry_id, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(line_one_based) = parse_jump_line_command(&wrapped) {
            self.jump_to_source_line(line_one_based.saturating_sub(1), None, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(anchor) = parse_jump_heading_anchor_command(&wrapped) {
            if !self.jump_to_heading_anchor(anchor, cx) {
                let ui = markdown_strings(cx);
                let decoded = gmark_markdown::percent_decode_link_component(anchor);
                self.emit_notice_deferred(
                    NoticeLevel::Warning,
                    format!("{}#{decoded}", ui.link_target_missing_prefix),
                    window,
                    cx,
                );
            }
            return CommandDispatchResult::Handled;
        }
        if let Some((_old_path, new_path)) = parse_path_renamed_command(&wrapped) {
            self.file_path = Some(new_path.clone());
            let _ = self.source_surface.update(cx, |source, cx| {
                source.dispatch_document_command(wrapped.clone(), window, cx)
            });
            if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
                let _ = shared.rekey_tab(
                    self.tab_state_id,
                    MarkdownTabIdentity::saved(&new_path, self.tab_state_id),
                );
            }
            let title = self.localized_title(cx);
            self.emit_pane_event(
                PaneItemEvent::TitleChanged {
                    item_id: self.item_id,
                    title,
                },
                window,
                cx,
            );
            self.bump_accessibility_revision();
            cx.notify();
            return CommandDispatchResult::Handled;
        }
        if let Some(_deleted_path) = parse_path_deleted_command(&wrapped) {
            self.has_external_conflict = true;
            self.external_conflict_reason =
                Some(gmark_document_runtime::ExternalConflictReason::DiskDeleted);
            let ui = markdown_strings(cx);
            self.emit_notice_deferred(NoticeLevel::Warning, ui.file_deleted_notice, window, cx);
            self.bump_accessibility_revision();
            cx.notify();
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

        if let Some(result) = self.dispatch_document_protocol_custom(custom, window, cx) {
            return result;
        }
        if let Some(result) = self.dispatch_table_and_overlay_custom(custom, window, cx) {
            return result;
        }
        if let Some(result) = self.dispatch_context_menu_custom(custom, window, cx) {
            return result;
        }
        if let Some(tag) = custom.strip_prefix(SET_BLOCK_PREFIX) {
            return if self.set_active_block_kind_by_tag(tag, cx) {
                self.emit_dirty_changed(window, cx);
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            };
        }
        if custom == "markdown:toggle_focus_mode" {
            self.focus_mode = !self.focus_mode;
            let ui = markdown_strings(cx);
            let msg = if self.focus_mode {
                ui.focus_mode_enabled
            } else {
                ui.focus_mode_disabled
            };
            self.emit_notice_deferred(NoticeLevel::Info, msg, window, cx);
            self.bump_accessibility_revision();
            cx.notify();
            return CommandDispatchResult::Handled;
        }
        if custom == "markdown:toggle_typewriter_mode" {
            self.typewriter_mode = !self.typewriter_mode;
            if self.typewriter_mode {
                self.request_typewriter_scroll();
            } else {
                self.pending_typewriter_scroll = false;
            }
            let ui = markdown_strings(cx);
            let msg = if self.typewriter_mode {
                ui.typewriter_mode_enabled
            } else {
                ui.typewriter_mode_disabled
            };
            self.emit_notice_deferred(NoticeLevel::Info, msg, window, cx);
            self.bump_accessibility_revision();
            cx.notify();
            return CommandDispatchResult::Handled;
        }

        CommandDispatchResult::Unsupported(format!("unknown markdown custom command: {custom}"))
    }

    /// Unify the `source:insert_snippet:*` / `typst:insert_snippet:*` commands sent from the routing command panel.
    fn dispatch_insert_snippet_command(
        &mut self,
        custom: &str,
        qualified_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        match self.view_mode {
            MarkdownViewMode::Source | MarkdownViewMode::Split => {
                self.source_surface.update(cx, |source, cx| {
                    source.dispatch_document_command(
                        DocumentCommand::Custom(custom.to_owned()),
                        window,
                        cx,
                    )
                })
            }
            MarkdownViewMode::Preview => CommandDispatchResult::Unsupported(format!(
                "cannot insert snippet '{qualified_id}' in preview mode"
            )),
            MarkdownViewMode::Live => {
                if self.is_rendered_read_only() {
                    return CommandDispatchResult::Unsupported(format!(
                        "cannot insert snippet '{qualified_id}' in read-only mode"
                    ));
                }
                let Some(entry) = MarkdownSnippetProvider::find_markdown_entry(qualified_id, cx)
                else {
                    let msg = format!("markdown plugin could not find snippet '{qualified_id}'");
                    self.emit_notice_deferred(NoticeLevel::Warning, msg.clone(), window, cx);
                    return CommandDispatchResult::Unsupported(msg);
                };
                if !entry.matches_scope(SnippetScope::Markdown, None) {
                    let msg = format!("snippet '{qualified_id}' does not match Markdown scope");
                    self.emit_notice_deferred(NoticeLevel::Warning, msg.clone(), window, cx);
                    return CommandDispatchResult::Unsupported(msg);
                }
                let Some(block) = self.active_editable_block(cx) else {
                    return CommandDispatchResult::Ignored;
                };
                let trigger_range = {
                    let blk = block.read(cx);
                    let display = blk.display_text();
                    let start = clamp_utf8_boundary(display, blk.selected_range.start);
                    let end = clamp_utf8_boundary(display, blk.selected_range.end);
                    start.min(end)..start.max(end)
                };
                match self.execute_slash_snippet_checked(
                    block.entity_id(),
                    &block,
                    &entry,
                    trigger_range,
                    cx,
                ) {
                    Ok(()) => {
                        self.emit_dirty_changed(window, cx);
                        CommandDispatchResult::Handled
                    }
                    Err(msg) => {
                        self.emit_notice_deferred(NoticeLevel::Error, msg.clone(), window, cx);
                        CommandDispatchResult::Unsupported(msg)
                    }
                }
            }
        }
    }

    fn dispatch_document_protocol_custom(
        &mut self,
        custom: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CommandDispatchResult> {
        let ui = markdown_strings(cx);
        if custom == "document:reload_from_disk" {
            return Some(match self.reload_from_disk(cx) {
                Ok(()) => {
                    self.emit_dirty_changed(window, cx);
                    self.emit_notice_deferred(NoticeLevel::Info, ui.reload_success, window, cx);
                    CommandDispatchResult::Handled
                }
                Err(error) => {
                    self.emit_notice_deferred(NoticeLevel::Error, error.to_string(), window, cx);
                    CommandDispatchResult::Ignored
                }
            });
        }
        if custom == "document:overwrite_disk" {
            let Some(target) = self.file_path.clone() else {
                self.emit_notice_deferred(
                    NoticeLevel::Warning,
                    ui.save_untitled_needs_path,
                    window,
                    cx,
                );
                return Some(CommandDispatchResult::Ignored);
            };
            return Some(
                match self.execute_save_with_mode(
                    &target,
                    false,
                    MarkdownSaveMode::ForceOverwrite,
                    cx,
                ) {
                    Ok(()) => {
                        self.emit_dirty_changed(window, cx);
                        self.emit_notice_deferred(
                            NoticeLevel::Info,
                            format!("{}{}", ui.save_success_prefix, target.display()),
                            window,
                            cx,
                        );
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
                },
            );
        }
        if custom == "document:keep_original_encoding" {
            self.unlock_encoding_keep_original(cx);
            return Some(CommandDispatchResult::Handled);
        }
        if custom == "document:convert_encoding_utf8" || custom == "markdown:convert_utf8" {
            return Some(match self.unlock_encoding_convert_to_utf8(cx) {
                Ok(()) => {
                    self.emit_dirty_changed(window, cx);
                    self.emit_notice_deferred(
                        NoticeLevel::Info,
                        ui.encoding_converted_status,
                        window,
                        cx,
                    );
                    CommandDispatchResult::Handled
                }
                Err(error) => {
                    self.emit_notice_deferred(NoticeLevel::Error, error.to_string(), window, cx);
                    CommandDispatchResult::Ignored
                }
            });
        }
        if let Some(raw_path) = custom.strip_prefix(SAVE_AS_PATH_PREFIX) {
            let trimmed = raw_path.trim();
            if trimmed.is_empty() {
                return Some(CommandDispatchResult::Ignored);
            }
            let target = PathBuf::from(trimmed);
            return Some(
                match self.execute_save_with_mode(&target, false, MarkdownSaveMode::SaveAs, cx) {
                    Ok(()) => {
                        self.emit_dirty_changed(window, cx);
                        let title = self.localized_title(cx);
                        self.emit_pane_event(
                            PaneItemEvent::TitleChanged {
                                item_id: self.item_id,
                                title,
                            },
                            window,
                            cx,
                        );
                        self.emit_notice_deferred(
                            NoticeLevel::Info,
                            format!("{}{}", ui.save_success_prefix, target.display()),
                            window,
                            cx,
                        );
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
                },
            );
        }
        if let Some(raw_path) = custom
            .strip_prefix(EXPORT_MERMAID_SVG_PREFIX)
            .or_else(|| custom.strip_prefix(MARKDOWN_MERMAID_SVG_PREFIX))
        {
            let target = PathBuf::from(raw_path.trim());
            return Some(match self.write_last_mermaid_svg_to_path(&target) {
                Ok(()) => {
                    self.emit_notice_deferred(
                        NoticeLevel::Info,
                        format!("{}{}", ui.mermaid_export_saved_prefix, target.display()),
                        window,
                        cx,
                    );
                    CommandDispatchResult::Handled
                }
                Err(error) => {
                    self.emit_notice_deferred(
                        NoticeLevel::Error,
                        format!("{}{error}", ui.mermaid_export_failed_prefix),
                        window,
                        cx,
                    );
                    CommandDispatchResult::Ignored
                }
            });
        }
        None
    }

    fn dispatch_table_and_overlay_custom(
        &mut self,
        custom: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CommandDispatchResult> {
        if let Some(dims) = custom.strip_prefix(TABLE_INSERT_MODAL_PREFIX) {
            let (rows, cols) = parse_table_dimensions(dims).unwrap_or((3, 3));
            self.request_table_insert_overlay(rows, cols, window, cx);
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(dims) = custom.strip_prefix(TABLE_INSERT_EXEC_PREFIX) {
            let (rows, cols) = parse_table_dimensions(dims).unwrap_or((3, 3));
            return Some(if self.insert_gfm_table(rows, cols, cx) {
                self.emit_dirty_changed(window, cx);
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            });
        }
        if custom == "markdown:table_merge" {
            let ui = markdown_strings(cx);
            self.request_table_fragment_merge_overlay(2, ui.table_merge_summary, window, cx);
            return Some(CommandDispatchResult::Handled);
        }
        if custom == "markdown:merge_table_fragments" {
            return Some(if self.merge_adjacent_table_fragments(cx) {
                self.emit_dirty_changed(window, cx);
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            });
        }
        if let Some(title) = custom.strip_prefix(RESOURCE_INSERT_EXEC_PREFIX) {
            return Some(if self.insert_resource_with_title(title, cx) {
                self.emit_dirty_changed(window, cx);
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            });
        }
        if let Some(raw_path) = custom.strip_prefix(DROPPED_IMAGE_INSERT_PREFIX) {
            let trimmed = raw_path.trim();
            if trimmed.is_empty() {
                return Some(CommandDispatchResult::Ignored);
            }
            let image_path = PathBuf::from(trimmed);
            return Some(if self.insert_dropped_image(&image_path, cx) {
                self.emit_dirty_changed(window, cx);
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            });
        }
        if custom == "markdown:diagram_overlay" {
            let ui = markdown_strings(cx);
            self.request_diagram_overlay(ui.mermaid_diagram_title, "mermaid", window, cx);
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(path_str) = custom.strip_prefix(RESOURCE_TITLE_MODAL_PREFIX) {
            let ui = markdown_strings(cx);
            let path = PathBuf::from(path_str);
            let default_title = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| ui.resource_default_label.to_owned());
            self.request_resource_title_overlay(&path, default_title, window, cx);
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(rest) = custom.strip_prefix("markdown:table_row:") {
            let applied = if let Some(idx) = rest
                .strip_prefix("insert_above:")
                .and_then(|v| v.parse::<usize>().ok())
            {
                self.insert_table_row_above(idx, cx)
            } else if let Some(idx) = rest
                .strip_prefix("insert_below:")
                .and_then(|v| v.parse::<usize>().ok())
            {
                self.insert_table_row_below(idx, cx)
            } else {
                let idx = rest
                    .strip_prefix("delete:")
                    .and_then(|v| v.parse::<usize>().ok())?;
                self.delete_table_row(idx, cx)
            };
            if applied {
                self.emit_dirty_changed(window, cx);
            }
            return Some(if applied {
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            });
        }
        if let Some(rest) = custom.strip_prefix("markdown:table_col:") {
            let applied = if let Some(idx) = rest
                .strip_prefix("insert_left:")
                .and_then(|v| v.parse::<usize>().ok())
            {
                self.insert_table_column_left(idx, cx)
            } else if let Some(idx) = rest
                .strip_prefix("insert_right:")
                .and_then(|v| v.parse::<usize>().ok())
            {
                self.insert_table_column_right(idx, cx)
            } else if let Some(idx) = rest
                .strip_prefix("delete:")
                .and_then(|v| v.parse::<usize>().ok())
            {
                self.delete_table_column(idx, cx)
            } else if let Some(idx) = rest
                .strip_prefix("align_left:")
                .and_then(|v| v.parse::<usize>().ok())
            {
                self.align_table_column(idx, TableColumnAlignment::Left, cx)
            } else if let Some(idx) = rest
                .strip_prefix("align_center:")
                .and_then(|v| v.parse::<usize>().ok())
            {
                self.align_table_column(idx, TableColumnAlignment::Center, cx)
            } else {
                let idx = rest
                    .strip_prefix("align_right:")
                    .and_then(|v| v.parse::<usize>().ok())?;
                self.align_table_column(idx, TableColumnAlignment::Right, cx)
            };
            if applied {
                self.emit_dirty_changed(window, cx);
            }
            return Some(if applied {
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            });
        }
        None
    }
}

fn parse_table_dimensions(raw: &str) -> Option<(usize, usize)> {
    let (rows_str, cols_str) = raw.split_once('x')?;
    let rows = rows_str.trim().parse::<usize>().ok()?;
    let cols = cols_str.trim().parse::<usize>().ok()?;
    Some((rows.clamp(1, 20), cols.clamp(1, 20)))
}
