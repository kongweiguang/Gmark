// @author kongweiguang

//! `MarkdownView` 无障碍快照/动作派发与 `WorkspaceSession` v1–v10 强类型视图状态序列化/恢复。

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

/// 按行数与总字节硬上限读取 Source 无障碍源码，避免 UIA 轮询触发整篇复制或超长行无界分配。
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
                // 字节预算在行中截断时去掉不完整尾行，保持无障碍行号与原文行一致；
                // 单行超长文本保留其有界前缀，由统一 `bounded()` 做 UTF-8 安全省略。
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
    /// 生成供平台无障碍桥接消费的有界窗格快照（反映当前模式、折叠与活动公式会话）。
    #[must_use]
    pub fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        let (line, col) = self.cursor_line_and_column();
        // 仅 Source 模式按有界范围读取源码；Live/Preview/Split 不再在每次无障碍快照时复制全文。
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

    /// 消费来自平台无障碍桥接的语义动作（含保存、查找、跳转、折叠切换及二维公式面板动作）。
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

    /// 序列化 100% 兼容 `WorkspaceSession` v1–v10 的强类型视图状态。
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

    /// 从 `WorkspaceSessionPaneViewState`（v1–v10）完整恢复视图模式、分屏比例、选区、滚动、折叠、列宽与导航历史。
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
        // 折叠、列宽与选择先就绪，再在首轮真实布局后应用阅读锚点或旧会话像素回退。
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
