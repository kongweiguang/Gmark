// @author kongweiguang

//! 顶层根块源码范围推导与基线装配，供 Live 范围事务校验原修订归属。
//!
//! 范围来自投影区域的真实 UTF-8 字节区间，并在安装时与投影源码逐字节核对；
//! 规范化序列化缓存仅用于判断根块内容是否变化，不作为直接改写全文的授权。

use std::ops::Range;

use gpui::App;

use crate::projection::region_rules::parse_list_marker;
use crate::projection::scanner::collect_list_item_region;
use crate::projection::{PreparedProjection, ProjectionRegionKind};

use super::DocumentTree;
use super::live_range::{LiveEditPlan, LiveRootBaseline, LiveRootUpdate};
use crate::blocks::{Block, BlockKind, CalloutVariant};

/// 单个根块在权威快照中的真实源码区间。
#[derive(Clone, Debug)]
pub(crate) struct DerivedRootSpan {
    pub range: Range<u64>,
    pub source_text: String,
}

/// 从不可变 PreparedProjection 推导每个顶层根块的源码区间；无法无歧义拆分时返回 `None`。
pub(crate) fn derive_projection_root_spans(
    projection: &PreparedProjection,
) -> Option<Vec<DerivedRootSpan>> {
    let mut spans = Vec::new();
    for entry in projection.entries() {
        let produced = match entry.node {
            Some(nodes) => nodes.len(),
            None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
        };
        if produced == 0 {
            continue;
        }
        if produced == 1 {
            let start = entry.region.bytes.start;
            let end = entry.region.bytes.end;
            let source_text = projection.snapshot().text_for_range(start..end).ok()?;
            spans.push(DerivedRootSpan {
                range: start as u64..end as u64,
                source_text,
            });
            continue;
        }
        let markdown = projection.region_markdown(entry.index).ok()?;
        let lines = markdown
            .split('\n')
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        let mut line_offsets = Vec::with_capacity(lines.len());
        let mut cursor = 0usize;
        for (index, line) in lines.iter().enumerate() {
            line_offsets.push(cursor);
            cursor = cursor.checked_add(line.len())?;
            if index + 1 < lines.len() {
                cursor = cursor.checked_add(1)?;
            }
        }
        if cursor != markdown.len() {
            return None;
        }
        let region_start = entry.region.bytes.start;
        let mut push_local_span = |local: Range<usize>| -> Option<()> {
            let start_line = local.start;
            let last_line = local.end.checked_sub(1)?;
            let start = *line_offsets.get(start_line)?;
            let end = line_offsets
                .get(last_line)?
                .checked_add(lines.get(last_line)?.len())?;
            let text = markdown.get(start..end)?;
            spans.push(DerivedRootSpan {
                range: (region_start + start) as u64..(region_start + end) as u64,
                source_text: text.to_owned(),
            });
            Some(())
        };
        if entry.region.kind == ProjectionRegionKind::List && produced > 1 {
            let mut rel = 0usize;
            let mut local_spans = Vec::with_capacity(produced);
            while rel < lines.len() {
                let marker = parse_list_marker(lines.get(rel)?)?;
                let end = collect_list_item_region(&lines, rel, marker.indent_columns);
                if end <= rel || end > lines.len() {
                    return None;
                }
                local_spans.push(rel..end);
                rel = end;
            }
            if local_spans.len() != produced {
                return None;
            }
            for local in local_spans {
                push_local_span(local)?;
            }
            continue;
        }
        if entry.region.kind == ProjectionRegionKind::RootTableCandidate && produced == lines.len()
        {
            for line_index in 0..lines.len() {
                push_local_span(line_index..line_index + 1)?;
            }
            continue;
        }
        return None;
    }
    Some(spans)
}

/// 仅推导根块在投影快照中的字节范围，不复制文本；供分帧对齐在启动时做偏移链校验。
pub(crate) fn derive_projection_root_range_at(
    projection: &PreparedProjection,
    entry_index: Option<usize>,
    produced: usize,
    root_ordinal: usize,
) -> Option<Range<u64>> {
    let entry_index = entry_index?;
    let entry = projection.entry(entry_index)?;
    if produced <= 1 {
        let start = u64::try_from(entry.region.bytes.start).ok()?;
        let end = u64::try_from(entry.region.bytes.end).ok()?;
        return Some(start..end);
    }
    let markdown = projection.region_markdown(entry_index).ok()?;
    let lines = markdown
        .split('\n')
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let mut line_offsets = Vec::with_capacity(lines.len());
    let mut cursor = 0usize;
    for (index, line) in lines.iter().enumerate() {
        line_offsets.push(cursor);
        cursor = cursor.checked_add(line.len())?;
        if index + 1 < lines.len() {
            cursor = cursor.checked_add(1)?;
        }
    }
    let local = if entry.region.kind == ProjectionRegionKind::List {
        let mut rel = 0usize;
        let mut item_local = None;
        for item_index in 0..produced {
            let marker = parse_list_marker(lines.get(rel)?)?;
            let end = collect_list_item_region(&lines, rel, marker.indent_columns);
            if end <= rel || end > lines.len() {
                return None;
            }
            if item_index == root_ordinal {
                item_local = Some(rel..end);
                break;
            }
            rel = end;
        }
        item_local?
    } else if entry.region.kind == ProjectionRegionKind::RootTableCandidate
        && produced == lines.len()
        && root_ordinal < lines.len()
    {
        root_ordinal..root_ordinal + 1
    } else {
        return None;
    };
    let start = *line_offsets.get(local.start)?;
    let last_line = local.end.checked_sub(1)?;
    let end = line_offsets
        .get(last_line)?
        .checked_add(lines.get(last_line)?.len())?;
    let region_start = entry.region.bytes.start;
    Some((region_start + start) as u64..(region_start + end) as u64)
}

/// 按需推导单个顶层根块的源码区间；大结果分帧安装时每次只读取当前根块或其区域。
pub(crate) fn derive_projection_root_span_at(
    projection: &PreparedProjection,
    entry_index: usize,
    produced: usize,
    root_ordinal: usize,
) -> Option<DerivedRootSpan> {
    let entry = projection.entry(entry_index)?;
    if produced <= 1 {
        let start = entry.region.bytes.start;
        let end = entry.region.bytes.end;
        let source_text = projection.snapshot().text_for_range(start..end).ok()?;
        return Some(DerivedRootSpan {
            range: start as u64..end as u64,
            source_text,
        });
    }
    let markdown = projection.region_markdown(entry_index).ok()?;
    let lines = markdown
        .split('\n')
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let mut line_offsets = Vec::with_capacity(lines.len());
    let mut cursor = 0usize;
    for (index, line) in lines.iter().enumerate() {
        line_offsets.push(cursor);
        cursor = cursor.checked_add(line.len())?;
        if index + 1 < lines.len() {
            cursor = cursor.checked_add(1)?;
        }
    }
    if cursor != markdown.len() {
        return None;
    }
    let local = if entry.region.kind == ProjectionRegionKind::List && produced > 1 {
        let mut rel = 0usize;
        let mut item_local = None;
        for item_index in 0..produced {
            let marker = parse_list_marker(lines.get(rel)?)?;
            let end = collect_list_item_region(&lines, rel, marker.indent_columns);
            if end <= rel || end > lines.len() {
                return None;
            }
            if item_index == root_ordinal {
                item_local = Some(rel..end);
                break;
            }
            rel = end;
        }
        item_local?
    } else if entry.region.kind == ProjectionRegionKind::RootTableCandidate
        && produced == lines.len()
        && root_ordinal < lines.len()
    {
        root_ordinal..root_ordinal + 1
    } else {
        return None;
    };
    let start_line = local.start;
    let last_line = local.end.checked_sub(1)?;
    let start = *line_offsets.get(start_line)?;
    let end = line_offsets
        .get(last_line)?
        .checked_add(lines.get(last_line)?.len())?;
    let text = markdown.get(start..end)?;
    let region_start = entry.region.bytes.start;
    Some(DerivedRootSpan {
        range: (region_start + start) as u64..(region_start + end) as u64,
        source_text: text.to_owned(),
    })
}

impl DocumentTree {
    /// 安装与当前根块一一对齐的源码基线与修订号；数量或顺序不符时清空以触发保守路径。
    pub(crate) fn install_live_root_bindings(
        &mut self,
        revision: u64,
        spans: &[DerivedRootSpan],
        cx: &App,
    ) -> bool {
        if spans.len() != self.roots.len() || self.root_markdown_cache.len() != self.roots.len() {
            self.clear_live_root_bindings();
            return false;
        }
        let mut bindings = Vec::with_capacity(spans.len());
        for (index, span) in spans.iter().enumerate() {
            let root = &self.roots[index];
            let cache = &self.root_markdown_cache[index];
            let block = root.read(cx);
            let serialized = cache.lines.join("\n");
            bindings.push(LiveRootBaseline {
                block_id: block.record.id.as_u128(),
                range: span.range.clone(),
                source_text: span.source_text.clone(),
                baseline_serialized: serialized,
                is_list_item: cache.is_list_item,
                is_empty_paragraph: cache.is_empty_paragraph,
                meta_tag: block_meta_tag(block),
            });
        }
        let binding_count = bindings.len();
        self.live_root_bindings = bindings;
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        self.live_root_deltas = vec![0; binding_count + 1];
        true
    }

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
        let end = start.checked_add(binding.source_text.len() as u64)?;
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
        let cache = Self::build_root_markdown_cache(block, cx);
        LiveRootUpdate {
            block_id: block.record.id.as_u128(),
            serialized: cache.lines.join("\n"),
            is_empty_paragraph: cache.is_empty_paragraph,
            is_list_item: cache.is_list_item,
            meta_tag: block_meta_tag(block),
        }
    }

    pub(crate) fn live_root_meta_tag_at(&self, index: usize) -> Option<u64> {
        self.live_root_bindings
            .get(index)
            .map(|binding| binding.meta_tag)
    }

    /// 结构/恢复路径才物化全部根块当前范围；普通输入不调用，避免复制全根文本。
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
        for (index, update) in indices.iter().copied().zip(updates.iter()) {
            let delta = {
                let Some(binding) = self.live_root_bindings.get_mut(index) else {
                    return false;
                };
                if binding.block_id != update.block_id {
                    return false;
                }
                let old_len = binding.source_text.len();
                let mut new_source = binding.source_text.clone();
                let mut applied = false;
                for edit in edits
                    .iter()
                    .filter(|edit| edit.root_block_id == update.block_id)
                {
                    let Some(rel_start) = edit.edit_range.start.checked_sub(edit.root_range.start)
                    else {
                        return false;
                    };
                    let Some(rel_end) = edit.edit_range.end.checked_sub(edit.root_range.start)
                    else {
                        return false;
                    };
                    let Ok(rel_start) = usize::try_from(rel_start) else {
                        return false;
                    };
                    let Ok(rel_end) = usize::try_from(rel_end) else {
                        return false;
                    };
                    if new_source.get(rel_start..rel_end) != Some(edit.expected_source.as_str()) {
                        return false;
                    }
                    new_source.replace_range(rel_start..rel_end, &edit.replacement);
                    applied = true;
                }
                if applied && new_source != update.serialized {
                    return false;
                }
                if applied {
                    binding.source_text = new_source;
                }
                binding.baseline_serialized = update.serialized.clone();
                binding.is_list_item = update.is_list_item;
                binding.is_empty_paragraph = update.is_empty_paragraph;
                binding.meta_tag = update.meta_tag;
                binding.source_text.len() as i64 - old_len as i64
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
    #[allow(dead_code)]
    pub(crate) fn take_live_root_bindings_at_current(&mut self) -> Vec<LiveRootBaseline> {
        let mut bindings = std::mem::take(&mut self.live_root_bindings);
        for (index, binding) in bindings.iter_mut().enumerate() {
            let Some(range) = (|| {
                let shift = fenwick_prefix(&self.live_root_deltas, index);
                let start = shift_offset_u64(binding.range.start, shift)?;
                let end = start.checked_add(binding.source_text.len() as u64)?;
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
                let end = start
                    .checked_add(binding.source_text.len() as u64)
                    .ok_or(())?;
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
        let root = self.roots.get(index)?;
        Some(block_meta_tag(root.read(cx)))
    }

    /// 仅刷新单个根块的规范化缓存并返回当前更新描述，避免普通输入序列化整棵树。
    pub(crate) fn refresh_root_update_at(
        &mut self,
        index: usize,
        cx: &App,
    ) -> Option<LiveRootUpdate> {
        let root = self.roots.get(index)?.clone();
        let block = root.read(cx);
        let cache = Self::build_root_markdown_cache(block, cx);
        let serialized = cache.lines.join("\n");
        let update = LiveRootUpdate {
            block_id: block.record.id.as_u128(),
            serialized,
            is_empty_paragraph: cache.is_empty_paragraph,
            is_list_item: cache.is_list_item,
            meta_tag: block_meta_tag(block),
        };
        if let Some(slot) = self.root_markdown_cache.get_mut(index) {
            *slot = cache;
        }
        Some(update)
    }

    /// 结构事务路径需要全部根块的更新描述；仅在根身份序列发生变化时调用。
    #[allow(dead_code)]
    pub(crate) fn refresh_all_root_updates(&mut self, cx: &App) -> Option<Vec<LiveRootUpdate>> {
        let mut updates = Vec::with_capacity(self.roots.len());
        for index in 0..self.roots.len() {
            updates.push(self.refresh_root_update_at(index, cx)?);
        }
        Some(updates)
    }
}

fn fenwick_prefix(tree: &[i64], mut index: usize) -> i64 {
    let mut sum = 0i64;
    while index > 0 {
        sum += tree.get(index).copied().unwrap_or(0);
        index -= index.isolate_lowest_one();
    }
    sum
}

fn fenwick_add(tree: &mut [i64], index: usize, delta: i64) {
    let mut cursor = index.saturating_add(1);
    while cursor < tree.len() {
        tree[cursor] = tree[cursor].saturating_add(delta);
        cursor += cursor.isolate_lowest_one();
    }
}

fn shift_offset_u64(offset: u64, delta: i64) -> Option<u64> {
    shift_offset_i128(offset, i128::from(delta))
}

fn shift_offset_i128(offset: u64, delta: i128) -> Option<u64> {
    let shifted = i128::from(offset) + delta;
    u64::try_from(shifted).ok()
}

/// 仅摘要可 O(1) 读取的块元数据，用于在结构命令后定位候选根块而不序列化任何根文本。
fn block_meta_tag(block: &Block) -> u64 {
    fn mix(hash: &mut u64, value: u64) {
        *hash ^= value;
        *hash = hash.wrapping_mul(0x100000001b3);
    }
    let mut hash = 0xcbf29ce484222325u64;
    let kind_tag = match &block.record.kind {
        BlockKind::Paragraph => 1,
        BlockKind::Separator => 2,
        BlockKind::Heading { level } => 0x10 + u64::from(*level),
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
            mix(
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
    mix(&mut hash, kind_tag);
    mix(&mut hash, block.children.len() as u64);
    mix(
        &mut hash,
        block
            .record
            .raw_fallback
            .as_ref()
            .map_or(0, |raw| raw.len() as u64),
    );
    if let Some(table) = block.record.table.as_ref() {
        mix(&mut hash, table.header.len() as u64);
        mix(&mut hash, table.rows.len() as u64);
        mix(&mut hash, table.alignments.len() as u64);
        for alignment in &table.alignments {
            mix(&mut hash, *alignment as u64);
        }
    }
    hash
}
