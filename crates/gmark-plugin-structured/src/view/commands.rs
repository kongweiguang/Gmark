// @author kongweiguang

//! Command dispatch, detach guards, outline/line jumping, and capability computation for
//! [`StructuredSurfaceView`].

use gmark_document_core::DocumentCapabilities;
use gmark_plugin_sdk::workspace_commands::{
    OutlineJumpTarget, build_jump_line_command, parse_jump_line_command,
    parse_outline_jump_command, parse_path_deleted_command, parse_path_renamed_command,
};
use gmark_plugin_sdk::{CommandDispatchResult, DetachGuard, DocumentCommand};
use gpui::{App, Context, Focusable as _, ScrollStrategy, SharedString, Window};

use crate::tabular::TabularCellCoord;

use super::{StructuredDomain, StructuredSurfaceView, StructuredViewMode};

const WORKSPACE_OUTLINE_JUMP_PREFIX: &str = "workspace:outline_jump:";

impl StructuredSurfaceView {
    /// Strict detach guard checking embedded `SourceSurfaceView` (`saving || reloading || ime`)
    /// plus all structured `TextInput` entities (filter, JSON value edit, table cell edit, JSONL edit).
    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        let source_guard = self.source_surface.read(cx).can_detach(cx);
        if !source_guard.is_allowed() {
            return source_guard;
        }
        if self.domain.has_active_ime_composition(cx) {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// Computes live capabilities combining structured capabilities with read-only `Preview` and encoding gates.
    #[must_use]
    pub fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        let mut caps = DocumentCapabilities::structured();
        let src_caps = self.source_surface.read(cx).capabilities();
        caps.supports_folding = src_caps.supports_folding;
        caps.supports_formatting = src_caps.supports_formatting;
        if src_caps.read_only_forced || !src_caps.editable {
            caps.editable = false;
            caps.replaceable = false;
            caps.supports_formatting = false;
            caps.read_only_forced = true;
        } else if self.mode.is_read_only_projection() {
            caps.editable = false;
            caps.replaceable = false;
            caps.supports_formatting = false;
        }
        caps
    }

    /// Routes semantic `DocumentCommand` values delivered by `Workbench`.
    ///
    /// In read-only `Preview` mode, all write commands (`Undo`, `Redo`, `Replace`, `Format*`,
    /// `NormalizeLineEndings`, `InsertResource`) are intercepted with `Ignored`, while navigation,
    /// search, sort, filter, copy, selection export, and outline jumps remain fully enabled.
    pub fn dispatch_document_command(
        &mut self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if self.mode.is_read_only_projection() && is_write_command(&cmd) {
            return CommandDispatchResult::Ignored;
        }
        match cmd {
            DocumentCommand::ToggleViewMode => {
                self.set_view_mode(self.mode.next_cycle(), cx);
                self.focus_active_mode_surface(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(ref mode_str) => {
                if let Some(target) = StructuredViewMode::from_mode_str(mode_str) {
                    self.set_view_mode(target, cx);
                    self.focus_active_mode_surface(window, cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "structured plugin does not support view mode '{mode_str}'"
                    ))
                }
            }
            DocumentCommand::ShowStructureView => {
                self.set_view_mode(StructuredViewMode::Live, cx);
                self.focus_active_mode_surface(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ShowStructuredInspector => {
                self.toggle_inspector(cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FocusStructuredFilter => {
                if self.mode == StructuredViewMode::Source {
                    self.set_view_mode(StructuredViewMode::Live, cx);
                }
                self.focus_filter_input(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FocusStructuredColumns => {
                if self.mode == StructuredViewMode::Source {
                    self.set_view_mode(StructuredViewMode::Live, cx);
                }
                if let StructuredDomain::Tabular(tabular) = &mut self.domain {
                    let target = tabular.selected_cell.unwrap_or(TabularCellCoord {
                        record: Some(0),
                        column: 0,
                    });
                    tabular.selected_cell = Some(target);
                    tabular.model.ensure_column_visible(target.column);
                }
                self.focus_filter_input(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Find if self.mode.is_full_structured() => {
                self.focus_filter_input(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindNext if self.mode.is_full_structured() => {
                match &mut self.domain {
                    StructuredDomain::JsonGraph(g) => g.find_next(),
                    StructuredDomain::Tabular(t) => t.find_next(),
                    StructuredDomain::JsonLines(j) => j.find_next(),
                }
                cx.notify();
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindPrevious if self.mode.is_full_structured() => {
                match &mut self.domain {
                    StructuredDomain::JsonGraph(g) => g.find_previous(),
                    StructuredDomain::Tabular(t) => t.find_previous(),
                    StructuredDomain::JsonLines(j) => j.find_previous(),
                }
                cx.notify();
                CommandDispatchResult::Handled
            }
            DocumentCommand::Undo | DocumentCommand::Redo => {
                self.cancel_any_active_edit();
                let res = self.source_surface.update(cx, |source, cx| {
                    source.dispatch_document_command(cmd, window, cx)
                });
                self.rebuild_projection(cx);
                if self.mode.is_full_structured() {
                    window.focus(&self.focus_handle, cx);
                }
                cx.notify();
                res
            }
            DocumentCommand::ToggleSoftWrap
                if !matches!(
                    self.mode,
                    StructuredViewMode::Source | StructuredViewMode::Split
                ) =>
            {
                CommandDispatchResult::Unsupported(
                    "soft wrap toggle requires source or split view".to_owned(),
                )
            }
            DocumentCommand::SetSourceLanguage(_) => CommandDispatchResult::Unsupported(
                "source language override is not supported for structured documents".to_owned(),
            ),
            DocumentCommand::Custom(ref _raw) => self.dispatch_custom_command(cmd, window, cx),
            other => {
                let res = self.source_surface.update(cx, |source, cx| {
                    source.dispatch_document_command(other, window, cx)
                });
                self.ensure_projection_current(cx);
                res
            }
        }
    }

    fn dispatch_custom_command(
        &mut self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if let Some(target) = parse_structured_outline_jump(&cmd) {
            self.jump_to_outline_target(target, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(one_based_line) = parse_jump_line_command(&cmd) {
            self.jump_to_workspace_line(one_based_line, window, cx);
            return CommandDispatchResult::Handled;
        }
        if let DocumentCommand::Custom(raw) = &cmd
            && let Some(result) = self.try_dispatch_context_menu_command(raw, window, cx)
        {
            return result;
        }
        let is_workspace_or_doc_sync = parse_path_renamed_command(&cmd).is_some()
            || parse_path_deleted_command(&cmd).is_some()
            || matches!(
                &cmd,
                DocumentCommand::Custom(raw)
                    if raw.starts_with("document:save_as_path:")
                        || raw == "document:reload_from_disk"
                        || raw == "document:overwrite_disk"
                        || raw == "document:convert_encoding_utf8"
                        || raw == "document:keep_original_encoding"
            );
        let res = self.source_surface.update(cx, |source, cx| {
            source.dispatch_document_command(cmd, window, cx)
        });
        if is_workspace_or_doc_sync {
            self.rebuild_projection(cx);
            cx.notify();
        } else {
            self.ensure_projection_current(cx);
        }
        res
    }

    fn jump_to_outline_target(&mut self, target: OutlineJumpTarget, cx: &mut Context<Self>) {
        self.source_surface.update(cx, |source, cx| {
            source.navigate_to_line_and_column(target.source_line, 0, cx);
        });
        match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => {
                let node_pos = graph
                    .nodes()
                    .iter()
                    .position(|n| n.id.as_str() == target.entry_id.as_ref());
                if let Some(node_idx) = node_pos {
                    let id = graph.nodes()[node_idx].id.clone();
                    graph.selected_item = Some(id);
                    graph.reveal_node(node_idx);
                }
            }
            StructuredDomain::Tabular(tabular) => {
                if let Some(col_str) = target.entry_id.as_ref().strip_prefix("col-")
                    && let Ok(col) = col_str.parse::<usize>()
                    && col < tabular.model.column_count()
                {
                    let record = tabular
                        .selected_cell
                        .and_then(|c| c.record)
                        .or_else(|| (tabular.model.total_record_count() > 0).then_some(0));
                    tabular.selected_cell = Some(TabularCellCoord {
                        record,
                        column: col,
                    });
                    tabular.model.ensure_column_visible(col);
                }
            }
            StructuredDomain::JsonLines(jsonl) => {
                let target_idx = target
                    .entry_id
                    .as_ref()
                    .strip_prefix("jsonl-")
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|&idx| idx < jsonl.records().len())
                    .or_else(|| {
                        let one_based = target.source_line.saturating_add(1);
                        jsonl
                            .records()
                            .iter()
                            .position(|r| r.line_number == one_based)
                    });
                if let Some(idx) = target_idx {
                    jsonl.selected_record = Some(idx);
                    if let Some(display_row) = jsonl.display_row_for_record(idx) {
                        jsonl
                            .scroll_handle
                            .scroll_to_item(display_row, ScrollStrategy::Center);
                    }
                }
            }
        }
        cx.notify();
    }

    fn jump_to_workspace_line(
        &mut self,
        one_based_line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let zero_based = one_based_line.saturating_sub(1);
        let _ = self.source_surface.update(cx, |source, cx| {
            source.dispatch_document_command(build_jump_line_command(one_based_line), window, cx)
        });
        let line_start_offset = self
            .source_surface
            .read(cx)
            .document()
            .line_range(zero_based as u64)
            .map(|r| r.start);
        match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => {
                if let Some(offset) = line_start_offset {
                    let hit = graph
                        .nodes()
                        .iter()
                        .enumerate()
                        .filter(|(_, n)| {
                            n.source.range.start <= offset && offset <= n.source.range.end
                        })
                        .min_by_key(|(_, n)| {
                            n.source.range.end.saturating_sub(n.source.range.start)
                        })
                        .map(|(idx, n)| (idx, n.id.clone()));
                    if let Some((idx, id)) = hit {
                        graph.selected_item = Some(id);
                        graph.reveal_node(idx);
                    }
                }
            }
            StructuredDomain::Tabular(tabular) => {
                let resolved =
                    line_start_offset
                        .and_then(|offset| tabular.model.record_for_byte_offset(offset))
                        .or_else(|| {
                            if tabular.model.has_headers && one_based_line <= 1 {
                                Some(None)
                            } else {
                                let idx = one_based_line
                                    .saturating_sub(if tabular.model.has_headers { 2 } else { 1 })
                                    as u64;
                                (idx < tabular.model.total_record_count()).then_some(Some(idx))
                            }
                        });
                if let Some(target_record) = resolved {
                    let col = tabular.selected_cell.map_or(0, |c| c.column);
                    tabular.selected_cell = Some(TabularCellCoord {
                        record: target_record,
                        column: col,
                    });
                    match target_record {
                        Some(record_idx) => {
                            if let Some(display_row) =
                                tabular.model.display_row_for_record(record_idx)
                            {
                                tabular
                                    .scroll_handle
                                    .scroll_to_item(display_row, ScrollStrategy::Center);
                            }
                        }
                        None => {
                            tabular.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
                        }
                    }
                }
            }
            StructuredDomain::JsonLines(jsonl) => {
                if let Some(idx) = jsonl
                    .records()
                    .iter()
                    .position(|r| r.line_number == one_based_line)
                {
                    jsonl.selected_record = Some(idx);
                    if let Some(display_row) = jsonl.display_row_for_record(idx) {
                        jsonl
                            .scroll_handle
                            .scroll_to_item(display_row, ScrollStrategy::Center);
                    }
                }
            }
        }
        cx.notify();
    }

    /// Moves keyboard focus into `source_surface` for `Source`/`Split` modes or back to the
    /// structured surface root focus handle for `Live`/`Preview` modes.
    fn focus_active_mode_surface(&self, window: &mut Window, cx: &mut Context<Self>) {
        let target = match self.mode {
            StructuredViewMode::Source | StructuredViewMode::Split => {
                self.source_surface.read(cx).focus_handle(cx)
            }
            StructuredViewMode::Live | StructuredViewMode::Preview => self.focus_handle(cx),
        };
        window.focus(&target, cx);
    }

    /// Focuses the active subdomain's filter `TextInput`.
    pub fn focus_filter_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match &self.domain {
            StructuredDomain::JsonGraph(g) => g.filter_input.read(cx).focus_handle(cx),
            StructuredDomain::Tabular(t) => t.filter_input.read(cx).focus_handle(cx),
            StructuredDomain::JsonLines(j) => j.filter_input.read(cx).focus_handle(cx),
        };
        window.focus(&handle, cx);
        cx.notify();
    }
}

fn is_write_command(cmd: &DocumentCommand) -> bool {
    matches!(
        cmd,
        DocumentCommand::Undo
            | DocumentCommand::Redo
            | DocumentCommand::Replace
            | DocumentCommand::FormatDocument
            | DocumentCommand::FormatSelection
            | DocumentCommand::NormalizeLineEndings(_)
            | DocumentCommand::InsertResource
    )
}

/// Parses both canonical workbench `"outline:jump:<line>:<id>"` and `"workspace:outline_jump:<payload>"`.
fn parse_structured_outline_jump(cmd: &DocumentCommand) -> Option<OutlineJumpTarget> {
    if let Some(target) = parse_outline_jump_command(cmd) {
        return Some(target);
    }
    let DocumentCommand::Custom(raw) = cmd else {
        return None;
    };
    let rest = raw.strip_prefix(WORKSPACE_OUTLINE_JUMP_PREFIX)?;
    if let Some((line_str, id_str)) = rest.split_once(':')
        && let Ok(source_line) = line_str.parse::<usize>()
    {
        return Some(OutlineJumpTarget {
            entry_id: SharedString::from(id_str.to_owned()),
            source_line,
        });
    }
    if let Ok(source_line) = rest.parse::<usize>() {
        return Some(OutlineJumpTarget {
            entry_id: SharedString::from(rest.to_owned()),
            source_line,
        });
    }
    Some(OutlineJumpTarget {
        entry_id: SharedString::from(rest.to_owned()),
        source_line: 0,
    })
}
