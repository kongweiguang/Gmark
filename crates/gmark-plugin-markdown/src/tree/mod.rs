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
    /// 根块级 Markdown 缓存；普通输入只重建所属根块，结构事务才全量重建。
    root_markdown_cache: Vec<RootMarkdownCache>,
    /// 顶层根块在权威快照中的源码归属，用于范围事务校验与提交后原地重定位。
    live_root_bindings: Vec<live_range::LiveRootBaseline>,
    /// 源码归属对应的基础修订号。
    live_baseline_revision: Option<u64>,
    /// 元数据是否在最近一次基线安装后重建过，用于结构命令后一次性定位受影响根块。
    live_metadata_rebuilt: bool,
    /// 根块长度增量的 Fenwick 树：普通输入只更新所属根块 O(log N)，不扫描后续全部根。
    live_root_deltas: Vec<i64>,
    /// 结构/根序列重建代次；仅可见实体顺序真正变化时递增，供视图缓存 O(1) 比较。
    structure_generation: u64,
    /// 上次重建后的可见实体顺序哈希；用于避免仅正文修改却刷新整树可见缓存。
    structure_hash: u64,
    /// 虚拟模式下的逻辑投影与有限窗口物化映射；`None` 保持原有全量实体行为。
    virtual_state: Option<VirtualTreeState>,
}

/// 根块轻量元数据缓存；不再常驻逐行 Markdown 副本，序列化仅针对受影响的根块或显式整文回退。
pub(crate) struct RootMarkdownCache {
    is_empty_paragraph: bool,
    is_list_item: bool,
    content_epoch: u64,
    record_kind: BlockKind,
    child_ids: Vec<EntityId>,
    is_numbered_list_item: bool,
}

impl DocumentTree {
    /// 新树从空快照与空根块缓存开始，避免身份跨文档复用。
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

    /// 当前可见快照的结构代次；可见实体顺序真实变化时递增，供视图缓存 O(1) 比较。
    pub fn structure_generation(&self) -> u64 {
        self.structure_generation
    }

    pub fn root_blocks(&self) -> &[Entity<Block>] {
        &self.roots
    }

    /// 返回逻辑根数；虚拟模式下包含尚未物化的离屏根，普通模式等于实体数。
    pub fn root_count(&self) -> usize {
        self.virtual_logical_root_count()
    }

    /// 返回逻辑根总数，供虚拟列表与外部窗口计算使用。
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

    /// 2.1-2.5 稳定块身份契约：`BlockRecord.id` 是语义块 UUID，跨实体复用保持；
    /// `EntityId` 是 GPUI 实体生命周期身份。二者均在实体复用更新时保持，禁止用根序号或内容哈希替代。
    pub fn stable_block_record_id(&self, entity_id: EntityId) -> Option<uuid::Uuid> {
        self.snapshot
            .stable_record_id_by_entity
            .get(&entity_id)
            .copied()
    }

    /// 按稳定块 UUID 直接反查当前可见实体，供阅读锚点/资源映射/排版缓存键 O(1) 重绑定。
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

    /// 根序列替换后同步重建可见快照与根块元数据；旧源码归属立即失效，等待投影安装新基线。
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
