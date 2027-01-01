// @author kongweiguang

//! Bidirectional synchronization between `SharedMarkdownDocument` and `DocumentTree` / `SourceSurfaceView`, fold visibility, and find-highlight projection.

use std::collections::{HashMap, HashSet};

use gmark_document_core::SourceSelection;
use gpui::{App, Context, Entity, SharedString};

use crate::blocks::{Block, BlockKind};
use crate::markdown::table::{TableColumnLayout, TableData};
use crate::projection::{PreparedBlockNode, PreparedProjection};
use crate::tree::{DocumentTree, VisibleBlock};
use crate::view_state::{
    SharedMarkdownViewState, callout_view_key, canonical_table_header_signature,
    heading_key_from_normalized, normalized_heading_title, table_view_key,
};

use super::MarkdownView;
use super::derived_info::HeadingKeyUpdate;
use super::projection_runtime::{
    CachedVirtualTableIndex, ProjectionRuntime, VirtualTableIndexEntry,
};

/// Atomically migrate the fold-table state of a group of heading keys: snapshot all old key values first, then uniformly remove old/new keys and write back,
/// avoiding that when duplicate heading ordinals shift forward or swap, later headings read fold selections already deleted/overwritten by earlier headings.
fn migrate_heading_collapse_map(
    collapsed: &mut HashMap<String, bool>,
    migrations: &[(String, String)],
) {
    let values: Vec<(String, String, Option<bool>)> = migrations
        .iter()
        .map(|(old_key, new_key)| {
            (
                old_key.clone(),
                new_key.clone(),
                collapsed.get(old_key).copied(),
            )
        })
        .collect();
    for (old_key, new_key, _) in &values {
        collapsed.remove(old_key);
        collapsed.remove(new_key);
    }
    for (_, new_key, value) in &values {
        if let Some(value) = value {
            collapsed.insert(new_key.clone(), *value);
        }
    }
}

pub(in crate::view) struct TablePresentationKey {
    key: String,
    column_count: usize,
}

/// Read the table currently visible text header, unifying the input for projection counting and display keys.
fn table_header_cells(table: Option<&TableData>) -> Vec<String> {
    table
        .map(|table| {
            table
                .header
                .iter()
                .map(|cell| cell.visible_text().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Generate keys and counts from the actual header; ordinal grouping stays consistent with the visible-text input of `table_view_key`.
fn push_table_presentation_key(
    record_id: uuid::Uuid,
    table: Option<&TableData>,
    counts: &mut HashMap<String, usize>,
    keys: &mut HashMap<uuid::Uuid, TablePresentationKey>,
) {
    let header_cells = table_header_cells(table);
    let header_refs: Vec<&str> = header_cells.iter().map(String::as_str).collect();
    let header_sig = canonical_table_header_signature(&header_refs);
    let occurrence = counts.entry(header_sig).or_insert(0);
    let ordinal = *occurrence;
    *occurrence += 1;
    keys.insert(
        record_id,
        TablePresentationKey {
            key: table_view_key(&[], &header_refs, ordinal),
            column_count: header_cells.len(),
        },
    );
}

/// Generate non-virtual table display keys from currently visible blocks; key ordinals accumulate separately per normalized header signature.
pub(in crate::view) fn visible_table_presentation_keys(
    visible: &[VisibleBlock],
    cx: &App,
) -> HashMap<uuid::Uuid, TablePresentationKey> {
    let mut counts = HashMap::new();
    let mut keys = HashMap::new();
    for item in visible {
        let block = item.entity.read(cx);
        if block.kind() == BlockKind::Table {
            push_table_presentation_key(
                block.record.id,
                block.record.table.as_ref(),
                &mut counts,
                &mut keys,
            );
        }
    }
    keys
}

/// Recursively cache logical tables in projection DFS order, including tables outside the current virtual window.
fn collect_prepared_virtual_table_index_entries(
    node: &PreparedBlockNode,
    record_id: uuid::Uuid,
    root_ordinal: usize,
    entries: &mut Vec<VirtualTableIndexEntry>,
) {
    let root_kind = node.record.kind.clone();
    collect_prepared_virtual_table_index_entries_for_root(
        node,
        record_id,
        root_ordinal,
        &root_kind,
        entries,
    );
}

/// When recursively collecting tables, keep the owning top-level root block type for identity-migration validation during projection replacement.
fn collect_prepared_virtual_table_index_entries_for_root(
    node: &PreparedBlockNode,
    record_id: uuid::Uuid,
    root_ordinal: usize,
    root_kind: &BlockKind,
    entries: &mut Vec<VirtualTableIndexEntry>,
) {
    if node.record.kind == BlockKind::Table {
        let header_cells = table_header_cells(node.record.table.as_ref());
        let header_refs: Vec<&str> = header_cells.iter().map(String::as_str).collect();
        let canonical_header_sig = canonical_table_header_signature(&header_refs);
        entries.push(VirtualTableIndexEntry {
            record_id,
            root_ordinal,
            root_kind: root_kind.clone(),
            header_cells,
            canonical_header_sig,
        });
    }
    for (index, child) in node.children.iter().enumerate() {
        let child_id = crate::tree::derived_child_block_id(record_id, index);
        collect_prepared_virtual_table_index_entries_for_root(
            child,
            child_id,
            root_ordinal,
            root_kind,
            entries,
        );
    }
}

/// For virtual trees, migrate compatible keys by the complete table index of the new projection, and update materialized headers by stable identity.
pub(in crate::view) fn virtual_table_presentation_keys(
    tree: &DocumentTree,
    projection: &PreparedProjection,
    visible: &[VisibleBlock],
    runtime: &mut ProjectionRuntime,
    table_key_migrations: &mut Vec<(String, String)>,
    cx: &App,
) -> (HashMap<uuid::Uuid, TablePresentationKey>, bool) {
    let projection_revision = projection.revision().get();
    let index_was_current = runtime
        .virtual_table_index
        .as_ref()
        .is_some_and(|index| index.projection_revision == projection_revision);
    if !index_was_current {
        let previous_index = runtime.virtual_table_index.take();
        let previous_keys = runtime
            .previous_virtual_table_keys
            .take()
            .or_else(|| previous_index.map(|index| index.resolved_keys));
        let mut entries = Vec::new();
        for ordinal in 0..projection.root_count() {
            let Some(root_ref) = projection.root_ref(ordinal) else {
                continue;
            };
            let fallback = root_ref
                .node
                .is_none()
                .then(|| projection.root_node(ordinal))
                .flatten();
            let Some(node) = root_ref.node.or(fallback.as_ref()) else {
                continue;
            };
            let record_id = tree
                .live_root_bindings()
                .get(ordinal)
                .map(|binding| uuid::Uuid::from_u128(binding.block_id))
                .or_else(|| {
                    tree.virtual_materialized_root(ordinal)
                        .map(|entity| entity.read(cx).record.id)
                })
                .unwrap_or(node.record.id);
            collect_prepared_virtual_table_index_entries(node, record_id, ordinal, &mut entries);
        }
        let index = CachedVirtualTableIndex::new(projection_revision, entries);
        if let Some(previous_keys) = previous_keys {
            for (record_id, (new_key, new_column_count)) in &index.resolved_keys {
                let Some((old_key, old_column_count)) = previous_keys.get(record_id) else {
                    continue;
                };
                if old_key != new_key && old_column_count == new_column_count {
                    table_key_migrations.push((old_key.clone(), new_key.clone()));
                }
            }
        }
        runtime.virtual_table_index = Some(index);
    }

    let visible_headers = visible
        .iter()
        .filter_map(|item| {
            let block = item.entity.read(cx);
            (block.kind() == BlockKind::Table).then(|| {
                (
                    block.record.id,
                    table_header_cells(block.record.table.as_ref()),
                )
            })
        })
        .collect::<Vec<_>>();
    let Some(index) = runtime.virtual_table_index.as_mut() else {
        return (HashMap::new(), index_was_current);
    };
    for (record_id, header_cells) in &visible_headers {
        if index.header_cells_differ(*record_id, header_cells) {
            table_key_migrations.extend(
                index.update_table_header_and_collect_migrations(*record_id, header_cells.clone()),
            );
        }
    }

    let keys = visible_headers
        .into_iter()
        .filter_map(|(record_id, _)| {
            index
                .resolved_keys
                .get(&record_id)
                .map(|(key, column_count)| {
                    (
                        record_id,
                        TablePresentationKey {
                            key: key.clone(),
                            column_count: *column_count,
                        },
                    )
                })
        })
        .collect();
    (keys, index_was_current)
}

impl MarkdownView {
    /// Force synchronous rebuild of projection and block tree from the current shared document (initial open, reload, and explicit recovery paths).
    ///
    /// During installation, unchanged blocks are reused by old entity alignment; authoritative projection rebuild is frozen until pending-recovery input is backed up.
    pub(super) fn rebuild_projection_from_document(&mut self, cx: &mut Context<Self>) {
        self.projection_runtime.clear_virtual_table_index();
        self.cancel_pending_sticky_header_jump();
        self.cancel_pending_table_navigation_verify();
        self.active_sticky_table
            .set(super::sticky_table_header::ActiveStickyTableState::default());
        self.table_frame_state.borrow_mut().clear();
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        if self.pending_live_recovery.is_some() {
            return;
        }
        let Some(document_id) = self.document.document_id() else {
            return;
        };
        let Some(snapshot) = self.document.resident_snapshot() else {
            return;
        };
        self.cancel_projection_tasks();
        let target_revision = snapshot.revision().get();
        if let Some(outcome) = self
            .document
            .projection_coordinator
            .cached_for_revision(document_id, target_revision)
        {
            let _ = self.install_cached_projection_outcome(outcome, true, cx);
            return;
        }
        let projection = PreparedProjection::from_snapshot(document_id, snapshot);
        self.install_projection_result(projection, None, None, true, cx);
    }

    /// Synchronously apply the process-local `MarkdownViewState` (heading/Callout folding and table column widths) to all blocks.
    pub(super) fn apply_presentation_state_to_blocks(&mut self, cx: &mut Context<Self>) {
        self.rendered_plan_dirty = true;
        self.visible_render_cache_dirty = true;
        let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
        let mut callout_counts: HashMap<(String, String), usize> = HashMap::new();
        let visible = self.tree.visible_blocks().to_vec();
        let mut table_key_migrations = Vec::new();
        let mut virtual_index_was_current = false;
        let mut used_virtual_index = false;
        let table_keys = if self.tree.is_virtual() {
            if let Some(projection) = self.tree.virtual_projection_arc() {
                let (keys, index_was_current) = virtual_table_presentation_keys(
                    &self.tree,
                    &projection,
                    &visible,
                    &mut self.projection_runtime,
                    &mut table_key_migrations,
                    cx,
                );
                virtual_index_was_current = index_was_current;
                if visible.iter().all(|item| {
                    let block = item.entity.read(cx);
                    block.kind() != BlockKind::Table || keys.contains_key(&block.record.id)
                }) {
                    used_virtual_index = true;
                    keys
                } else {
                    self.projection_runtime.clear_virtual_table_index();
                    visible_table_presentation_keys(&visible, cx)
                }
            } else {
                self.projection_runtime.clear_virtual_table_index();
                visible_table_presentation_keys(&visible, cx)
            }
        } else {
            self.projection_runtime.clear_virtual_table_index();
            visible_table_presentation_keys(&visible, cx)
        };
        let mut compatible_table_ids = HashSet::new();
        for item in &visible {
            let block = item.entity.read(cx);
            if block.kind() != BlockKind::Table {
                continue;
            }
            let Some(new_key) = table_keys.get(&block.record.id) else {
                continue;
            };
            let Some(old_key) = block.table_view_key.as_deref() else {
                continue;
            };
            if old_key == new_key.key {
                continue;
            }
            let user_layout_matches = block
                .user_table_column_layout
                .as_ref()
                .is_some_and(|layout| layout.fractions().len() == new_key.column_count);
            let persisted_layout_matches = self
                .view_state
                .table_column_widths
                .get(old_key)
                .is_some_and(|fractions| fractions.len() == new_key.column_count);
            if user_layout_matches || persisted_layout_matches {
                let cached_migration_already_applied =
                    used_virtual_index && virtual_index_was_current;
                if !cached_migration_already_applied
                    && !table_key_migrations
                        .iter()
                        .any(|(from, to)| from == old_key && to == &new_key.key)
                {
                    table_key_migrations.push((old_key.to_owned(), new_key.key.clone()));
                }
                compatible_table_ids.insert(block.record.id);
            }
        }
        self.migrate_table_column_width_keys(&table_key_migrations, cx);

        for visible in visible {
            let kind = visible.entity.read(cx).kind();
            match kind {
                BlockKind::Heading { level } | BlockKind::HeadingListItem { level, .. } => {
                    let text = visible.entity.read(cx).display_text().to_owned();
                    let normalized_title = normalized_heading_title(&text);
                    let count = heading_counts
                        .entry((level, normalized_title.clone()))
                        .or_insert(0);
                    let occurrence = *count;
                    *count += 1;
                    let key = heading_key_from_normalized(level, &normalized_title, occurrence);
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
                    let text = visible.entity.read(cx).display_text().to_owned();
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
                    let record_id = visible.entity.read(cx).record.id;
                    let Some(table_key) = table_keys.get(&record_id) else {
                        continue;
                    };
                    let key = table_key.key.clone();
                    let column_count = table_key.column_count;
                    let layout = self
                        .view_state
                        .table_column_widths
                        .get(&key)
                        .and_then(|fractions| TableColumnLayout::from_fractions(fractions));
                    visible.entity.update(cx, |block, cx| {
                        let key_changed = block.table_view_key.as_deref() != Some(key.as_str());
                        if key_changed {
                            block.table_view_key = Some(SharedString::from(key.clone()));
                        }
                        let mut layout_changed = false;
                        match layout {
                            Some(next_layout) => {
                                if block.user_table_column_layout.as_ref() != Some(&next_layout)
                                    || block.table_column_layout.as_ref() != Some(&next_layout)
                                {
                                    block.set_table_column_layout(Some(next_layout));
                                    layout_changed = true;
                                }
                            }
                            None => {
                                let layout_column_count_changed =
                                    block.user_table_column_layout.as_ref().is_some_and(
                                        |current| current.fractions().len() != column_count,
                                    );
                                if layout_column_count_changed
                                    || (key_changed
                                        && !compatible_table_ids.contains(&record_id)
                                        && block.user_table_column_layout.is_some())
                                {
                                    block.set_table_column_layout(None);
                                    layout_changed = true;
                                }
                            }
                        }
                        if key_changed || layout_changed {
                            cx.notify();
                        }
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

    /// Batch-migrate heading fold keys and update materialized blocks; migrate fold state as a whole first, then write blocks,
    /// avoiding later-processed headings inheriting the fold selection of an earlier heading when duplicate heading ordinals shift forward/swap.
    pub(super) fn apply_heading_key_updates(
        &mut self,
        updates: &[HeadingKeyUpdate],
        cx: &mut Context<Self>,
    ) -> bool {
        if updates.is_empty() {
            return false;
        }
        self.migrate_collapsed_heading_keys(updates, cx);
        let mut pending = Vec::new();
        let mut repaired_collapsed_keys = Vec::new();
        for update in updates {
            let Some(block) = self
                .tree
                .block_entity_by_record_id(uuid::Uuid::from_u128(update.record_id))
            else {
                continue;
            };
            let (old_key, old_heading, old_collapsed) = {
                let block_ref = block.read(cx);
                (
                    block_ref.presentation_fold_key.clone(),
                    block_ref.presentation_fold_heading,
                    block_ref.presentation_collapsed,
                )
            };
            // When the same heading identity changes its fold key, keep its own fold state; only blocks receiving a fold key for the first time read the view state.
            let collapsed = if old_heading {
                old_collapsed
            } else {
                self.view_state
                    .collapsed_headings
                    .get(&update.new_key)
                    .copied()
                    .unwrap_or(false)
            };
            if old_heading
                && old_collapsed
                && !self
                    .view_state
                    .collapsed_headings
                    .get(&update.new_key)
                    .copied()
                    .unwrap_or(false)
            {
                self.view_state
                    .collapsed_headings
                    .insert(update.new_key.clone(), true);
                repaired_collapsed_keys.push(update.new_key.clone());
            }
            let key_same = old_key.as_deref() == Some(update.new_key.as_str());
            if key_same && old_heading && old_collapsed == collapsed {
                continue;
            }
            pending.push((block, old_collapsed, update.new_key.clone(), collapsed));
        }
        if !repaired_collapsed_keys.is_empty()
            && let Some(shared) = cx.try_global::<SharedMarkdownViewState>()
        {
            for key in repaired_collapsed_keys {
                shared.set_heading_collapsed(self.tab_state_id, key, true);
            }
        }
        let mut visibility_changed = false;
        for (block, old_collapsed, new_key, collapsed) in pending {
            visibility_changed |= old_collapsed != collapsed;
            block.update(cx, |block, cx| {
                block.presentation_fold_key = Some(SharedString::from(new_key));
                block.presentation_fold_heading = true;
                block.presentation_collapsed = collapsed;
                cx.notify();
            });
        }
        visibility_changed
    }

    /// Synchronously migrate column width keys of compatible tables; the local tab and the process-shared snapshot use the same atomic mapping.
    pub(super) fn migrate_table_column_width_keys(
        &mut self,
        migrations: &[(String, String)],
        cx: &mut Context<Self>,
    ) {
        if migrations.is_empty() {
            return;
        }
        self.view_state.migrate_table_column_width_keys(migrations);
        if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
            shared.update_tab(self.tab_state_id, |state| {
                state.migrate_table_column_width_keys(migrations);
            });
        }
    }

    /// Migrate fold selections from old heading keys to new keys; read the snapshot first, then uniformly remove old/new keys, and write back last,
    /// so each heading keeps its own fold state even when duplicate heading ordinals shift forward or swap.
    fn migrate_collapsed_heading_keys(
        &mut self,
        updates: &[HeadingKeyUpdate],
        cx: &mut Context<Self>,
    ) {
        let migrations: Vec<(String, String)> = updates
            .iter()
            .filter(|update| {
                if update.old_key.is_empty() || update.old_key == update.new_key {
                    return false;
                }
                // The projection installation phase may already have refreshed block keys and migrated fold state; avoid a second migration mistakenly deleting new keys.
                if let Some(block) = self
                    .tree
                    .block_entity_by_record_id(uuid::Uuid::from_u128(update.record_id))
                {
                    let block = block.read(cx);
                    if block.presentation_fold_heading
                        && block.presentation_fold_key.as_deref() == Some(update.new_key.as_str())
                    {
                        return false;
                    }
                }
                true
            })
            .map(|update| (update.old_key.clone(), update.new_key.clone()))
            .collect();
        if migrations.is_empty() {
            return;
        }
        migrate_heading_collapse_map(&mut self.view_state.collapsed_headings, &migrations);
        if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
            shared.update_tab(self.tab_state_id, |state| {
                migrate_heading_collapse_map(&mut state.collapsed_headings, &migrations);
            });
        }
    }

    /// When the outline is uninitialized or cache entries cannot be uniquely located, only recompute fold keys and fold states of currently materialized headings;
    /// duplicate heading occurrence ordinals are still determined by current visible block order, and fold state migrates by heading identity rather than full rebuild.
    pub(super) fn refresh_visible_heading_presentation(&mut self, cx: &mut Context<Self>) -> bool {
        let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
        let mut updates = Vec::new();
        for visible in self.tree.visible_blocks() {
            let kind = visible.entity.read(cx).kind();
            let Some(level) = kind.heading_level() else {
                continue;
            };
            let (text, old_key, old_heading, record_id) = {
                let block = visible.entity.read(cx);
                (
                    block.display_text().to_owned(),
                    block.presentation_fold_key.clone(),
                    block.presentation_fold_heading,
                    block.record.id.as_u128(),
                )
            };
            let normalized_title = normalized_heading_title(&text);
            let count = heading_counts
                .entry((level, normalized_title.clone()))
                .or_insert(0);
            let occurrence = *count;
            *count += 1;
            let new_key = heading_key_from_normalized(level, &normalized_title, occurrence);
            if old_key.as_deref() == Some(new_key.as_str()) && old_heading {
                continue;
            }
            updates.push(HeadingKeyUpdate {
                record_id,
                old_key: old_key.unwrap_or_default().to_string(),
                new_key,
            });
        }
        self.apply_heading_key_updates(&updates, cx)
    }

    /// Return the current visible block list considering heading folding and Callout folding; if the user disabled the `code_folding` preference, all blocks are always expanded.
    #[must_use]
    pub fn visible_blocks_after_folds(&self, cx: &App) -> Vec<VisibleBlock> {
        if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
            return self.tree.visible_blocks().to_vec();
        }
        let visible = self.tree.visible_blocks();
        let entries: Vec<super::fold_visibility::FoldVisibilityEntry<'_>> = visible
            .iter()
            .map(|visible| {
                let block = visible.entity.read(cx);
                super::fold_visibility::FoldVisibilityEntry {
                    record_id: block.record.id,
                    kind: &block.record.kind,
                    collapsed: block.presentation_collapsed,
                    fold_key: block.presentation_fold_key.as_deref(),
                    list_heading_anchor: block.list_heading_anchor,
                    callout_anchor: block.callout_anchor,
                }
            })
            .collect();
        let outcomes = super::fold_visibility::evaluate_fold_visibility(&entries);
        visible
            .iter()
            .zip(outcomes)
            .filter(|(_, outcome)| outcome.is_visible())
            .map(|(visible, _)| visible.clone())
            .collect()
    }

    /// Commit edits occurring in the block tree back to the `SharedMarkdownDocument`; normal input goes through range transactions, failures preserve pending-recovery input.
    pub(super) fn commit_tree_to_shared_document(&mut self, cx: &mut Context<Self>) {
        self.commit_live_tree_change(cx);
    }

    /// Recompute find matches and project them onto all visible `Block::find_match_ranges` and the embedded `SourceSurfaceView`.
    /// Return immediately when find is closed, avoiding whole-document materialization or complex regex computation for ineffective highlighting.
    pub(super) fn recompute_find_highlights(&mut self, cx: &mut Context<Self>) {
        if !self.find_state.visible {
            return;
        }
        if let Some(snapshot) = self.document.resident_snapshot() {
            let revision = snapshot.revision().get();
            let text = snapshot.text();
            self.find_state.recompute(&text, cx);
            self.find_matches_revision = revision;
        } else {
            let text = self.document.text();
            self.find_state.recompute(&text, cx);
            self.find_matches_revision = self.document.revision();
        }
        self.sync_find_highlights_to_surfaces(cx);
    }

    /// Clear find highlight ranges on all blocks (including table cells) and on the source surface.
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
        self.source_surface.update(cx, |source, cx| {
            source.set_search_query("", cx);
        });
    }

    /// Project the hits of the current `find_state` onto all `Block`s (consuming `find_match_bg`/`find_match_active_bg`) and the `SourceSurfaceView`.
    pub(super) fn sync_find_highlights_to_surfaces(&mut self, cx: &mut Context<Self>) {
        if !self.find_state.visible || self.find_state.matches.is_empty() {
            self.clear_find_highlights(cx);
            return;
        }

        self.sync_source_surface_search_highlights(cx);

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

    /// Return whether the current view projection allows the rich-text block tree to be edited.
    #[must_use]
    pub(super) fn is_rendered_read_only(&self) -> bool {
        self.is_read_only() || self.view_mode.is_read_only_projection()
    }

    /// Locate the target Live block via `source_mapping` from the shared document target `SourceSelection` and restore the in-block caret/selection.
    pub(super) fn restore_live_selection_from_document(
        &mut self,
        selection: SourceSelection,
        cx: &mut Context<Self>,
    ) -> Option<Entity<Block>> {
        let sel_range = selection.range();
        let reversed = selection.reversed();
        let head = selection.head.byte_offset as usize;
        let mappings = crate::source_mapping::build_source_target_mappings(&self.tree, cx);
        let target_mapping = mappings
            .iter()
            .find(|mapping| {
                head >= mapping.full_source_range.start && head <= mapping.full_source_range.end
            })
            .or_else(|| {
                mappings
                    .iter()
                    .rev()
                    .find(|mapping| mapping.full_source_range.start <= head)
            })
            .or_else(|| mappings.first())?;
        let entity = target_mapping.entity.clone();
        let map_source_to_content = |doc_offset: usize| -> usize {
            if target_mapping.source_to_content.is_empty() {
                return 0;
            }
            let rel = doc_offset
                .saturating_sub(target_mapping.full_source_range.start)
                .min(target_mapping.source_to_content.len().saturating_sub(1));
            target_mapping.source_to_content[rel]
        };
        let content_start = map_source_to_content(sel_range.start as usize);
        let content_end = map_source_to_content(sel_range.end as usize);

        entity.update(cx, |block, cx| {
            let (visible_start, visible_end) = if block.uses_raw_text_editing()
                || block.kind().is_code_block()
            {
                (content_start, content_end)
            } else {
                let map = block.record.title.markdown_offset_map();
                let clean_start = map.markdown_to_visible_offset(content_start);
                let clean_end = map.markdown_to_visible_offset(content_end);
                let range = block
                    .clean_to_current_range(clean_start.min(clean_end)..clean_start.max(clean_end));
                (range.start, range.end)
            };
            let text = block.display_text().to_owned();
            let lo = gmark_ui::text_editing::clamp_grapheme_boundary(
                &text,
                visible_start.min(visible_end),
                false,
            );
            let hi = gmark_ui::text_editing::clamp_grapheme_boundary(
                &text,
                visible_start.max(visible_end),
                false,
            );
            let range = lo.min(hi)..lo.max(hi);
            if range.is_empty() {
                block.assign_collapsed_selection_offset(
                    range.start,
                    crate::blocks::CollapsedCaretAffinity::Default,
                    None,
                );
            } else {
                block.selected_range = range;
                block.selection_reversed = reversed;
                block.sync_collapsed_caret_affinity();
            }
            cx.notify();
        });

        self.active_block_id = Some(entity.entity_id());
        self.pending_focus_block = Some(entity.entity_id());
        self.sync_live_cursor_and_selection(cx);
        let _ = self.document.set_selection(selection);
        Some(entity)
    }
}
