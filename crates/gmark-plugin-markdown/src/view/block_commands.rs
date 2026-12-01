// @author kongweiguang

//! `MarkdownView` 斜杠命令、选区/块级编辑命令与 `markdown:set_block:*` 类型转换执行器。

use std::ops::Range;
use std::path::PathBuf;

use gmark_workbench::OverlayRequest;
use gpui::{AppContext as _, Context, Entity, EntityId, SharedString};

use crate::blocks::{
    Block, BlockDropPlacement, BlockKind, CalloutVariant, CodeFenceOpening, EditingCommandId,
    InlineFormat,
};
use crate::markdown::inline::InlineTextTree;

use super::MarkdownView;

impl MarkdownView {
    /// 执行斜杠命令：先清除 `/query` 触发文本，再走统一 `execute_editing_command`。
    pub(super) fn execute_slash_command(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        command: EditingCommandId,
        trigger_range: Range<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        block.update(cx, |blk, cx| {
            blk.replace_text_in_visible_range(trigger_range, "", None, false, cx);
        });
        self.execute_editing_command(entity_id, block, command, cx);
    }

    /// 执行全部块级/行内/插入编辑命令（供斜杠菜单、浮动选区栏与原生菜单共用）。
    pub(super) fn execute_editing_command(
        &mut self,
        entity_id: EntityId,
        block: &Entity<Block>,
        command: EditingCommandId,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        match command {
            EditingCommandId::Paragraph => {
                self.transform_block_kind(block, BlockKind::Paragraph, cx)
            }
            EditingCommandId::Heading1 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 1 }, cx)
            }
            EditingCommandId::Heading2 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 2 }, cx)
            }
            EditingCommandId::Heading3 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 3 }, cx)
            }
            EditingCommandId::Heading4 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 4 }, cx)
            }
            EditingCommandId::Heading5 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 5 }, cx)
            }
            EditingCommandId::Heading6 => {
                self.transform_block_kind(block, BlockKind::Heading { level: 6 }, cx)
            }
            EditingCommandId::BulletedList => {
                self.transform_block_kind(block, BlockKind::BulletedListItem, cx)
            }
            EditingCommandId::NumberedList => {
                self.transform_block_kind(block, BlockKind::NumberedListItem, cx)
            }
            EditingCommandId::TaskList => {
                self.transform_block_kind(block, BlockKind::TaskListItem { checked: false }, cx)
            }
            EditingCommandId::Quote => self.transform_block_kind(block, BlockKind::Quote, cx),
            EditingCommandId::CodeBlock => {
                block.update(cx, |blk, cx| blk.enter_code_block(None, cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::CalloutNote => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Note), cx)
            }
            EditingCommandId::CalloutTip => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Tip), cx)
            }
            EditingCommandId::CalloutImportant => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Important), cx)
            }
            EditingCommandId::CalloutWarning => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Warning), cx)
            }
            EditingCommandId::CalloutCaution => {
                self.transform_block_kind(block, BlockKind::Callout(CalloutVariant::Caution), cx)
            }
            EditingCommandId::Table => {
                let ui = crate::i18n::markdown_strings(cx);
                self.queue_overlay_request(OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(super::mode::overlay_kind::TABLE_INSERT),
                    title: SharedString::from(ui.table_insert_title),
                    detail: SharedString::from("3x3"),
                });
                cx.notify();
            }
            EditingCommandId::Image | EditingCommandId::Resource => {
                let ui = crate::i18n::markdown_strings(cx);
                let path = self
                    .file_path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("resource.bin"));
                self.pending_resource_path = Some(path.clone());
                self.queue_overlay_request(OverlayRequest::OpenCustomModal {
                    kind: SharedString::from(super::mode::overlay_kind::RESOURCE_TITLE),
                    title: SharedString::from(ui.resource_title_modal),
                    detail: SharedString::from(format!(
                        "{} ({})",
                        ui.resource_default_label,
                        path.display()
                    )),
                });
                cx.notify();
            }
            EditingCommandId::Math => {
                block.update(cx, |blk, cx| blk.enter_math_block("", cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::Mermaid => {
                let fence = CodeFenceOpening {
                    ch: '`',
                    len: 3,
                    language: Some(SharedString::from("mermaid")),
                };
                block.update(cx, |blk, cx| {
                    blk.record.set_title(InlineTextTree::plain("```mermaid"));
                    blk.enter_mermaid_block(fence, cx);
                });
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::FootnoteDefinition => {
                let next_id = format!("fn{}", self.footnote_registry.bindings.len() + 1);
                self.transform_block_kind(block, BlockKind::FootnoteDefinition, cx);
                block.update(cx, |blk, cx| {
                    if blk.display_text().trim().is_empty() {
                        blk.record.set_title(InlineTextTree::plain(next_id));
                        blk.sync_render_cache();
                        cx.notify();
                    }
                });
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::FootnoteReference => {
                block.update(cx, |blk, cx| {
                    let caret = blk.cursor_offset();
                    blk.replace_text_in_visible_range(caret..caret, "[^1]", None, false, cx);
                });
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::HorizontalRule => {
                block.update(cx, |blk, cx| blk.convert_to_separator(cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::DuplicateBlock => {
                if let Some(loc) = self.tree.find_block_location(entity_id) {
                    let mut cloned = block.read(cx).record.clone();
                    cloned.id = uuid::Uuid::new_v4();
                    let dup = cx.new(|cx| Block::with_record(cx, cloned));
                    let dup_id = dup.entity_id();
                    self.tree
                        .insert_blocks_at(loc.parent, loc.index + 1, vec![dup], cx);
                    self.resubscribe_blocks(cx);
                    self.focus_block_on_next_frame(dup_id, cx);
                    self.commit_tree_to_shared_document(cx);
                }
            }
            EditingCommandId::MoveBlockUp => {
                if let Some(prev) = self.tree.previous_sibling(entity_id, cx) {
                    self.move_block_relative(
                        entity_id,
                        prev.entity_id(),
                        BlockDropPlacement::Before,
                        cx,
                    );
                }
            }
            EditingCommandId::MoveBlockDown => {
                if let Some(loc) = self.tree.find_block_location(entity_id) {
                    let next = match &loc.parent {
                        Some(parent) => parent.read(cx).children.get(loc.index + 1).cloned(),
                        None => self.tree.root_blocks().get(loc.index + 1).cloned(),
                    };
                    if let Some(next_blk) = next {
                        self.move_block_relative(
                            entity_id,
                            next_blk.entity_id(),
                            BlockDropPlacement::After,
                            cx,
                        );
                    }
                }
            }
            EditingCommandId::DeleteBlock => {
                if self.tree.root_count() > 1 {
                    let _ = self.tree.remove_block_by_id_raw(entity_id, cx);
                    self.tree.rebuild_metadata_and_snapshot(cx);
                    self.resubscribe_blocks(cx);
                    self.commit_tree_to_shared_document(cx);
                } else {
                    block.update(cx, |blk, cx| {
                        blk.record.set_title(InlineTextTree::plain(""));
                        blk.convert_to_paragraph(cx);
                    });
                    self.commit_tree_to_shared_document(cx);
                }
            }
            EditingCommandId::Bold => self.apply_inline(block, InlineFormat::Bold, cx),
            EditingCommandId::Italic => self.apply_inline(block, InlineFormat::Italic, cx),
            EditingCommandId::Underline => self.apply_inline(block, InlineFormat::Underline, cx),
            EditingCommandId::Highlight => self.apply_inline(block, InlineFormat::Highlight, cx),
            EditingCommandId::Superscript => self.apply_inline(block, InlineFormat::Superscript, cx),
            EditingCommandId::Subscript => self.apply_inline(block, InlineFormat::Subscript, cx),
            EditingCommandId::Strikethrough => {
                self.apply_inline(block, InlineFormat::Strikethrough, cx)
            }
            EditingCommandId::InlineCode => self.apply_inline(block, InlineFormat::Code, cx),
            EditingCommandId::InlineMath => {
                block.update(cx, |blk, cx| blk.insert_inline_math(cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::Link => {
                block.update(cx, |blk, cx| blk.toggle_inline_link(cx));
                self.commit_tree_to_shared_document(cx);
            }
            EditingCommandId::ClearFormatting => {
                block.update(cx, |blk, cx| blk.clear_inline_formatting(cx));
                self.commit_tree_to_shared_document(cx);
            }
        }
    }

    /// 响应 `markdown:set_block:<tag>` 原生菜单命令，转换当前活动块（缺省首块）的语义类型。
    pub(super) fn set_active_block_kind_by_tag(&mut self, tag: &str, cx: &mut Context<Self>) -> bool {
        if self.is_rendered_read_only() {
            return false;
        }
        let command = match tag.trim().to_ascii_lowercase().as_str() {
            "h1" => EditingCommandId::Heading1,
            "h2" => EditingCommandId::Heading2,
            "h3" => EditingCommandId::Heading3,
            "h4" => EditingCommandId::Heading4,
            "h5" => EditingCommandId::Heading5,
            "h6" => EditingCommandId::Heading6,
            "paragraph" => EditingCommandId::Paragraph,
            "bulleted_list" => EditingCommandId::BulletedList,
            "numbered_list" => EditingCommandId::NumberedList,
            "task_list" => EditingCommandId::TaskList,
            "quote" => EditingCommandId::Quote,
            "code_block" => EditingCommandId::CodeBlock,
            _ => return false,
        };
        let target = self
            .active_block_id
            .and_then(|id| self.tree.block_entity_by_id(id))
            .or_else(|| self.tree.visible_blocks().first().map(|v| v.entity.clone()));
        let Some(block) = target else {
            return false;
        };
        let id = block.entity_id();
        self.execute_editing_command(id, &block, command, cx);
        true
    }

    fn apply_inline(&mut self, block: &Entity<Block>, format: InlineFormat, cx: &mut Context<Self>) {
        block.update(cx, |blk, cx| blk.toggle_inline_format(format, cx));
        self.commit_tree_to_shared_document(cx);
    }

    fn transform_block_kind(
        &mut self,
        block: &Entity<Block>,
        kind: BlockKind,
        cx: &mut Context<Self>,
    ) {
        block.update(cx, |blk, cx| {
            blk.record.kind = kind;
            blk.record.raw_fallback = None;
            blk.sync_edit_mode_from_kind();
            blk.sync_render_cache();
            cx.notify();
        });
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.commit_tree_to_shared_document(cx);
    }
}
