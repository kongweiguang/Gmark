// @author kongweiguang

//! `MarkdownView` 块树结构编辑、跨块导航、表格跨格移动与跨块选区替换操作。
//!
//! 职责单一：承接来自 `block_events.rs` 的结构变更与焦点迁移请求，统一维护
//! `DocumentTree` 不变量、`pending_focus_block` 延迟聚焦以及共享文档最小差分提交。

use gpui::{AppContext as _, Context, Entity, EntityId, px};

use crate::blocks::{Block, BlockDropPlacement, BlockKind, BlockRecord};
use crate::markdown::inline::InlineTextTree;

use super::MarkdownView;

impl MarkdownView {
    /// 登记下一渲染帧需要接管键盘焦点的目标块（`BlockEvent` 回调中无 `&mut Window`）。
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

    /// 跨可见块上下导航（`RequestFocusPrev` / `RequestFocusNext` / `RequestBlockUp` / `RequestBlockDown`）。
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
        }
    }

    /// 退格将当前块正文合并到前一个可编辑可见块末尾，并提升被合并块的子节点避免内容丢失。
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
        // 段首 Backspace 遇分隔线：直接删除分隔线块并保持当前块焦点。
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
        // 段首 Backspace 遇表格：将光标移至表格最后一个单元格末尾，不破坏表格结构。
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

    /// 列表项缩进：若前一个同级兄弟允许容纳子块，则将当前块移为其末尾子节点。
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

    /// 列表项反缩进：嵌套块提升到父块所在层级的紧邻后方；顶层列表/任务项则优雅退出恢复为普通段落。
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
                    blk.record.kind = BlockKind::Paragraph;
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

    /// 嵌套列表项退格降级为同深度子段落，保留层级归属仅去除列表标记。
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
            blk.record.kind = BlockKind::Paragraph;
            blk.record.raw_fallback = None;
            blk.sync_edit_mode_from_kind();
            blk.sync_render_cache();
            cx.notify();
        });
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.focus_block_on_next_frame(entity_id, cx);
        self.commit_tree_to_shared_document(cx);
    }

    /// 拖拽重排块位置（防止将父块拖入自身子树形成环）。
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
            // 若目标消失则安全插回文档末尾，防止丢失块内容。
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

    /// 在 Callout 标题按回车：确保存在首个正文段落子块并将焦点移入正文。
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

    /// 引用组回车跳出：在当前引用容器之后插入新的普通段落并聚焦。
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

    /// 跳出当前 Callout 容器，在其紧邻下方创建并聚焦普通段落。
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

    /// 用新文本替换当前跨块选区，收拢中间块并将光标落在新插入文本末尾。
    pub(super) fn replace_cross_block_selection(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.is_rendered_read_only() {
            return;
        }
        if !self.ensure_full_tree_for_structural_command(cx) {
            return;
        }
        let Some(selection) = self.cross_block_selection.take() else {
            return;
        };
        self.sync_cross_block_selection_projection(cx);
        let visible = self.visible_blocks_after_folds(cx);
        let Some(anchor_idx) = visible
            .iter()
            .position(|item| item.entity.entity_id() == selection.anchor_block)
        else {
            return;
        };
        let Some(head_idx) = visible
            .iter()
            .position(|item| item.entity.entity_id() == selection.head_block)
        else {
            return;
        };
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
            blk.record
                .title
                .split_at(blk.current_to_clean_offset(start_off))
        };
        let (_, suffix_tree) = {
            let blk = end_block.read(cx);
            blk.record
                .title
                .split_at(blk.current_to_clean_offset(end_off))
        };
        for item in visible[start_idx + 1..=end_idx].iter().rev() {
            let _ = self
                .tree
                .remove_block_by_id_raw(item.entity.entity_id(), cx);
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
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
                merged_tree.append_tree(InlineTextTree::plain(normalized));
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
        self.focus_block_on_next_frame(focus_target_id, cx);
        self.commit_tree_to_shared_document(cx);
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
