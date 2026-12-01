// @author kongweiguang

//! 常驻源码区域增量重排、范围平移与规划校验。

use std::collections::HashMap;
use std::ops::Range;

use gmark_document::Revision;
use gmark_document_core::{DocumentMutationMap, SourceAffinity, SourceAnchor};
use gpui::{Entity, EntityId};

use super::DocumentTree;
use super::source_regions::{PlannedSourceRegion, SourceRegion, SourceRegionBindings};

impl DocumentTree {
    /// 普通单根提交只推进所属区域基线，拒绝夹带未提交的根序列变化。
    pub fn advance_source_regions(
        &mut self,
        mutation: &DocumentMutationMap,
        entity_id: EntityId,
        new_revision: Revision,
        cx: &gpui::App,
    ) -> bool {
        let Some(current) = self.source_regions.as_ref() else {
            return false;
        };
        if new_revision.get() <= current.revision.get() || !self.root_ids_match_bindings(current) {
            return false;
        }
        let Some(root_index) = self.root_index_for_entity(entity_id) else {
            return false;
        };
        let Some(root) = self.roots.get(root_index) else {
            return false;
        };
        let root_id = root.entity_id();
        let Some(target_region) = current
            .regions
            .iter()
            .position(|region| region.root_ids.contains(&root_id))
        else {
            return false;
        };
        let mut root_cursor = 0usize;
        let mut regions = Vec::with_capacity(current.regions.len());
        for (index, region) in current.regions.iter().enumerate() {
            let Some(root_end) = root_cursor.checked_add(region.root_ids.len()) else {
                return false;
            };
            let Some(roots) = self.roots.get(root_cursor..root_end) else {
                return false;
            };
            let root_ids = roots.iter().map(Entity::entity_id).collect::<Vec<_>>();
            if root_ids != region.root_ids {
                return false;
            }
            let before_changed = index < target_region;
            let Some(source) = map_region_range(
                mutation,
                region.source.clone(),
                index == target_region,
                before_changed,
            ) else {
                return false;
            };
            regions.push(SourceRegion {
                source,
                roots: root_cursor..root_end,
                root_ids,
                markdown: if index == target_region {
                    DocumentTree::markdown_text_for_roots(roots, cx)
                } else {
                    region.markdown.clone()
                },
            });
            root_cursor = root_end;
        }
        if root_cursor != self.roots.len() || !source_ranges_are_ordered(&regions) {
            return false;
        }
        self.source_regions = Some(SourceRegionBindings {
            revision: new_revision,
            regions,
        });
        true
    }

    /// 供 Source 提交失败 UI 读取当前树所持有的恢复说明。
    pub fn source_commit_error(&self) -> Option<&str> {
        self.source_commit_error.as_deref()
    }

    /// 清除提交错误时同时清除已确认处理的跨区替换载荷。
    pub fn set_source_commit_error(&mut self, error: Option<String>) {
        if error.is_none() {
            self.source_commit_replacement = None;
        }
        self.source_commit_error = error;
    }

    /// 为未改变的投影区域重建当前 root-index 和规范基线快照。
    pub(super) fn plan_unchanged_regions(
        &self,
        bindings: &SourceRegionBindings,
        cx: &gpui::App,
    ) -> Result<Vec<PlannedSourceRegion>, String> {
        let mut cursor = 0usize;
        let mut planned = Vec::with_capacity(bindings.regions.len());
        for region in &bindings.regions {
            let end = cursor
                .checked_add(region.root_ids.len())
                .ok_or_else(|| "源码区域根范围溢出。".to_string())?;
            let roots = self
                .roots
                .get(cursor..end)
                .ok_or_else(|| "源码区域根范围已失效。".to_string())?;
            let root_ids = roots.iter().map(Entity::entity_id).collect::<Vec<_>>();
            if root_ids != region.root_ids {
                return Err("未变化源码区域的根身份已偏移。".to_string());
            }
            planned.push(PlannedSourceRegion {
                source: region.source.clone(),
                roots: cursor..end,
                root_ids,
                markdown: DocumentTree::markdown_text_for_roots(roots, cx),
                includes_mutation: false,
                body_prefix_len: 0,
                body_suffix_len: 0,
            });
            cursor = end;
        }
        if cursor != self.roots.len() {
            return Err("根序列包含未绑定的实体。".to_string());
        }
        Ok(planned)
    }

    /// 把变化首尾合并为一个区域，使内部列表上下文和源码分隔符由同次提交处理。
    pub(super) fn plan_changed_group(
        &self,
        bindings: &SourceRegionBindings,
        first: usize,
        last: usize,
        current_start: usize,
        current_end: usize,
        cx: &gpui::App,
    ) -> Result<Vec<PlannedSourceRegion>, String> {
        let mut planned = Vec::with_capacity(first + 1 + bindings.regions.len() - last - 1);
        let mut cursor = 0usize;
        for region in &bindings.regions[..first] {
            let end = cursor
                .checked_add(region.root_ids.len())
                .ok_or_else(|| "前缀根范围溢出。".to_string())?;
            let roots = self
                .roots
                .get(cursor..end)
                .ok_or_else(|| "未修改前缀根范围已失效。".to_string())?;
            let root_ids = roots.iter().map(Entity::entity_id).collect::<Vec<_>>();
            if root_ids != region.root_ids {
                return Err("结构提交影响了未修改源码前缀。".to_string());
            }
            planned.push(PlannedSourceRegion {
                source: region.source.clone(),
                roots: cursor..end,
                root_ids,
                markdown: DocumentTree::markdown_text_for_roots(roots, cx),
                includes_mutation: false,
                body_prefix_len: 0,
                body_suffix_len: 0,
            });
            cursor = end;
        }
        if cursor != current_start {
            return Err("变化区域无法与未修改前缀的根边界对齐。".to_string());
        }
        let group_roots = self
            .roots
            .get(current_start..current_end)
            .ok_or_else(|| "变化区域根范围已失效。".to_string())?;
        let group_ids = group_roots
            .iter()
            .map(Entity::entity_id)
            .collect::<Vec<_>>();
        let source = bindings.regions[first].source.start..bindings.regions[last].source.end;
        planned.push(PlannedSourceRegion {
            source,
            roots: current_start..current_end,
            root_ids: group_ids,
            markdown: DocumentTree::markdown_text_for_roots(group_roots, cx),
            includes_mutation: true,
            body_prefix_len: 0,
            body_suffix_len: 0,
        });
        cursor = current_end;
        for region in &bindings.regions[last + 1..] {
            let end = cursor
                .checked_add(region.root_ids.len())
                .ok_or_else(|| "后缀根范围溢出。".to_string())?;
            let roots = self
                .roots
                .get(cursor..end)
                .ok_or_else(|| "未修改后缀根范围已失效。".to_string())?;
            let root_ids = roots.iter().map(Entity::entity_id).collect::<Vec<_>>();
            if root_ids != region.root_ids {
                return Err("结构提交影响了未修改源码后缀。".to_string());
            }
            planned.push(PlannedSourceRegion {
                source: region.source.clone(),
                roots: cursor..end,
                root_ids,
                markdown: DocumentTree::markdown_text_for_roots(roots, cx),
                includes_mutation: false,
                body_prefix_len: 0,
                body_suffix_len: 0,
            });
            cursor = end;
        }
        if cursor != self.roots.len() {
            return Err("结构提交后仍有未绑定的根实体。".to_string());
        }
        Ok(planned)
    }

    /// 确认计划仍描述当前根身份和内容，避免异步提交期间覆盖较新的树状态。
    pub(super) fn matches_planned_roots(
        &self,
        planned: &[PlannedSourceRegion],
        cx: &gpui::App,
    ) -> bool {
        let mut cursor = 0usize;
        for region in planned {
            if region.roots.start != cursor || region.roots.end < region.roots.start {
                return false;
            }
            let Some(roots) = self.roots.get(region.roots.clone()) else {
                return false;
            };
            if roots.len() != region.root_ids.len()
                || roots
                    .iter()
                    .map(Entity::entity_id)
                    .ne(region.root_ids.iter().copied())
                || DocumentTree::markdown_text_for_roots(roots, cx) != region.markdown
            {
                return false;
            }
            cursor = region.roots.end;
        }
        cursor == self.roots.len()
    }

    /// 比较当前顶层根序列与绑定快照，任何结构差异都交给区域计划处理。
    pub(super) fn root_ids_match_bindings(&self, bindings: &SourceRegionBindings) -> bool {
        let current_ids = self.current_root_ids();
        let mut cursor = 0usize;
        for region in &bindings.regions {
            let Some(end) = cursor.checked_add(region.root_ids.len()) else {
                return false;
            };
            if current_ids.get(cursor..end) != Some(region.root_ids.as_slice()) {
                return false;
            }
            cursor = end;
        }
        cursor == current_ids.len()
    }

    /// 返回当前顶层根的稳定 Entity 身份序列。
    pub(super) fn current_root_ids(&self) -> Vec<EntityId> {
        self.roots.iter().map(Entity::entity_id).collect()
    }
}

/// 唯一化实体位置索引，发现重复身份时让调用方拒绝建立来源映射。
pub(super) fn unique_positions(ids: &[EntityId]) -> Option<HashMap<EntityId, usize>> {
    let mut positions = HashMap::with_capacity(ids.len());
    for (index, entity_id) in ids.iter().copied().enumerate() {
        if positions.insert(entity_id, index).is_some() {
            return None;
        }
    }
    Some(positions)
}

/// 找到两条根身份序列共享的首尾锚点，中央区间就是唯一需要重新归属的部分。
pub(super) fn common_sequence_change(
    old: &[EntityId],
    current: &[EntityId],
) -> Option<(usize, usize, usize)> {
    if old == current {
        return None;
    }
    let mut prefix = 0;
    while prefix < old.len() && prefix < current.len() && old[prefix] == current[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old.len().saturating_sub(prefix)
        && suffix < current.len().saturating_sub(prefix)
        && old[old.len() - suffix - 1] == current[current.len() - suffix - 1]
    {
        suffix += 1;
    }
    Some((prefix, old.len() - suffix, current.len() - suffix))
}

/// 只在区域内 Entity 身份连续且顺序不变时返回其当前根范围。
pub(super) fn current_range_for_ids(
    ids: &[EntityId],
    positions: &HashMap<EntityId, usize>,
) -> Option<Range<usize>> {
    let first = *positions.get(ids.first()?)?;
    let end = first.checked_add(ids.len())?;
    ids.iter()
        .enumerate()
        .all(|(offset, entity_id)| positions.get(entity_id) == first.checked_add(offset).as_ref())
        .then_some(first..end)
}

/// 按事务边界语义映射源码区域，避免相邻未修改范围吞入替换内容。
pub(super) fn map_region_range(
    mutation: &DocumentMutationMap,
    source: Range<usize>,
    includes_mutation: bool,
    before_changed: bool,
) -> Option<Range<usize>> {
    let (start_affinity, end_affinity) = if includes_mutation {
        (SourceAffinity::Before, SourceAffinity::After)
    } else if source.is_empty() {
        let affinity = if before_changed {
            SourceAffinity::Before
        } else {
            SourceAffinity::After
        };
        (affinity, affinity)
    } else {
        (SourceAffinity::After, SourceAffinity::Before)
    };
    let start = u64::try_from(source.start).ok()?;
    let end = u64::try_from(source.end).ok()?;
    let mapped_start = mutation
        .map_anchor(SourceAnchor::new(start, start_affinity))
        .byte_offset;
    let mapped_end = mutation
        .map_anchor(SourceAnchor::new(end, end_affinity))
        .byte_offset;
    let source = usize::try_from(mapped_start).ok()?..usize::try_from(mapped_end).ok()?;
    (source.start <= source.end).then_some(source)
}

/// 确认重新绑定后的源码范围仍按原投影顺序排列且互不重叠。
pub(super) fn source_ranges_are_ordered(regions: &[SourceRegion]) -> bool {
    regions.windows(2).all(|pair| {
        pair[0].source.start <= pair[1].source.start && pair[0].source.end <= pair[1].source.start
    })
}
