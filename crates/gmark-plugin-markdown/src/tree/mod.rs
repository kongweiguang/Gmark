// @author kongweiguang

//! Runtime ownership for the editor block tree.
//!
//! [`DocumentTree`] is the only mutable owner of block ordering and parent-child
//! relationships inside the editor. It also maintains a cached
//! [`VisibleTreeSnapshot`] so hot-path lookups do not re-run a full DFS on every
//! focus, scroll, or mutation event.

use std::collections::HashMap;

use gpui::*;

use crate::blocks::{Block, BlockKind, CalloutVariant, parse_standalone_image};

/// A block together with its position in the current visible DFS order.
#[derive(Clone)]
pub struct VisibleBlock {
    pub entity: Entity<Block>,
}

/// A block's position inside the runtime tree.
#[derive(Clone)]
pub struct BlockLocation {
    pub parent: Option<Entity<Block>>,
    pub index: usize,
}

/// Cached visible-order metadata for the current runtime tree.
#[derive(Default, Clone)]
pub struct VisibleTreeSnapshot {
    visible: Vec<VisibleBlock>,
    visible_index_by_entity: HashMap<EntityId, usize>,
    location_by_entity: HashMap<EntityId, BlockLocation>,
    stable_record_id_by_entity: HashMap<EntityId, uuid::Uuid>,
    entity_by_stable_record_id: HashMap<uuid::Uuid, EntityId>,
}

impl VisibleTreeSnapshot {
    fn clear(&mut self) {
        self.visible.clear();
        self.visible_index_by_entity.clear();
        self.location_by_entity.clear();
        self.stable_record_id_by_entity.clear();
        self.entity_by_stable_record_id.clear();
    }
}

/// Canonical owner of the runtime block tree.
///
/// The Markdown importer builds root blocks and nested list children, then
/// hands the structure to `DocumentTree`. From that point on, every structural
/// edit must go through this type so the runtime tree stays aligned with the
/// subset of Markdown that the importer and serializer can reconstruct.
pub struct DocumentTree {
    roots: Vec<Entity<Block>>,
    snapshot: VisibleTreeSnapshot,
    /// Root-block-level Markdown cache; ordinary input rebuilds only the owning root block, while structural transactions rebuild everything.
    root_markdown_cache: Vec<RootMarkdownCache>,
    /// Source attribution of top-level root blocks in the authoritative snapshot, used for range-transaction validation and in-place relocation after commit.
    live_root_bindings: Vec<live_range::LiveRootBaseline>,
    /// Base revision number corresponding to the source attribution.
    live_baseline_revision: Option<u64>,
    /// Whether metadata was rebuilt after the most recent baseline installation, used to locate affected root blocks once after a structural command.
    live_metadata_rebuilt: bool,
    /// Fenwick tree of root block length deltas: ordinary input updates only the owning root block in O(log N) without scanning all subsequent roots.
    live_root_deltas: Vec<i64>,
    /// Structure/root-sequence rebuild generation; increments only when the visible entity order truly changes, so view caches can compare in O(1).
    structure_generation: u64,
    /// Hash of the visible entity order after the last rebuild; avoids invalidating the whole-tree visible cache for text-only edits.
    structure_hash: u64,
    /// Logical projection and bounded-window materialization mapping in virtual mode; `None` keeps the original full-entity behavior.
    virtual_state: Option<VirtualTreeState>,
}

/// Lightweight root block metadata cache; no longer keeps a resident line-by-line Markdown copy, and serialization targets only affected root blocks or an explicit whole-document fallback.
pub(crate) struct RootMarkdownCache {
    is_empty_paragraph: bool,
    is_list_item: bool,
    content_epoch: u64,
    record_kind: BlockKind,
    child_ids: Vec<EntityId>,
    is_numbered_list_item: bool,
}

impl DocumentTree {
    /// A new tree starts from an empty snapshot and empty root block cache so identities are never reused across documents.
    pub fn new(roots: Vec<Entity<Block>>) -> Self {
        Self {
            roots,
            snapshot: VisibleTreeSnapshot::default(),
            root_markdown_cache: Vec::new(),
            live_root_bindings: Vec::new(),
            live_baseline_revision: None,
            live_metadata_rebuilt: false,
            live_root_deltas: Vec::new(),
            structure_generation: 0,
            structure_hash: 0,
            virtual_state: None,
        }
    }

    /// Structure generation of the current visible snapshot; increments when the visible entity order truly changes, so view caches can compare in O(1).
    pub fn structure_generation(&self) -> u64 {
        self.structure_generation
    }

    pub fn root_blocks(&self) -> &[Entity<Block>] {
        &self.roots
    }

    /// Returns the logical root count; virtual mode includes off-screen roots not yet materialized, while normal mode equals the entity count.
    pub fn root_count(&self) -> usize {
        self.virtual_logical_root_count()
    }

    /// Returns the total logical root count for virtual list and external window calculations.
    pub fn logical_root_count(&self) -> usize {
        self.virtual_logical_root_count()
    }

    pub fn visible_blocks(&self) -> &[VisibleBlock] {
        &self.snapshot.visible
    }

    pub fn visible_index_for_entity_id(&self, entity_id: EntityId) -> Option<usize> {
        self.snapshot
            .visible_index_by_entity
            .get(&entity_id)
            .copied()
    }

    pub fn block_entity_by_id(&self, entity_id: EntityId) -> Option<Entity<Block>> {
        self.visible_index_for_entity_id(entity_id)
            .and_then(|index| self.snapshot.visible.get(index))
            .map(|visible| visible.entity.clone())
    }

    /// 2.1-2.5 stable block identity contract: `BlockRecord.id` is the semantic block UUID and is preserved across entity reuse;
    /// `EntityId` is the GPUI entity lifecycle identity. Both are preserved on entity-reuse updates; replacing them with root ordinals or content hashes is forbidden.
    pub fn stable_block_record_id(&self, entity_id: EntityId) -> Option<uuid::Uuid> {
        self.snapshot
            .stable_record_id_by_entity
            .get(&entity_id)
            .copied()
    }

    /// Reverse-lookup of the current visible entity by stable block UUID, for O(1) re-binding of reading anchors, resource mappings, and layout cache keys.
    pub fn block_entity_by_record_id(&self, record_id: uuid::Uuid) -> Option<Entity<Block>> {
        let entity_id = self.snapshot.entity_by_stable_record_id.get(&record_id)?;
        self.block_entity_by_id(*entity_id)
    }

    pub fn find_block_location(&self, entity_id: EntityId) -> Option<BlockLocation> {
        self.snapshot.location_by_entity.get(&entity_id).cloned()
    }

    /// Returns the sibling immediately before `entity_id` within the same
    /// parent, if any.
    pub fn previous_sibling(&self, entity_id: EntityId, cx: &App) -> Option<Entity<Block>> {
        let location = self.find_block_location(entity_id)?;
        let prev_index = location.index.checked_sub(1)?;
        match &location.parent {
            Some(parent) => parent.read(cx).children.get(prev_index).cloned(),
            None => self.roots.get(prev_index).cloned(),
        }
    }

    /// After the root sequence is replaced, synchronously rebuild the visible snapshot and root block metadata; old source attribution is invalidated immediately until the projection installs a new baseline.
    pub fn replace_roots(&mut self, roots: Vec<Entity<Block>>, cx: &mut App) {
        self.roots = roots;
        self.virtual_state = None;
        self.clear_live_root_bindings();
        self.rebuild_metadata_and_snapshot(cx);
    }

    pub fn markdown_text(&self, cx: &App) -> String {
        if let Some(state) = self.virtual_state.as_ref() {
            return Self::virtual_markdown_text(state, cx);
        }
        Self::markdown_text_for_roots(&self.roots, cx)
    }

    pub fn markdown_text_for_roots(roots: &[Entity<Block>], cx: &App) -> String {
        let mut lines = Vec::new();
        Self::collect_root_markdown_lines(roots, cx, &mut lines);
        lines.join("\n")
    }
}

pub(crate) mod live_bindings;
pub(crate) mod live_range;
mod model;
mod serialize;
pub(crate) use serialize::{list_child_requires_leading_blank, root_blank_separator_count};
mod virtual_projection;
pub use virtual_projection::VirtualBlockMeta;
use virtual_projection::VirtualTreeState;
pub(crate) use virtual_projection::{
    assign_virtual_node_ids, derived_child_block_id, virtual_row_key, virtual_table_cell_id,
};
