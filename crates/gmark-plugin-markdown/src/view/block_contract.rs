// @author kongweiguang

//! 2.2 / 2.3 / 2.4 / 2.5 公共契约：稳定块身份、源码行与根块范围。
//!
//! 契约约束：
//! - 语义身份使用 `BlockRecord.id`（UUID），GPUI 生命周期身份使用 `EntityId`；块实体复用时
//!   两者都保持不变。根序号、可见行号、内容哈希和源码范围都不能替代身份。
//! - 行定位使用 `PreparedProjection::entry_for_line` / `entry_for_byte` / `entries_in`
//!   的累计行索引，只读当前修订投影；本模块只补充 O(1) 区域根块范围与稳定实体反查，
//!   不复制整篇正文、不触发整树遍历。
//! - 视图在安装新投影时原子刷新根块前缀索引；投影修订落后于文档时上述方法返回 `None`，
//!   下游必须保留旧缓存并等待安装完成，不能把旧行号写回新修订。

use std::ops::Range;

use gpui::{Entity, EntityId};

use super::MarkdownView;
use crate::blocks::Block;

/// 稳定块身份快照；下游可用于虚拟行计划、排版缓存键、资源引用和会话锚点。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StableBlockIdentity {
    pub entity_id: EntityId,
    pub record_id: uuid::Uuid,
    pub root_index: usize,
    pub visible_index: usize,
    pub root_source_range: Option<Range<u64>>,
}

/// 单行源码到投影区域、根块与稳定实体的映射；`line_byte_range` 由共享文档行索引提供。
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
    /// 返回当前可见块的稳定身份；实体不存在或未进入树时返回 `None`，不扫描正文。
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

    /// 按稳定 UUID 反查块实体；O(1) 哈希反查，实体复用后仍指向同一 GPUI 实体。
    pub(crate) fn stable_block_entity_by_record_id(
        &self,
        record_id: uuid::Uuid,
    ) -> Option<Entity<Block>> {
        self.tree.block_entity_by_record_id(record_id)
    }

    /// 返回投影区域对应的根块半开范围；仅当已安装投影与当前文档修订一致时可用。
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

    /// 将 0-based 源码行解析为稳定实体/根块描述；仅读取当前投影与单行文档范围，不做全树扫描。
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
