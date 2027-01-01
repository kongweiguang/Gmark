// @author kongweiguang

//! `MarkdownView` accessibility snapshot/action dispatch and strongly typed `WorkspaceSession` v1–v10 view-state serialization/restoration.

use gmark_config::{WorkspaceSessionPaneViewState, WorkspaceSessionSelection};
use gmark_ui::accessibility::{
    AccessibilityFoldTarget, MAX_EXPOSED_LINES, MAX_EXPOSED_TEXT_BYTES, PaneAccessibilityAction,
    PaneAccessibilitySnapshot,
};
use gpui::{App, Context, Entity, Window};

use crate::accessibility::{
    MarkdownAccessibilityContext, accessibility_math_command,
    build_markdown_accessibility_snapshot, focus_math_grid_cell, to_block_math_page,
};
use crate::blocks::Block;

use super::mode::{MarkdownNavigationEntry, clamp_split_ratio};
use super::shared_doc::SharedMarkdownDocument;
use super::{MarkdownView, MarkdownViewMode};

const MAX_SESSION_FOLDS: usize = 32;

/// Read Source accessibility source text under hard caps on line count and total bytes, preventing UIA polling from triggering full-document copies or unbounded allocation on overlong lines.
fn bounded_source_accessibility_text(document: &SharedMarkdownDocument) -> String {
    let line_count = document.line_count().min(MAX_EXPOSED_LINES as u64);
    if line_count == 0 {
        return String::new();
    }
    let Some(last_range) = document.line_range(line_count - 1) else {
        return String::new();
    };
    let mut end = last_range.end.min(MAX_EXPOSED_TEXT_BYTES as u64);
    while end > 0 {
        if let Some(mut text) = document.read_text_range(0..end) {
            if end < last_range.end
                && let Some(newline) = text.rfind('\n')
            {
                // When the byte budget truncates mid-line, drop the incomplete trailing line so accessibility line numbers stay consistent with the original text;
                // overlong single lines keep their bounded prefix, with uniform UTF-8-safe elision by `bounded()`.
                text.truncate(newline);
            }
            return text;
        }
        end = end.saturating_sub(1);
    }
    String::new()
}
const MAX_SESSION_HISTORY: usize = 32;

impl MarkdownView {
    /// Produce a bounded pane snapshot for the platform accessibility bridge (reflecting the current mode, folding, and active formula session).
    #[must_use]
    pub fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        let (line, col) = self.cursor_line_and_column();
        // Only Source mode reads the source within bounded ranges; Live/Preview/Split no longer copy the full text on every accessibility snapshot.
        let raw_source = (self.view_mode == MarkdownViewMode::Source)
            .then(|| bounded_source_accessibility_text(&self.document));
        let active_block: Option<Entity<Block>> = self
            .active_block_id
            .and_then(|id| self.tree.block_entity_by_id(id));
        build_markdown_accessibility_snapshot(
            MarkdownAccessibilityContext {
                title: self.title().to_string(),
                mode: self.view_mode,
                dirty: self.is_dirty(),
                status: self
                    .status_message
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| self.view_mode.status_label().to_owned()),
                error: self.error.as_ref().map(ToString::to_string),
                busy: self.saving || self.reloading,
                search_visible: self.find_state.visible,
                navigation_visible: self.go_to_visible,
                caret: Some((line.saturating_sub(1) as u64, col.saturating_sub(1))),
                raw_source_text: raw_source.as_deref(),
                tree: &self.tree,
                active_block: active_block.as_ref(),
                collapsed_headings: &self.view_state.collapsed_headings,
                collapsed_callouts: &self.view_state.collapsed_callouts,
            },
            cx,
        )
    }

    /// Consume semantic actions from the platform accessibility bridge (including save, find, jump, fold toggling, and 2D formula panel actions).
    pub fn dispatch_accessibility_action(
        &mut self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            PaneAccessibilityAction::ActivateSave => {
                self.handle_save_command(window, cx);
                true
            }
            PaneAccessibilityAction::ActivateFind => {
                self.open_find(false, window, cx);
                true
            }
            PaneAccessibilityAction::ActivateGoToLine => {
                self.open_go_to_line(window, cx);
                true
            }
            PaneAccessibilityAction::ActivateError => {
                if self.encoding_read_only_locked {
                    let _ = self.unlock_encoding_convert_to_utf8(cx);
                    return true;
                }
                self.error.is_some()
            }
            PaneAccessibilityAction::ToggleFold {
                target,
                source_line,
            } => {
                if let Some(AccessibilityFoldTarget::Rendered { key, heading }) = target {
                    self.toggle_rendered_collapse(&key, heading, cx);
                    self.emit_accessibility_changed_deferred(window, cx);
                    return true;
                }
                let fold_target = self
                    .accessibility_snapshot(cx)
                    .folds
                    .into_iter()
                    .find(|fold| fold.start_line == source_line as u64)
                    .and_then(|fold| fold.target);
                if let Some(AccessibilityFoldTarget::Rendered { key, heading }) = fold_target {
                    self.toggle_rendered_collapse(&key, heading, cx);
                    self.emit_accessibility_changed_deferred(window, cx);
                    return true;
                }
                false
            }
            PaneAccessibilityAction::FocusMathInput => {
                let Some(block) = self.active_math_block(cx) else {
                    return false;
                };
                block.update(cx, |blk, cx| {
                    blk.ensure_math_structure_focus_handle(cx).focus(window, cx);
                });
                true
            }
            PaneAccessibilityAction::SelectMathPage(page) => {
                let Some(block) = self.active_math_block(cx) else {
                    return false;
                };
                let target_page = to_block_math_page(page);
                block.update(cx, |blk, cx| {
                    blk.math_state_mut().palette_page = target_page;
                    cx.notify();
                });
                self.bump_accessibility_revision();
                self.emit_accessibility_changed_deferred(window, cx);
                true
            }
            PaneAccessibilityAction::TriggerMathControl(index) => {
                let key = self.accessibility_snapshot(cx).math.and_then(|math| {
                    let page = math.page;
                    math.controls
                        .into_iter()
                        .filter(move |ctrl| ctrl.page == page)
                        .nth(index)
                        .map(|ctrl| ctrl.key)
                });
                let Some(key) = key else {
                    return false;
                };
                let Some(command) = accessibility_math_command(&key) else {
                    return false;
                };
                let Some(block) = self.active_math_block(cx) else {
                    return false;
                };
                let applied = block.update(cx, |blk, cx| {
                    blk.math_state_mut().edit_session.is_some()
                        && blk.execute_math_palette_command(command, cx)
                });
                if applied {
                    self.commit_tree_to_shared_document(cx);
                    self.emit_accessibility_changed_deferred(window, cx);
                }
                applied
            }
            PaneAccessibilityAction::FocusMathGridCell { row, column } => {
                let Some(block) = self.active_math_block(cx) else {
                    return false;
                };
                let moved = block.update(cx, |blk, cx| {
                    let ok = focus_math_grid_cell(blk, row, column);
                    if ok {
                        cx.notify();
                    }
                    ok
                });
                if moved {
                    self.bump_accessibility_revision();
                    self.emit_accessibility_changed_deferred(window, cx);
                }
                moved
            }
            PaneAccessibilityAction::ReplaceMathSlotText(value) => {
                let Some(block) = self.active_math_block(cx) else {
                    return false;
                };
                let applied = block.update(cx, |blk, cx| {
                    blk.math_state_mut().edit_session.is_some()
                        && blk.execute_math_palette_command(
                            gmark_math_edit::MathEditCommand::InsertText(value),
                            cx,
                        )
                });
                if applied {
                    self.commit_tree_to_shared_document(cx);
                    self.emit_accessibility_changed_deferred(window, cx);
                }
                applied
            }
            PaneAccessibilityAction::SetMathSlotSelection { .. } => {
                self.active_math_block(cx).is_some()
            }
        }
    }

    /// Serialize strongly typed view state 100% compatible with `WorkspaceSession` v1–v10.
    #[must_use]
    pub fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        let selection = WorkspaceSessionSelection::from_source_selection(self.document.selection());
        let reading_anchor = self.serialize_reading_anchor(cx);
        let offset = self.rendered_scroll_handle.offset();
        let scroll_x = Some(f32::from(offset.x));
        let scroll_y = Some(f32::from(offset.y));

        let mut markdown_folds = Vec::new();
        for (key, collapsed) in &self.view_state.collapsed_headings {
            if *collapsed && markdown_folds.len() < MAX_SESSION_FOLDS {
                markdown_folds.push(serde_json::json!({
                    "kind": "heading",
                    "key": key,
                    "collapsed": true,
                }));
            }
        }
        for (key, collapsed) in &self.view_state.collapsed_callouts {
            if *collapsed && markdown_folds.len() < MAX_SESSION_FOLDS {
                markdown_folds.push(serde_json::json!({
                    "kind": "callout",
                    "key": key,
                    "collapsed": true,
                }));
            }
        }

        let table_layout = if self.view_state.table_column_widths.is_empty() {
            None
        } else {
            serde_json::to_value(&self.view_state.table_column_widths).ok()
        };

        let back = self
            .back_history
            .iter()
            .rev()
            .take(MAX_SESSION_HISTORY)
            .rev()
            .filter_map(|entry| serde_json::to_value(entry).ok())
            .collect();
        let forward = self
            .forward_history
            .iter()
            .rev()
            .take(MAX_SESSION_HISTORY)
            .rev()
            .filter_map(|entry| serde_json::to_value(entry).ok())
            .collect();

        WorkspaceSessionPaneViewState {
            selection: Some(selection),
            scroll_x,
            scroll_y,
            view_mode: Some(self.view_mode.as_session_str().to_owned()),
            split_ratio: Some(self.split_ratio),
            markdown_fold: None,
            markdown_folds,
            table_layout,
            forward,
            back,
            reading_anchor,
        }
    }

    /// Fully restore view mode, split ratio, selection, scrolling, folding, column widths, and navigation history from `WorkspaceSessionPaneViewState` (v1–v10).
    pub fn restore_view_state(
        &mut self,
        state: &WorkspaceSessionPaneViewState,
        cx: &mut Context<Self>,
    ) {
        if let Some(mode_str) = state.view_mode.as_deref()
            && let Some(mode) = MarkdownViewMode::from_mode_str(mode_str)
        {
            self.view_mode = mode;
        }
        if let Some(ratio) = state.split_ratio {
            self.split_ratio = clamp_split_ratio(ratio);
            let ratio_clamped = self.split_ratio;
            self.split_host
                .update(cx, |host, cx| host.set_ratio(ratio_clamped, cx));
        }
        if let Some(selection) = &state.selection {
            let len = self.document.len().min(usize::MAX as u64) as usize;
            let start = selection.start.min(len);
            let end = selection.end.min(len).max(start);
            let restored = selection.source_selection_for_range(start..end);
            let _ = self.document.set_selection(restored);
            self.active_source_line = self
                .document
                .line_for_offset(restored.head.byte_offset)
                .unwrap_or(0) as usize;
        }
        self.view_state.collapsed_headings.clear();
        self.view_state.collapsed_callouts.clear();
        for fold in state
            .markdown_folds
            .iter()
            .chain(state.markdown_fold.iter())
        {
            if let (Some(kind), Some(key), Some(collapsed)) = (
                fold.get("kind").and_then(serde_json::Value::as_str),
                fold.get("key").and_then(serde_json::Value::as_str),
                fold.get("collapsed").and_then(serde_json::Value::as_bool),
            ) {
                match kind {
                    "heading" => {
                        self.view_state
                            .collapsed_headings
                            .insert(key.to_owned(), collapsed);
                    }
                    "callout" => {
                        self.view_state
                            .collapsed_callouts
                            .insert(key.to_owned(), collapsed);
                    }
                    _ => {}
                }
            }
        }

        if let Some(layout_val) = &state.table_layout
            && let Ok(widths) = serde_json::from_value::<std::collections::HashMap<String, Vec<f32>>>(
                layout_val.clone(),
            )
        {
            self.view_state.table_column_widths = widths;
        }

        self.back_history = state
            .back
            .iter()
            .filter_map(|value| {
                serde_json::from_value::<MarkdownNavigationEntry>(value.clone()).ok()
            })
            .collect();
        self.forward_history = state
            .forward
            .iter()
            .filter_map(|value| {
                serde_json::from_value::<MarkdownNavigationEntry>(value.clone()).ok()
            })
            .collect();

        let read_only = self.is_rendered_read_only();
        self.set_all_blocks_read_only(read_only, cx);
        self.apply_presentation_state_to_blocks(cx);
        // Folding, column widths, and selection are readied first; the reading anchor or legacy session pixel fallback is applied after the first real layout pass.
        self.apply_restored_reading_state(state, cx);
        self.bump_accessibility_revision();
        cx.notify();
    }

    fn active_math_block(&self, cx: &App) -> Option<Entity<Block>> {
        if let Some(id) = self.active_block_id
            && let Some(block) = self.tree.block_entity_by_id(id)
            && block
                .read(cx)
                .math_state()
                .is_some_and(|math| math.edit_session.is_some())
        {
            return Some(block);
        }
        self.tree
            .visible_blocks()
            .iter()
            .find(|visible| {
                visible
                    .entity
                    .read(cx)
                    .math_state()
                    .is_some_and(|math| math.edit_session.is_some())
            })
            .map(|visible| visible.entity.clone())
    }
}
