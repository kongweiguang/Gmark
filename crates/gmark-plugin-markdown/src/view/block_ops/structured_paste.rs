// @author kongweiguang

use super::*;

impl MarkdownView {
    /// 把结构化粘贴（HTML/TSV/已有 Markdown）统一替换到单块或跨块选区，并保留
    /// 选区前后缀文字；只在根级完整落点、解析成功且能一次事务提交时返回 true。
    pub(in super::super) fn paste_structured_markdown_with_prefix_suffix(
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
        // 结构化粘贴会按根路径增删实体并重建元数据；虚拟树必须先显式物化全部逻辑根，
        // 否则未物化文本不在 visible_blocks 中会因局部根替换被静默丢失。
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

    /// 解析单块或跨块结构化粘贴的落点、根级插入位置以及选区前后缀树。
    // 原因：保留现有粘贴目标与选区返回契约，提取领域类型后移除。
    #[allow(clippy::type_complexity)]
    pub(super) fn resolve_structured_paste_target(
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

    /// 将选区前缀并入首个可容纳行内标题的结构块；不可容纳时插入段落前缀块。
    pub(super) fn attach_structured_paste_prefix(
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

    /// 将选区后缀并入末个可容纳行内标题的结构块；否则追加独立段落后缀块。
    pub(super) fn attach_structured_paste_suffix(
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

    /// 用新文本替换当前跨块选区，收拢中间块并将光标落在新插入文本末尾。
    pub(in super::super) fn replace_cross_block_selection(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        matches!(
            self.replace_cross_block_selection_impl(text, true, cx),
            CrossBlockReplaceOutcome::Applied
        )
    }

    /// 异步图片专用入口：返回精确替换结果，使调用方能区分取消与提交失败并保留
    /// 待恢复图片引用，而不是按目标失效清理仍被可见树引用的新建文件。
    pub(in super::super) fn replace_cross_block_selection_without_focus_outcome(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> CrossBlockReplaceOutcome {
        self.replace_cross_block_selection_impl(text, false, cx)
    }

    pub(super) fn replace_cross_block_selection_impl(
        &mut self,
        text: &str,
        focus_target: bool,
        cx: &mut Context<Self>,
    ) -> CrossBlockReplaceOutcome {
        if self.is_rendered_read_only() {
            return CrossBlockReplaceOutcome::NotApplicable;
        }
        // 跨块选区替换仍属于复杂结构命令：主目录约定先完整物化再收拢中间块，
        // 防止虚拟视口下只看到局部实体而误删或漏写未物化内容。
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
            // 未找到有效端点时保留原选区状态，防止虚拟驱逐或临时失配静默吞掉选区（BUG-032）。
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
            // 提交失败保留可见树与待恢复输入，供主目录重试/复制备份闭环；
            // 不再重建投影回滚，避免丢失用户刚粘贴的内容或让待恢复载荷与可见树不一致。
            self.cross_block_selection = None;
            self.stable_cross_block_selection = None;
            cx.notify();
            return CrossBlockReplaceOutcome::CommitFailed;
        }
        CrossBlockReplaceOutcome::Applied
    }

    pub(super) fn is_ancestor_of(&self, candidate_ancestor: EntityId, mut node: EntityId) -> bool {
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

    pub(super) fn find_enclosing_container(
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

/// 仅普通标题类块可安全吸收选区前后缀；表格/代码/公式等必须保持独立结构。
pub(super) fn structured_node_supports_title_affix(kind: BlockKind) -> bool {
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

/// 为无法吸收前后缀的结构块创建相邻段落实体，保持同一只读与修订上下文。
pub(super) fn new_structured_prefix_suffix_block(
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
