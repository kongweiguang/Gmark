// @author kongweiguang

//! Block tree structural edits, cross-block navigation, table cross-cell movement, and cross-block selection replacement for `MarkdownView`.
//!
//! Single responsibility: handles structural changes and focus migration requests from `block_events.rs`, uniformly maintaining
//! `DocumentTree` invariants, deferred `pending_focus_block` focus, and minimal-diff commits to the shared document.

use gmark_document::Revision;
use gpui::{App, AppContext as _, Context, Entity, EntityId, px};

use crate::blocks::{Block, BlockDropPlacement, BlockKind, BlockRecord, UndoCaptureKind};
use crate::markdown::inline::InlineTextTree;
use crate::projection::nodes::prepare_complete_nodes;

use super::MarkdownView;
use super::block_actions::looks_like_structured_pasted_markdown;

/// Result of a cross-block replacement: distinguishes target no longer applicable from written to visible tree but transaction commit failed, so image paste can decide
/// whether to keep the new file and retain pending-recovery input, instead of wrongly deleting a still-referenced resource after reporting cancellation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CrossBlockReplaceOutcome {
    Applied,
    NotApplicable,
    CommitFailed,
}

impl MarkdownView {
    /// Registers the target block that should take keyboard focus on the next render frame (`BlockEvent` callbacks have no `&mut Window`).
    pub(super) fn focus_block_on_next_frame(
        &mut self,
        target_id: EntityId,
        cx: &mut Context<Self>,
    ) {
        self.active_block_id = Some(target_id);
        self.pending_focus_block = Some(target_id);
        self.sync_live_cursor_and_selection(cx);
        self.request_typewriter_scroll();
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// Navigates up/down across visible blocks (`RequestFocusPrev` / `RequestFocusNext` / `RequestBlockUp` / `RequestBlockDown`).
    pub(super) fn focus_adjacent_block(
        &mut self,
        entity_id: EntityId,
        forward: bool,
        preferred_x: Option<f32>,
        jump_to_start: bool,
        cx: &mut Context<Self>,
    ) {
        let target = if self.tree.is_virtual() {
            let Some(record_id) = self
                .tree
                .block_entity_by_id(entity_id)
                .map(|entity| entity.read(cx).record.id)
                .or_else(|| self.tree.stable_block_record_id(entity_id))
            else {
                return;
            };
            let records = self.virtual_logical_block_records();
            let Some(index) = records.iter().position(|(id, _)| *id == record_id) else {
                return;
            };
            let target_index = if forward {
                index.checked_add(1).filter(|&next| next < records.len())
            } else {
                index.checked_sub(1)
            };
            let Some(target_index) = target_index else {
                return;
            };
            let (target_record, target_root) = records[target_index];
            let _ = self.materialize_virtual_root_now(target_root, cx);
            let Some(target) = self
                .tree
                .block_entity_by_record_id(target_record)
                .or_else(|| self.tree.virtual_materialized_root(target_root))
            else {
                return;
            };
            target
        } else {
            let visible = self.visible_blocks_after_folds(cx);
            let Some(index) = visible
                .iter()
                .position(|item| item.entity.entity_id() == entity_id)
            else {
                return;
            };
            let target_index = if forward {
                index.checked_add(1).filter(|&next| next < visible.len())
            } else {
                index.checked_sub(1)
            };
            let Some(target_index) = target_index else {
                return;
            };
            visible[target_index].entity.clone()
        };
        let target_id = target.entity_id();
        target.update(cx, |blk, cx| {
            let local_px_x = preferred_x.map(|abs_x| {
                let origin_x = blk.last_bounds.map(|b| f32::from(b.left())).unwrap_or(0.0);
                px((abs_x - origin_x).max(0.0))
            });
            let offset = if jump_to_start {
                0
            } else {
                blk.entry_offset_for_vertical_focus(!forward, local_px_x)
            };
            blk.move_to_with_preferred_x(offset, local_px_x, cx);
        });
        self.focus_block_on_next_frame(target_id, cx);
        if self.tree.is_virtual() {
            self.pending_rendered_scroll_target = Some(target_id);
            self.pending_rendered_scroll_source_line = None;
        } else {
            self.pending_rendered_reveal_target = Some(target_id);
        }
    }

    /// Backspace merges the current block's body into the end of the previous editable visible block, promoting the merged block's children to avoid content loss.
    pub(super) fn merge_block_into_previous(
        &mut self,
        entity_id: EntityId,
        content: InlineTextTree,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        if self.tree.is_virtual() {
            let root_ordinal = self
                .tree
                .root_index_for_entity(entity_id)
                .filter(|ordinal| {
                    self.tree
                        .virtual_materialized_root(*ordinal)
                        .is_some_and(|root| root.entity_id() == entity_id)
                });
            if let Some(ordinal) = root_ordinal
                && ordinal > 0
            {
                let prev_ordinal = ordinal - 1;
                let _ = self.materialize_virtual_root_now(prev_ordinal, cx);
                let Some(prev_entity) = self.tree.virtual_materialized_root(prev_ordinal) else {
                    return;
                };
                let prev_kind = prev_entity.read(cx).kind();
                if matches!(
                    prev_kind,
                    BlockKind::Paragraph
                        | BlockKind::Heading { .. }
                        | BlockKind::HeadingListItem { .. }
                        | BlockKind::BulletedListItem
                        | BlockKind::NumberedListItem
                        | BlockKind::TaskListItem { .. }
                        | BlockKind::Quote
                ) {
                    let old_start = self
                        .tree
                        .live_root_range_at(prev_ordinal)
                        .map(|range| range.start)
                        .unwrap_or(0);
                    prev_entity.update(cx, |prev, cx| {
                        let caret = prev.record.title.visible_text().len();
                        prev.record.title.append_tree(content);
                        prev.sync_render_cache();
                        prev.move_to_with_preferred_x(caret, None, cx);
                    });
                    let roots = vec![prev_entity];
                    let _ = self.commit_virtual_local_root_replacement(
                        prev_ordinal..ordinal + 1,
                        &roots,
                        Some(old_start),
                        cx,
                    );
                    return;
                }
            }
            if !self.ensure_full_tree_for_structural_command(cx) {
                return;
            }
        }
        let Some(visible_index) = self.tree.visible_index_for_entity_id(entity_id) else {
            return;
        };
        let Some(prev_index) = visible_index.checked_sub(1) else {
            return;
        };
        let Some(prev_entity) = self
            .tree
            .visible_blocks()
            .get(prev_index)
            .map(|item| item.entity.clone())
        else {
            return;
        };
        let prev_kind = prev_entity.read(cx).kind();
        // Backspace at the start of a paragraph encountering a divider: deletes the divider block directly and keeps focus on the current block.
        if prev_kind == BlockKind::Separator {
            let _ = self
                .tree
                .remove_block_by_id_raw(prev_entity.entity_id(), cx);
            self.tree.rebuild_metadata_and_snapshot(cx);
            self.resubscribe_blocks(cx);
            self.focus_block_on_next_frame(entity_id, cx);
            self.commit_tree_to_shared_document(cx);
            return;
        }
        // Backspace at the start of a paragraph encountering a table: moves the cursor to the end of the last table cell without breaking the table structure.
        if prev_kind == BlockKind::Table {
            let last_cell = prev_entity.read(cx).table_runtime.as_ref().and_then(|rt| {
                rt.rows
                    .last()
                    .and_then(|row| row.last())
                    .or_else(|| rt.header.last())
                    .cloned()
            });
            if let Some(cell) = last_cell {
                let cell_id = cell.entity_id();
                cell.update(cx, |blk, cx| {
                    let end = blk.visible_len();
                    blk.move_to_with_preferred_x(end, None, cx);
                });
                self.focus_block_on_next_frame(cell_id, cx);
            }
            return;
        }
        if matches!(
            prev_kind,
            BlockKind::MathBlock
                | BlockKind::MermaidBlock
                | BlockKind::HtmlBlock
                | BlockKind::Comment
        ) {
            return;
        }

        let Some((removed, location)) = self.tree.remove_block_by_id_raw(entity_id, cx) else {
            return;
        };
        let hoisted_children = crate::tree::DocumentTree::take_children(&removed, cx);
        if !hoisted_children.is_empty() {
            self.tree
                .insert_blocks_at_raw(location.parent, location.index, hoisted_children, cx);
        }

        let merge_caret = prev_entity.update(cx, |prev, cx| {
            let caret = prev.record.title.visible_text().len();
            prev.record.title.append_tree(content);
            prev.sync_render_cache();
            prev.move_to_with_preferred_x(caret, None, cx);
            caret
        });
        let _ = merge_caret;
        let prev_id = prev_entity.entity_id();
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.resubscribe_blocks(cx);
        self.focus_block_on_next_frame(prev_id, cx);
        self.commit_tree_to_shared_document(cx);
    }

    /// Indents a list item: if the previous same-level sibling can host children, moves the current block to its end as a child.
    pub(super) fn indent_block(&mut self, entity_id: EntityId, cx: &mut Context<Self>) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let Some(prev_sibling) = self.tree.previous_sibling(entity_id, cx) else {
            return;
        };
        if !prev_sibling.read(cx).kind().supports_children() {
            return;
        }
        let Some((removed, _)) = self.tree.remove_block_by_id_raw(entity_id, cx) else {
            return;
        };
        let child_index = prev_sibling.read(cx).children.len();
        self.tree
            .insert_blocks_at_raw(Some(prev_sibling), child_index, vec![removed], cx);
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.resubscribe_blocks(cx);
        self.focus_block_on_next_frame(entity_id, cx);
        self.commit_tree_to_shared_document(cx);
    }

    /// Outdents a list item: promotes the nested block to immediately after the parent block's level; top-level list/task items gracefully exit back to a plain paragraph.
    pub(super) fn outdent_block(&mut self, entity_id: EntityId, cx: &mut Context<Self>) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let Some(location) = self.tree.find_block_location(entity_id) else {
            return;
        };
        let Some(parent) = location.parent.clone() else {
            if let Some(block) = self.tree.block_entity_by_id(entity_id)
                && block.read(cx).kind().is_list_item()
            {
                block.update(cx, |blk, cx| {
                    let next_kind = match blk.kind() {
                        BlockKind::HeadingListItem { level, .. } => BlockKind::Heading { level },
                        BlockKind::Heading { level } => BlockKind::Heading { level },
                        _ => BlockKind::Paragraph,
                    };
                    blk.record.kind = next_kind;
                    blk.record.raw_fallback = None;
                    blk.sync_edit_mode_from_kind();
                    blk.sync_render_cache();
                    cx.notify();
                });
                self.tree.rebuild_metadata_and_snapshot(cx);
                self.focus_block_on_next_frame(entity_id, cx);
                self.commit_tree_to_shared_document(cx);
            }
            return;
        };
        let Some(parent_location) = self.tree.find_block_location(parent.entity_id()) else {
            return;
        };
        let Some((removed, _)) = self.tree.remove_block_by_id_raw(entity_id, cx) else {
            return;
        };
        let trailing_siblings: Vec<Entity<Block>> = parent.update(cx, |parent_blk, _| {
            if location.index < parent_blk.children.len() {
                parent_blk.children.split_off(location.index)
            } else {
                Vec::new()
            }
        });
        if !trailing_siblings.is_empty() {
            if removed.read(cx).kind().supports_children() {
                removed.update(cx, |blk, _| {
                    blk.children.extend(trailing_siblings);
                });
            } else {
                let mut to_insert = vec![removed.clone()];
                to_insert.extend(trailing_siblings);
                self.tree.insert_blocks_at_raw(
                    parent_location.parent,
                    parent_location.index + 1,
                    to_insert,
                    cx,
                );
                self.tree.rebuild_metadata_and_snapshot(cx);
                self.resubscribe_blocks(cx);
                self.focus_block_on_next_frame(entity_id, cx);
                self.commit_tree_to_shared_document(cx);
                return;
            }
        }
        self.tree.insert_blocks_at_raw(
            parent_location.parent,
            parent_location.index + 1,
            vec![removed],
            cx,
        );
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.resubscribe_blocks(cx);
        self.focus_block_on_next_frame(entity_id, cx);
        self.commit_tree_to_shared_document(cx);
    }

    /// Backspace on a nested list item degrades it to a same-depth child paragraph, preserving hierarchy while removing only the list marker.
    pub(super) fn downgrade_nested_list_item(
        &mut self,
        entity_id: EntityId,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let Some(block) = self.tree.block_entity_by_id(entity_id) else {
            return;
        };
        block.update(cx, |blk, cx| {
            let next_kind = match blk.kind() {
                BlockKind::HeadingListItem { level, .. } => BlockKind::Heading { level },
                _ => BlockKind::Paragraph,
            };
            blk.record.kind = next_kind;
            blk.record.raw_fallback = None;
            blk.sync_edit_mode_from_kind();
            blk.sync_render_cache();
            cx.notify();
        });
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.focus_block_on_next_frame(entity_id, cx);
        self.commit_tree_to_shared_document(cx);
    }

    /// Drag-reorders a block (preventing dragging a parent block into its own subtree, which would form a cycle).
    pub(super) fn move_block_relative(
        &mut self,
        source_id: EntityId,
        target_id: EntityId,
        placement: BlockDropPlacement,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() || source_id == target_id {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        if self.is_ancestor_of(source_id, target_id) {
            return;
        }
        let Some((source_block, _)) = self.tree.remove_block_by_id_raw(source_id, cx) else {
            return;
        };
        self.tree.rebuild_metadata_and_snapshot(cx);
        let Some(target_loc) = self.tree.find_block_location(target_id) else {
            // If the target disappears, safely reinsert at the end of the document so block content is never lost.
            let fallback_idx = self.tree.root_count();
            self.tree
                .insert_blocks_at(None, fallback_idx, vec![source_block], cx);
            self.resubscribe_blocks(cx);
            self.commit_tree_to_shared_document(cx);
            return;
        };
        let insert_idx = match placement {
            BlockDropPlacement::Before => target_loc.index,
            BlockDropPlacement::After => target_loc.index + 1,
        };
        self.tree
            .insert_blocks_at(target_loc.parent, insert_idx, vec![source_block], cx);
        self.resubscribe_blocks(cx);
        self.focus_block_on_next_frame(source_id, cx);
        self.commit_tree_to_shared_document(cx);
    }

    /// Enter on a Callout title: ensures a first body paragraph child exists and moves focus into the body.
    pub(super) fn enter_callout_body(&mut self, entity_id: EntityId, cx: &mut Context<Self>) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let Some(callout) = self.tree.block_entity_by_id(entity_id) else {
            return;
        };
        let existing_first = callout.read(cx).children.first().cloned();
        let target_id = if let Some(first) = existing_first {
            first.entity_id()
        } else {
            let body = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("")));
            let body_id = body.entity_id();
            self.tree.insert_blocks_at(Some(callout), 0, vec![body], cx);
            self.resubscribe_blocks(cx);
            self.commit_tree_to_shared_document(cx);
            body_id
        };
        self.focus_block_on_next_frame(target_id, cx);
    }

    /// Enter escape from a quote group: inserts a new plain paragraph after the current quote container and focuses it.
    pub(super) fn insert_quote_break(&mut self, entity_id: EntityId, cx: &mut Context<Self>) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let anchor_id = self
            .find_enclosing_container(entity_id, |kind| kind == BlockKind::Quote, cx)
            .unwrap_or(entity_id);
        let Some(location) = self.tree.find_block_location(anchor_id) else {
            return;
        };
        let paragraph = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("")));
        let new_id = paragraph.entity_id();
        self.tree
            .insert_blocks_at(location.parent, location.index + 1, vec![paragraph], cx);
        self.resubscribe_blocks(cx);
        self.focus_block_on_next_frame(new_id, cx);
        self.commit_tree_to_shared_document(cx);
    }

    /// Escapes the current Callout container, creating and focusing a plain paragraph immediately below it.
    pub(super) fn insert_callout_break(&mut self, entity_id: EntityId, cx: &mut Context<Self>) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let anchor_id = self
            .find_enclosing_container(entity_id, |kind| kind.is_callout(), cx)
            .unwrap_or(entity_id);
        let Some(location) = self.tree.find_block_location(anchor_id) else {
            return;
        };
        let paragraph = cx.new(|cx| Block::with_record(cx, BlockRecord::paragraph("")));
        let new_id = paragraph.entity_id();
        self.tree
            .insert_blocks_at(location.parent, location.index + 1, vec![paragraph], cx);
        self.resubscribe_blocks(cx);
        self.focus_block_on_next_frame(new_id, cx);
        self.commit_tree_to_shared_document(cx);
    }
}

impl MarkdownView {
    /// Uniformly replaces a single block or cross-block selection with structured paste (HTML/TSV/existing Markdown), preserving
    /// selection prefix/suffix text; returns true only when the landing is complete at root level, parsing succeeds, and a single transaction commits.
    pub(super) fn paste_structured_markdown_with_prefix_suffix(
        &mut self,
        entity_id: Option<EntityId>,
        text: &str,
        force_structured: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_rendered_read_only() {
            return false;
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let lines: Vec<String> = normalized.split('\n').map(ToOwned::to_owned).collect();
        if !force_structured && !looks_like_structured_pasted_markdown(&lines) {
            return false;
        }
        // Structured paste adds/removes entities along the root path and rebuilds metadata; the virtual tree must first explicitly materialize all logical roots,
        // otherwise unmaterialized text absent from `visible_blocks` would be silently lost during a local root replacement.
        if self.tree.is_virtual() && !self.ensure_full_tree_for_structural_command(cx) {
            return false;
        }
        let Some((target_blocks, location, prefix, suffix, cross_target)) =
            self.resolve_structured_paste_target(entity_id, cx)
        else {
            return false;
        };
        if target_blocks.is_empty() || location.parent.is_some() {
            return false;
        }
        for block in &target_blocks {
            let Some(block_location) = self.tree.find_block_location(block.entity_id()) else {
                return false;
            };
            if block_location.parent.is_some() {
                return false;
            }
        }
        let Some(nodes) = prepare_complete_nodes(&lines, true) else {
            return false;
        };
        let revision = Revision::from_u64(self.document.revision());
        let read_only = self.is_rendered_read_only();
        let mut roots = Vec::new();
        for node in &nodes {
            roots.push(self.materialize_pasted_node(node, read_only, revision, cx));
        }
        if roots.is_empty() {
            return false;
        }
        self.attach_structured_paste_prefix(&mut roots, prefix, read_only, revision, cx);
        self.attach_structured_paste_suffix(&mut roots, suffix, read_only, revision, cx);
        let focus_target = roots
            .last()
            .map(Entity::entity_id)
            .unwrap_or_else(|| target_blocks[0].entity_id());
        for block in target_blocks.iter().rev() {
            let _ = self.tree.remove_block_by_id_raw(block.entity_id(), cx);
        }
        let insert_index = location.index.min(self.tree.root_count());
        self.tree
            .insert_blocks_at_raw(None, insert_index, roots, cx);
        if cross_target {
            self.cross_block_selection = None;
            self.stable_cross_block_selection = None;
        }
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.rebuild_table_runtimes(cx);
        self.apply_presentation_state_to_blocks(cx);
        self.resubscribe_blocks(cx);
        self.sync_cross_block_selection_projection(cx);
        self.focus_block_on_next_frame(focus_target, cx);
        self.document
            .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
        self.commit_paste_tree(cx);
        self.sync_pasted_block_runtime_contexts(cx);
        true
    }

    /// Resolves the landing point, root-level insertion position, and prefix/suffix trees for single-block or cross-block structured paste.
    // Reason: keeps the existing paste target and selection return contract; remove once the domain type is extracted.
    #[allow(clippy::type_complexity)]
    fn resolve_structured_paste_target(
        &self,
        entity_id: Option<EntityId>,
        cx: &App,
    ) -> Option<(
        Vec<Entity<Block>>,
        crate::tree::BlockLocation,
        InlineTextTree,
        InlineTextTree,
        bool,
    )> {
        if let Some(selection) = self.cross_block_selection.as_ref() {
            let visible = self.tree.visible_blocks();
            let anchor_idx = visible
                .iter()
                .position(|item| item.entity.entity_id() == selection.anchor_block)?;
            let head_idx = visible
                .iter()
                .position(|item| item.entity.entity_id() == selection.head_block)?;
            let (start_idx, start_off, end_idx, end_off) = if anchor_idx <= head_idx {
                (
                    anchor_idx,
                    selection.anchor_offset,
                    head_idx,
                    selection.head_offset,
                )
            } else {
                (
                    head_idx,
                    selection.head_offset,
                    anchor_idx,
                    selection.anchor_offset,
                )
            };
            let start_block = visible.get(start_idx)?.entity.clone();
            let end_block = visible.get(end_idx)?.entity.clone();
            let (prefix, _) = start_block.read(cx).record.title.split_at(start_off);
            let (_, suffix) = end_block.read(cx).record.title.split_at(end_off);
            let target_blocks = visible
                .get(start_idx..=end_idx)?
                .iter()
                .map(|item| item.entity.clone())
                .collect::<Vec<_>>();
            let location = self.tree.find_block_location(start_block.entity_id())?;
            return Some((target_blocks, location, prefix, suffix, true));
        }
        let entity_id = entity_id?;
        let block = self.tree.block_entity_by_id(entity_id)?;
        let location = self.tree.find_block_location(entity_id)?;
        let clean_selected = block.read(cx).selection_clean_range();
        let (prefix, tail) = block.read(cx).record.title.split_at(clean_selected.start);
        let (_, suffix) = tail.split_at(clean_selected.end.saturating_sub(clean_selected.start));
        Some((vec![block], location, prefix, suffix, false))
    }

    /// Merges the selection prefix into the first structural block that can hold inline headings; otherwise inserts a paragraph prefix block.
    fn attach_structured_paste_prefix(
        &mut self,
        roots: &mut Vec<Entity<Block>>,
        prefix: InlineTextTree,
        read_only: bool,
        revision: Revision,
        cx: &mut Context<Self>,
    ) {
        if prefix.visible_text().is_empty() {
            return;
        }
        if let Some(first) = roots.first().cloned()
            && structured_node_supports_title_affix(first.read(cx).kind())
        {
            first.update(cx, |block, cx| {
                let old = block.record.title.clone();
                let mut combined = prefix.clone();
                combined.append_tree(old);
                block.record.set_title(combined);
                block.sync_render_cache();
                cx.notify();
            });
            return;
        }
        let prefix_block = new_structured_prefix_suffix_block(prefix, read_only, revision, cx);
        roots.insert(0, prefix_block);
    }

    /// Merges the selection suffix into the last structural block that can hold inline headings; otherwise appends a standalone paragraph suffix block.
    fn attach_structured_paste_suffix(
        &mut self,
        roots: &mut Vec<Entity<Block>>,
        suffix: InlineTextTree,
        read_only: bool,
        revision: Revision,
        cx: &mut Context<Self>,
    ) {
        if suffix.visible_text().is_empty() {
            return;
        }
        if let Some(last) = roots.last().cloned()
            && structured_node_supports_title_affix(last.read(cx).kind())
        {
            last.update(cx, |block, cx| {
                let old = block.record.title.clone();
                let mut combined = old;
                combined.append_tree(suffix.clone());
                block.record.set_title(combined);
                block.sync_render_cache();
                cx.notify();
            });
            return;
        }
        let suffix_block = new_structured_prefix_suffix_block(suffix, read_only, revision, cx);
        roots.push(suffix_block);
    }

    /// Replaces the current cross-block selection with new text, collapsing intermediate blocks and placing the cursor at the end of the inserted text.
    pub(super) fn replace_cross_block_selection(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        matches!(
            self.replace_cross_block_selection_impl(text, true, cx),
            CrossBlockReplaceOutcome::Applied
        )
    }

    /// Async image-specific entry: returns the exact replacement result so the caller can distinguish cancellation from commit failure and retain
    /// the pending-recovery image reference, instead of deleting a newly created file still referenced by the visible tree as an invalid target.
    pub(super) fn replace_cross_block_selection_without_focus_outcome(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> CrossBlockReplaceOutcome {
        self.replace_cross_block_selection_impl(text, false, cx)
    }

    fn replace_cross_block_selection_impl(
        &mut self,
        text: &str,
        focus_target: bool,
        cx: &mut Context<Self>,
    ) -> CrossBlockReplaceOutcome {
        if self.is_rendered_read_only() {
            return CrossBlockReplaceOutcome::NotApplicable;
        }
        // Cross-block selection replacement is still a complex structural command: the main contract materializes all roots first before collapsing intermediate blocks,
        // preventing a virtual viewport from seeing only local entities and accidentally deleting or omitting unmaterialized content.
        if !self.ensure_full_tree_for_structural_command(cx) {
            return CrossBlockReplaceOutcome::NotApplicable;
        }
        if focus_target
            && self.cross_block_selection.is_some()
            && self.paste_structured_markdown_with_prefix_suffix(None, text, false, cx)
        {
            return CrossBlockReplaceOutcome::Applied;
        }
        let Some(selection) = self.cross_block_selection.clone() else {
            return CrossBlockReplaceOutcome::NotApplicable;
        };
        let visible = self.tree.visible_blocks().to_vec();
        let resolve_idx = |entity_id: EntityId, stable_id: Option<uuid::Uuid>| {
            visible
                .iter()
                .position(|item| item.entity.entity_id() == entity_id)
                .or_else(|| {
                    let record_id = stable_id?;
                    visible
                        .iter()
                        .position(|item| item.entity.read(cx).record.id == record_id)
                })
        };
        let stable = self.stable_cross_block_selection.as_ref();
        let Some(anchor_idx) =
            resolve_idx(selection.anchor_block, stable.map(|s| s.anchor_record_id))
        else {
            // When no valid endpoint is found, keep the original selection state to prevent virtual eviction or temporary mismatch from silently swallowing the selection (BUG-032).
            return CrossBlockReplaceOutcome::NotApplicable;
        };
        let Some(head_idx) = resolve_idx(selection.head_block, stable.map(|s| s.head_record_id))
        else {
            return CrossBlockReplaceOutcome::NotApplicable;
        };
        self.cross_block_selection = None;
        self.stable_cross_block_selection = None;
        self.sync_cross_block_selection_projection(cx);
        let (start_idx, start_off, end_idx, end_off) = if anchor_idx <= head_idx {
            (
                anchor_idx,
                selection.anchor_offset,
                head_idx,
                selection.head_offset,
            )
        } else {
            (
                head_idx,
                selection.head_offset,
                anchor_idx,
                selection.anchor_offset,
            )
        };
        let start_block = visible[start_idx].entity.clone();
        let end_block = visible[end_idx].entity.clone();
        let (prefix_tree, _) = {
            let blk = start_block.read(cx);
            blk.record.title.split_at(start_off)
        };
        let (_, suffix_tree) = {
            let blk = end_block.read(cx);
            blk.record.title.split_at(end_off)
        };
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        for item in visible[start_idx + 1..=end_idx].iter().rev() {
            let _ = self
                .tree
                .remove_block_by_id_raw(item.entity.entity_id(), cx);
        }
        let focus_target_id = if normalized.contains('\n') {
            let mut parts = normalized.split('\n');
            let mut first_tree = prefix_tree;
            if let Some(first_part) = parts.next().filter(|s| !s.is_empty()) {
                first_tree.append_tree(InlineTextTree::plain(first_part.to_owned()));
            }
            start_block.update(cx, |blk, cx| {
                blk.record.set_title(first_tree);
                blk.sync_render_cache();
                cx.notify();
            });
            let rest: Vec<&str> = parts.collect();
            let mut inserted = Vec::with_capacity(rest.len());
            let mut last_caret = 0usize;
            for (idx, line) in rest.iter().enumerate() {
                let mut tree = InlineTextTree::plain((*line).to_owned());
                if idx + 1 == rest.len() {
                    last_caret = tree.visible_text().len();
                    tree.append_tree(suffix_tree.clone());
                }
                inserted.push(cx.new(|cx| {
                    Block::with_record(cx, BlockRecord::new(BlockKind::Paragraph, tree))
                }));
            }
            let last_block = inserted.last().cloned();
            if let Some(loc) = self.tree.find_block_location(start_block.entity_id()) {
                self.tree
                    .insert_blocks_at_raw(loc.parent, loc.index + 1, inserted, cx);
            }
            if let Some(last) = last_block {
                last.update(cx, |blk, cx| {
                    blk.move_to_with_preferred_x(last_caret, None, cx)
                });
                last.entity_id()
            } else {
                start_block.entity_id()
            }
        } else {
            let mut merged_tree = prefix_tree;
            if !normalized.is_empty() {
                merged_tree.append_tree(InlineTextTree::from_markdown(&normalized));
            }
            let caret = merged_tree.visible_text().len();
            merged_tree.append_tree(suffix_tree);
            start_block.update(cx, |blk, cx| {
                blk.record.set_title(merged_tree);
                blk.sync_render_cache();
                blk.move_to_with_preferred_x(caret, None, cx);
            });
            start_block.entity_id()
        };

        self.tree.rebuild_metadata_and_snapshot(cx);
        self.resubscribe_blocks(cx);
        if focus_target {
            self.focus_block_on_next_frame(focus_target_id, cx);
        }
        self.document
            .record_undo_capture_kind(UndoCaptureKind::NonCoalescible);
        if !self.commit_paste_tree(cx) {
            // On commit failure, keep the visible tree and pending-recovery input for the main contract's retry/copy-backup closure;
            // do not rebuild the projection to roll back, which would lose content the user just pasted or leave the pending payload inconsistent with the visible tree.
            self.cross_block_selection = None;
            self.stable_cross_block_selection = None;
            cx.notify();
            return CrossBlockReplaceOutcome::CommitFailed;
        }
        CrossBlockReplaceOutcome::Applied
    }

    fn is_ancestor_of(&self, candidate_ancestor: EntityId, mut node: EntityId) -> bool {
        while let Some(parent) = self
            .tree
            .find_block_location(node)
            .and_then(|loc| loc.parent)
        {
            if parent.entity_id() == candidate_ancestor {
                return true;
            }
            node = parent.entity_id();
        }
        false
    }

    fn find_enclosing_container(
        &self,
        mut node: EntityId,
        predicate: impl Fn(BlockKind) -> bool,
        cx: &Context<Self>,
    ) -> Option<EntityId> {
        let mut matched = None;
        loop {
            if self
                .tree
                .block_entity_by_id(node)
                .is_some_and(|e| predicate(e.read(cx).kind()))
            {
                matched = Some(node);
            }
            let Some(parent) = self
                .tree
                .find_block_location(node)
                .and_then(|loc| loc.parent)
            else {
                break;
            };
            node = parent.entity_id();
        }
        matched
    }
}

/// Only ordinary heading-like blocks can safely absorb selection prefix/suffix; tables/code/math must stay structurally independent.
fn structured_node_supports_title_affix(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Paragraph
            | BlockKind::Heading { .. }
            | BlockKind::HeadingListItem { .. }
            | BlockKind::BulletedListItem
            | BlockKind::NumberedListItem
            | BlockKind::TaskListItem { .. }
            | BlockKind::Quote
    )
}

/// Creates adjacent paragraph entities for structural blocks that cannot absorb prefix/suffix, keeping the same read-only and revision context.
fn new_structured_prefix_suffix_block(
    tree: InlineTextTree,
    read_only: bool,
    revision: Revision,
    cx: &mut Context<MarkdownView>,
) -> Entity<Block> {
    cx.new(move |cx| {
        let mut block = Block::with_record(cx, BlockRecord::new(BlockKind::Paragraph, tree));
        block.set_read_only(read_only);
        block.set_document_revision(revision);
        block
    })
}
