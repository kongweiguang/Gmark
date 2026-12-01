// @author kongweiguang

use std::collections::HashMap;
use std::ops::Range;

use gmark_document::Revision;
use gmark_document_core::DocumentMutationMap;
use gpui::{Entity, EntityId};

use super::DocumentTree;
use super::source_regions_plan::{
    common_sequence_change, current_range_for_ids, map_region_range, source_ranges_are_ordered,
    unique_positions,
};
use crate::blocks::Block;

pub(crate) struct SourceRegionBindings {
    pub(super) revision: Revision,
    pub(super) regions: Vec<SourceRegion>,
}

#[derive(Clone)]
pub(super) struct SourceRegion {
    pub(super) source: Range<usize>,
    pub(super) roots: Range<usize>,
    pub(super) root_ids: Vec<EntityId>,
    pub(super) markdown: String,
}

pub struct ResidentSourceRegionPlan {
    pub revision: Revision,
    pub changes: Vec<ResidentSourceRegionChange>,
    pub(super) regions: Vec<PlannedSourceRegion>,
    pub(super) base_region_count: usize,
}

pub struct ResidentSourceRegionChange {
    pub source: Range<usize>,
    pub markdown: String,
}

pub(super) struct PlannedSourceRegion {
    pub(super) source: Range<usize>,
    pub(super) roots: Range<usize>,
    pub(super) root_ids: Vec<EntityId>,
    pub(super) markdown: String,
    pub(super) includes_mutation: bool,
    pub(super) body_prefix_len: usize,
    pub(super) body_suffix_len: usize,
}

impl DocumentTree {
    /// 投影安装时保存根身份与规范基线；文末空输入根只拥有插入点，不能吃掉段落分隔。
    pub fn bind_source_regions(
        &mut self,
        revision: Revision,
        regions: Vec<(Range<usize>, Range<usize>)>,
        cx: &gpui::App,
    ) {
        let mut root_cursor = 0usize;
        let mut bindings = Vec::with_capacity(regions.len());
        for (source, roots) in regions {
            if source.start > source.end || roots.start != root_cursor || roots.end < roots.start {
                self.source_regions = None;
                return;
            }
            let Some(root_blocks) = self.roots.get(roots.clone()) else {
                self.source_regions = None;
                return;
            };
            let markdown = DocumentTree::markdown_text_for_roots(root_blocks, cx);
            let source = if roots.end == self.roots.len()
                && !root_blocks.is_empty()
                && markdown.is_empty()
            {
                source.end..source.end
            } else {
                source
            };
            bindings.push(SourceRegion {
                source,
                roots: roots.clone(),
                root_ids: root_blocks.iter().map(Entity::entity_id).collect(),
                markdown,
            });
            root_cursor = roots.end;
        }
        if root_cursor != self.roots.len() {
            self.source_regions = None;
            return;
        }
        self.source_regions = Some(SourceRegionBindings {
            revision,
            regions: bindings,
        });
    }

    /// 仅在绑定身份仍与根序列一致时返回局部范围，避免结构编辑期间复用过期索引。
    pub fn source_region_for_entity(
        &self,
        entity_id: EntityId,
    ) -> Option<(Revision, Range<usize>, Vec<Entity<Block>>)> {
        let bindings = self.source_regions.as_ref()?;
        if !self.root_ids_match_bindings(bindings) {
            return None;
        }
        let root_index = self.root_index_for_entity(entity_id)?;
        let region = bindings
            .regions
            .iter()
            .find(|region| region.roots.contains(&root_index))?;
        let roots = self.roots.get(region.roots.clone())?.to_vec();
        Some((bindings.revision, region.source.clone(), roots))
    }

    /// 根身份差异只授权连续源码组；整组删除同时移除一侧分隔，不能留下两份段落间隙。
    pub fn plan_resident_region_changes(
        &self,
        cx: &gpui::App,
    ) -> Result<ResidentSourceRegionPlan, String> {
        let bindings = self
            .source_regions
            .as_ref()
            .ok_or_else(|| "当前投影没有可用的源码区域映射。".to_string())?;
        let mut old_ids = Vec::new();
        let mut old_owners = Vec::new();
        let mut root_cursor = 0usize;
        let mut previous_source_end = 0;
        for (region_index, region) in bindings.regions.iter().enumerate() {
            if region.source.start > region.source.end
                || region.source.start < previous_source_end
                || region.roots.start != root_cursor
                || region.roots.end < region.roots.start
                || region.roots.end - region.roots.start != region.root_ids.len()
            {
                return Err("源码区域映射不连续，无法安全提交结构变化。".to_string());
            }
            previous_source_end = region.source.end;
            root_cursor = region.roots.end;
            old_ids.extend(region.root_ids.iter().copied());
            old_owners.extend(std::iter::repeat_n(region_index, region.root_ids.len()));
        }
        if root_cursor != old_ids.len() {
            return Err("源码区域根身份与原始范围不一致。".to_string());
        }

        let current_ids = self.current_root_ids();
        let current_positions = unique_positions(&current_ids)
            .ok_or_else(|| "当前根序列包含重复实体身份。".to_string())?;
        let mut old_owner_by_id = HashMap::with_capacity(old_ids.len());
        for (index, entity_id) in old_ids.iter().copied().enumerate() {
            if old_owner_by_id
                .insert(entity_id, old_owners[index])
                .is_some()
            {
                return Err("源码区域重复引用同一根实体。".to_string());
            }
        }

        let sequence_change = common_sequence_change(&old_ids, &current_ids);
        if let Some((old_start, old_end, current_end)) = sequence_change
            && old_start == old_end
            && old_start < current_end
            && let Some(plan) = self.plan_pure_root_insertion(
                bindings,
                old_start,
                current_end,
                &old_ids,
                &old_owners,
                cx,
            )?
        {
            return Ok(plan);
        }
        let mut changed_regions = vec![false; bindings.regions.len()];
        if let Some((old_start, old_end, _)) = sequence_change {
            if old_start < old_end {
                let Some(owners) = old_owners.get(old_start..old_end) else {
                    return Err("结构变化根范围无法映射到源码区域。".to_string());
                };
                for region_index in owners {
                    if let Some(changed) = changed_regions.get_mut(*region_index) {
                        *changed = true;
                    }
                }
            } else {
                let insertion = old_start;
                let previous_owner = insertion
                    .checked_sub(1)
                    .and_then(|index| old_owners.get(index).copied());
                let next_owner = old_owners.get(insertion).copied();
                let Some(last_region) = bindings.regions.len().checked_sub(1) else {
                    return Err("新增根没有可授权的源码范围。".to_string());
                };
                let (first, last) = match (previous_owner, next_owner) {
                    (Some(previous), Some(next)) => (previous.min(next), previous.max(next)),
                    (None, Some(next)) => (0, next),
                    (Some(previous), None) => (previous, last_region),
                    (None, None) if bindings.regions.len() == 1 => (0, 0),
                    (None, None) => {
                        return Err("空文档中的新增根无法对应到唯一源码范围。".to_string());
                    }
                };
                let Some(changed) = changed_regions.get_mut(first..=last) else {
                    return Err("新增根边界无法映射到源码区域。".to_string());
                };
                for changed in changed {
                    *changed = true;
                }
            }
        }

        for (region_index, region) in bindings.regions.iter().enumerate() {
            if region.root_ids.is_empty() {
                continue;
            }
            let Some(root_range) = current_range_for_ids(&region.root_ids, &current_positions)
            else {
                if let Some(changed) = changed_regions.get_mut(region_index) {
                    *changed = true;
                }
                continue;
            };
            let Some(roots) = self.roots.get(root_range) else {
                return Err("当前根实体范围已失效。".to_string());
            };
            if DocumentTree::markdown_text_for_roots(roots, cx) != region.markdown
                && let Some(changed) = changed_regions.get_mut(region_index)
            {
                *changed = true;
            }
        }

        let first_changed = changed_regions.iter().position(|changed| *changed);
        let Some(first) = first_changed else {
            let regions = self.plan_unchanged_regions(bindings, cx)?;
            return Ok(ResidentSourceRegionPlan {
                revision: bindings.revision,
                changes: Vec::new(),
                regions,
                base_region_count: bindings.regions.len(),
            });
        };
        let last = changed_regions
            .iter()
            .rposition(|changed| *changed)
            .unwrap_or(first);
        let mut source_start = bindings.regions[first].source.start;
        let mut source_end = bindings.regions[last].source.end;
        if source_start > source_end {
            return Err("受影响源码区域边界倒置。".to_string());
        }

        let left_old_index = bindings.regions[..first]
            .iter()
            .map(|region| region.root_ids.len())
            .sum::<usize>();
        let right_old_index = bindings.regions[..=last]
            .iter()
            .map(|region| region.root_ids.len())
            .sum::<usize>();
        let current_start = left_old_index
            .checked_sub(1)
            .and_then(|index| old_ids.get(index))
            .and_then(|entity_id| current_positions.get(entity_id).copied())
            .map_or(0, |index| index + 1);
        let current_end = old_ids
            .get(right_old_index)
            .and_then(|entity_id| current_positions.get(entity_id).copied())
            .unwrap_or(current_ids.len());
        if current_start > current_end || current_end > current_ids.len() {
            return Err("受影响根实体无法与相邻源码区域对齐。".to_string());
        }
        for entity_id in &current_ids[current_start..current_end] {
            if old_owner_by_id
                .get(entity_id)
                .is_some_and(|owner| *owner < first || *owner > last)
            {
                return Err("结构变化越过未修改源码区域，无法安全提交。".to_string());
            }
        }

        let roots = self
            .roots
            .get(current_start..current_end)
            .ok_or_else(|| "受影响根实体范围已失效。".to_string())?;
        let markdown = DocumentTree::markdown_text_for_roots(roots, cx);
        if markdown.is_empty() {
            // 空白投影没有根实体；删除分隔必须止于下一实体，不能漏下一换行。
            if let Some(next) = bindings.regions[last + 1..]
                .iter()
                .find(|region| !region.root_ids.is_empty())
            {
                source_end = next.source.start;
            } else if let Some(previous) = bindings.regions[..first]
                .iter()
                .rfind(|region| !region.root_ids.is_empty())
            {
                source_start = previous.source.end;
            }
        }
        let change = ResidentSourceRegionChange {
            source: source_start..source_end,
            markdown: markdown.clone(),
        };
        let regions =
            self.plan_changed_group(bindings, first, last, current_start, current_end, cx)?;
        Ok(ResidentSourceRegionPlan {
            revision: bindings.revision,
            changes: vec![change],
            regions,
            base_region_count: bindings.regions.len(),
        })
    }

    /// 提交后按 mutation 映射更新源范围，并以计划中的实体身份重建 root-index。
    pub fn rebind_source_regions_after_commit(
        &mut self,
        plan: ResidentSourceRegionPlan,
        mutation: &DocumentMutationMap,
        new_revision: Revision,
        cx: &gpui::App,
    ) -> bool {
        let Some(current) = self.source_regions.as_ref() else {
            return false;
        };
        if current.revision != plan.revision
            || current.regions.len() != plan.base_region_count
            || new_revision.get() < plan.revision.get()
            || (new_revision == plan.revision && !mutation.edits().is_empty())
            || (plan.changes.is_empty() && !mutation.edits().is_empty())
            || !self.matches_planned_roots(&plan.regions, cx)
        {
            return false;
        }

        let changed_region = plan
            .regions
            .iter()
            .position(|region| region.includes_mutation);
        if changed_region.is_some() == plan.changes.is_empty() {
            return false;
        }
        let Some(regions) = plan
            .regions
            .into_iter()
            .enumerate()
            .map(|(index, region)| {
                let before_changed = changed_region.is_some_and(|changed| index < changed);
                let mapped_source = map_region_range(
                    mutation,
                    region.source,
                    region.includes_mutation,
                    before_changed,
                )?;
                let source = mapped_source.start.checked_add(region.body_prefix_len)?
                    ..mapped_source.end.checked_sub(region.body_suffix_len)?;
                if source.start > source.end
                    || (region.includes_mutation
                        && source.end - source.start != region.markdown.len())
                {
                    return None;
                }
                Some(SourceRegion {
                    source,
                    roots: region.roots,
                    root_ids: region.root_ids,
                    markdown: region.markdown,
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        if !source_ranges_are_ordered(&regions) {
            return false;
        }
        self.source_regions = Some(SourceRegionBindings {
            revision: new_revision,
            regions,
        });
        true
    }
}
