// @author kongweiguang

use std::collections::{HashMap, HashSet};

use super::*;

impl DocumentTree {
    pub fn raw_source_text(&self, cx: &App) -> String {
        self.snapshot
            .visible
            .iter()
            .map(|visible| visible.entity.read(cx).display_text().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn insert_blocks_at(
        &mut self,
        parent: Option<Entity<Block>>,
        index: usize,
        blocks: Vec<Entity<Block>>,
        cx: &mut App,
    ) {
        self.with_structure_mutation(cx, move |tree, cx| {
            tree.insert_blocks_at_raw(parent, index, blocks, cx);
        });
    }

    /// Runs a tree mutation and then eagerly rebuilds metadata and the visible
    /// snapshot exactly once for that mutation batch.
    pub fn with_structure_mutation<R>(
        &mut self,
        cx: &mut App,
        mutate: impl FnOnce(&mut Self, &mut App) -> R,
    ) -> R {
        let result = mutate(self, cx);
        self.rebuild_metadata_and_snapshot(cx);
        result
    }

    /// Rebuilds tree metadata and cached visible-order data from the current
    /// roots.
    ///
    /// The pass first normalizes impossible runtime-only shapes by hoisting
    /// children out of leaf blocks. It then performs one DFS to update parent
    /// UUIDs, child UUID lists, render depth, numbered-list ordinals, and the
    /// visible snapshot.
    pub fn rebuild_metadata_and_snapshot(&mut self, cx: &mut App) {
        self.live_metadata_rebuilt = true;
        let mut previous_cache: HashMap<EntityId, RootMarkdownCache> = self
            .roots
            .iter()
            .map(Entity::entity_id)
            .zip(std::mem::take(&mut self.root_markdown_cache))
            .collect();
        Self::normalize_block_list(&mut self.roots, cx);
        self.snapshot.clear();
        Self::sync_block_list(
            &self.roots.clone(),
            SyncBlockListContext::root(),
            cx,
            &mut self.snapshot,
        );
        self.root_markdown_cache = self
            .roots
            .iter()
            .map(|root| {
                let block = root.read(cx);
                let child_ids: Vec<EntityId> =
                    block.children.iter().map(Entity::entity_id).collect();
                let kind = block.kind();
                if let Some(cache) = previous_cache.remove(&root.entity_id())
                    && cache.content_epoch == block.content_epoch
                    && cache.record_kind == kind
                    && cache.child_ids == child_ids
                    && !cache.is_numbered_list_item
                {
                    return cache;
                }
                Self::build_root_markdown_cache(block, cx)
            })
            .collect();
        self.root_source_starts = Self::root_source_starts_from_cache(&self.root_markdown_cache);
        self.update_structure_generation();
    }

    /// 替换根序列并保留未变根块的 Markdown 缓存，避免外部同步/大结果安装重复序列化全部根文本。
    pub(crate) fn replace_roots_preserving_cache(
        &mut self,
        roots: Vec<Entity<Block>>,
        preserve_ids: &HashSet<EntityId>,
        cx: &mut App,
    ) {
        self.live_metadata_rebuilt = true;
        let previous_roots = std::mem::replace(&mut self.roots, roots);
        let previous_cache = std::mem::take(&mut self.root_markdown_cache);
        let mut preserved: HashMap<EntityId, RootMarkdownCache> = previous_roots
            .into_iter()
            .zip(previous_cache)
            .filter(|(root, _)| preserve_ids.contains(&root.entity_id()))
            .map(|(root, cache)| (root.entity_id(), cache))
            .collect();
        self.clear_live_root_bindings();
        Self::normalize_block_list(&mut self.roots, cx);
        self.snapshot.clear();
        Self::sync_block_list(
            &self.roots.clone(),
            SyncBlockListContext::root(),
            cx,
            &mut self.snapshot,
        );
        self.root_markdown_cache = self
            .roots
            .iter()
            .map(|root| {
                let entity_id = root.entity_id();
                let numbered_list_item = root.read(cx).kind().is_numbered_list_item();
                if preserve_ids.contains(&entity_id)
                    && !numbered_list_item
                    && let Some(cache) = preserved.remove(&entity_id)
                {
                    return cache;
                }
                Self::build_root_markdown_cache(root.read(cx), cx)
            })
            .collect();
        self.root_source_starts = Self::root_source_starts_from_cache(&self.root_markdown_cache);
        self.update_structure_generation();
    }

    /// 仅在可见实体顺序哈希变化时推进结构代次，避免仅正文修改却让视图整树缓存失效。
    fn update_structure_generation(&mut self) {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        use std::hash::{Hash, Hasher};
        for visible in &self.snapshot.visible {
            visible.entity.entity_id().as_u64().hash(&mut hasher);
        }
        let next_hash = hasher.finish();
        if next_hash != self.structure_hash {
            self.structure_hash = next_hash;
            self.structure_generation = self.structure_generation.wrapping_add(1);
        }
    }

    pub fn root_index_for_entity(&self, entity_id: EntityId) -> Option<usize> {
        let mut current = entity_id;
        loop {
            let location = self.snapshot.location_by_entity.get(&current)?;
            let Some(parent) = location.parent.as_ref() else {
                return Some(location.index);
            };
            current = parent.entity_id();
        }
    }

    /// 返回当前源码中根块首字节；优先使用 live binding + Fenwick 前缀 O(log N)，
    /// 仅在投影尚未建立源码归属时回退到缓存的根起点数组 O(1) 查询。
    pub fn cached_root_source_start(&self, target_index: usize) -> Option<usize> {
        if target_index >= self.root_markdown_cache.len()
            || self.root_markdown_cache.len() != self.roots.len()
        {
            return None;
        }
        if let Some(range) = self.live_root_range_at(target_index) {
            return usize::try_from(range.start).ok();
        }
        self.root_source_starts.get(target_index).copied()
    }

    /// 一次返回全部根块首字节偏移；优先反映 live binding 当前权威坐标，
    /// 未建立归属时回退到缓存起点数组，供虚拟行计划按源码行定位。
    pub fn cached_root_source_starts(&self) -> Vec<usize> {
        let live = self.live_root_ranges_at_current();
        if !live.is_empty() && live.len() == self.roots.len() {
            let starts: Vec<usize> = live
                .into_iter()
                .filter_map(|range| usize::try_from(range.start).ok())
                .collect();
            if starts.len() == self.roots.len() {
                return starts;
            }
        }
        if self.root_markdown_cache.len() != self.roots.len() {
            return Vec::new();
        }
        self.root_source_starts.clone()
    }

    /// 从根块 Markdown 缓存计算首字节偏移数组，保持与旧逐根扫描完全一致的换行规则。
    fn root_source_starts_from_cache(cache: &[RootMarkdownCache]) -> Vec<usize> {
        let mut starts = Vec::with_capacity(cache.len());
        let mut bytes = 0usize;
        let mut line_count = 0usize;
        let mut pending_empty_roots = 0usize;
        let mut wrote_non_empty_root = false;
        let mut previous_was_list_item = false;
        let append_line = |bytes: &mut usize, line_count: &mut usize, line: &str| {
            if *line_count > 0 {
                *bytes += 1;
            }
            *bytes += line.len();
            *line_count += 1;
        };
        for root in cache {
            if root.is_empty_paragraph {
                starts.push(bytes);
                pending_empty_roots += 1;
                continue;
            }
            let separator_count = if wrote_non_empty_root {
                if previous_was_list_item && root.is_list_item {
                    pending_empty_roots
                } else {
                    pending_empty_roots + 1
                }
            } else {
                pending_empty_roots
            };
            for _ in 0..separator_count {
                append_line(&mut bytes, &mut line_count, "");
            }
            starts.push(bytes + usize::from(line_count > 0));
            for line in &root.lines {
                append_line(&mut bytes, &mut line_count, line);
            }
            wrote_non_empty_root = true;
            pending_empty_roots = 0;
            previous_was_list_item = root.is_list_item;
        }
        starts
    }

    /// 重建根块级 Markdown 序列化缓存与起点数组，供定位与状态指标查询复用。
    pub fn rebuild_root_markdown_cache(&mut self, cx: &App) {
        self.root_markdown_cache = self
            .roots
            .iter()
            .map(|root| Self::build_root_markdown_cache(root.read(cx), cx))
            .collect();
        self.root_source_starts = Self::root_source_starts_from_cache(&self.root_markdown_cache);
    }

    pub(crate) fn build_root_markdown_cache(block: &Block, cx: &App) -> RootMarkdownCache {
        let is_empty_paragraph = Self::is_empty_root_paragraph(block);
        let mut lines = Vec::new();
        if !is_empty_paragraph {
            Self::collect_single_block_markdown_lines(block, 0, cx, &mut lines);
        }
        RootMarkdownCache {
            lines,
            is_empty_paragraph,
            is_list_item: block.kind().is_list_item(),
            content_epoch: block.content_epoch,
            record_kind: block.kind(),
            child_ids: block.children.iter().map(Entity::entity_id).collect(),
            is_numbered_list_item: block.kind().is_numbered_list_item(),
        }
    }

    pub fn take_children(block: &Entity<Block>, cx: &mut App) -> Vec<Entity<Block>> {
        let mut children = Vec::new();
        block.update(cx, |block, _cx| {
            children = std::mem::take(&mut block.children);
        });
        children
    }

    pub fn insert_blocks_at_raw(
        &mut self,
        parent: Option<Entity<Block>>,
        index: usize,
        blocks: Vec<Entity<Block>>,
        cx: &mut App,
    ) {
        if blocks.is_empty() {
            return;
        }

        if let Some(parent) = parent {
            parent.update(cx, move |parent, _cx| {
                for (offset, block) in blocks.iter().cloned().enumerate() {
                    parent.children.insert(index + offset, block);
                }
            });
        } else {
            for (offset, block) in blocks.into_iter().enumerate() {
                self.roots.insert(index + offset, block);
            }
        }
    }

    pub fn remove_block_by_id_raw(
        &mut self,
        entity_id: EntityId,
        cx: &mut App,
    ) -> Option<(Entity<Block>, BlockLocation)> {
        let location = self.find_block_location(entity_id)?;
        let removed = if let Some(parent) = location.parent.clone() {
            let mut removed = None;
            parent.update(cx, |parent, _cx| {
                removed = Some(parent.children.remove(location.index));
            });
            removed?
        } else {
            self.roots.remove(location.index)
        };

        Some((removed, location))
    }

    /// Normalizes a sibling list so only container-capable block kinds retain
    /// children.
    ///
    /// Children attached to leaf blocks are hoisted into the same parent list
    /// immediately after the leaf that previously owned them.
    fn normalize_block_list(blocks: &mut Vec<Entity<Block>>, cx: &mut App) {
        let mut index = 0;
        while index < blocks.len() {
            let block = blocks[index].clone();
            let mut children = Self::take_children(&block, cx);
            Self::normalize_block_list(&mut children, cx);

            if block.read(cx).kind().supports_children() {
                block.update(cx, {
                    let children = children.clone();
                    move |block, _cx| {
                        block.children = children.clone();
                    }
                });
            } else if !children.is_empty() {
                blocks.splice(index + 1..index + 1, children);
            }

            index += 1;
        }
    }
}

/// 块树 DFS 同步阶段向下传递的父容器继承上下文。
#[derive(Clone, Default)]
struct SyncBlockListContext {
    parent_entity: Option<Entity<Block>>,
    parent_id: Option<uuid::Uuid>,
    list_depth: usize,
    inherited_quote_depth: usize,
    inherited_quote_group_anchor: Option<uuid::Uuid>,
    inherited_visible_quote_group_anchor: Option<uuid::Uuid>,
    inherited_callout_depth: usize,
    inherited_callout_anchor: Option<uuid::Uuid>,
    inherited_callout_variant: Option<CalloutVariant>,
    inherited_footnote_anchor: Option<uuid::Uuid>,
}

impl SyncBlockListContext {
    fn root() -> Self {
        Self::default()
    }
}

impl DocumentTree {
    /// 每个同级列表段独立计数；源码起点只用于段首，后续标记不覆盖自动递增。
    fn sync_block_list(
        blocks: &[Entity<Block>],
        context: SyncBlockListContext,
        cx: &mut App,
        snapshot: &mut VisibleTreeSnapshot,
    ) {
        let SyncBlockListContext {
            parent_entity,
            parent_id,
            list_depth,
            inherited_quote_depth,
            inherited_quote_group_anchor,
            inherited_visible_quote_group_anchor,
            inherited_callout_depth,
            inherited_callout_anchor,
            inherited_callout_variant,
            inherited_footnote_anchor,
        } = context;
        let mut numbered_list_ordinal: Option<usize> = None;
        let mut previous_was_list_item = false;
        for (index, block) in blocks.iter().enumerate() {
            let entity_id = block.entity_id();
            let visible_index = snapshot.visible.len();
            snapshot.visible.push(VisibleBlock {
                entity: block.clone(),
            });
            snapshot
                .visible_index_by_entity
                .insert(entity_id, visible_index);
            snapshot.location_by_entity.insert(
                entity_id,
                BlockLocation {
                    parent: parent_entity.clone(),
                    index,
                },
            );

            let (block_id, kind, children, is_empty_paragraph) = {
                let block_ref = block.read(cx);
                (
                    block_ref.record.id,
                    block_ref.kind(),
                    block_ref.children.clone(),
                    block_ref.kind() == BlockKind::Paragraph
                        && block_ref.record.title.visible_text().is_empty()
                        && block_ref.children.is_empty(),
                )
            };
            snapshot
                .stable_record_id_by_entity
                .insert(entity_id, block_id);
            snapshot
                .entity_by_stable_record_id
                .entry(block_id)
                .or_insert(entity_id);
            let parent_is_list_item = parent_entity
                .as_ref()
                .is_some_and(|parent| parent.read(cx).kind().is_list_item());

            let content = children
                .iter()
                .map(|child| child.read(cx).record.id)
                .collect::<Vec<_>>();
            let list_ordinal = if kind.is_numbered_list_item() {
                let ordinal = numbered_list_ordinal.map_or_else(
                    || block.read(cx).record.ordered_list_start.unwrap_or(1),
                    |previous| previous.saturating_add(1),
                );
                numbered_list_ordinal = Some(ordinal);
                Some(ordinal)
            } else {
                numbered_list_ordinal = None;
                None
            };
            let is_quote_container = kind.is_quote_container();
            let own_callout_variant = kind.callout_variant();
            let quote_depth = inherited_quote_depth + usize::from(is_quote_container);
            let quote_group_anchor = if is_quote_container {
                inherited_quote_group_anchor.or(Some(block_id))
            } else {
                inherited_quote_group_anchor
            };
            let callout_depth =
                inherited_callout_depth + usize::from(own_callout_variant.is_some());
            let callout_anchor = if own_callout_variant.is_some() {
                Some(block_id)
            } else {
                inherited_callout_anchor
            };
            let callout_variant = own_callout_variant.or(inherited_callout_variant);
            let visible_quote_depth = quote_depth.saturating_sub(callout_depth);
            let visible_quote_group_anchor = match kind {
                BlockKind::Quote => inherited_visible_quote_group_anchor.or(Some(block_id)),
                BlockKind::Callout(_) => None,
                _ if visible_quote_depth == 0 => None,
                _ => inherited_visible_quote_group_anchor,
            };
            let child_visible_quote_group_anchor = if own_callout_variant.is_some() {
                None
            } else {
                visible_quote_group_anchor
            };
            let footnote_anchor = if kind.is_footnote_definition() {
                Some(block_id)
            } else {
                inherited_footnote_anchor
            };
            let child_list_depth = list_depth + usize::from(kind.is_list_item());
            let list_group_separator_candidate = is_empty_paragraph && previous_was_list_item;

            block.update(cx, move |block, _cx| {
                let structure_changed = block.record.parent != parent_id
                    || block.record.content != content
                    || block.structural_sibling_index != index
                    || block.structural_sibling_count != blocks.len();
                if structure_changed {
                    block.structural_context_revision =
                        block.structural_context_revision.wrapping_add(1);
                }
                block.record.parent = parent_id;
                block.record.content = content.clone();
                block.render_depth = list_depth;
                block.structural_sibling_index = index;
                block.structural_sibling_count = blocks.len();
                block.quote_depth = quote_depth;
                block.quote_group_anchor = quote_group_anchor;
                block.visible_quote_depth = visible_quote_depth;
                block.visible_quote_group_anchor = visible_quote_group_anchor;
                block.callout_depth = callout_depth;
                block.callout_anchor = callout_anchor;
                block.callout_variant = callout_variant;
                block.footnote_anchor = footnote_anchor;
                block.parent_is_list_item = parent_is_list_item;
                block.list_ordinal = list_ordinal;
                block.list_group_separator_candidate = list_group_separator_candidate;
            });

            if !children.is_empty() {
                Self::sync_block_list(
                    &children,
                    SyncBlockListContext {
                        parent_entity: Some(block.clone()),
                        parent_id: Some(block_id),
                        list_depth: child_list_depth,
                        inherited_quote_depth: quote_depth,
                        inherited_quote_group_anchor: quote_group_anchor,
                        inherited_visible_quote_group_anchor: child_visible_quote_group_anchor,
                        inherited_callout_depth: callout_depth,
                        inherited_callout_anchor: callout_anchor,
                        inherited_callout_variant: callout_variant,
                        inherited_footnote_anchor: footnote_anchor,
                    },
                    cx,
                    snapshot,
                );
            }

            previous_was_list_item = kind.is_list_item();
        }
    }
}
