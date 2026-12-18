// @author kongweiguang

use super::*;

impl DocumentTree {
    pub(crate) fn clear_live_root_bindings(&mut self) {
        self.live_root_bindings.clear();
        self.live_baseline_revision = None;
        self.live_metadata_rebuilt = false;
        self.live_root_deltas.clear();
    }

    pub(crate) fn live_root_bindings(&self) -> &[LiveRootBaseline] {
        &self.live_root_bindings
    }

    pub(crate) fn live_baseline_revision(&self) -> Option<u64> {
        self.live_baseline_revision
    }

    // 原因：保留块级编辑契约供不同视图与测试共享，所有入口接入后移除。
    #[allow(dead_code)]
    pub(crate) fn replace_live_root_bindings(
        &mut self,
        revision: u64,
        bindings: Vec<LiveRootBaseline>,
    ) {
        let binding_count = bindings.len();
        self.live_root_bindings = bindings;
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        self.live_root_deltas = vec![0; binding_count + 1];
    }

    /// 返回指定根块在当前权威坐标中的范围；只读 Fenwick 前缀，不克隆根块文本。
    pub(crate) fn live_root_range_at(&self, index: usize) -> Option<Range<u64>> {
        let binding = self.live_root_bindings.get(index)?;
        let shift = fenwick_prefix(&self.live_root_deltas, index);
        let start = shift_offset_u64(binding.range.start, shift)?;
        let end = start.checked_add(binding.source_len)?;
        Some(start..end)
    }

    /// 批量读取当前根块范围（仅 u64 运算，不复制源文本），供投影实体对齐使用。
    pub(crate) fn live_root_ranges_at_current(&self) -> Vec<Range<u64>> {
        (0..self.live_root_bindings.len())
            .filter_map(|index| self.live_root_range_at(index))
            .collect()
    }

    /// 返回指定根块在当前权威坐标中的基线与当前范围（只克隆该根块文本）。
    pub(crate) fn live_root_baseline_at_current(&self, index: usize) -> Option<LiveRootBaseline> {
        let range = self.live_root_range_at(index)?;
        let mut current = self.live_root_bindings.get(index)?.clone();
        current.range = range;
        Some(current)
    }

    /// 从单个根实体生成更新描述，不修改既有树缓存；供局部结构事务只序列化受影响根块。
    pub(crate) fn live_root_update_for_entity(
        entity: &gpui::Entity<Block>,
        cx: &App,
    ) -> LiveRootUpdate {
        let block = entity.read(cx);
        let mut lines = Vec::new();
        if !Self::is_empty_root_paragraph(block) {
            Self::collect_single_block_markdown_lines(
                block,
                crate::blocks::ListLayout::root(),
                cx,
                &mut lines,
            );
        }
        LiveRootUpdate {
            block_id: block.record.id.as_u128(),
            serialized: lines.join("\n"),
            content_epoch: block_subtree_epoch(block, cx),
            is_empty_paragraph: Self::is_empty_root_paragraph(block),
            is_list_item: block.kind().is_list_item(),
            meta_tag: block_meta_tag(block, cx),
        }
    }

    pub(crate) fn live_root_meta_tag_at(&self, index: usize) -> Option<u64> {
        self.live_root_bindings
            .get(index)
            .map(|binding| binding.meta_tag)
    }

    /// 结构/恢复路径才物化全部根块当前范围；普通输入不调用，避免复制全根文本。
    // 原因：保留块级编辑契约供不同视图与测试共享，所有入口接入后移除。
    #[allow(dead_code)]
    pub(crate) fn materialize_live_root_bindings(&self) -> Option<Vec<LiveRootBaseline>> {
        let mut bindings = Vec::with_capacity(self.live_root_bindings.len());
        for index in 0..self.live_root_bindings.len() {
            bindings.push(self.live_root_baseline_at_current(index)?);
        }
        Some(bindings)
    }

    /// 将已提交的单批内容编辑原地合入根块基线与 Fenwick 偏移，不克隆未编辑根文本。
    pub(crate) fn apply_live_root_edits_incremental(
        &mut self,
        indices: &[usize],
        updates: &[LiveRootUpdate],
        edits: &[LiveEditPlan],
        revision: u64,
    ) -> bool {
        if indices.len() != updates.len() {
            return false;
        }
        let current_starts: Vec<Option<u64>> = indices
            .iter()
            .map(|index| {
                let binding = self.live_root_bindings.get(*index)?;
                let shift = fenwick_prefix(&self.live_root_deltas, *index);
                shift_offset_u64(binding.range.start, shift)
            })
            .collect();
        for ((index, update), current_start) in indices
            .iter()
            .copied()
            .zip(updates.iter())
            .zip(current_starts)
        {
            let delta = {
                let Some(binding) = self.live_root_bindings.get_mut(index) else {
                    return false;
                };
                if binding.block_id != update.block_id {
                    return false;
                }
                let old_len = binding.source_len;
                let Some(old_start) = current_start else {
                    return false;
                };
                let mut new_len = old_len;
                let mut applied = false;
                for edit in edits
                    .iter()
                    .filter(|edit| edit.root_block_id == update.block_id)
                {
                    let Some(rel_start) = edit.edit_range.start.checked_sub(old_start) else {
                        return false;
                    };
                    let Some(rel_end) = edit.edit_range.end.checked_sub(old_start) else {
                        return false;
                    };
                    if rel_start > rel_end || rel_end > new_len {
                        return false;
                    }
                    if edit.expected_source.len() as u64 != rel_end - rel_start {
                        return false;
                    }
                    let replacement_len = edit.replacement.len() as u64;
                    let Some(next_len) = new_len
                        .checked_sub(rel_end - rel_start)
                        .and_then(|value| value.checked_add(replacement_len))
                    else {
                        return false;
                    };
                    new_len = next_len;
                    applied = true;
                }
                if applied && new_len != update.serialized.len() as u64 {
                    return false;
                }
                binding.source_len = new_len;
                if applied {
                    binding.source_hash =
                        crate::tree::live_range::hash_source_text(&update.serialized);
                }
                binding.baseline_epoch = update.content_epoch;
                binding.is_list_item = update.is_list_item;
                binding.is_empty_paragraph = update.is_empty_paragraph;
                binding.meta_tag = update.meta_tag;
                new_len as i64 - old_len as i64
            };
            if delta != 0 {
                fenwick_add(&mut self.live_root_deltas, index, delta);
            }
        }
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        true
    }

    /// 将旧根块基线整体转换到当前坐标后移交给局部结构事务；调用后旧 Fenwick 偏移归零。
    // 原因：保留块级编辑契约供不同视图与测试共享，所有入口接入后移除。
    #[allow(dead_code)]
    pub(crate) fn take_live_root_bindings_at_current(&mut self) -> Vec<LiveRootBaseline> {
        let mut bindings = std::mem::take(&mut self.live_root_bindings);
        for (index, binding) in bindings.iter_mut().enumerate() {
            let Some(range) = (|| {
                let shift = fenwick_prefix(&self.live_root_deltas, index);
                let start = shift_offset_u64(binding.range.start, shift)?;
                let end = start.checked_add(binding.source_len)?;
                Some(start..end)
            })() else {
                self.live_root_bindings = bindings;
                return Vec::new();
            };
            binding.range = range;
        }
        self.live_root_deltas.clear();
        bindings
    }

    /// 局部结构编辑提交成功后原位替换受影响根块并平移后继范围，未变根文本保持 Arc/String 所有权。
    pub(crate) fn apply_local_structural_root_plan(
        &mut self,
        old_start: usize,
        old_end: usize,
        replacement: Vec<LiveRootBaseline>,
        suffix_delta: i64,
        revision: u64,
    ) -> bool {
        if old_start > old_end || old_end > self.live_root_bindings.len() {
            return false;
        }
        let mut old = std::mem::take(&mut self.live_root_bindings);
        if let Err(()) = (|| {
            for (index, binding) in old.iter_mut().enumerate() {
                let shift = fenwick_prefix(&self.live_root_deltas, index);
                let start = shift_offset_u64(binding.range.start, shift).ok_or(())?;
                let end = start.checked_add(binding.source_len).ok_or(())?;
                binding.range = start..end;
            }
            Ok::<(), ()>(())
        })() {
            self.live_root_bindings = old;
            return false;
        }
        let mut suffix = old.split_off(old_end);
        old.truncate(old_start);
        let mut next = old;
        next.extend(replacement);
        for binding in &mut suffix {
            let start = shift_offset_i128(binding.range.start, i128::from(suffix_delta));
            let end = shift_offset_i128(binding.range.end, i128::from(suffix_delta));
            let (Some(start), Some(end)) = (start, end) else {
                self.live_root_bindings.clear();
                return false;
            };
            binding.range = start..end;
        }
        next.extend(suffix);
        let count = next.len();
        self.live_root_bindings = next;
        self.live_root_deltas = vec![0; count + 1];
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        true
    }

    pub(crate) fn metadata_rebuilt_since_binding(&self) -> bool {
        self.live_metadata_rebuilt
    }

    pub(crate) fn clear_live_metadata_rebuilt(&mut self) {
        self.live_metadata_rebuilt = false;
    }

    pub(crate) fn root_meta_tag_at(&self, index: usize, cx: &App) -> Option<u64> {
        if let Some(state) = self.virtual_state.as_ref() {
            // 未物化的离屏根没有本地编辑，沿用基线指纹；已物化根读取当前块实体。
            return match state.materialized.get(&index) {
                Some(root) => Some(block_meta_tag(root.read(cx), cx)),
                None => self
                    .live_root_bindings
                    .get(index)
                    .map(|binding| binding.meta_tag),
            };
        }
        let root = self.roots.get(index)?;
        Some(block_meta_tag(root.read(cx), cx))
    }

    /// 仅刷新单个根块的规范化缓存并返回当前更新描述，避免普通输入序列化整棵树。
    pub(crate) fn refresh_root_update_at(
        &mut self,
        index: usize,
        cx: &App,
    ) -> Option<LiveRootUpdate> {
        let root = if let Some(state) = self.virtual_state.as_ref() {
            state.materialized.get(&index)?.clone()
        } else {
            self.roots.get(index)?.clone()
        };
        let block = root.read(cx);
        let cache = Self::build_root_markdown_cache(block, cx);
        let meta_tag = block_meta_tag(block, cx);
        let subtree_epoch = block_subtree_epoch(block, cx);
        // 仅聚焦或未编辑根块：包含全部后代的内容指纹与元数据指纹均未变时
        // 才无需序列化，返回与基线一致的轻量更新。
        let unchanged = self.live_root_bindings.get(index).is_some_and(|binding| {
            binding.block_id == block.record.id.as_u128()
                && binding.baseline_epoch == subtree_epoch
                && binding.meta_tag == meta_tag
                && binding.is_list_item == cache.is_list_item
                && binding.is_empty_paragraph == cache.is_empty_paragraph
        });
        let serialized = if unchanged {
            String::new()
        } else {
            let mut lines = Vec::new();
            if !cache.is_empty_paragraph {
                Self::collect_single_block_markdown_lines(
                    block,
                    crate::blocks::ListLayout::root(),
                    cx,
                    &mut lines,
                );
            }
            lines.join("\n")
        };
        let update = LiveRootUpdate {
            block_id: block.record.id.as_u128(),
            serialized,
            content_epoch: subtree_epoch,
            is_empty_paragraph: cache.is_empty_paragraph,
            is_list_item: cache.is_list_item,
            meta_tag,
        };
        if let Some(slot) = self.root_markdown_cache.get_mut(index) {
            *slot = cache;
        }
        Some(update)
    }

    /// 结构事务路径需要全部根块的更新描述；仅在根身份序列发生变化时调用。
    // 原因：保留块级编辑契约供不同视图与测试共享，所有入口接入后移除。
    #[allow(dead_code)]
    pub(crate) fn refresh_all_root_updates(&mut self, cx: &App) -> Option<Vec<LiveRootUpdate>> {
        let mut updates = Vec::with_capacity(self.roots.len());
        for index in 0..self.roots.len() {
            updates.push(self.refresh_root_update_at(index, cx)?);
        }
        Some(updates)
    }
}

pub(super) fn fenwick_prefix(tree: &[i64], mut index: usize) -> i64 {
    let mut sum = 0i64;
    while index > 0 {
        sum += tree.get(index).copied().unwrap_or(0);
        index -= index.isolate_lowest_one();
    }
    sum
}

pub(super) fn fenwick_add(tree: &mut [i64], index: usize, delta: i64) {
    let mut cursor = index.saturating_add(1);
    while cursor < tree.len() {
        tree[cursor] = tree[cursor].saturating_add(delta);
        cursor += cursor.isolate_lowest_one();
    }
}

pub(super) fn shift_offset_u64(offset: u64, delta: i64) -> Option<u64> {
    shift_offset_i128(offset, i128::from(delta))
}

pub(super) fn shift_offset_i128(offset: u64, delta: i128) -> Option<u64> {
    let shifted = i128::from(offset) + delta;
    u64::try_from(shifted).ok()
}

/// 从投影快照读取单根原文并计算指纹；仅投影安装时按根读取，不常驻源码副本。
pub(super) fn source_hash_for_range(
    projection: &PreparedProjection,
    range: &Range<u64>,
) -> Option<u64> {
    let start = usize::try_from(range.start).ok()?;
    let end = usize::try_from(range.end).ok()?;
    let text = projection.snapshot().text_for_range(start..end).ok()?;
    Some(hash_source_text(&text))
}

/// 追加一条轻量根源码基线；节点存在时读取记录元数据，未解析区域使用稳定回退 ID。
pub(super) fn push_virtual_binding(
    bindings: &mut Vec<LiveRootBaseline>,
    entry_index: usize,
    local_ordinal: usize,
    range: Range<u64>,
    node: Option<&PreparedBlockNode>,
    source_hash: u64,
) {
    let source_len = range.end.saturating_sub(range.start);
    if let Some(node) = node {
        let record = &node.record;
        let is_empty = record.kind == BlockKind::Paragraph
            && node.children.is_empty()
            && record
                .title
                .fragments
                .iter()
                .all(|fragment| fragment.text.is_empty());
        bindings.push(LiveRootBaseline {
            block_id: record.id.as_u128(),
            range,
            source_len,
            source_hash,
            baseline_epoch: 0,
            is_list_item: record.kind.is_list_item(),
            is_empty_paragraph: is_empty,
            meta_tag: prepared_node_meta_tag(node),
        });
    } else {
        let fallback_id = fallback_root_block_id(entry_index, local_ordinal);
        bindings.push(LiveRootBaseline {
            block_id: fallback_id.as_u128(),
            range,
            source_len,
            source_hash,
            baseline_epoch: 0,
            is_list_item: false,
            is_empty_paragraph: false,
            meta_tag: 0,
        });
    }
}

/// 为未解析区域生成跨重装稳定的回退根 ID，避免逻辑根身份随加载窗口抖动。
pub(super) fn fallback_root_block_id(entry_index: usize, local_ordinal: usize) -> uuid::Uuid {
    let mut value = (entry_index as u128) << 64 | local_ordinal as u128;
    value ^= 0x9e3779b97f4a7c15u128;
    uuid::Uuid::from_u128(value.max(1))
}

/// 从轻量节点记录生成与实体路径同构的元数据指纹（含递归子块，避免嵌套编辑漏检）。
pub(super) fn prepared_node_meta_tag(node: &PreparedBlockNode) -> u64 {
    let mut hash = record_meta_tag(&node.record, node.children.len());
    for child in &node.children {
        mix_meta(&mut hash, prepared_node_meta_tag(child));
    }
    hash
}

/// 摘要根块及其子树元数据；嵌套格式/类型变化也会改变根指纹，触发局部根提交。
pub(super) fn block_meta_tag(block: &Block, cx: &App) -> u64 {
    let mut hash = record_meta_tag(&block.record, block.children.len());
    for child in &block.children {
        mix_meta(&mut hash, block_meta_tag(child.read(cx), cx));
    }
    hash
}

/// Recursive subtree content epoch: mixes this block's own epoch with every
/// descendant so editing nested list/heading/quote/callout children invalidates
/// root dirty detection even though the root entity itself is untouched.
pub(super) fn block_subtree_epoch(block: &Block, cx: &App) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    mix_meta(&mut hash, block.content_epoch);
    for child in &block.children {
        mix_meta(&mut hash, block_subtree_epoch(child.read(cx), cx));
    }
    hash
}

pub(super) fn mix_meta(hash: &mut u64, value: u64) {
    *hash ^= value;
    *hash = hash.wrapping_mul(0x100000001b3);
}

/// 基于持久记录计算内容指纹；表格单元格内容也纳入，防止绕过 `sync_render_cache` 的表格改写漏检。
pub(super) fn record_meta_tag(record: &BlockRecord, child_count: usize) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    let kind_tag = match &record.kind {
        BlockKind::Paragraph => 1,
        BlockKind::Separator => 2,
        BlockKind::Heading { level } => 0x10 + u64::from(*level),
        BlockKind::HeadingListItem { level, marker } => {
            let marker_tag = match marker {
                crate::blocks::HeadingListMarker::Bulleted => 0,
                crate::blocks::HeadingListMarker::Numbered => 1,
            };
            0x40 + u64::from(*level) * 2 + marker_tag
        }
        BlockKind::BulletedListItem => 3,
        BlockKind::TaskListItem { checked } => 4 + u64::from(*checked),
        BlockKind::NumberedListItem => 6,
        BlockKind::Quote => 7,
        BlockKind::Callout(variant) => {
            let variant = match variant {
                CalloutVariant::Note => 1,
                CalloutVariant::Tip => 2,
                CalloutVariant::Important => 3,
                CalloutVariant::Warning => 4,
                CalloutVariant::Caution => 5,
            };
            0x20 + variant
        }
        BlockKind::FootnoteDefinition => 8,
        BlockKind::Table => 9,
        BlockKind::CodeBlock { language } => {
            mix_meta(
                &mut hash,
                language
                    .as_ref()
                    .map_or(0, |value| value.as_ref().len() as u64),
            );
            10
        }
        BlockKind::Comment => 11,
        BlockKind::HtmlBlock => 12,
        BlockKind::MathBlock => 13,
        BlockKind::MermaidBlock => 14,
        BlockKind::RawMarkdown => 15,
    };
    mix_meta(&mut hash, kind_tag);
    mix_meta(&mut hash, child_count as u64);
    mix_meta(
        &mut hash,
        record
            .raw_fallback
            .as_ref()
            .map_or(0, |raw| raw.len() as u64),
    );
    if let Some(table) = record.table.as_ref() {
        mix_meta(&mut hash, table.header.len() as u64);
        mix_meta(&mut hash, table.rows.len() as u64);
        mix_meta(&mut hash, table.alignments.len() as u64);
        for alignment in &table.alignments {
            mix_meta(&mut hash, *alignment as u64);
        }
        // 表格单元格直接改写 `record.table` 时不一定经过 `sync_render_cache`，
        // 把单元格可见内容纳入轻量指纹，避免漏掉表格编辑导致跳过序列化。
        for cell in &table.header {
            mix_cell(&mut hash, cell);
        }
        for row in &table.rows {
            mix_meta(&mut hash, row.len() as u64);
            for cell in row {
                mix_cell(&mut hash, cell);
            }
        }
    }
    hash
}

pub(super) fn mix_cell(hash: &mut u64, cell: &crate::markdown::inline::InlineTextTree) {
    mix_meta(hash, cell.fragments.len() as u64);
    for fragment in &cell.fragments {
        mix_meta(hash, fragment.text.len() as u64);
        for byte in fragment.text.as_bytes() {
            mix_meta(hash, *byte as u64);
        }
    }
}
