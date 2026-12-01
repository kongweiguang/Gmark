// @author kongweiguang

//! `SharedMarkdownDocument` 与 `DocumentTree` / `SourceLine` 之间的双向同步、折叠可见性与查找高亮投影。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gmark_document::Revision;
use gmark_ui::text::{SourceLine, SourceLineEvent};
use gpui::{App, AppContext as _, Context, Entity, SharedString};

use crate::blocks::{Block, BlockKind};
use crate::find_replace::project_matches_to_lines;
use crate::markdown::image::parse_image_reference_definitions;
use crate::markdown::link::parse_link_reference_definitions;
use crate::markdown::table::TableColumnLayout;
use crate::projection::{PreparedBlockNode, PreparedSplitProjection, ProjectionRegionKind};
use crate::tree::VisibleBlock;
use crate::view_state::{callout_view_key, heading_view_key, table_view_key};

use super::table_runtime::TableCellRuntimeContext;
use super::{MarkdownView, MarkdownViewEvent};

impl MarkdownView {
    /// 从当前共享文档重建（或增量复用）`PreparedSplitProjection` 与 `DocumentTree`。
    pub(super) fn rebuild_projection_from_document(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.document.resident_snapshot() else {
            return;
        };
        let next_projection = match self.prepared_projection.as_ref() {
            Some(prev) => PreparedSplitProjection::from_snapshot_incremental(snapshot, prev),
            None => PreparedSplitProjection::from_snapshot(snapshot),
        };
        let raw_text = next_projection.source.clone();
        let image_defs = Arc::new(parse_image_reference_definitions(&raw_text));
        let link_defs = Arc::new(parse_link_reference_definitions(&raw_text));
        let base_dir = self
            .file_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());

        let mut roots = Vec::new();
        for (region, slot) in next_projection
            .regions
            .iter()
            .zip(next_projection.nodes.iter())
        {
            if let Some(nodes) = slot {
                for node in nodes.iter() {
                    roots.push(materialize_prepared_node(node, read_only, revision, cx));
                }
            } else if region.kind != ProjectionRegionKind::Blank
                && let Some(region_lines) = next_projection.lines.get(region.lines.clone())
            {
                // 兜底保护：任何非空区域都不允许静默丢弃正文。
                let fallback = PreparedBlockNode::leaf(crate::blocks::BlockRecord::raw_markdown(
                    region_lines.join("\n"),
                ));
                roots.push(materialize_prepared_node(
                    &fallback, read_only, revision, cx,
                ));
            }
        }
        if roots.is_empty() {
            roots.push(cx.new(|cx| {
                let mut block = Block::with_record(cx, crate::blocks::BlockRecord::paragraph(""));
                block.set_read_only(read_only);
                block.set_document_revision(revision);
                block
            }));
        }

        self.tree.replace_roots(roots, cx);
        self.rebuild_table_runtimes(cx);
        let footnote_registry = super::footnote_sync::build_footnote_registry(&self.tree, cx);
        self.footnote_registry = Arc::clone(&footnote_registry);
        for visible in self.tree.visible_blocks() {
            visible.entity.update(cx, |block, cx| {
                block.set_read_only(read_only);
                block.set_document_revision(revision);
                block.set_runtime_context_with_probe(
                    base_dir.clone(),
                    Arc::clone(&image_defs),
                    Arc::clone(&link_defs),
                    Arc::clone(&footnote_registry),
                    cx,
                );
            });
        }
        self.sync_table_cell_runtime_contexts(
            TableCellRuntimeContext {
                base_dir: base_dir.as_ref(),
                image_defs: &image_defs,
                link_defs: &link_defs,
                footnote_registry: &footnote_registry,
                read_only,
                revision,
            },
            cx,
        );

        if self
            .active_block_id
            .is_none_or(|id| self.tree.block_entity_by_id(id).is_none())
        {
            self.active_block_id = self
                .tree
                .visible_blocks()
                .first()
                .map(|block| block.entity.entity_id());
        }

        self.prepared_projection = Some(next_projection);
        self.apply_presentation_state_to_blocks(cx);
        self.resubscribe_blocks(cx);
        self.sync_live_cursor_and_selection(cx);
        self.sync_spellcheck_state(cx);
    }

    /// 将进程局部 `MarkdownViewState`（标题/Callout 折叠与表格列宽）同步应用到所有块。
    pub(super) fn apply_presentation_state_to_blocks(&mut self, cx: &mut Context<Self>) {
        let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
        let mut callout_counts: HashMap<(String, String), usize> = HashMap::new();
        let mut table_counts: HashMap<String, usize> = HashMap::new();

        for visible in self.tree.visible_blocks() {
            let (kind, text) = {
                let block = visible.entity.read(cx);
                (block.kind(), block.display_text().to_owned())
            };
            match kind {
                BlockKind::Heading { level } => {
                    let count = heading_counts.entry((level, text.clone())).or_insert(0);
                    let occurrence = *count;
                    *count += 1;
                    let level_tag = format!("h{level}");
                    let key = heading_view_key(&[level_tag.as_str()], &text, occurrence);
                    let collapsed = self
                        .view_state
                        .collapsed_headings
                        .get(&key)
                        .copied()
                        .unwrap_or(false);
                    visible.entity.update(cx, |block, cx| {
                        block.presentation_fold_key = Some(SharedString::from(key));
                        block.presentation_fold_heading = true;
                        block.presentation_collapsed = collapsed;
                        cx.notify();
                    });
                }
                BlockKind::Callout(variant) => {
                    let variant_key = variant.marker().to_owned();
                    let count = callout_counts
                        .entry((variant_key.clone(), text.clone()))
                        .or_insert(0);
                    let occurrence = *count;
                    *count += 1;
                    let key = callout_view_key(&[], &variant_key, &text, occurrence);
                    let collapsed = self
                        .view_state
                        .collapsed_callouts
                        .get(&key)
                        .copied()
                        .unwrap_or(false);
                    visible.entity.update(cx, |block, cx| {
                        block.presentation_fold_key = Some(SharedString::from(key));
                        block.presentation_fold_heading = false;
                        block.presentation_collapsed = collapsed;
                        cx.notify();
                    });
                }
                BlockKind::Table => {
                    let header_cells: Vec<String> = visible
                        .entity
                        .read(cx)
                        .record
                        .table
                        .as_ref()
                        .map(|table| {
                            table
                                .header
                                .iter()
                                .map(|cell| cell.visible_text().to_owned())
                                .collect()
                        })
                        .unwrap_or_default();
                    let header_sig = header_cells.join("|");
                    let count = table_counts.entry(header_sig).or_insert(0);
                    let occurrence = *count;
                    *count += 1;
                    let header_refs: Vec<&str> = header_cells.iter().map(String::as_str).collect();
                    let key = table_view_key(&[], &header_refs, occurrence);
                    let layout = self
                        .view_state
                        .table_column_widths
                        .get(&key)
                        .and_then(|fractions| TableColumnLayout::from_fractions(fractions));
                    visible.entity.update(cx, |block, cx| {
                        block.table_view_key = Some(SharedString::from(key));
                        block.set_table_column_layout(layout);
                        cx.notify();
                    });
                }
                _ => {
                    visible.entity.update(cx, |block, _| {
                        block.presentation_fold_key = None;
                        block.presentation_fold_heading = false;
                        block.presentation_collapsed = false;
                    });
                }
            }
        }
    }

    /// 返回考虑标题折叠与 Callout 折叠后的当前可见块列表。
    #[must_use]
    pub(super) fn visible_blocks_after_folds(&self, cx: &App) -> Vec<VisibleBlock> {
        let mut out = Vec::new();
        let mut hidden_heading_level: Option<u8> = None;
        let mut hidden_callout_anchors: HashSet<uuid::Uuid> = HashSet::new();

        for visible in self.tree.visible_blocks() {
            let block = visible.entity.read(cx);
            let kind = block.kind();
            if let BlockKind::Heading { level } = kind {
                if let Some(collapsed_level) = hidden_heading_level
                    && level <= collapsed_level
                {
                    hidden_heading_level = None;
                }
                if hidden_heading_level.is_none() {
                    out.push(visible.clone());
                    if block.presentation_collapsed {
                        hidden_heading_level = Some(level);
                    }
                }
                continue;
            }
            if hidden_heading_level.is_some() {
                continue;
            }
            if let Some(anchor) = block.callout_anchor
                && hidden_callout_anchors.contains(&anchor)
                && !kind.is_callout()
            {
                continue;
            }
            if kind.is_callout() && block.presentation_collapsed {
                hidden_callout_anchors.insert(block.record.id);
            }
            out.push(visible.clone());
        }
        out
    }

    /// 将块树中发生的编辑通过最小差分提交回 `SharedMarkdownDocument`，触发同文档兄弟窗格实时同步。
    pub(super) fn commit_tree_to_shared_document(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.tree.rebuild_metadata_and_snapshot(cx);
        self.refresh_footnote_registry(cx);
        let serialized = self.tree.markdown_text(cx);
        if let Ok(Some((revision, _))) = self.document.commit_minimal_text_change(&serialized) {
            self.last_observed_revision = revision.0;
            self.source_line_views.clear();
            self.source_line_subscriptions.clear();
            self.recompute_find_highlights(cx);
            self.schedule_recovery_persist(cx);
            self.bump_accessibility_revision();
            cx.emit(MarkdownViewEvent::ContentChanged {
                revision: revision.0,
                dirty: self.document.is_dirty(),
            });
            cx.notify();
        }
    }

    /// 确保源码模式的第 `line_index` 行拥有对应的 `Entity<SourceLine>` 并已同步查找高亮。
    pub(super) fn ensure_source_line(
        &mut self,
        line_index: usize,
        line_text: &str,
        cx: &mut Context<Self>,
    ) -> Entity<SourceLine> {
        let read_only = self.is_read_only();
        if let Some(existing) = self.source_line_views.get(&line_index).cloned() {
            existing.update(cx, |line, cx| {
                line.set_read_only(read_only);
                if line.text() != line_text {
                    let existing_len = line.text().len();
                    line.replace_text_in_visible_range(0..existing_len, line_text, None, false, cx);
                }
            });
            return existing;
        }
        let line_entity = cx.new(|cx| {
            let mut line = SourceLine::new(line_text.to_owned(), cx);
            line.set_read_only(read_only);
            line.set_syntax_highlight(Some("markdown"), None, None, cx);
            line
        });
        let sub = cx.subscribe(&line_entity, move |this, _, event, cx| match event {
            SourceLineEvent::Edited { text, .. } => {
                this.commit_source_line_edit(line_index, text, cx);
            }
            SourceLineEvent::SelectionChanged { range, reversed } => {
                this.sync_source_line_selection(line_index, range.clone(), *reversed);
                this.request_typewriter_scroll();
                cx.notify();
            }
            SourceLineEvent::ImeCompositionEnded { .. }
            | SourceLineEvent::ImeCompositionFinishFailed => {
                cx.notify();
            }
        });
        self.source_line_views
            .insert(line_index, line_entity.clone());
        self.source_line_subscriptions.insert(line_index, sub);
        self.apply_find_highlight_to_source_line(line_index, &line_entity, cx);
        line_entity
    }

    /// 将源码行编辑提交到 `SharedMarkdownDocument`，自动同步渲染树与兄弟窗格。
    fn commit_source_line_edit(
        &mut self,
        line_index: usize,
        new_line_text: &str,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            return;
        }
        let Some(range) = self.document.line_range(line_index as u64) else {
            return;
        };
        let current_text = self.document.text();
        let mut end = range.end as usize;
        if end > range.start as usize && current_text.as_bytes().get(end - 1) == Some(&b'\n') {
            end -= 1;
        }
        let replace_range = range.start..(end as u64);
        if let Ok((revision, _)) = self
            .document
            .replace_range(replace_range, new_line_text.to_owned())
        {
            self.last_observed_revision = revision.0;
            self.rebuild_projection_from_document(cx);
            self.recompute_find_highlights(cx);
            self.schedule_recovery_persist(cx);
            self.bump_accessibility_revision();
            cx.emit(MarkdownViewEvent::ContentChanged {
                revision: revision.0,
                dirty: self.document.is_dirty(),
            });
            cx.notify();
        }
    }

    /// 重新计算查找命中并投影到全部可见 `Block::find_match_ranges` 与已挂载 `SourceLine`。
    pub(super) fn recompute_find_highlights(&mut self, cx: &mut Context<Self>) {
        let text = self.document.text();
        self.find_state.recompute(&text, cx);
        self.sync_find_highlights_to_surfaces(cx);
    }

    /// 清空全部块（含表格单元格）与源码行上的查找高亮区间。
    pub(super) fn clear_find_highlights(&mut self, cx: &mut Context<Self>) {
        for visible in self.tree.visible_blocks() {
            visible.entity.update(cx, |block, cx| {
                if !block.find_match_ranges.is_empty() {
                    block.find_match_ranges.clear();
                    cx.notify();
                }
            });
        }
        self.clear_table_cell_find_highlights(cx);
        for line in self.source_line_views.values() {
            line.update(cx, |source_line, cx| {
                source_line.set_search_highlights(Vec::new(), None, cx);
            });
        }
    }

    /// 将当前 `find_state` 的命中投影到全部 `Block`（消费 `find_match_bg`/`find_match_active_bg`）和 `SourceLine`。
    pub(super) fn sync_find_highlights_to_surfaces(&mut self, cx: &mut Context<Self>) {
        if !self.find_state.visible || self.find_state.matches.is_empty() {
            self.clear_find_highlights(cx);
            return;
        }

        let by_line =
            project_matches_to_lines(&self.find_state.matches, self.find_state.active_index);
        for (&line_idx, line_entity) in &self.source_line_views {
            let (ranges, active) = by_line.get(&line_idx).cloned().unwrap_or_default();
            line_entity.update(cx, |source_line, cx| {
                source_line.set_search_highlights(ranges, active, cx);
            });
        }

        let query = self.find_state.query(cx);
        let options = self.find_state.options;
        let active_target_global = self.find_state.active_index;
        let mut seen_block_hits = 0usize;
        for visible in self.tree.visible_blocks() {
            if visible.entity.read(cx).kind() == BlockKind::Table {
                self.sync_table_find_highlights_for_block(
                    &visible.entity,
                    &query,
                    options,
                    active_target_global,
                    &mut seen_block_hits,
                    cx,
                );
                continue;
            }
            let display_text = visible.entity.read(cx).display_text().to_owned();
            let block_matches =
                crate::find_replace::compute_find_matches(&display_text, &query, options)
                    .unwrap_or_default();
            let mut ranges = Vec::with_capacity(block_matches.len());
            for hit in block_matches {
                let is_active = seen_block_hits == active_target_global;
                seen_block_hits += 1;
                ranges.push((hit.byte_range, is_active));
            }
            visible.entity.update(cx, |block, cx| {
                if block.find_match_ranges != ranges {
                    block.find_match_ranges = ranges;
                    cx.notify();
                }
            });
        }
    }

    fn apply_find_highlight_to_source_line(
        &self,
        line_index: usize,
        line_entity: &Entity<SourceLine>,
        cx: &mut Context<Self>,
    ) {
        if !self.find_state.visible || self.find_state.matches.is_empty() {
            return;
        }
        let by_line =
            project_matches_to_lines(&self.find_state.matches, self.find_state.active_index);
        if let Some((ranges, active)) = by_line.get(&line_index).cloned() {
            line_entity.update(cx, |source_line, cx| {
                source_line.set_search_highlights(ranges, active, cx);
            });
        }
    }

    /// 返回当前视图投影是否允许富文本块树被编辑。
    #[must_use]
    pub(super) fn is_rendered_read_only(&self) -> bool {
        self.is_read_only() || self.view_mode.is_read_only_projection()
    }
}

fn materialize_prepared_node(
    node: &PreparedBlockNode,
    read_only: bool,
    revision: Revision,
    cx: &mut App,
) -> Entity<Block> {
    let children = node
        .children
        .iter()
        .map(|child| materialize_prepared_node(child, read_only, revision, cx))
        .collect::<Vec<_>>();
    cx.new(|cx| {
        let mut block = Block::with_record(cx, node.record.clone());
        block.children = children;
        block.set_read_only(read_only);
        block.set_document_revision(revision);
        block
    })
}
