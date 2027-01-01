// @author kongweiguang

//! Lightweight logical root records with on-demand entity materialization.
//!
//! Design constraints:
//! - Virtual mode keeps only the immutable projection and stable ranges as the logical truth; heavy `Entity<Block>`, table cells, and
//!   event subscriptions are created only inside the viewport plus a bounded buffer; released off-screen roots can still be losslessly rebuilt from projection and source ranges;
//! - All APIs accessing logical roots locate through the persistent region tree in O(log region count) without copying unloaded-region text;
//! - Unloaded regions must not participate in overwrite writes: whole-document serialization only slices the authoritative snapshot or concatenates already-edited entities per the original rules.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use gpui::{App, Entity, EntityId};
use uuid::Uuid;

use crate::blocks::{Block, BlockKind, CalloutVariant};
use crate::projection::{PreparedBlockNode, PreparedProjection};

use super::DocumentTree;

/// Maps a stable block UUID to a stable u64 key inside the virtual line plan; does not depend on transient GPUI EntityIds.
pub(crate) fn virtual_row_key(record_id: u128) -> u64 {
    let low = record_id as u64;
    let high = (record_id >> 64) as u64;
    (low ^ high.rotate_left(29)).max(1)
}

/// Derives a child block identity from the parent block's stable identity and child ordinal; repeated materialization or partial rescan keeps the same logical block identity.
pub(crate) fn derived_child_block_id(parent: Uuid, ordinal: usize) -> Uuid {
    let mixed = parent.as_u128().rotate_left(17)
        ^ (ordinal as u128)
            .wrapping_add(1)
            .wrapping_mul(0x9e3779b97f4a7c15u128);
    Uuid::from_u128(mixed.max(1))
}

/// Recursively writes deterministic stable identities into the root block and its descendants, so on-demand materialization and logical metadata always correspond one-to-one.
pub(crate) fn assign_virtual_node_ids(node: &mut PreparedBlockNode, root_id: Uuid) {
    node.record.id = root_id;
    assign_child_node_ids(node);
}

fn assign_child_node_ids(parent: &mut PreparedBlockNode) {
    let parent_id = parent.record.id;
    for (index, child) in parent.children.iter_mut().enumerate() {
        child.record.id = derived_child_block_id(parent_id, index);
        assign_child_node_ids(child);
    }
}

/// Derives stable record identities for virtual table cells; reservation materialization, footnote references, and edit write-back must use the same identity,
/// otherwise footnote positions or jump targets drift once the table slice is lazily created.
pub(crate) fn virtual_table_cell_id(
    table_id: Uuid,
    position: crate::markdown::table::TableCellPosition,
) -> Uuid {
    let ordinal = position
        .row
        .saturating_mul(4096)
        .saturating_add(position.column)
        .saturating_add(1);
    derived_child_block_id(table_id, ordinal)
}

/// Lightweight metadata for a logical root block participating in the virtual line plan; holds no GPUI entity or source text.
#[derive(Clone, Debug)]
pub struct VirtualBlockMeta {
    pub record_id: Uuid,
    pub root_index: usize,
    pub kind: BlockKind,
    pub is_root: bool,
    pub is_empty_paragraph: bool,
    pub is_source_blank: bool,
    pub callout_anchor: Option<Uuid>,
    pub callout_variant: Option<CalloutVariant>,
    pub footnote_anchor: Option<Uuid>,
    pub list_heading_anchor: Option<Uuid>,
    pub quote_group_anchor: Option<Uuid>,
    pub visible_quote_group_anchor: Option<Uuid>,
    pub table_body_rows: usize,
    pub code_line_count: usize,
    /// Folding key text carried only by headings and Callouts, avoiding body text copies for ordinary blocks.
    pub fold_text: Option<String>,
    /// Start line number of the region owning this root block; lets the line plan map by source position after reflow.
    pub source_line: u64,
    pub source_byte_start: u64,
    pub root_entity_id: Option<EntityId>,
}

#[derive(Default)]
struct LogicalContext {
    callout_anchor: Option<Uuid>,
    callout_variant: Option<CalloutVariant>,
    footnote_anchor: Option<Uuid>,
    list_heading_anchor: Option<Uuid>,
    quote_group_anchor: Option<Uuid>,
    visible_quote_group_anchor: Option<Uuid>,
    callout_depth: usize,
    quote_depth: usize,
}

pub(crate) struct VirtualTreeState {
    pub(crate) projection: Arc<PreparedProjection>,
    pub(crate) materialized: BTreeMap<usize, Entity<Block>>,
    pub(crate) root_ordinal_by_entity: HashMap<EntityId, usize>,
    pub(crate) synthetic_empty: bool,
}

impl VirtualTreeState {
    /// Building the logical view stores only the immutable projection; whether the first frame materializes is controlled by the caller's window.
    pub(crate) fn new(projection: Arc<PreparedProjection>) -> Self {
        let synthetic_empty = projection.root_count() == 0;
        Self {
            projection,
            materialized: BTreeMap::new(),
            root_ordinal_by_entity: HashMap::new(),
            synthetic_empty,
        }
    }

    /// An empty document keeps one editable empty paragraph proxy, consistent with the semantics of the full install path.
    pub(crate) fn logical_root_count(&self) -> usize {
        if self.synthetic_empty {
            1
        } else {
            self.projection.root_count()
        }
    }
}

impl DocumentTree {
    /// Entering virtual mode: clears old entity/subscription references and source bindings, keeps only the logical projection, and waits for window-based materialization.
    pub(crate) fn begin_virtual_projection(&mut self, projection: Arc<PreparedProjection>) {
        self.roots.clear();
        self.snapshot.clear();
        self.root_markdown_cache.clear();
        self.clear_live_root_bindings();
        self.virtual_state = Some(VirtualTreeState::new(projection));
        self.live_metadata_rebuilt = false;
    }

    /// Local incremental commits only swap the projection pointer without rebuilding the materialized window; later release-and-rebuild reads from the latest projection.
    pub(crate) fn set_virtual_projection(&mut self, projection: Arc<PreparedProjection>) {
        if let Some(state) = self.virtual_state.as_mut() {
            state.synthetic_empty = projection.root_count() == 0;
            state.projection = projection;
        }
    }

    /// Returns whether the tree is currently in lightweight logical-root on-demand materialization mode.
    pub fn is_virtual(&self) -> bool {
        self.virtual_state.is_some()
    }

    pub(crate) fn virtual_projection_arc(&self) -> Option<Arc<PreparedProjection>> {
        self.virtual_state
            .as_ref()
            .map(|state| Arc::clone(&state.projection))
    }

    pub(crate) fn virtual_logical_root_count(&self) -> usize {
        self.virtual_state
            .as_ref()
            .map_or(self.roots.len(), VirtualTreeState::logical_root_count)
    }

    /// Returns the logical root's stable UUID: materialized roots read the snapshot identity, unloaded roots read the projection node, avoiding entity creation just for location.
    pub(crate) fn logical_root_record_id(&self, ordinal: usize) -> Option<Uuid> {
        let state = self.virtual_state.as_ref()?;
        if let Some(entity) = state.materialized.get(&ordinal) {
            return self
                .snapshot
                .stable_record_id_by_entity
                .get(&entity.entity_id())
                .copied();
        }
        if state.synthetic_empty {
            return self
                .live_root_bindings
                .get(ordinal)
                .map(|binding| Uuid::from_u128(binding.block_id));
        }
        state
            .projection
            .root_ref(ordinal)
            .and_then(|root| root.node)
            .map(|node| node.record.id)
    }

    pub(crate) fn virtual_materialized_root(&self, ordinal: usize) -> Option<Entity<Block>> {
        self.virtual_state
            .as_ref()
            .and_then(|state| state.materialized.get(&ordinal).cloned())
    }

    pub(crate) fn virtual_materialized_entries(&self) -> Vec<(usize, Entity<Block>)> {
        self.virtual_state
            .as_ref()
            .map(|state| {
                state
                    .materialized
                    .iter()
                    .map(|(ordinal, entity)| (*ordinal, entity.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn virtual_materialized_ordinals(&self) -> Vec<usize> {
        self.virtual_state
            .as_ref()
            .map(|state| state.materialized.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Lets views and regression tests verify the materialized logical root set without triggering entity creation just for counting.
    pub fn virtual_materialized_root_indices(&self) -> Vec<usize> {
        self.virtual_materialized_ordinals()
    }

    /// Mounts one on-demand materialized root entity and rebuilds the bounded-window visible snapshot without touching the full logical roots.
    pub(crate) fn install_virtual_materialized_entity(
        &mut self,
        ordinal: usize,
        entity: Entity<Block>,
        cx: &mut App,
    ) {
        let Some(state) = self.virtual_state.as_mut() else {
            return;
        };
        state.materialized.insert(ordinal, entity);
        self.refresh_virtual_materialized_snapshot(cx);
    }

    /// Releases root entities outside the window that are not pinned, returning the released root entity IDs so the caller can clean up subscriptions and table cells.
    /// Rebuilds the bounded-window snapshot only once after batch mounting, so the explicit full-tree conversion triggered by structural commands avoids O(N²).
    pub(crate) fn install_virtual_materialized_entities_batch(
        &mut self,
        entries: Vec<(usize, Entity<Block>)>,
        cx: &mut App,
    ) {
        let Some(state) = self.virtual_state.as_mut() else {
            return;
        };
        for (ordinal, entity) in entries {
            state.materialized.insert(ordinal, entity);
        }
        self.refresh_virtual_materialized_snapshot(cx);
    }

    /// Once all logical roots are materialized, exits virtual mode and restores the complete existing tree so original structural commands keep working.
    pub(crate) fn exit_virtual_to_legacy_full(&mut self, cx: &mut App) -> bool {
        let Some(state) = self.virtual_state.as_ref() else {
            return true;
        };
        if state.materialized.len() != state.logical_root_count() {
            return false;
        }
        self.refresh_virtual_materialized_snapshot(cx);
        self.virtual_state = None;
        self.update_structure_generation();
        true
    }

    pub(crate) fn remove_virtual_materialized_roots(
        &mut self,
        keep: Range<usize>,
        pinned: &HashSet<usize>,
        cx: &mut App,
    ) -> Vec<EntityId> {
        let Some(state) = self.virtual_state.as_mut() else {
            return Vec::new();
        };
        let removed_ordinals: Vec<usize> = state
            .materialized
            .keys()
            .copied()
            .filter(|ordinal| !keep.contains(ordinal) && !pinned.contains(ordinal))
            .collect();
        let mut removed = Vec::with_capacity(removed_ordinals.len());
        for ordinal in removed_ordinals {
            if let Some(entity) = state.materialized.remove(&ordinal) {
                removed.push(entity.entity_id());
            }
        }
        if !removed.is_empty() {
            self.refresh_virtual_materialized_snapshot(cx);
        }
        removed
    }

    fn refresh_virtual_materialized_snapshot(&mut self, cx: &mut App) {
        let Some(state) = self.virtual_state.as_mut() else {
            return;
        };
        let roots: Vec<Entity<Block>> = state.materialized.values().cloned().collect();
        state.root_ordinal_by_entity.clear();
        for (ordinal, entity) in &state.materialized {
            state
                .root_ordinal_by_entity
                .insert(entity.entity_id(), *ordinal);
        }
        self.rebuild_materialized_snapshot_preserving_live(roots, cx);
    }

    /// Generates line plan metadata from logical roots and lightweight node records without creating entities or copying body text.
    pub fn virtual_visible_block_metas(&self, limit: Option<usize>) -> Vec<VirtualBlockMeta> {
        let Some(state) = self.virtual_state.as_ref() else {
            return Vec::new();
        };
        let total = state.logical_root_count();
        let root_ranges = if state.synthetic_empty {
            None
        } else {
            state.projection.root_ranges()
        };
        let mut out = Vec::new();
        for ordinal in 0..total {
            if limit.is_some_and(|limit| out.len() >= limit) {
                break;
            }
            let root_stable_id = self
                .live_root_bindings
                .get(ordinal)
                .map(|binding| Uuid::from_u128(binding.block_id));
            let synthetic = state
                .synthetic_empty
                .then(|| PreparedBlockNode::leaf(crate::blocks::BlockRecord::paragraph("")));
            let root_ref = if synthetic.is_some() {
                None
            } else {
                state.projection.root_ref(ordinal)
            };
            let fallback =
                if synthetic.is_none() && root_ref.as_ref().and_then(|root| root.node).is_none() {
                    state.projection.root_node(ordinal)
                } else {
                    None
                };
            let Some(node) = synthetic
                .as_ref()
                .or_else(|| root_ref.as_ref().and_then(|root| root.node))
                .or(fallback.as_ref())
            else {
                continue;
            };
            let root_byte_range = root_ranges
                .as_ref()
                .and_then(|ranges| ranges.get(ordinal).cloned())
                .or_else(|| {
                    root_ref
                        .as_ref()
                        .map(|root| root.region.bytes.start as u64..root.region.bytes.end as u64)
                });
            let source_byte_start = root_byte_range
                .as_ref()
                .map(|range| range.start)
                .or_else(|| root_ref.as_ref().map(|root| root.region.bytes.start as u64))
                .unwrap_or(0);
            let fallback_source_line = root_ref
                .as_ref()
                .map(|root| root.region.lines.start)
                .unwrap_or(0);
            let region_line_start = fallback_source_line;
            let root_relative_line = node
                .source_lines
                .as_ref()
                .map(|lines| lines.start)
                .unwrap_or(0);
            let source_line = node
                .source_lines
                .as_ref()
                .map(|lines| (region_line_start + lines.start) as u64)
                .unwrap_or(fallback_source_line as u64);
            let mut root_line_offsets: Option<Vec<usize>> = None;
            let root_entity_id = state
                .materialized
                .get(&ordinal)
                .map(|entity| entity.entity_id());
            let mut stack: Vec<(&PreparedBlockNode, bool, LogicalContext, Uuid, u64, u64)> =
                Vec::new();
            let initial_id = root_stable_id.unwrap_or(node.record.id);
            stack.push((
                node,
                true,
                LogicalContext::default(),
                initial_id,
                source_line,
                source_byte_start,
            ));
            while let Some((node, is_root, parent_ctx, node_id, inherited_line, inherited_byte)) =
                stack.pop()
            {
                let (node_source_line, node_source_byte_start) = if is_root {
                    (source_line, source_byte_start)
                } else if let Some(lines) = node.source_lines.as_ref() {
                    let line = (region_line_start + lines.start) as u64;
                    if root_line_offsets.is_none()
                        && let Some(range) = root_byte_range.as_ref()
                        && let (Ok(start), Ok(end)) =
                            (usize::try_from(range.start), usize::try_from(range.end))
                        && let Ok(text) = state.projection.snapshot().text_for_range(start..end)
                    {
                        let parts = text.split('\n').collect::<Vec<_>>();
                        let mut offsets = Vec::with_capacity(parts.len());
                        let mut cursor = 0usize;
                        for (part_index, part) in parts.iter().enumerate() {
                            offsets.push(cursor);
                            cursor = cursor.saturating_add(part.len());
                            if part_index + 1 < parts.len() {
                                cursor = cursor.saturating_add(1);
                            }
                        }
                        root_line_offsets = Some(offsets);
                    }
                    let byte_offset = root_line_offsets
                        .as_ref()
                        .and_then(|offsets| {
                            let relative = lines.start.saturating_sub(root_relative_line);
                            offsets
                                .get(relative)
                                .map(|offset| source_byte_start + *offset as u64)
                        })
                        .unwrap_or(inherited_byte);
                    (line, byte_offset)
                } else {
                    (inherited_line, inherited_byte)
                };
                if limit.is_some_and(|limit| out.len() >= limit) {
                    break;
                }
                let record = &node.record;
                let kind = record.kind.clone();
                let own_callout = kind.callout_variant();
                let is_quote_container = kind.is_quote_container();
                let quote_depth = parent_ctx.quote_depth + usize::from(is_quote_container);
                let quote_group_anchor = if is_quote_container {
                    parent_ctx.quote_group_anchor.or(Some(node_id))
                } else {
                    parent_ctx.quote_group_anchor
                };
                let callout_depth = parent_ctx.callout_depth + usize::from(own_callout.is_some());
                let callout_anchor = if own_callout.is_some() {
                    Some(node_id)
                } else {
                    parent_ctx.callout_anchor
                };
                let callout_variant = own_callout.or(parent_ctx.callout_variant);
                let visible_quote_depth = quote_depth.saturating_sub(callout_depth);
                let visible_quote_group_anchor = match kind {
                    BlockKind::Quote => parent_ctx.visible_quote_group_anchor.or(Some(node_id)),
                    BlockKind::Callout(_) => None,
                    _ if visible_quote_depth == 0 => None,
                    _ => parent_ctx.visible_quote_group_anchor,
                };
                let footnote_anchor = if kind.is_footnote_definition() {
                    Some(node_id)
                } else {
                    parent_ctx.footnote_anchor
                };
                let list_heading_anchor = parent_ctx.list_heading_anchor;
                let child_list_heading_anchor = if kind.is_list_item() {
                    Some(node_id)
                } else {
                    parent_ctx.list_heading_anchor
                };
                // Only walks inline fragments to count empty text and code lines, avoiding a visible text copy per logical block.
                let is_empty_paragraph = kind == BlockKind::Paragraph
                    && node.children.is_empty()
                    && inline_tree_is_empty(&record.title);
                let table_body_rows = record.table.as_ref().map_or(0, |table| table.rows.len());
                let code_line_count = if kind.is_code_block() {
                    inline_tree_line_count(&record.title)
                } else {
                    0
                };
                let fold_text = if kind.heading_level().is_some() || kind.is_callout() {
                    Some(record.title.visible_text())
                } else {
                    None
                };
                out.push(VirtualBlockMeta {
                    record_id: node_id,
                    root_index: ordinal,
                    kind: kind.clone(),
                    is_root,
                    is_empty_paragraph,
                    is_source_blank: record.is_source_blank(),
                    callout_anchor,
                    callout_variant,
                    footnote_anchor,
                    list_heading_anchor,
                    quote_group_anchor,
                    visible_quote_group_anchor,
                    table_body_rows,
                    code_line_count,
                    fold_text,
                    source_line: node_source_line,
                    source_byte_start: node_source_byte_start,
                    root_entity_id,
                });
                let child_visible_quote_group_anchor = if own_callout.is_some() {
                    None
                } else {
                    visible_quote_group_anchor
                };
                let child_ctx = || LogicalContext {
                    callout_anchor,
                    callout_variant,
                    footnote_anchor,
                    list_heading_anchor: child_list_heading_anchor,
                    quote_group_anchor,
                    visible_quote_group_anchor: child_visible_quote_group_anchor,
                    callout_depth,
                    quote_depth,
                };
                // The stack is LIFO, so children are pushed in reverse order to preserve document order.
                for (child_index, child) in node.children.iter().enumerate().rev() {
                    stack.push((
                        child,
                        false,
                        child_ctx(),
                        derived_child_block_id(node_id, child_index),
                        node_source_line,
                        node_source_byte_start,
                    ));
                }
            }
        }
        out
    }

    /// Locates a lightweight node by stable record identity inside the given logical root; child block identities follow the same derivation rule.
    fn virtual_node_for_record(
        &self,
        ordinal: usize,
        record_id: Uuid,
    ) -> Option<PreparedBlockNode> {
        let state = self.virtual_state.as_ref()?;
        let mut node = if state.synthetic_empty {
            PreparedBlockNode::leaf(crate::blocks::BlockRecord::paragraph(""))
        } else {
            state.projection.root_node(ordinal)?
        };
        let root_id = self
            .live_root_bindings
            .get(ordinal)
            .map(|binding| Uuid::from_u128(binding.block_id))
            .unwrap_or(node.record.id);
        assign_virtual_node_ids(&mut node, root_id);
        fn find(node: &PreparedBlockNode, record_id: Uuid) -> Option<&PreparedBlockNode> {
            if node.record.id == record_id {
                return Some(node);
            }
            node.children
                .iter()
                .find_map(|child| find(child, record_id))
        }
        find(&node, record_id).cloned()
    }

    /// Returns the plain text of an unmaterialized logical block (aligned with `Block::selectable_clean_text`), for cross-screen selection copying.
    pub(crate) fn virtual_block_visible_text(
        &self,
        ordinal: usize,
        record_id: Uuid,
    ) -> Option<String> {
        self.virtual_node_for_record(ordinal, record_id)
            .map(|node| node.record.title.visible_text())
    }

    /// Returns the authoritative Markdown fragment of an unmaterialized logical block: root level reads the immutable snapshot range directly, child blocks serialize semantically,
    /// so copying/exporting does not create the entire entity tree for unloaded regions.
    pub(crate) fn virtual_block_markdown(&self, ordinal: usize, record_id: Uuid) -> Option<String> {
        let state = self.virtual_state.as_ref()?;
        let root_id = self
            .live_root_bindings
            .get(ordinal)
            .map(|binding| Uuid::from_u128(binding.block_id));
        if root_id == Some(record_id)
            && let Some(range) = state.projection.root_range(ordinal)
            && let (Ok(start), Ok(end)) = (usize::try_from(range.start), usize::try_from(range.end))
            && let Ok(text) = state.projection.snapshot().text_for_range(start..end)
        {
            return Some(text);
        }
        let node = self.virtual_node_for_record(ordinal, record_id)?;
        // Parsed nodes carry absolute line ranges in the original document: complex nested child blocks prefer reading the snapshot text by range,
        // avoiding manual formatting that loses child nodes, markers, or original indentation.
        if let Some(lines) = state.projection.node_absolute_source_lines(ordinal, &node)
            && let Some(source) = state.projection.source_text_for_lines(ordinal, lines)
        {
            return Some(source);
        }
        let title = node.record.title.serialize_markdown();
        Some(match node.record.kind {
            BlockKind::Heading { level } => {
                format!("{} {title}", "#".repeat(usize::from(level.clamp(1, 6))))
            }
            BlockKind::HeadingListItem { level, marker } => {
                let marker = match marker {
                    crate::blocks::HeadingListMarker::Bulleted => "-",
                    crate::blocks::HeadingListMarker::Numbered => "1.",
                };
                format!(
                    "{marker} {} {title}",
                    "#".repeat(usize::from(level.clamp(1, 6)))
                )
            }
            BlockKind::BulletedListItem => format!("- {title}"),
            BlockKind::NumberedListItem => format!("1. {title}"),
            BlockKind::TaskListItem { checked } => {
                format!("- [{}] {title}", if checked { 'x' } else { ' ' })
            }
            BlockKind::Quote => format!("> {title}"),
            _ => title,
        })
    }

    /// Extracts the kind and visible text of at most `limit` logical blocks in document order for the accessibility snapshot,
    /// without creating off-screen entities or copying the whole document; folding keys and ordinals are filled in by the caller per the original rules.
    pub(crate) fn virtual_accessible_blocks(&self, limit: usize) -> Vec<(BlockKind, String)> {
        let Some(state) = self.virtual_state.as_ref() else {
            return Vec::new();
        };
        let total = state.logical_root_count();
        let mut out = Vec::with_capacity(limit.min(64));
        for ordinal in 0..total {
            if out.len() >= limit {
                break;
            }
            let synthetic = state
                .synthetic_empty
                .then(|| PreparedBlockNode::leaf(crate::blocks::BlockRecord::paragraph("")));
            let root_ref = if synthetic.is_some() {
                None
            } else {
                state.projection.root_ref(ordinal)
            };
            let fallback =
                if synthetic.is_none() && root_ref.as_ref().and_then(|root| root.node).is_none() {
                    state.projection.root_node(ordinal)
                } else {
                    None
                };
            let Some(node) = synthetic
                .as_ref()
                .or_else(|| root_ref.as_ref().and_then(|root| root.node))
                .or(fallback.as_ref())
            else {
                continue;
            };
            let mut stack: Vec<&PreparedBlockNode> = vec![node];
            while let Some(node) = stack.pop() {
                if out.len() >= limit {
                    break;
                }
                out.push((node.record.kind.clone(), node.record.title.visible_text()));
                for child in node.children.iter().rev() {
                    stack.push(child);
                }
            }
        }
        out
    }

    /// Rebuilds the full document in logical root order under virtual mode: materialized roots serialize their entities, unloaded roots read from the immutable snapshot by range;
    /// whitespace between roots and at document start/end strictly takes the snapshot's original bytes, so trailing blank lines, blank separators, and Unicode multi-line text lose no bytes.
    pub(crate) fn virtual_markdown_text(state: &VirtualTreeState, cx: &App) -> String {
        let snapshot = state.projection.snapshot();
        if state.synthetic_empty {
            if let Some(entity) = state.materialized.get(&0) {
                let block = entity.read(cx);
                if !Self::is_empty_root_paragraph(block) || !block.children.is_empty() {
                    let mut lines = Vec::new();
                    Self::collect_single_block_markdown_lines(
                        block,
                        crate::blocks::ListLayout::root(),
                        cx,
                        &mut lines,
                    );
                    return lines.join("\n");
                }
            }
            return snapshot.text();
        }
        let total = state.logical_root_count();
        let ranges = state
            .projection
            .root_ranges()
            .filter(|ranges| ranges.len() == total);
        let Some(ranges) = ranges else {
            return snapshot.text();
        };
        let snapshot_len = snapshot.len() as u64;
        let mut output = String::new();
        let mut cursor = 0u64;
        for (ordinal, range) in ranges.into_iter().enumerate() {
            if range.start < cursor || range.end < range.start || range.end > snapshot_len {
                return snapshot.text();
            }
            if range.start > cursor
                && let Ok(gap) = snapshot.text_for_range(cursor as usize..range.start as usize)
            {
                output.push_str(&gap);
            }
            if let Some(entity) = state.materialized.get(&ordinal) {
                let block = entity.read(cx);
                let mut serialized = String::new();
                if !Self::is_empty_root_paragraph(block) {
                    let mut lines = Vec::new();
                    Self::collect_single_block_markdown_lines(
                        block,
                        crate::blocks::ListLayout::root(),
                        cx,
                        &mut lines,
                    );
                    serialized = lines.join("\n");
                }
                // The end item of a multi-root list may have a range that swallows trailing blank lines; unedited materialized roots must still preserve those original bytes.
                if let Ok(source) =
                    snapshot.text_for_range(range.start as usize..range.end as usize)
                {
                    if let Some(suffix) = source.strip_prefix(&serialized) {
                        serialized.push_str(suffix);
                    } else if let Some(suffix) = trailing_blank_line_suffix(&source) {
                        serialized.push_str(suffix);
                    }
                }
                output.push_str(&serialized);
            } else if let Ok(source) =
                snapshot.text_for_range(range.start as usize..range.end as usize)
            {
                output.push_str(&source);
            } else {
                return snapshot.text();
            }
            cursor = range.end;
        }
        if cursor < snapshot_len
            && let Ok(tail) = snapshot.text_for_range(cursor as usize..snapshot_len as usize)
        {
            output.push_str(&tail);
        }
        output
    }
}

/// Extracts the trailing newline-terminated blank separator suffix of a root block range, preventing canonical serialization of materialized roots from swallowing trailing blank lines.
fn trailing_blank_line_suffix(source: &str) -> Option<&str> {
    let trimmed = source.trim_end_matches(['\r', '\n', ' ', '\t']);
    let suffix = source.get(trimmed.len()..)?;
    (!suffix.is_empty() && suffix.contains('\n')).then_some(suffix)
}

/// Read-only walk of inline fragments to decide whether there is no visible text, avoiding temporary String construction for whole-tree metadata.
fn inline_tree_is_empty(tree: &crate::markdown::inline::InlineTextTree) -> bool {
    tree.fragments
        .iter()
        .all(|fragment| fragment.text.is_empty())
}

/// Counts visible hard lines of a code block without creating a copy of the whole text; empty code blocks count as 1 line in slice planning.
fn inline_tree_line_count(tree: &crate::markdown::inline::InlineTextTree) -> usize {
    let mut total_len = 0usize;
    let mut newlines = 0usize;
    for fragment in &tree.fragments {
        total_len = total_len.saturating_add(fragment.text.len());
        newlines =
            newlines.saturating_add(fragment.text.bytes().filter(|byte| *byte == b'\n').count());
    }
    if total_len == 0 {
        1
    } else {
        newlines.saturating_add(1)
    }
}
