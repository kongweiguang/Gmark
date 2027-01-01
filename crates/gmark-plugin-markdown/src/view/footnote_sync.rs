// @author kongweiguang

//! Document-level footnote registry construction and bidirectional jump support for `MarkdownView`.
//!
//! Scans all footnote definition blocks (top-level or inside quote containers) and all inline `[^id]`
//! references in the current `DocumentTree` (including normal blocks and native table cells), assigning
//! document-order numbers and first-reference jump-back positions so inline superscripts, definition numbering, and return buttons stay consistent in real time.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, Context, Entity, EntityId};
use uuid::Uuid;

use crate::blocks::{Block, BlockKind};
use crate::markdown::footnote::{
    FootnoteDefinitionBinding, FootnoteReferenceLocation, FootnoteRegistry,
    FootnoteResolvedOccurrence,
};
use crate::markdown::inline::InlineTextTree;
use crate::projection::PreparedBlockNode;
use crate::tree::DocumentTree;

use super::MarkdownView;

/// Build the complete document-level [`FootnoteRegistry`] from the already constructed `DocumentTree`.
pub(super) fn build_footnote_registry(tree: &DocumentTree, cx: &App) -> Arc<FootnoteRegistry> {
    let visible = tree.visible_blocks();
    let mut definitions: HashMap<String, EntityId> = HashMap::new();

    for visible_block in visible {
        let block = visible_block.entity.read(cx);
        if block.kind() != BlockKind::FootnoteDefinition {
            continue;
        }
        let allow_definition = tree
            .find_block_location(visible_block.entity.entity_id())
            .is_some_and(|location| {
                location.parent.is_none()
                    || location
                        .parent
                        .as_ref()
                        .is_some_and(|parent| parent.read(cx).kind().is_quote_container())
            });
        if !allow_definition {
            continue;
        }
        definitions
            .entry(block.record.title.visible_text().to_string())
            .or_insert(visible_block.entity.entity_id());
    }

    let mut bindings: HashMap<String, FootnoteDefinitionBinding> = definitions
        .into_iter()
        .map(|(id, definition_entity_id)| {
            (
                id,
                FootnoteDefinitionBinding {
                    ordinal: None,
                    definition_entity_id,
                    first_reference: None,
                    definition_record_id: None,
                    definition_source_line: None,
                },
            )
        })
        .collect();

    let mut next_ordinal = 1usize;
    let mut occurrence_index = 0usize;
    let mut block_occurrences: HashMap<uuid::Uuid, Vec<FootnoteResolvedOccurrence>> =
        HashMap::new();

    for visible_block in visible {
        collect_block_footnote_occurrences(
            &visible_block.entity,
            &mut bindings,
            &mut next_ordinal,
            &mut occurrence_index,
            &mut block_occurrences,
            cx,
        );
        if visible_block.entity.read(cx).kind() == BlockKind::Table
            && let Some(runtime) = visible_block.entity.read(cx).shared_table_runtime()
        {
            for cell in &runtime.header {
                collect_block_footnote_occurrences(
                    cell,
                    &mut bindings,
                    &mut next_ordinal,
                    &mut occurrence_index,
                    &mut block_occurrences,
                    cx,
                );
            }
            for row in &runtime.rows {
                for cell in row {
                    collect_block_footnote_occurrences(
                        cell,
                        &mut bindings,
                        &mut next_ordinal,
                        &mut occurrence_index,
                        &mut block_occurrences,
                        cx,
                    );
                }
            }
        }
    }

    Arc::new(FootnoteRegistry {
        bindings,
        block_occurrences,
    })
}

fn collect_block_footnote_occurrences(
    entity: &Entity<Block>,
    bindings: &mut HashMap<String, FootnoteDefinitionBinding>,
    next_ordinal: &mut usize,
    occurrence_index: &mut usize,
    block_occurrences: &mut HashMap<uuid::Uuid, Vec<FootnoteResolvedOccurrence>>,
    cx: &App,
) {
    let block = entity.read(cx);
    let block_id = block.record.id;
    let entity_id = entity.entity_id();
    for fragment in &block.record.title.fragments {
        let Some(footnote) = fragment.footnote.as_ref() else {
            continue;
        };
        let ordinal = if let Some(binding) = bindings.get_mut(&footnote.id) {
            if binding.ordinal.is_none() {
                binding.ordinal = Some(*next_ordinal);
                *next_ordinal += 1;
            }
            if binding.first_reference.is_none() {
                binding.first_reference = Some(FootnoteReferenceLocation {
                    entity_id,
                    occurrence_index: *occurrence_index,
                    record_id: Some(block_id),
                    source_line: None,
                });
            }
            binding.ordinal
        } else {
            None
        };
        block_occurrences
            .entry(block_id)
            .or_default()
            .push(FootnoteResolvedOccurrence {
                id: footnote.id.clone(),
                ordinal,
                occurrence_index: *occurrence_index,
            });
        *occurrence_index += 1;
    }
}

/// Pre-order traversal of projection nodes (read-only borrow, no node cloning); definitions are only allowed at the root level or as direct children of quote containers.
fn walk_prepared_node_ref(
    node: &PreparedBlockNode,
    node_id: Uuid,
    is_root: bool,
    parent_is_quote: bool,
    visit: &mut impl FnMut(&PreparedBlockNode, Uuid, bool),
) {
    visit(node, node_id, is_root || parent_is_quote);
    let child_parent_is_quote = node.record.kind.is_quote_container();
    for (index, child) in node.children.iter().enumerate() {
        let child_id = crate::tree::derived_child_block_id(node_id, index);
        walk_prepared_node_ref(child, child_id, false, child_parent_is_quote, &mut *visit);
    }
}

/// Build the complete footnote semantic registry from the projection node/region index: creates no root entities and copies no full text;
/// immaterialized targets record stable IDs and projection line numbers, and individual roots are materialized on demand only when jumping.
fn build_virtual_footnote_registry_view(view: &MarkdownView, _cx: &App) -> Arc<FootnoteRegistry> {
    let Some(projection) = view.tree.virtual_projection_arc() else {
        return Arc::new(FootnoteRegistry::default());
    };
    let total = view.tree.virtual_logical_root_count();
    let synthetic_empty = projection.root_count() == 0;
    let entity_id_for_record = |record_id: Uuid| -> EntityId {
        view.tree
            .block_entity_by_record_id(record_id)
            .map(|entity| entity.entity_id())
            .unwrap_or_else(|| EntityId::from(crate::tree::virtual_row_key(record_id.as_u128())))
    };
    let mut definitions: HashMap<String, (Uuid, usize)> = HashMap::new();
    if !synthetic_empty {
        for ordinal in 0..total {
            let Some(root_ref) = projection.root_ref(ordinal) else {
                continue;
            };
            let Some(node) = root_ref.node else {
                continue;
            };
            let root_id = view
                .tree
                .live_root_bindings()
                .get(ordinal)
                .map(|binding| Uuid::from_u128(binding.block_id))
                .unwrap_or(node.record.id);
            let source_line = root_ref.region.lines.start;
            walk_prepared_node_ref(node, root_id, true, false, &mut |block, node_id, allow| {
                if allow && block.record.kind == BlockKind::FootnoteDefinition {
                    definitions
                        .entry(block.record.title.visible_text())
                        .or_insert((node_id, source_line));
                }
            });
        }
    }
    let mut bindings: HashMap<String, FootnoteDefinitionBinding> = definitions
        .into_iter()
        .map(|(id, (record_id, source_line))| {
            (
                id,
                FootnoteDefinitionBinding {
                    ordinal: None,
                    definition_entity_id: entity_id_for_record(record_id),
                    first_reference: None,
                    definition_record_id: Some(record_id),
                    definition_source_line: Some(source_line),
                },
            )
        })
        .collect();
    let mut next_ordinal = 1usize;
    let mut occurrence_index = 0usize;
    let mut block_occurrences: HashMap<Uuid, Vec<FootnoteResolvedOccurrence>> = HashMap::new();
    let collect_inline =
        |title: &InlineTextTree,
         block_id: Uuid,
         source_line: usize,
         bindings: &mut HashMap<String, FootnoteDefinitionBinding>,
         next_ordinal: &mut usize,
         occurrence_index: &mut usize,
         block_occurrences: &mut HashMap<Uuid, Vec<FootnoteResolvedOccurrence>>| {
            let entity_id = entity_id_for_record(block_id);
            for fragment in &title.fragments {
                let Some(footnote) = fragment.footnote.as_ref() else {
                    continue;
                };
                let ordinal = if let Some(binding) = bindings.get_mut(&footnote.id) {
                    if binding.ordinal.is_none() {
                        binding.ordinal = Some(*next_ordinal);
                        *next_ordinal += 1;
                    }
                    if binding.first_reference.is_none() {
                        binding.first_reference = Some(FootnoteReferenceLocation {
                            entity_id,
                            occurrence_index: *occurrence_index,
                            record_id: Some(block_id),
                            source_line: Some(source_line),
                        });
                    }
                    binding.ordinal
                } else {
                    None
                };
                block_occurrences
                    .entry(block_id)
                    .or_default()
                    .push(FootnoteResolvedOccurrence {
                        id: footnote.id.clone(),
                        ordinal,
                        occurrence_index: *occurrence_index,
                    });
                *occurrence_index += 1;
            }
        };
    if !synthetic_empty {
        for ordinal in 0..total {
            let Some(root_ref) = projection.root_ref(ordinal) else {
                continue;
            };
            let Some(node) = root_ref.node else {
                continue;
            };
            let root_id = view
                .tree
                .live_root_bindings()
                .get(ordinal)
                .map(|binding| Uuid::from_u128(binding.block_id))
                .unwrap_or(node.record.id);
            let source_line = root_ref.region.lines.start;
            walk_prepared_node_ref(node, root_id, true, false, &mut |block, node_id, _allow| {
                collect_inline(
                    &block.record.title,
                    node_id,
                    source_line,
                    &mut bindings,
                    &mut next_ordinal,
                    &mut occurrence_index,
                    &mut block_occurrences,
                );
                if block.record.kind == BlockKind::Table
                    && let Some(table) = block.record.table.as_ref()
                {
                    for (column, title) in table.header.iter().enumerate() {
                        let cell_id = crate::tree::virtual_table_cell_id(
                            node_id,
                            crate::markdown::table::TableCellPosition { row: 0, column },
                        );
                        collect_inline(
                            title,
                            cell_id,
                            source_line,
                            &mut bindings,
                            &mut next_ordinal,
                            &mut occurrence_index,
                            &mut block_occurrences,
                        );
                    }
                    for (row_index, row) in table.rows.iter().enumerate() {
                        for (column, title) in row.iter().enumerate() {
                            let cell_id = crate::tree::virtual_table_cell_id(
                                node_id,
                                crate::markdown::table::TableCellPosition {
                                    row: row_index + 1,
                                    column,
                                },
                            );
                            collect_inline(
                                title,
                                cell_id,
                                source_line.saturating_add(row_index + 2),
                                &mut bindings,
                                &mut next_ordinal,
                                &mut occurrence_index,
                                &mut block_occurrences,
                            );
                        }
                    }
                }
            });
        }
    }
    Arc::new(FootnoteRegistry {
        bindings,
        block_occurrences,
    })
}

impl MarkdownView {
    /// Virtual-mode footnote registry entry point; callers do not need to upgrade to the full tree.
    pub(super) fn build_virtual_footnote_registry(&self, cx: &App) -> Arc<FootnoteRegistry> {
        build_virtual_footnote_registry_view(self, cx)
    }

    /// The pre-refresh entry point before local commits only registers a dependency pending check; post-commit derived sync decides whether to rebuild based on `[^` reach.
    pub(super) fn refresh_footnote_registry(&mut self, _cx: &mut Context<Self>) {
        self.derived.request_footnote_refresh();
    }

    /// Rebuild the footnote registry when dependencies are touched or on full fallback, and sync the latest numbering and jump-back metadata to all blocks.
    pub(super) fn rebuild_footnote_registry_now(&mut self, cx: &mut Context<Self>) {
        let next_registry = if self.tree.is_virtual() {
            self.build_virtual_footnote_registry(cx)
        } else {
            build_footnote_registry(&self.tree, cx)
        };
        if self.footnote_registry == next_registry {
            return;
        }
        self.footnote_registry = next_registry;
        let registry = Arc::clone(&self.footnote_registry);
        for visible in self.tree.visible_blocks() {
            visible.entity.update(cx, |block, cx| {
                block.sync_footnote_registry(Arc::clone(&registry));
                cx.notify();
            });
        }
        for binding in self.table_cells.values() {
            binding.cell.update(cx, |block, cx| {
                block.sync_footnote_registry(Arc::clone(&registry));
                cx.notify();
            });
        }
    }

    /// Jump to the definition block for the given footnote identifier; returns `true` if the definition exists.
    pub(super) fn jump_to_footnote_definition(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        self.sync_derived_state(cx);
        let Some(binding) = self.footnote_registry.binding(id).cloned() else {
            return false;
        };
        if self.tree.is_virtual() {
            return self.focus_virtual_footnote_target(
                binding.definition_record_id,
                binding.definition_source_line,
                binding.definition_entity_id,
                cx,
            );
        }
        self.focus_rendered_block_target(binding.definition_entity_id, None, cx)
    }

    /// Jump back from a footnote definition block to its first reference position in the document; returns `true` if the reference exists.
    pub(super) fn jump_to_footnote_backref(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        self.sync_derived_state(cx);
        let Some((record_id, source_line, entity_id)) = self
            .footnote_registry
            .binding(id)
            .and_then(|binding| binding.first_reference.as_ref())
            .map(|reference| {
                (
                    reference.record_id,
                    reference.source_line,
                    reference.entity_id,
                )
            })
        else {
            return false;
        };
        if self.tree.is_virtual() {
            return self.focus_virtual_footnote_target(record_id, source_line, entity_id, cx);
        }
        self.focus_rendered_block_target(entity_id, None, cx)
    }

    /// Virtual footnote jump: first reuse a materialized entity by record ID, otherwise materialize the target root by projection source line and locate the stable sub-block.
    fn focus_virtual_footnote_target(
        &mut self,
        record_id: Option<Uuid>,
        source_line: Option<usize>,
        fallback_entity: EntityId,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut target = record_id
            .and_then(|record_id| self.tree.block_entity_by_record_id(record_id))
            .map(|entity| entity.entity_id());
        let mut scroll_line = source_line;
        if target.is_none()
            && let Some(line) = source_line
        {
            let _ = self.ensure_virtual_root_for_source_line(line, cx);
            target = record_id
                .and_then(|record_id| self.tree.block_entity_by_record_id(record_id))
                .map(|entity| entity.entity_id())
                .or_else(|| self.block_entity_for_source_line(line, cx));
        }
        if target.is_none() && self.table_cells.contains_key(&fallback_entity) {
            target = Some(fallback_entity);
        }
        let Some(target) = target else {
            return false;
        };
        if scroll_line.is_none() {
            scroll_line = self
                .document
                .line_for_offset(self.block_start_byte(record_id, target, cx))
                .map(|line| line as usize);
        }
        self.focus_rendered_block_target(target, scroll_line, cx)
    }

    /// Resolve the start position of the target block in the authoritative snapshot; used for footnote/navigation jump scrolling without explicit line numbers.
    fn block_start_byte(&self, record_id: Option<Uuid>, target: EntityId, cx: &App) -> u64 {
        if let Some(record_id) = record_id
            && let Some(ordinal) = self
                .virtual_record_root_index
                .get(&record_id.as_u128())
                .copied()
            && let Some(range) = self
                .prepared_projection
                .as_ref()
                .and_then(|projection| projection.root_range(ordinal))
        {
            return range.start;
        }
        let root_idx = self.tree.root_index_for_entity(target).unwrap_or(0);
        self.tree
            .cached_root_source_start(root_idx, cx)
            .unwrap_or(0) as u64
    }

    fn focus_rendered_block_target(
        &mut self,
        target: EntityId,
        source_line: Option<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tree.block_entity_by_id(target).is_none() && !self.table_cells.contains_key(&target)
        {
            return false;
        }
        self.active_block_id = Some(target);
        // Virtual lists position by row plan; scrolling is uniformly handed to the render entry so stale block bounds are not used after scrolling.
        self.pending_rendered_scroll_target = Some(target);
        self.pending_rendered_scroll_source_line = source_line;
        self.bump_accessibility_revision();
        cx.notify();
        true
    }

    /// Public read-only access to the current document-level footnote registry, for tests and external verification of reference linkage results.
    #[must_use]
    pub fn footnote_registry(&self) -> &FootnoteRegistry {
        &self.footnote_registry
    }
}
