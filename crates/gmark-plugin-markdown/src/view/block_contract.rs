// @author kongweiguang

//! 2.2 / 2.3 / 2.4 / 2.5 shared contracts: stable block identity, source lines, and root block ranges.
//!
//! Contract constraints:
//! - Semantic identity is `BlockRecord.id` (UUID), and GPUI lifecycle identity is `EntityId`; on block entity reuse
//!   both remain unchanged. Root ordinals, visible line numbers, content hashes, and source ranges cannot replace identity.
//! - Line location uses the cumulative line index of `PreparedProjection::entry_for_line` / `entry_for_byte` / `entries_in`
//!   and reads only the current revision's projection; this module adds O(1) region root ranges and stable entity reverse lookup,
//!   without copying the whole document or triggering a full-tree traversal.
//! - The view atomically refreshes the root prefix index when installing a new projection; when the projection lags behind the document revision,
//!   the methods above return `None`, and downstream must keep the old cache and wait for installation rather than writing old line numbers into the new revision.

use std::ops::Range;

use gpui::{Entity, EntityId};

use super::MarkdownView;
use crate::blocks::Block;

/// Stable block identity snapshot; downstream can use it for virtual line plans, layout cache keys, resource references, and session anchors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StableBlockIdentity {
    pub entity_id: EntityId,
    pub record_id: uuid::Uuid,
    pub root_index: usize,
    pub visible_index: usize,
    pub root_source_range: Option<Range<u64>>,
}

/// Mapping of a single source line to its projection region, root block, and stable entity; `line_byte_range` is provided by the shared document line index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SourceLineDescriptor {
    pub zero_based_line: usize,
    pub line_byte_range: Range<u64>,
    pub entry_index: usize,
    pub region_byte_range: Range<u64>,
    pub region_line_range: Range<usize>,
    pub root_index: Option<usize>,
    pub entity_id: Option<EntityId>,
    pub record_id: Option<uuid::Uuid>,
}

impl MarkdownView {
    /// Returns the stable identity of the currently visible block; returns `None` if the entity is absent or not in the tree, without scanning the body.
    pub(crate) fn stable_block_identity(&self, entity_id: EntityId) -> Option<StableBlockIdentity> {
        let visible_index = self.tree.visible_index_for_entity_id(entity_id)?;
        let root_index = self.tree.root_index_for_entity(entity_id)?;
        let record_id = self.tree.stable_block_record_id(entity_id)?;
        let root_source_range = self
            .tree
            .live_root_baseline_at_current(root_index)
            .map(|baseline| baseline.range);
        Some(StableBlockIdentity {
            entity_id,
            record_id,
            root_index,
            visible_index,
            root_source_range,
        })
    }

    /// Reverse-looks up a block entity by stable UUID in O(1) hash lookup; still points to the same GPUI entity after reuse.
    pub(crate) fn stable_block_entity_by_record_id(
        &self,
        record_id: uuid::Uuid,
    ) -> Option<Entity<Block>> {
        self.tree.block_entity_by_record_id(record_id)
    }

    /// Returns the half-open range of the root block corresponding to a projection region; available only when the installed projection matches the current document revision.
    pub(crate) fn projection_entry_root_range(&self, entry_index: usize) -> Option<Range<usize>> {
        let projection = self.prepared_projection.as_ref()?;
        if projection.revision().get() != self.document.revision() {
            return None;
        }
        let starts = &self.projection_runtime.entry_root_starts;
        let start = *starts.get(entry_index)?;
        let end = *starts.get(entry_index.saturating_add(1))?;
        (start <= end).then_some(start..end)
    }

    /// Resolves a 0-based source line into a stable entity/root block description; reads only the current projection and single-line document range, with no full-tree scan.
    pub(crate) fn source_line_descriptor(
        &self,
        zero_based_line: usize,
    ) -> Option<SourceLineDescriptor> {
        let projection = self.prepared_projection.as_ref()?;
        if projection.revision().get() != self.document.revision() {
            return None;
        }
        let entry = projection.entry_for_line(zero_based_line)?;
        let line_byte_range = self.document.line_range(zero_based_line as u64)?;
        let root_range = {
            let starts = &self.projection_runtime.entry_root_starts;
            let start = *starts.get(entry.index)?;
            let end = *starts.get(entry.index.saturating_add(1))?;
            (start <= end).then_some(start..end)
        };
        let (root_index, entity_id, record_id) = if let Some(root_range) = root_range {
            let produced = root_range.len();
            if produced == 0 {
                (None, None, None)
            } else {
                let offset = if produced == 1 {
                    0
                } else {
                    let span = entry
                        .region
                        .lines
                        .end
                        .saturating_sub(entry.region.lines.start)
                        .max(1);
                    let rel = zero_based_line.saturating_sub(entry.region.lines.start);
                    (rel.saturating_mul(produced) / span).min(produced - 1)
                };
                let root_index = root_range.start + offset;
                if self.tree.is_virtual() {
                    let entity = self.tree.virtual_materialized_root(root_index);
                    let entity_id = entity.as_ref().map(Entity::entity_id);
                    let record_id = self.tree.logical_root_record_id(root_index);
                    (Some(root_index), entity_id, record_id)
                } else {
                    let entity = self.tree.root_blocks().get(root_index).cloned();
                    let entity_id = entity.as_ref().map(Entity::entity_id);
                    let record_id = entity_id.and_then(|id| self.tree.stable_block_record_id(id));
                    (Some(root_index), entity_id, record_id)
                }
            }
        } else {
            (None, None, None)
        };
        Some(SourceLineDescriptor {
            zero_based_line,
            line_byte_range,
            entry_index: entry.index,
            region_byte_range: entry.region.bytes.start as u64..entry.region.bytes.end as u64,
            region_line_range: entry.region.lines.clone(),
            root_index,
            entity_id,
            record_id,
        })
    }
}
