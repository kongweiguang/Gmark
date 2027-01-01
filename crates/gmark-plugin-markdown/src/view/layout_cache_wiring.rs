// @author kongweiguang

//! Actual wiring between `MarkdownView` and the typesetting cache: frame-level geometry inputs, stable block signatures, partial invalidation,
//! viewport-first refresh planning, and `DocumentMutationMap` source-range invalidation.
//!
//! Design trade-off: This module only retains lightweight signatures and off-screen queues, without
//! storing any body text or GPUI elements. The actual typesetting operations occur in
//! `TextLayoutCacheStore`, and are processed by `BlockTextElement`. The render process calls
//! `sync_layout_cache_frame_with_viewport`, using the stable block IDs of the real `ListState`
//! viewport. Then, `take_deferred_layout_blocks` is used to render off-screen blocks in batch mode.
//! Width/font/zoom adjustments are performed first, and off-screen content is processed afterward
//! within the budget. The stable IDs are `BlockRecord.id.as_u128()`, which share the same source as
//! the H row plan `record_id`. `ListState`, row heights, and viewport decisions are exclusively
//! handled by H; J does not copy any row states. `record_id` shares the same source as `ListState`,
//! row height, and viewport judgments.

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

/// Lightweight typesetting cache state independent per `MarkdownView`; only records signatures and generation queues, copying no body text.
#[derive(Default)]
pub(crate) struct ViewLayoutCacheState {
    inputs: Option<LayoutFrameInputs>,
    generation: u64,
    queue: DeferredLayoutQueue,
    signatures: HashMap<BlockLayoutId, BlockSignature>,
}

impl ViewLayoutCacheState {
    /// Write and return the block resource/view signature of the previous frame, used to decide whether only this block is invalidated this frame.
    fn remember_signature(
        &mut self,
        block_id: BlockLayoutId,
        signature: BlockSignature,
    ) -> Option<BlockSignature> {
        self.signatures.insert(block_id, signature)
    }

    /// When document block counts change over time, clean up signatures of blocks that left the tree, avoiding unbounded map growth.
    fn prune_signatures_if_sparse(&mut self, seen: &[BlockLayoutId]) {
        if self.signatures.len() <= seen.len().saturating_mul(4).saturating_add(256) {
            return;
        }
        let seen: std::collections::HashSet<BlockLayoutId> = seen.iter().copied().collect();
        self.signatures
            .retain(|block_id, _| seen.contains(block_id));
    }
}

/// Map pane modes to cache view dimensions; Split does not share keys with Preview, avoiding wrong geometry reuse on the right column.
pub(super) fn layout_view_for_mode(mode: MarkdownViewMode) -> LayoutView {
    match mode {
        MarkdownViewMode::Live => LayoutView::Live,
        MarkdownViewMode::Preview => LayoutView::Preview,
        MarkdownViewMode::Source => LayoutView::Source,
        MarkdownViewMode::Split => LayoutView::Split,
    }
}

/// Normalize f32 bit patterns, eliminating spurious geometry changes caused by -0.0.
fn hash_f32(hasher: &mut DefaultHasher, value: f32) {
    if value == 0.0 {
        0_f32.to_bits().hash(hasher);
    } else {
        value.to_bits().hash(hasher);
    }
}

/// Hash only layout/theme tokens affecting geometry; color fields are deliberately excluded, so pure palette switches never trigger full re-layout.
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

/// Pure hash core of the frame-level font metrics fingerprint: hashes both the primary font family and the fallback chain, so fallback-font-only changes also trigger cache invalidation.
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

/// Frame-level font metrics fingerprint: font family, fallback chain, actual text style, rem, and DPI scaling; colors do not participate.
fn frame_font_metrics(theme: &Theme, editor_font: &ResolvedGpuiFont, window: &Window) -> u64 {
    frame_font_metrics_hash(
        theme,
        editor_font,
        &window.text_style().font(),
        f32::from(window.rem_size()),
        window.scale_factor(),
    )
}

/// Compute vertical intersection using the block most recent real bounds and the scroll container, as fallback when H provides no viewport hint.
fn block_intersects_viewport(bounds: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
    bounds.bottom() >= viewport.top() && bounds.top() <= viewport.bottom()
}

/// Resolve the current editor font family and fallback chain (user settings first, then theme body font), consistent with the render entry.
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

/// Single-frame block resource/view sampling; holds no block entities or body text, re-read by the text element after invalidation.
struct BlockFrameSnapshot {
    id: BlockLayoutId,
    resource: u64,
    resource_refs: Vec<u64>,
}

impl MarkdownView {
    /// H virtual row plan entry: `viewport_hint` passes the stable block identities actually materialized/visible,
    /// and remaining blocks enter the off-screen queue; both share the same cache keys and budget, avoiding H/J each maintaining a separate state.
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
                // Overall geometry changes do no full-tree scan: old cache entries are first marked stale by generation, viewport/active blocks are invalidated immediately,
                // old-generation entries of cached blocks enter the frame-batch cleanup queue; remaining off-screen blocks naturally miss when accessed under the new geometry key.
                plan.deferred = stale_blocks;
                TextLayoutCacheStore::invalidate_blocks(&plan.immediate, cx);
                record_layout_refresh_plan(&plan, cx);
                self.layout_cache_state.queue.install(&plan);
                self.layout_cache_state.inputs = Some(frame_inputs);
                // Font, font size, zoom, or column width changes alter row heights, synchronously triggering full re-measurement of proportional anchors to avoid clipping or blank space.
                self.rendered_virtual.remeasure_all();
            }
        } else {
            self.layout_cache_state.inputs = Some(frame_inputs);
        }

        // Register this frame view/resource references only after invalidation completes, ensuring targets invalidated by this refresh can still be
        // located by reference holders in resource completion callbacks; text elements perform actual typesetting right after this function.
        TextLayoutCacheStore::register_frame_blocks(
            snapshots
                .iter()
                .map(|snapshot| (snapshot.id, snapshot.resource_refs.clone())),
            cx,
        );
    }

    /// Target-level invalidation of resource dimensions/language affecting geometry: only deletes typesetting cache entries of that stable block and clears signatures,
    /// triggering J re-layout immediately after K completion/failure/eviction writes back, without invalidating unrelated blocks.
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

    /// For H processing off-screen stale-generation layout keys in frame batches: at most one batch per frame, avoiding full-document scan/re-layout on width/zoom changes.
    pub fn take_deferred_layout_blocks(
        &mut self,
        max_blocks: usize,
        cx: &mut Context<Self>,
    ) -> Vec<BlockLayoutId> {
        let batch = self.layout_cache_state.queue.take_batch(max_blocks);
        if !batch.is_empty() {
            // Only clean old-generation entries; if the block already re-laid out in the new generation, new entries must not be mistakenly deleted.
            let _ = prune_stale_layout_blocks(&batch, cx);
            record_layout_deferred_processed(batch.len(), cx);
        }
        batch
    }

    /// Current shared text layout cache statistics, for diagnostics and behavioral tests verifying actual re-measurement counts.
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

    /// Called by the resource scheduler when completing/invalidating a given resource: only invalidates layout entries of blocks referencing that resource,
    /// so image/formula/diagram updates never affect unrelated blocks.
    pub fn invalidate_layout_resource(
        &mut self,
        resource_id: u64,
        cx: &mut Context<Self>,
    ) -> Vec<BlockLayoutId> {
        TextLayoutCacheStore::invalidate_resource(resource_id, cx)
    }

    /// Partial invalidation by intersecting edit ranges of the `DocumentMutationMap` with block source ranges; entered via shared events,
    /// and the final 2.1 integration can directly pass in `stable_block_identity.root_source_range`.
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

    /// Shared document event entry: consumes the `DocumentMutationMap` carried by `RevisionChanged`,
    /// performing precise invalidation only by local source ranges of currently materialized/active blocks: computes block ranges by the root subtrees the viewport involves,
    /// avoiding rebuilding the whole-tree mapping; off-screen block cache keys use content fingerprints and naturally miss old keys when re-materialized after changes.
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
        // Reuse the unified mutation invalidation entry, ensuring shared events and later 2.1 identity-range integration
        // share the same source-range intersection judgment and signature cleanup semantics.
        for mutation in &mutations {
            let _ = self.invalidate_layout_cache_for_mutation(mutation, &block_ranges, cx);
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/view/layout_cache_wiring.rs"]
mod tests;
