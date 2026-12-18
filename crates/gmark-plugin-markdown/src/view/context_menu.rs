// @author kongweiguang

//! Markdown 正文右键上下文菜单构建与命令执行（经 `Workbench` `OverlayStack` 展示）。
//!
//! 设计约束：
//! - 严格复用 `MarkdownView::request_context_menu_overlay` 向 `Workbench` 唯一 `OverlayStack` 投递菜单；
//! - 不与表格行/列轴右键冲突（表格轴在子元素 `on_mouse_down(Right)` 中已调用 `cx.stop_propagation()`）；
//! - 全部菜单项完整本地化（简体中文 / 英文），只读态或无选区时准确禁用对应项。

#[path = "clipboard_paste.rs"]
pub(super) mod clipboard_paste;

use std::collections::BTreeMap;
use std::ops::Range;

use gmark_document_core::{SourceAffinity, SourceSelection};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, NoticeLevel, OverlayMenuEntry, OverlayRequest,
};
use gmark_ui::actions::{ShortcutCommand, format_shortcut_for_display, resolved_shortcut_keys};
use gpui::{App, ClipboardItem, Context, Entity, EntityId, Pixels, Point, SharedString, Window};

use crate::blocks::{Block, EditingCommandId};

use super::status_metrics::clamp_char_boundary;
use super::{CrossBlockSelection, MarkdownView, MarkdownViewMode};

const CONTEXT_CMD_PREFIX: &str = "markdown:context:";

/// 右键命中可打开链接时的已解析目标快照，沿用 Ctrl+单击使用的 prompt/open 目标语义。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ContextLinkTarget {
    prompt_target: String,
    open_target: String,
}

impl ContextLinkTarget {
    /// 只接受非空解析目标，避免为不可打开的空目的地显示菜单项或误走打开流程。
    fn from_hit(hit: crate::markdown::inline::InlineLinkHit) -> Option<Self> {
        (!hit.open_target.trim().is_empty()).then_some(Self {
            prompt_target: hit.prompt_target,
            open_target: hit.open_target,
        })
    }
}

/// 右键菜单打开时捕获的粘贴/链接目标快照；区分不可用、跨块选区与单块精确位置。
/// 菜单命令执行前按修订、块身份与选区复核，过期或空白目标直接拒绝而不是回退到其它块。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ContextPasteTarget {
    /// 空白区、表格外框或 IME 组合中：不得写入正文或打开旧链接。
    Unavailable,
    CrossBlock {
        revision: u64,
        selection: CrossBlockSelection,
        link: Option<ContextLinkTarget>,
    },
    Block {
        entity_id: EntityId,
        record_id: uuid::Uuid,
        revision: u64,
        clean_offset: usize,
        preserved_clean_selection: Option<Range<usize>>,
        link: Option<ContextLinkTarget>,
    },
}

impl ContextPasteTarget {
    /// 返回本次右键命中链接的解析快照；非链接目标或空白目标始终为 `None`。
    fn link_target(&self) -> Option<&ContextLinkTarget> {
        match self {
            Self::Unavailable => None,
            Self::CrossBlock { link, .. } | Self::Block { link, .. } => link.as_ref(),
        }
    }
}

/// 通过复核后的右键目标类型：跨块选区仍走跨块替换，单块返回精确实体用于粘贴或打开链接。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedContextTarget {
    CrossBlock,
    Block(EntityId),
}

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
    /// 组装正文右键菜单；普通右键保持原项目，空白或 IME 状态只禁用粘贴，
    /// 只有捕获到可打开链接命中时才在首位插入本地化“打开链接”项。
    fn editor_context_menu_items(
        &self,
        disable_paste: bool,
        open_link: Option<&ContextLinkTarget>,
        cx: &App,
    ) -> Vec<OverlayMenuEntry> {
        let has_selection = self.selected_text_snapshot(cx).is_some();
        let chinese = crate::i18n::is_chinese(cx);
        let mut items =
            build_editor_context_menu_items(self.is_editing_blocked(), has_selection, chinese);
        if open_link.is_some() {
            items.insert(
                0,
                OverlayMenuEntry {
                    id: SharedString::from("markdown-ctx-open-link"),
                    label: SharedString::from(
                        crate::i18n_writing::writing_strings(cx).media_open_link,
                    ),
                    shortcut: None,
                    disabled: false,
                    danger: false,
                    command: Some(DocumentCommand::Custom(
                        "markdown:context:open_link".to_owned(),
                    )),
                },
            );
        }
        if disable_paste
            && let Some(paste) = items
                .iter_mut()
                .find(|item| item.id.as_ref() == "markdown-ctx-paste")
        {
            paste.disabled = true;
        }
        items
    }

    /// 复核本次右键目标仍指向同一修订、块身份与选区；过期或空白目标统一拒绝。
    pub(super) fn validate_context_target(
        &self,
        target: &ContextPasteTarget,
        cx: &App,
    ) -> Option<ResolvedContextTarget> {
        match target {
            ContextPasteTarget::Unavailable => None,
            ContextPasteTarget::CrossBlock {
                revision,
                selection,
                ..
            } => (self.document.revision() == *revision
                && self.cross_block_selection.as_ref() == Some(selection))
            .then_some(ResolvedContextTarget::CrossBlock),
            ContextPasteTarget::Block {
                entity_id,
                record_id,
                revision,
                clean_offset,
                preserved_clean_selection,
                ..
            } => {
                if self.document.revision() != *revision || self.cross_block_selection.is_some() {
                    return None;
                }
                let block = self.editable_block_by_id(*entity_id, cx)?;
                let blk = block.read(cx);
                if blk.record.id != *record_id {
                    return None;
                }
                let clean = blk.selection_clean_range();
                let valid = match preserved_clean_selection {
                    Some(expected) => !expected.is_empty() && clean == expected.clone(),
                    None => clean.start == clean.end && clean.start == *clean_offset,
                };
                valid.then_some(ResolvedContextTarget::Block(*entity_id))
            }
        }
    }

    /// 直接经宿主 `OverlayStack` 打开正文右键菜单，供已经持有 `Window` 的入口复用。
    fn request_editor_context_menu_overlay(
        &self,
        anchor_x: f32,
        anchor_y: f32,
        disable_paste: bool,
        open_link: Option<&ContextLinkTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.editor_context_menu_items(disable_paste, open_link, cx);
        self.request_context_menu_overlay(None, anchor_x, anchor_y, items, window, cx);
    }

    /// 块事件不持有 `Window`，先把菜单排入视图队列，由下一帧统一交给 `OverlayStack`。
    fn queue_editor_context_menu_overlay(
        &mut self,
        anchor_x: f32,
        anchor_y: f32,
        disable_paste: bool,
        open_link: Option<&ContextLinkTarget>,
        cx: &mut Context<Self>,
    ) {
        let items = self.editor_context_menu_items(disable_paste, open_link, cx);
        self.queue_overlay_request(OverlayRequest::OpenContextMenu {
            title: None,
            anchor_x,
            anchor_y,
            items,
        });
        cx.notify();
    }

    /// 在指定窗口坐标打开 Markdown 正文右键上下文菜单（委托给 `Workbench` `OverlayStack`）。
    pub fn open_editor_context_menu(
        &self,
        anchor_x: f32,
        anchor_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_editor_context_menu_overlay(anchor_x, anchor_y, false, None, window, cx);
    }

    /// 右键落在正文空白或表格外框时记录不可用目标：不移动选区，菜单禁用粘贴并拒绝写入。
    pub(super) fn open_blank_editor_context_menu(
        &mut self,
        anchor_x: f32,
        anchor_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_context_paste_target = Some(ContextPasteTarget::Unavailable);
        self.request_editor_context_menu_overlay(anchor_x, anchor_y, true, None, window, cx);
        cx.notify();
    }

    /// 处理真实命中的块/单元格右键：选区内保留原选区，区外按命中 clean 偏移折叠光标并聚焦；
    /// 捕获带修订、块身份与选区快照的粘贴目标，过期时由粘贴入口拒绝而非回退到首块。
    pub(super) fn handle_rendered_block_context_menu(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        position: Point<Pixels>,
        clean_offset: usize,
        cx: &mut Context<Self>,
    ) {
        let anchor_x = f32::from(position.x);
        let anchor_y = f32::from(position.y);
        if self.has_active_ime_composition(cx) {
            // IME 预编辑期间不得改写选区/焦点或让随后粘贴绕过组合终态。
            self.pending_context_paste_target = Some(ContextPasteTarget::Unavailable);
            self.queue_editor_context_menu_overlay(anchor_x, anchor_y, true, None, cx);
            return;
        }
        let clean_offset = clean_offset.min(block.read(cx).selectable_clean_text().len());
        let link_target = block
            .read(cx)
            .context_link_hit_at(position, clean_offset)
            .and_then(ContextLinkTarget::from_hit);
        let revision = self.document.revision();
        let mut cleared_cross_selection = false;
        if let Some(selection) = self.cross_block_selection.clone() {
            if self.cross_block_selection_contains_hit(
                &selection,
                entity_id,
                position,
                clean_offset,
                cx,
            ) {
                self.pending_context_paste_target = Some(ContextPasteTarget::CrossBlock {
                    revision,
                    selection,
                    link: link_target.clone(),
                });
                self.queue_editor_context_menu_overlay(
                    anchor_x,
                    anchor_y,
                    false,
                    link_target.as_ref(),
                    cx,
                );
                return;
            }
            self.clear_cross_block_selection(cx);
            cleared_cross_selection = true;
        }
        let (clean_selection, record_id) = {
            let blk = block.read(cx);
            (blk.selection_clean_range(), blk.record.id)
        };
        let preserve_selection = !cleared_cross_selection
            && !clean_selection.is_empty()
            && clean_offset >= clean_selection.start
            && clean_offset <= clean_selection.end
            && block
                .read(cx)
                .pointer_in_clean_selection(position, &clean_selection);
        self.clear_other_blocks_local_selection(entity_id, cx);
        self.active_block_id = Some(entity_id);
        self.pending_focus_block = Some(entity_id);
        let preserved_clean_selection = if preserve_selection {
            self.sync_live_cursor_and_selection(cx);
            Some(clean_selection)
        } else {
            block.update(cx, |blk, cx| {
                let display_offset = blk.clean_to_current_range(clean_offset..clean_offset).start;
                blk.move_to(display_offset, cx);
            });
            self.sync_live_cursor_and_selection(cx);
            self.request_typewriter_scroll();
            None
        };
        let revision = self.document.revision();
        self.pending_context_paste_target = Some(ContextPasteTarget::Block {
            entity_id,
            record_id,
            revision,
            clean_offset,
            preserved_clean_selection,
            link: link_target.clone(),
        });
        self.queue_editor_context_menu_overlay(anchor_x, anchor_y, false, link_target.as_ref(), cx);
    }

    /// 响应正文右键菜单触发的 `markdown:context:*` 扩展命令；非粘贴命令消费后清除本次右键目标。
    pub(super) fn dispatch_context_menu_custom(
        &mut self,
        custom: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CommandDispatchResult> {
        let action = custom.strip_prefix(CONTEXT_CMD_PREFIX)?;
        if !matches!(action, "paste" | "open_link") {
            self.pending_context_paste_target = None;
        }
        let result = match action {
            "cut" => self.execute_context_cut(window, cx),
            "copy" => self.execute_context_copy(cx),
            "copy_markdown" => self.execute_context_copy_markdown(cx),
            "paste" => self.execute_context_paste(window, cx),
            "open_link" => self.execute_context_open_link(cx),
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
            if !crate::blocks::interactions::deletion_clipboard::accept_native_cut_clipboard(
                cx, &text,
            ) {
                self.report_context_clipboard_failure(cx);
                return CommandDispatchResult::Handled;
            }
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
                if !crate::blocks::interactions::deletion_clipboard::accept_native_cut_clipboard(
                    cx, &text,
                ) {
                    self.report_context_clipboard_failure(cx);
                    return CommandDispatchResult::Handled;
                }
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
                let selected = text[lo..hi].to_owned();
                if !crate::blocks::interactions::deletion_clipboard::accept_native_cut_clipboard(
                    cx, &selected,
                ) {
                    self.report_context_clipboard_failure(cx);
                    return CommandDispatchResult::Handled;
                }
                cx.write_to_clipboard(ClipboardItem::new_string(selected));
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

    /// 右键剪切在原生剪贴板拒绝写入时立即提示并保留选区，绝不先删正文。
    fn report_context_clipboard_failure(&mut self, cx: &mut Context<Self>) {
        let msg = if crate::i18n::is_chinese(cx) {
            "访问系统剪贴板失败，请重试。"
        } else {
            "System clipboard operation failed; please try again."
        };
        self.queue_notice(NoticeLevel::Warning, msg, cx);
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

    /// 右键粘贴复用统一智能识别/快照分派，并把本次右键捕获的目标交给入口复核。
    pub(super) fn execute_context_paste(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let target = self.pending_context_paste_target.take();
        self.execute_smart_context_paste(target, window, cx)
    }

    /// 执行右键菜单“打开链接”：必须先通过同一次右键目标与链接快照复核，
    /// 再复用原有已解析目标打开流程，避免旧菜单/旧目标误开或绕过路径安全。
    pub(super) fn execute_context_open_link(
        &mut self,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let Some(target) = self.pending_context_paste_target.take() else {
            return CommandDispatchResult::Ignored;
        };
        let Some(link) = target.link_target().cloned() else {
            return CommandDispatchResult::Ignored;
        };
        if self.validate_context_target(&target, cx).is_none() {
            return CommandDispatchResult::Ignored;
        }
        self.open_rendered_link_target(&link.prompt_target, &link.open_target, cx);
        CommandDispatchResult::Handled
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

    pub(super) fn prefers_rendered_block_context(&self) -> bool {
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
        crate::blocks::BlockKind::HeadingListItem { level, marker } => {
            let marker = match marker {
                crate::blocks::HeadingListMarker::Bulleted => "-",
                crate::blocks::HeadingListMarker::Numbered => "1.",
            };
            format!(
                "{marker} {} {md}",
                "#".repeat(usize::from(level.clamp(1, 6)))
            )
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
