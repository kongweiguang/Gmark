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
}

impl VisibleTreeSnapshot {
    fn clear(&mut self) {
        self.visible.clear();
        self.visible_index_by_entity.clear();
        self.location_by_entity.clear();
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
    /// 根块级 Markdown 缓存；普通输入只重建所属根块，结构事务才全量重建。
    root_markdown_cache: Vec<RootMarkdownCache>,
}

pub(crate) struct RootMarkdownCache {
    lines: Vec<String>,
    is_empty_paragraph: bool,
    is_list_item: bool,
}

impl DocumentTree {
    /// 新树从空快照与空根块缓存开始，避免身份跨文档复用。
    pub fn new(roots: Vec<Entity<Block>>) -> Self {
        Self {
            roots,
            snapshot: VisibleTreeSnapshot::default(),
            root_markdown_cache: Vec::new(),
        }
    }

    pub fn root_blocks(&self) -> &[Entity<Block>] {
        &self.roots
    }

    pub fn root_count(&self) -> usize {
        self.roots.len()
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

    /// 根序列替换后同步重建可见快照与根块元数据。
    pub fn replace_roots(&mut self, roots: Vec<Entity<Block>>, cx: &mut App) {
        self.roots = roots;
        self.rebuild_metadata_and_snapshot(cx);
    }

    pub fn markdown_text(&self, cx: &App) -> String {
        Self::markdown_text_for_roots(&self.roots, cx)
    }

    pub fn markdown_text_for_roots(roots: &[Entity<Block>], cx: &App) -> String {
        let mut lines = Vec::new();
        Self::collect_root_markdown_lines(roots, cx, &mut lines);
        lines.join("\n")
    }
}

mod model;
mod serialize;
