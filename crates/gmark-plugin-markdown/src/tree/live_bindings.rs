// @author kongweiguang

//! 顶层根块源码范围推导与基线装配，供 Live 范围事务校验原修订归属。
//!
//! 范围来自投影区域的真实 UTF-8 字节区间，并在安装时与投影源码逐字节核对；
//! 规范化序列化缓存仅用于判断根块内容是否变化，不作为直接改写全文的授权。

use std::ops::Range;

use gpui::App;

use crate::projection::region_rules::parse_list_marker;
use crate::projection::scanner::collect_list_item_region;
use crate::projection::{PreparedBlockNode, PreparedProjection, ProjectionRegionKind};

use super::DocumentTree;
use super::live_range::{LiveEditPlan, LiveRootBaseline, LiveRootUpdate, hash_source_text};
use crate::blocks::{Block, BlockKind, BlockRecord, CalloutVariant};

/// 单个根块在权威快照中的真实源码区间。
///
/// 安装与对齐只需要范围，不再为每根复制一份源码文本；真实源码由不可变快照按范围读取。
#[derive(Clone, Debug)]
pub(crate) struct DerivedRootSpan {
    pub range: Range<u64>,
    pub source_hash: u64,
}

/// 从快照区间计算根块指纹，供无源码副本的基线校验使用。
fn derived_span_with_hash(
    projection: &PreparedProjection,
    range: Range<u64>,
) -> Option<DerivedRootSpan> {
    let start = usize::try_from(range.start).ok()?;
    let end = usize::try_from(range.end).ok()?;
    let text = projection.snapshot().text_for_range(start..end).ok()?;
    Some(DerivedRootSpan {
        range,
        source_hash: hash_source_text(&text),
    })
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
            spans.push(derived_span_with_hash(
                projection,
                start as u64..end as u64,
            )?);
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
            spans.push(derived_span_with_hash(
                projection,
                (region_start + start) as u64..(region_start + end) as u64,
            )?);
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
        return derived_span_with_hash(projection, start as u64..end as u64);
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
    let region_start = entry.region.bytes.start;
    derived_span_with_hash(
        projection,
        (region_start + start) as u64..(region_start + end) as u64,
    )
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
            bindings.push(LiveRootBaseline {
                block_id: block.record.id.as_u128(),
                range: span.range.clone(),
                source_len: span.range.end.saturating_sub(span.range.start),
                source_hash: span.source_hash,
                baseline_epoch: block.content_epoch,
                is_list_item: cache.is_list_item,
                is_empty_paragraph: cache.is_empty_paragraph,
                meta_tag: block_meta_tag(block, cx),
            });
        }
        let binding_count = bindings.len();
        self.live_root_bindings = bindings;
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        self.live_root_deltas = vec![0; binding_count + 1];
        true
    }

    /// 为虚拟模式的全部逻辑根安装轻量源码基线：只保存范围/长度/代次与元数据指纹，
    /// 不创建实体也不复制根块文本；空文档与完整路径一致保留一个可编辑空段落根。
    ///
    /// 按区域批量推导范围，多根列表/表格只为该区域复制一次行文本，避免逐根重读造成平方级成本。
    pub(crate) fn install_virtual_live_root_bindings(
        &mut self,
        projection: &PreparedProjection,
        revision: u64,
    ) -> bool {
        let total = projection.root_count();
        if total == 0 {
            let record = BlockRecord::source_blank();
            self.live_root_bindings = vec![LiveRootBaseline {
                block_id: record.id.as_u128(),
                range: 0..0,
                source_len: 0,
                source_hash: hash_source_text(""),
                baseline_epoch: 0,
                is_list_item: false,
                is_empty_paragraph: true,
                meta_tag: record_meta_tag(&record, 0),
            }];
            self.live_baseline_revision = Some(revision);
            self.live_metadata_rebuilt = false;
            self.live_root_deltas = vec![0; 2];
            return true;
        }
        let mut bindings = Vec::with_capacity(total);
        for entry in projection.entries() {
            let nodes = entry.node;
            let produced = match nodes {
                Some(nodes) => nodes.len(),
                None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
            };
            if produced == 0 {
                continue;
            }
            if produced == 1 {
                let range = entry.region.bytes.start as u64..entry.region.bytes.end as u64;
                let node = nodes.and_then(|nodes| nodes.first());
                let Some(source_hash) = source_hash_for_range(projection, &range) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                push_virtual_binding(&mut bindings, entry.index, 0, range, node, source_hash);
                continue;
            }
            let Some(nodes) = nodes else {
                self.clear_live_root_bindings();
                return false;
            };
            let markdown = match projection.region_markdown(entry.index) {
                Ok(markdown) => markdown,
                Err(_) => {
                    self.clear_live_root_bindings();
                    return false;
                }
            };
            let lines = markdown.split('\n').collect::<Vec<_>>();
            let mut line_offsets = Vec::with_capacity(lines.len());
            let mut cursor = 0usize;
            let mut valid = true;
            for (line_index, line) in lines.iter().enumerate() {
                line_offsets.push(cursor);
                let Some(with_line) = cursor.checked_add(line.len()) else {
                    valid = false;
                    break;
                };
                cursor = with_line;
                if line_index + 1 < lines.len() {
                    let Some(with_newline) = cursor.checked_add(1) else {
                        valid = false;
                        break;
                    };
                    cursor = with_newline;
                }
            }
            if !valid || cursor != markdown.len() {
                self.clear_live_root_bindings();
                return false;
            }
            let base = entry.region.bytes.start as u64;
            let mut local_spans: Vec<(usize, usize)> = Vec::with_capacity(produced);
            match entry.region.kind {
                ProjectionRegionKind::List => {
                    let mut rel = 0usize;
                    while rel < lines.len() {
                        let Some(marker) = parse_list_marker(lines[rel]) else {
                            valid = false;
                            break;
                        };
                        let end = collect_list_item_region(&lines, rel, marker.indent_columns);
                        if end <= rel || end > lines.len() {
                            valid = false;
                            break;
                        }
                        local_spans.push((rel, end));
                        rel = end;
                    }
                }
                ProjectionRegionKind::RootTableCandidate if produced == lines.len() => {
                    for index in 0..lines.len() {
                        local_spans.push((index, index + 1));
                    }
                }
                _ => valid = false,
            }
            if !valid || local_spans.len() != produced {
                self.clear_live_root_bindings();
                return false;
            }
            for (local_ordinal, (start_line, end_line)) in local_spans.into_iter().enumerate() {
                let Some(&start) = line_offsets.get(start_line) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let Some(last_line) = end_line.checked_sub(1) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let Some(&last_start) = line_offsets.get(last_line) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let Some(line) = lines.get(last_line) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let Some(end) = last_start.checked_add(line.len()) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                let range = base.saturating_add(start as u64)..base.saturating_add(end as u64);
                let Some(source) = markdown.get(start..end) else {
                    self.clear_live_root_bindings();
                    return false;
                };
                push_virtual_binding(
                    &mut bindings,
                    entry.index,
                    local_ordinal,
                    range,
                    nodes.get(local_ordinal),
                    hash_source_text(source),
                );
            }
        }
        if bindings.len() != total {
            self.clear_live_root_bindings();
            return false;
        }
        self.live_root_bindings = bindings;
        self.live_baseline_revision = Some(revision);
        self.live_metadata_rebuilt = false;
        self.live_root_deltas = vec![0; total + 1];
        true
    }

    /// 复用旧实体时把其当前内容代次与指纹写回逻辑基线，保留投影范围与源码长度。
    pub(crate) fn refresh_virtual_live_binding_from_entity(
        &mut self,
        index: usize,
        entity: &gpui::Entity<Block>,
        cx: &gpui::App,
    ) -> bool {
        let Some(binding) = self.live_root_bindings.get_mut(index) else {
            return false;
        };
        let block = entity.read(cx);
        if binding.block_id != block.record.id.as_u128() {
            return false;
        }
        let cache = Self::build_root_markdown_cache(block, cx);
        binding.baseline_epoch = block.content_epoch;
        binding.is_list_item = cache.is_list_item;
        binding.is_empty_paragraph = cache.is_empty_paragraph;
        binding.meta_tag = block_meta_tag(block, cx);
        true
    }

    /// 虚拟投影重装复用旧实体时继承其稳定根身份，保证局部重扫/重启后行计划身份不漂移。
    pub(crate) fn adopt_virtual_root_identity(&mut self, index: usize, block_id: u128) -> bool {
        let Some(binding) = self.live_root_bindings.get_mut(index) else {
            return false;
        };
        binding.block_id = block_id;
        true
    }
}

mod binding_edits;
use binding_edits::*;
