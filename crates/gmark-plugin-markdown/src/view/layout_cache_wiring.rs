// @author kongweiguang

//! `MarkdownView` 与排版缓存的实际接线：帧级几何输入、稳定块签名、局部失效、
//! 视口优先刷新计划与 `DocumentMutationMap` 源码范围失效。
//!
//! 设计取舍：本模块只保存轻量签名与离屏队列，不持有正文或 GPUI 元素；真实排版
//! 结果位于 `TextLayoutCacheStore`，由 `BlockTextElement` 消费。渲染入口以真实
//! `ListState` 视口稳定块 ID 调用 `sync_layout_cache_frame_with_viewport`，再用
//! `take_deferred_layout_blocks` 分帧物化离屏块，使宽度/字体/缩放变化先完成视口，
//! 再按预算处理离屏内容；稳定 ID 为 `BlockRecord.id.as_u128()`，与 H 行计划的
//! `record_id` 同源。`ListState`、行高与视口判断仍由 H 独占，J 不复制行状态。

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use gmark_document_core::DocumentMutationMap;
use gmark_document_runtime::{DocumentEvent, DocumentId};
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_font_stack};
use gmark_ui::theme::{Theme, ThemeManager};
use gpui::{App, Bounds, Context, Pixels, Window, point, px};

use crate::blocks::element::{
    TextLayoutCacheStore, advance_layout_generation, invalidate_layout_cache_for_mutation,
    prune_stale_layout_blocks, record_layout_deferred_processed, record_layout_refresh_plan,
    set_text_layout_cache_budget, text_layout_cache_budget, text_layout_cache_stats,
};
use crate::render::layout_cache::{
    BlockLayoutId, DeferredLayoutQueue, LayoutCacheBudget, LayoutCacheStats, LayoutFrameInputs,
    LayoutRefreshPlan, LayoutView, SourceEditSpan, plan_global_layout_refresh,
};
use crate::tree::VisibleBlock;

use super::{MarkdownView, MarkdownViewMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BlockSignature {
    resource: u64,
    view: LayoutView,
}

/// 每个 `MarkdownView` 独立的轻量排版缓存状态；只记录签名与代次队列，不复制正文。
#[derive(Default)]
pub(crate) struct ViewLayoutCacheState {
    inputs: Option<LayoutFrameInputs>,
    generation: u64,
    queue: DeferredLayoutQueue,
    signatures: HashMap<BlockLayoutId, BlockSignature>,
}

impl ViewLayoutCacheState {
    /// 写入并返回块上一帧的资源/视图签名，供本帧判断是否只失效该块。
    fn remember_signature(
        &mut self,
        block_id: BlockLayoutId,
        signature: BlockSignature,
    ) -> Option<BlockSignature> {
        self.signatures.insert(block_id, signature)
    }

    /// 文档块数量长期变化时清理已经离开树的旧签名，避免映射无界增长。
    fn prune_signatures_if_sparse(&mut self, seen: &[BlockLayoutId]) {
        if self.signatures.len() <= seen.len().saturating_mul(4).saturating_add(256) {
            return;
        }
        let seen: std::collections::HashSet<BlockLayoutId> = seen.iter().copied().collect();
        self.signatures
            .retain(|block_id, _| seen.contains(block_id));
    }
}

/// 把窗格模式映射为缓存视图维度；Split 不与 Preview 共用键，避免右侧复用错误几何。
pub(super) fn layout_view_for_mode(mode: MarkdownViewMode) -> LayoutView {
    match mode {
        MarkdownViewMode::Live => LayoutView::Live,
        MarkdownViewMode::Preview => LayoutView::Preview,
        MarkdownViewMode::Source => LayoutView::Source,
        MarkdownViewMode::Split => LayoutView::Split,
    }
}

/// 统一 f32 位模式，消除 -0.0 造成的伪几何变化。
fn hash_f32(hasher: &mut DefaultHasher, value: f32) {
    if value == 0.0 {
        0_f32.to_bits().hash(hasher);
    } else {
        value.to_bits().hash(hasher);
    }
}

/// 只哈希影响几何的排版/主题令牌；颜色字段刻意排除，使纯配色切换不触发全量重排。
fn layout_geometry_tokens(theme: &Theme) -> u64 {
    let mut hasher = DefaultHasher::new();
    let typo = &theme.markdown_style.typography;
    let layout = &theme.markdown_style.layout;
    let blocks = &theme.markdown_style.blocks;
    let dims = &theme.dimensions;

    typo.body_font_family.hash(&mut hasher);
    typo.heading_font_family.hash(&mut hasher);
    typo.code_font_family.hash(&mut hasher);
    typo.mermaid_font_family.hash(&mut hasher);

    hash_f32(&mut hasher, typo.text_size);
    hash_f32(&mut hasher, typo.code_size);
    hash_f32(&mut hasher, typo.text_line_height);
    hash_f32(&mut hasher, typo.heading_line_height);
    hash_f32(&mut hasher, typo.script_scale);
    hash_f32(&mut hasher, typo.script_offset);
    for heading in [&typo.h1, &typo.h2, &typo.h3, &typo.h4, &typo.h5, &typo.h6] {
        hash_f32(&mut hasher, heading.size);
        hash_f32(&mut hasher, heading.line_height);
        hash_f32(&mut hasher, heading.margin_top);
        hash_f32(&mut hasher, heading.margin_bottom);
        hash_f32(&mut hasher, heading.weight.to_font_weight().0);
        heading.bottom_border.hash(&mut hasher);
    }
    hash_f32(&mut hasher, typo.table_header_weight.to_font_weight().0);
    hash_f32(&mut hasher, typo.callout_title_weight.to_font_weight().0);

    hash_f32(&mut hasher, layout.content_max_width);
    hash_f32(&mut hasher, layout.editor_padding);
    hash_f32(&mut hasher, layout.block_gap);
    hash_f32(&mut hasher, layout.nested_block_indent);

    for value in [
        blocks.quote_border_width,
        blocks.quote_padding_left,
        blocks.quote_padding_y,
        blocks.callout_padding_x,
        blocks.callout_padding_y,
        blocks.callout_body_gap,
        blocks.callout_radius,
        blocks.callout_border_width,
        blocks.callout_header_gap,
        blocks.callout_header_margin_bottom,
        blocks.code_block_padding_x,
        blocks.code_block_padding_y,
        blocks.code_block_radius,
        blocks.code_block_line_height,
        blocks.inline_code_pad_x,
        blocks.inline_code_pad_y,
        blocks.inline_code_radius,
        blocks.table_cell_padding_x,
        blocks.table_cell_padding_y,
        blocks.table_cell_min_height,
        blocks.table_radius,
        blocks.table_border_width,
        blocks.math_inline_pad_x,
        blocks.math_block_padding_y,
        blocks.math_block_radius,
        blocks.math_font_scale,
        blocks.image_radius,
        blocks.image_root_max_height,
        blocks.image_cell_max_height,
        blocks.image_caption_gap,
    ] {
        hash_f32(&mut hasher, value);
    }

    for value in [
        dims.editor_padding,
        dims.block_min_height,
        dims.code_block_padding_x,
        dims.code_block_padding_y,
        dims.block_padding_x,
        dims.block_padding_y,
        dims.block_gap,
        dims.nested_block_indent,
        dims.list_marker_gap,
        dims.list_marker_width,
        dims.ordered_list_marker_width,
        dims.task_checkbox_size,
        dims.task_checkbox_radius,
        dims.task_checkbox_border_width,
        dims.table_cell_padding_x,
        dims.table_cell_padding_y,
        dims.table_cell_min_height,
        dims.image_root_max_height,
        dims.image_cell_max_height,
        dims.centered_max_width,
        dims.footnote_padding_x,
        dims.footnote_padding_y,
    ] {
        hash_f32(&mut hasher, value);
    }
    dims.content_width_unlimited.hash(&mut hasher);
    hasher.finish()
}

/// 帧级字体度量指纹的纯哈希核心：同时哈希主字体族与回退链，使仅变更回退字体时也触发缓存失效。
fn frame_font_metrics_hash(
    theme: &Theme,
    editor_font: &ResolvedGpuiFont,
    window_font: &gpui::Font,
    rem_size: f32,
    scale_factor: f32,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    editor_font.hash(&mut hasher);
    let typo = &theme.markdown_style.typography;
    typo.body_font_family.hash(&mut hasher);
    typo.heading_font_family.hash(&mut hasher);
    typo.code_font_family.hash(&mut hasher);
    window_font.hash(&mut hasher);
    hash_f32(&mut hasher, rem_size);
    hash_f32(&mut hasher, scale_factor);
    hasher.finish()
}

/// 帧级字体度量指纹：字体族、回退链、实际文本样式、rem 与 DPI 缩放；颜色不参与。
fn frame_font_metrics(theme: &Theme, editor_font: &ResolvedGpuiFont, window: &Window) -> u64 {
    frame_font_metrics_hash(
        theme,
        editor_font,
        &window.text_style().font(),
        f32::from(window.rem_size()),
        window.scale_factor(),
    )
}

/// 用块最近真实 bounds 与滚动容器求纵向交集，作为 H 未提供视口提示时的回退。
fn block_intersects_viewport(bounds: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
    bounds.bottom() >= viewport.top() && bounds.top() <= viewport.bottom()
}

/// 解析当前编辑器字体族与回退链（用户设置优先，其次主题正文字体），与渲染入口保持一致。
pub(super) fn editor_font_spec_for_view(theme: &Theme, cx: &App) -> ResolvedGpuiFont {
    let raw = crate::settings::MarkdownEditorSettings::raw_editor_font_family(cx);
    if !raw.trim().is_empty() {
        let spec = resolve_gpui_font_stack(&raw);
        if spec.family.is_some() {
            return spec;
        }
    }
    resolve_gpui_font_stack(
        theme
            .markdown_style
            .typography
            .body_font_family
            .as_deref()
            .unwrap_or(""),
    )
}

/// 单帧块资源/视图采样；不持有块实体或正文，失效后再由 text element 重读。
struct BlockFrameSnapshot {
    id: BlockLayoutId,
    resource: u64,
    resource_refs: Vec<u64>,
}

impl MarkdownView {
    /// H 虚拟行计划入口：`viewport_hint` 传入实际物化/可见的稳定块身份，
    /// 其余块进入离屏队列；两者共用同一缓存键与预算，避免 H/J 各建一套状态。
    pub(super) fn sync_layout_cache_frame_with_viewport(
        &mut self,
        visible_blocks: &[VisibleBlock],
        viewport_hint: Option<&[BlockLayoutId]>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let theme = cx.global::<ThemeManager>().current_arc();
        let view = layout_view_for_mode(self.view_mode);
        let scroll_bounds = self.reading_viewport_bounds();
        let window_viewport = window.viewport_size();
        let viewport = if f32::from(scroll_bounds.size.width) > 1.0
            && f32::from(scroll_bounds.size.height) > 1.0
        {
            scroll_bounds
        } else {
            Bounds::new(point(px(0.0), px(0.0)), window_viewport)
        };
        let raw_width = if f32::from(scroll_bounds.size.width) > 1.0 {
            f32::from(scroll_bounds.size.width)
        } else {
            f32::from(window_viewport.width)
        };
        let content_width = (raw_width - 80.0).max(120.0);
        let max_width = (!theme.dimensions.content_width_unlimited)
            .then(|| theme.markdown_style.layout.content_max_width.max(360.0));
        let column_width = max_width
            .map_or(content_width, |max| content_width.min(max))
            .max(1.0);

        let viewport_hint_set: Option<std::collections::HashSet<BlockLayoutId>> =
            viewport_hint.map(|ids| ids.iter().copied().collect());
        let mut ordered_ids = Vec::with_capacity(visible_blocks.len());
        let mut viewport_ids = Vec::new();
        let mut snapshots = Vec::with_capacity(visible_blocks.len());
        let mut view_updates = Vec::new();
        let mut active_layout_id = None;
        for visible in visible_blocks {
            let block = visible.entity.read(cx);
            let id = block.layout_block_id();
            if block.layout_view != view {
                view_updates.push(visible.entity.clone());
            }
            let entity_id = visible.entity.entity_id();
            let in_viewport = viewport_hint_set.as_ref().map_or_else(
                || {
                    block
                        .last_bounds
                        .is_none_or(|bounds| block_intersects_viewport(bounds, viewport))
                },
                |hint| hint.contains(&id),
            );
            let active = self.active_block_id == Some(entity_id);
            if active {
                active_layout_id = Some(id);
            }
            ordered_ids.push(id);
            if in_viewport || active {
                viewport_ids.push(id);
            }
            snapshots.push(BlockFrameSnapshot {
                id,
                resource: block.layout_resource_signature(),
                resource_refs: block.layout_resource_refs(),
            });
        }
        for entity in view_updates {
            entity.update(cx, |block, _| block.layout_view = view);
        }

        let mut changed_blocks = Vec::new();
        for snapshot in &snapshots {
            let signature = BlockSignature {
                resource: snapshot.resource,
                view,
            };
            if let Some(previous) = self
                .layout_cache_state
                .remember_signature(snapshot.id, signature)
                && previous != signature
            {
                changed_blocks.push(snapshot.id);
            }
        }
        if !changed_blocks.is_empty() {
            TextLayoutCacheStore::invalidate_blocks(&changed_blocks, cx);
        }
        self.layout_cache_state
            .prune_signatures_if_sparse(&ordered_ids);

        let editor_font = editor_font_spec_for_view(&theme, cx);
        let frame_inputs = LayoutFrameInputs::new(
            column_width,
            frame_font_metrics(&theme, &editor_font, window),
            theme.markdown_style.typography.text_size,
            window.scale_factor(),
            view,
            layout_geometry_tokens(&theme),
        );
        if let Some(previous) = self.layout_cache_state.inputs {
            if !previous.geometry_matches(&frame_inputs) {
                self.layout_cache_state.generation =
                    self.layout_cache_state.generation.wrapping_add(1);
                let stale_blocks = advance_layout_generation(cx);
                let mut plan: LayoutRefreshPlan = plan_global_layout_refresh(
                    self.layout_cache_state.generation,
                    &ordered_ids,
                    &viewport_ids,
                    active_layout_id,
                );
                // 整体几何变化不做全树扫描：旧缓存先按代次置旧，视口/活动块立即失效，
                // 已缓存块的旧代次条目进入分帧清理队列；其余离屏块访问时按新几何键自然未命中。
                plan.deferred = stale_blocks;
                TextLayoutCacheStore::invalidate_blocks(&plan.immediate, cx);
                record_layout_refresh_plan(&plan, cx);
                self.layout_cache_state.queue.install(&plan);
                self.layout_cache_state.inputs = Some(frame_inputs);
                // 字体、字号、缩放或列宽变化会改变行高，同步触发比例锚点全量重测避免裁切或留白。
                self.rendered_virtual.remeasure_all();
            }
        } else {
            self.layout_cache_state.inputs = Some(frame_inputs);
        }

        // 失效完成后再登记本帧视图/资源引用，确保被本次刷新失效的目标仍能被
        // 资源完成回调按引用者定位；文字元素会紧随本函数完成实际排版。
        TextLayoutCacheStore::register_frame_blocks(
            snapshots
                .iter()
                .map(|snapshot| (snapshot.id, snapshot.resource_refs.clone())),
            cx,
        );
    }

    /// 资源尺寸/语言等影响几何的目标级失效：只删除该稳定块的排版缓存并清理签名，
    /// 供 K 完成/失败/淘汰回写后立即触发 J 重排，而不失效无关块。
    pub(super) fn invalidate_layout_block_entity(
        &mut self,
        entity_id: gpui::EntityId,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = self.tree.block_entity_by_id(entity_id) else {
            return;
        };
        let block_id = block.read(cx).layout_block_id();
        TextLayoutCacheStore::invalidate_blocks(&[block_id], cx);
        self.layout_cache_state.signatures.remove(&block_id);
    }

    /// 供 H 分帧处理离屏旧代次排版键：每帧最多取出一批，避免宽度/缩放变化扫描/重排全文。
    pub fn take_deferred_layout_blocks(
        &mut self,
        max_blocks: usize,
        cx: &mut Context<Self>,
    ) -> Vec<BlockLayoutId> {
        let batch = self.layout_cache_state.queue.take_batch(max_blocks);
        if !batch.is_empty() {
            // 只清理旧代次条目；若该块已在新代次重排，不得误删新条目。
            let _ = prune_stale_layout_blocks(&batch, cx);
            record_layout_deferred_processed(batch.len(), cx);
        }
        batch
    }

    /// 当前共享文字排版缓存统计，供诊断与行为测试核对实际重测次数。
    #[must_use]
    pub fn layout_cache_stats(&self, cx: &App) -> LayoutCacheStats {
        text_layout_cache_stats(cx)
    }

    #[must_use]
    pub fn layout_cache_budget(&self, cx: &App) -> LayoutCacheBudget {
        text_layout_cache_budget(cx)
    }

    pub fn set_layout_cache_budget(&mut self, budget: LayoutCacheBudget, cx: &mut Context<Self>) {
        set_text_layout_cache_budget(budget, cx);
    }

    /// 资源调度在完成/失效指定资源时调用：只使引用该资源的块排版条目失效，
    /// 图片/公式/图表更新不影响无关块。
    pub fn invalidate_layout_resource(
        &mut self,
        resource_id: u64,
        cx: &mut Context<Self>,
    ) -> Vec<BlockLayoutId> {
        TextLayoutCacheStore::invalidate_resource(resource_id, cx)
    }

    /// 按 `DocumentMutationMap` 的编辑范围与块源码范围做局部失效；由共享事件进入，
    /// 最终 2.1 集成可直接传入 `stable_block_identity.root_source_range`。
    pub(crate) fn invalidate_layout_cache_for_mutation(
        &mut self,
        mutation: &DocumentMutationMap,
        block_ranges: &[(BlockLayoutId, Range<u64>)],
        cx: &mut Context<Self>,
    ) -> Vec<BlockLayoutId> {
        let edits: Vec<SourceEditSpan> = mutation
            .edits()
            .iter()
            .map(|edit| SourceEditSpan::new(edit.range.clone(), edit.replacement_len))
            .collect();
        if edits.is_empty() {
            return Vec::new();
        }
        let invalidated = invalidate_layout_cache_for_mutation(&edits, block_ranges, cx);
        if !invalidated.is_empty() {
            let invalidated_set: std::collections::HashSet<BlockLayoutId> =
                invalidated.iter().copied().collect();
            self.layout_cache_state
                .signatures
                .retain(|block_id, _| !invalidated_set.contains(block_id));
        }
        invalidated
    }

    /// 共享文档事件入口：消费 `RevisionChanged` 携带的 `DocumentMutationMap`，
    /// 只按当前已物化/活跃块的局部源码范围做精确失效：按视口涉及的根子树计算块范围，
    /// 避免重建整棵树映射；离屏块缓存键使用内容指纹，变化后重新物化自然不命中旧键。
    pub(super) fn invalidate_layout_cache_for_shared_events(
        &mut self,
        events: &[DocumentEvent],
        document_id: DocumentId,
        cx: &mut Context<Self>,
    ) {
        let mut mutations: Vec<DocumentMutationMap> = Vec::new();
        for event in events {
            if let DocumentEvent::RevisionChanged {
                document_id: event_document_id,
                mutation,
                ..
            } = event
                && *event_document_id == document_id
            {
                mutations.push(mutation.clone());
            }
        }
        if mutations.is_empty() {
            return;
        }
        let mut entity_ids: std::collections::HashSet<gpui::EntityId> =
            std::collections::HashSet::new();
        for visible in self.rendered_materialized_blocks(cx) {
            entity_ids.insert(visible.entity.entity_id());
        }
        if let Some(entity_id) = self.active_block_id {
            entity_ids.insert(entity_id);
        }
        if entity_ids.is_empty() {
            return;
        }
        let mut root_indices = std::collections::HashSet::new();
        for entity_id in &entity_ids {
            let root_index = self.tree.root_index_for_entity(*entity_id).or_else(|| {
                self.table_cells.get(entity_id).and_then(|binding| {
                    self.tree
                        .root_index_for_entity(binding.table_block.entity_id())
                })
            });
            if let Some(index) = root_index {
                root_indices.insert(index);
            }
        }
        let mut block_ranges: Vec<(BlockLayoutId, Range<u64>)> = Vec::new();
        for root_index in root_indices {
            let Some(absolute_start) = self.tree.cached_root_source_start(root_index, cx) else {
                continue;
            };
            let Some(root) = (if self.tree.is_virtual() {
                self.tree.virtual_materialized_root(root_index)
            } else {
                self.tree.root_blocks().get(root_index).cloned()
            }) else {
                continue;
            };
            let (_, ranges) =
                crate::source_mapping::build_source_target_mappings_with_block_ranges_for_roots(
                    std::slice::from_ref(&root),
                    absolute_start,
                    cx,
                );
            for (entity_id, range) in ranges {
                if !entity_ids.contains(&entity_id) {
                    continue;
                }
                let Some(block) = self.tree.block_entity_by_id(entity_id) else {
                    continue;
                };
                block_ranges.push((
                    block.read(cx).layout_block_id(),
                    range.start as u64..range.end as u64,
                ));
            }
        }
        if block_ranges.is_empty() {
            return;
        }
        // 复用统一的 mutation 失效入口，保证共享事件与后续 2.1 身份范围接入
        // 共享同一份源码区间交集判断与签名清理语义。
        for mutation in &mutations {
            let _ = self.invalidate_layout_cache_for_mutation(mutation, &block_ranges, cx);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/view/layout_cache_wiring.rs"]
mod tests;
