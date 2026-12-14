// @author kongweiguang

//! Markdown 正文右键上下文菜单构建与命令执行（经 `Workbench` `OverlayStack` 展示）。
//!
//! 设计约束：
//! - 严格复用 `MarkdownView::request_context_menu_overlay` 向 `Workbench` 唯一 `OverlayStack` 投递菜单；
//! - 不与表格行/列轴右键冲突（表格轴在子元素 `on_mouse_down(Right)` 中已调用 `cx.stop_propagation()`）；
//! - 全部菜单项完整本地化（简体中文 / 英文），只读态或无选区时准确禁用对应项。

use std::collections::BTreeMap;

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, OverlayMenuEntry};
use gmark_ui::actions::{ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys};
use gpui::{App, ClipboardItem, Context, SharedString, Window};

use crate::blocks::{Block, EditingCommandId};

use super::status_metrics::clamp_char_boundary;
use super::{MarkdownView, MarkdownViewMode};

const CONTEXT_CMD_PREFIX: &str = "markdown:context:";

/// 从 `gmark-ui` 唯一快捷键真值派生 Markdown 右键菜单展示文案，保持跨平台与绑定一致。
fn shortcut_label(command: ShortcutCommand) -> Option<SharedString> {
    resolved_shortcut_keys(&BTreeMap::new(), command)
        .first()
        .map(|raw| SharedString::from(format_shortcut_for_display(raw)))
}

/// 构造本地化的 Markdown 正文右键上下文菜单条目列表。
#[must_use]
pub fn build_editor_context_menu_items(
    editing_blocked: bool,
    has_selection: bool,
    chinese: bool,
) -> Vec<OverlayMenuEntry> {
    let custom_entry = |id: &'static str,
                        zh_label: &'static str,
                        en_label: &'static str,
                        shortcut: Option<SharedString>,
                        disabled: bool,
                        command: DocumentCommand| OverlayMenuEntry {
        id: SharedString::from(id),
        label: SharedString::from(if chinese { zh_label } else { en_label }),
        shortcut,
        disabled,
        danger: false,
        command: Some(command),
    };

    vec![
        custom_entry(
            "markdown-ctx-cut",
            "剪切",
            "Cut",
            shortcut_label(ShortcutCommand::Cut),
            editing_blocked || !has_selection,
            DocumentCommand::Custom("markdown:context:cut".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-copy",
            "复制",
            "Copy",
            shortcut_label(ShortcutCommand::Copy),
            !has_selection,
            DocumentCommand::Custom("markdown:context:copy".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-copy-markdown",
            "复制为 Markdown",
            "Copy as Markdown",
            None,
            false,
            DocumentCommand::Custom("markdown:context:copy_markdown".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-paste",
            "粘贴",
            "Paste",
            shortcut_label(ShortcutCommand::Paste),
            editing_blocked,
            DocumentCommand::Custom("markdown:context:paste".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-select-all",
            "全选",
            "Select All",
            shortcut_label(ShortcutCommand::SelectAll),
            false,
            DocumentCommand::Custom("markdown:context:select_all".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-bold",
            "加粗",
            "Bold",
            shortcut_label(ShortcutCommand::BoldSelection),
            editing_blocked,
            DocumentCommand::Custom("markdown:context:bold".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-italic",
            "斜体",
            "Italic",
            shortcut_label(ShortcutCommand::ItalicSelection),
            editing_blocked,
            DocumentCommand::Custom("markdown:context:italic".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-inline-code",
            "行内代码",
            "Inline Code",
            shortcut_label(ShortcutCommand::CodeSelection),
            editing_blocked,
            DocumentCommand::Custom("markdown:context:inline_code".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-insert-table",
            "插入表格…",
            "Insert Table…",
            None,
            editing_blocked,
            DocumentCommand::Custom("markdown:table_insert:3x3".to_owned()),
        ),
        custom_entry(
            "markdown-ctx-insert-resource",
            "插入资源…",
            "Insert Resource…",
            None,
            editing_blocked,
            DocumentCommand::InsertResource,
        ),
    ]
}

impl MarkdownView {
    /// 在指定窗口坐标打开 Markdown 正文右键上下文菜单（委托给 `Workbench` `OverlayStack`）。
    pub fn open_editor_context_menu(
        &self,
        anchor_x: f32,
        anchor_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_selection = self.selected_text_snapshot(cx).is_some();
        let chinese = crate::i18n::is_chinese(cx);
        let items =
            build_editor_context_menu_items(self.is_editing_blocked(), has_selection, chinese);
        self.request_context_menu_overlay(None, anchor_x, anchor_y, items, window, cx);
    }

    /// 响应正文右键菜单触发的 `markdown:context:*` 扩展命令。
    pub(super) fn dispatch_context_menu_custom(
        &mut self,
        custom: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CommandDispatchResult> {
        let action = custom.strip_prefix(CONTEXT_CMD_PREFIX)?;
        let result = match action {
            "cut" => self.execute_context_cut(window, cx),
            "copy" => self.execute_context_copy(cx),
            "copy_markdown" => self.execute_context_copy_markdown(cx),
            "paste" => self.execute_context_paste(window, cx),
            "select_all" => self.execute_context_select_all(cx),
            "bold" => self.execute_context_inline_command(EditingCommandId::Bold, window, cx),
            "italic" => self.execute_context_inline_command(EditingCommandId::Italic, window, cx),
            "inline_code" => {
                self.execute_context_inline_command(EditingCommandId::InlineCode, window, cx)
            }
            _ => CommandDispatchResult::Unsupported(format!(
                "unknown markdown context menu command: {custom}"
            )),
        };
        Some(result)
    }

    pub(super) fn execute_context_cut(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if self.is_editing_blocked() {
            return CommandDispatchResult::Ignored;
        }
        if self.cross_block_selection.is_some() {
            let Some(text) = self.selected_text_snapshot(cx) else {
                return CommandDispatchResult::Ignored;
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.replace_cross_block_selection("", cx);
            self.sync_live_cursor_and_selection(cx);
            self.emit_dirty_changed(window, cx);
            return CommandDispatchResult::Handled;
        }
        if self.prefers_rendered_block_context()
            && let Some(block) = self.active_editable_block(cx)
        {
            let selected = block.read_with(cx, |blk, _| {
                if blk.selected_range.is_empty() {
                    return None;
                }
                let display = blk.display_text();
                let lo = clamp_char_boundary(display, blk.selected_range.start);
                let hi = clamp_char_boundary(display, blk.selected_range.end);
                let range = lo.min(hi)..lo.max(hi);
                (!range.is_empty()).then(|| (range.clone(), display[range].to_owned()))
            });
            if let Some((range, text)) = selected {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                block.update(cx, |blk, cx| {
                    blk.replace_text_in_visible_range(range, "", None, false, cx);
                });
                self.commit_tree_to_shared_document(cx);
                self.sync_live_cursor_and_selection(cx);
                self.emit_dirty_changed(window, cx);
                return CommandDispatchResult::Handled;
            }
        }
        let range = self.document.selection().range();
        if range.end > range.start {
            let text = self.document.text();
            let lo = clamp_char_boundary(&text, range.start as usize);
            let hi = clamp_char_boundary(&text, range.end as usize);
            if hi > lo {
                cx.write_to_clipboard(ClipboardItem::new_string(text[lo..hi].to_owned()));
                if self
                    .document
                    .replace_range((lo as u64)..(hi as u64), "")
                    .is_ok()
                {
                    self.last_observed_revision = self.document.revision();
                    self.sync_source_surface_from_shared(cx);
                    self.rebuild_projection_from_document(cx);
                    self.emit_dirty_changed(window, cx);
                    cx.notify();
                    return CommandDispatchResult::Handled;
                }
            }
        }
        CommandDispatchResult::Ignored
    }

    pub(super) fn execute_context_copy(&self, cx: &mut Context<Self>) -> CommandDispatchResult {
        let Some(text) = self.selected_text_snapshot(cx) else {
            return CommandDispatchResult::Ignored;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        CommandDispatchResult::Handled
    }

    pub(super) fn execute_context_copy_markdown(
        &self,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let markdown = self.context_copy_markdown_payload(cx);
        if markdown.is_empty() {
            return CommandDispatchResult::Ignored;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(markdown));
        CommandDispatchResult::Handled
    }

    fn execute_context_paste(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if self.is_editing_blocked() {
            return CommandDispatchResult::Ignored;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return CommandDispatchResult::Ignored;
        };
        let Some(text) = item.text() else {
            return CommandDispatchResult::Ignored;
        };
        if self.cross_block_selection.is_some() {
            self.replace_cross_block_selection(&text, cx);
            self.sync_live_cursor_and_selection(cx);
            self.emit_dirty_changed(window, cx);
            return CommandDispatchResult::Handled;
        }
        if self.prefers_rendered_block_context()
            && let Some(block) = self
                .active_editable_block(cx)
                .or_else(|| self.tree.visible_blocks().first().map(|v| v.entity.clone()))
        {
            let entity_id = block.entity_id();
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            if normalized.contains('\n') && !block.read(cx).uses_raw_text_editing() {
                let (leading, trailing) = block.read(cx).paste_resource_split();
                let lines: Vec<String> = normalized.split('\n').map(ToOwned::to_owned).collect();
                self.paste_multiline_into_block(entity_id, leading, &lines, trailing, false, cx);
            } else {
                block.update(cx, |blk, cx| {
                    let range = if !blk.selected_range.is_empty() {
                        blk.selected_range.clone()
                    } else {
                        let caret = blk.cursor_offset();
                        caret..caret
                    };
                    blk.replace_text_in_visible_range(range, &normalized, None, false, cx);
                });
                self.commit_tree_to_shared_document(cx);
            }
            self.sync_live_cursor_and_selection(cx);
            self.emit_dirty_changed(window, cx);
            return CommandDispatchResult::Handled;
        }
        let range = self.document.selection().range();
        if self.document.replace_range(range, text).is_ok() {
            self.last_observed_revision = self.document.revision();
            self.sync_source_surface_from_shared(cx);
            self.rebuild_projection_from_document(cx);
            self.emit_dirty_changed(window, cx);
            cx.notify();
            return CommandDispatchResult::Handled;
        }
        CommandDispatchResult::Ignored
    }

    pub(super) fn execute_context_select_all(
        &mut self,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if matches!(
            self.view_mode,
            MarkdownViewMode::Live | MarkdownViewMode::Preview
        ) {
            return if self.select_all_rendered_blocks(cx) {
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            };
        }
        let len = self.document.len();
        let _ = self
            .document
            .set_selection(SourceSelection::from_range(0..len, false));
        self.live_cursor_position = None;
        self.live_selection_chars = None;
        cx.notify();
        CommandDispatchResult::Handled
    }

    fn execute_context_inline_command(
        &mut self,
        command: EditingCommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if self.is_editing_blocked() {
            return CommandDispatchResult::Ignored;
        }
        if !self.prefers_rendered_block_context() {
            return self.wrap_source_selection_with_inline_marker(command, window, cx);
        }
        let target = self
            .active_editable_block(cx)
            .or_else(|| self.tree.visible_blocks().first().map(|v| v.entity.clone()));
        let Some(block) = target else {
            return CommandDispatchResult::Ignored;
        };
        let entity_id = block.entity_id();
        self.execute_editing_command(entity_id, &block, command, cx);
        self.sync_live_cursor_and_selection(cx);
        self.emit_dirty_changed(window, cx);
        CommandDispatchResult::Handled
    }

    fn prefers_rendered_block_context(&self) -> bool {
        match self.view_mode {
            MarkdownViewMode::Live => true,
            MarkdownViewMode::Split => self.live_cursor_position.is_some(),
            MarkdownViewMode::Source | MarkdownViewMode::Preview => false,
        }
    }

    fn wrap_source_selection_with_inline_marker(
        &mut self,
        command: EditingCommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let marker = match command {
            EditingCommandId::Bold => "**",
            EditingCommandId::Italic => "*",
            EditingCommandId::InlineCode => "`",
            _ => return CommandDispatchResult::Ignored,
        };
        let range = self.document.selection().range();
        let text = self.document.text();
        let lo = clamp_char_boundary(&text, range.start as usize);
        let hi = clamp_char_boundary(&text, range.end as usize).max(lo);
        let selected = &text[lo..hi];
        let wrapped = format!("{marker}{selected}{marker}");
        let next_sel = if hi > lo {
            let start = (lo + marker.len()) as u64;
            let end = (hi + marker.len()) as u64;
            SourceSelection::from_range(start..end, false)
        } else {
            let caret = (lo + marker.len()) as u64;
            SourceSelection::collapsed(caret, SourceAffinity::After)
        };
        if self
            .document
            .replace_range((lo as u64)..(hi as u64), wrapped)
            .is_err()
        {
            return CommandDispatchResult::Ignored;
        }
        let _ = self.document.set_selection(next_sel);
        self.last_observed_revision = self.document.revision();
        self.sync_source_surface_from_shared(cx);
        self.rebuild_projection_from_document(cx);
        self.emit_dirty_changed(window, cx);
        cx.notify();
        CommandDispatchResult::Handled
    }

    fn context_copy_markdown_payload(&self, cx: &App) -> String {
        if let Some(cross) = self.cross_block_selection.as_ref() {
            if self.tree.is_virtual() {
                let joined = self
                    .virtual_cross_block_selected_markdowns(cross, cx)
                    .join("\n\n");
                if !joined.is_empty() {
                    return joined;
                }
            }
            let visible = self.visible_blocks_after_folds(cx);
            if let (Some(a), Some(b)) = (
                visible
                    .iter()
                    .position(|v| v.entity.entity_id() == cross.anchor_block),
                visible
                    .iter()
                    .position(|v| v.entity.entity_id() == cross.head_block),
            ) {
                let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
                let joined = visible[lo..=hi]
                    .iter()
                    .map(|item| serialize_single_block_markdown(&item.entity, cx))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !joined.is_empty() {
                    return joined;
                }
            }
        }
        let use_rendered = matches!(
            self.view_mode,
            MarkdownViewMode::Live | MarkdownViewMode::Preview | MarkdownViewMode::Split
        ) && (self.view_mode != MarkdownViewMode::Split
            || self.live_cursor_position.is_some());
        if use_rendered && let Some(block) = self.active_editable_block(cx) {
            let blk = block.read(cx);
            if !blk.selected_range.is_empty() {
                let display = blk.display_text();
                let lo = clamp_char_boundary(display, blk.selected_range.start);
                let hi = clamp_char_boundary(display, blk.selected_range.end);
                let (start, end) = (lo.min(hi), lo.max(hi));
                if end > start {
                    if blk.is_source_raw_mode() {
                        return display[start..end].to_owned();
                    }
                    let (_, tail) = blk.record.title.split_at(start);
                    let (selected_tree, _) = tail.split_at(end - start);
                    let md = selected_tree.serialize_markdown();
                    if !md.is_empty() {
                        return md;
                    }
                }
            }
            return serialize_single_block_markdown(&block, cx);
        }
        self.selected_text_snapshot(cx)
            .unwrap_or_else(|| self.document.text())
    }
}

fn serialize_single_block_markdown(block: &gpui::Entity<Block>, cx: &App) -> String {
    let blk = block.read(cx);
    if blk.is_source_raw_mode() {
        return blk.display_text().to_owned();
    }
    let md = blk.record.title.serialize_markdown();
    match blk.kind() {
        crate::blocks::BlockKind::Heading { level } => {
            format!("{} {md}", "#".repeat(usize::from(level.clamp(1, 6))))
        }
        crate::blocks::BlockKind::BulletedListItem => format!("- {md}"),
        crate::blocks::BlockKind::NumberedListItem => format!("1. {md}"),
        crate::blocks::BlockKind::TaskListItem { checked } => {
            if checked {
                format!("- [x] {md}")
            } else {
                format!("- [ ] {md}")
            }
        }
        crate::blocks::BlockKind::Quote => format!("> {md}"),
        _ => md,
    }
}
