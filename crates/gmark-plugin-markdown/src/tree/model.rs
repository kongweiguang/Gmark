// @author kongweiguang

use std::collections::{HashMap, HashSet};

use super::*;
use crate::blocks::runtime::ListIndentMarker;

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
            &mut Vec::new(),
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
        self.update_structure_generation();
    }

    /// 仅在可见实体顺序哈希变化时推进结构代次，避免仅正文修改却让视图整树缓存失效。
    pub(crate) fn update_structure_generation(&mut self) {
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
            &mut Vec::new(),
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
        self.update_structure_generation();
    }

    pub fn root_index_for_entity(&self, entity_id: EntityId) -> Option<usize> {
        let mut current = entity_id;
        loop {
            if let Some(state) = self.virtual_state.as_ref()
                && let Some(ordinal) = state.root_ordinal_by_entity.get(&current)
            {
                return Some(*ordinal);
            }
            let location = self.snapshot.location_by_entity.get(&current)?;
            let Some(parent) = location.parent.as_ref() else {
                return Some(location.index);
            };
            current = parent.entity_id();
        }
    }

    /// 虚拟窗口挂载/释放后重建有限窗口的可见快照与轻量缓存，不清除逻辑根源码归属。
    pub(crate) fn rebuild_materialized_snapshot_preserving_live(
        &mut self,
        roots: Vec<Entity<Block>>,
        cx: &mut App,
    ) {
        self.roots = roots;
        Self::normalize_block_list(&mut self.roots, cx);
        self.snapshot.clear();
        Self::sync_block_list(
            &self.roots.clone(),
            SyncBlockListContext::root(),
            &mut Vec::new(),
            cx,
            &mut self.snapshot,
        );
        self.root_markdown_cache = self
            .roots
            .iter()
            .map(|root| Self::build_root_markdown_cache(root.read(cx), cx))
            .collect();
    }

    /// 返回当前源码中根块首字节；优先使用 live binding + Fenwick 前缀 O(log N)，
    /// 虚拟模式直接覆盖全部逻辑根，未建立源码归属时才按需回退。
    pub fn cached_root_source_start(&self, target_index: usize, cx: &App) -> Option<usize> {
        if target_index >= self.root_count() {
            return None;
        }
        if let Some(range) = self.live_root_range_at(target_index) {
            return usize::try_from(range.start).ok();
        }
        if self.virtual_state.is_some() {
            let ranges = self.virtual_projection_arc()?.root_ranges()?;
            return ranges
                .get(target_index)
                .and_then(|range| usize::try_from(range.start).ok());
        }
        if self.root_markdown_cache.len() != self.roots.len() {
            return None;
        }

        // 仅在没有已安装源码归属的保守回退路径按需临时序列化到目标根，不缓存全文副本。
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
        for (index, root) in self.roots.iter().enumerate() {
            let block = root.read(cx);
            let is_empty_paragraph = Self::is_empty_root_paragraph(block);
            let is_list_item = block.kind().is_list_item();
            if is_empty_paragraph {
                if index == target_index {
                    return Some(bytes);
                }
                pending_empty_roots += 1;
                continue;
            }
            let separator_count = if wrote_non_empty_root {
                if previous_was_list_item && is_list_item {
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
            if index == target_index {
                return Some(bytes + usize::from(line_count > 0));
            }
            let mut lines = Vec::new();
            Self::collect_single_block_markdown_lines(
                block,
                crate::blocks::ListLayout::root(),
                cx,
                &mut lines,
            );
            for line in &lines {
                append_line(&mut bytes, &mut line_count, line);
            }
            wrote_non_empty_root = true;
            pending_empty_roots = 0;
            previous_was_list_item = is_list_item;
        }
        None
    }

    /// 一次返回全部逻辑根块首字节偏移；优先反映 live binding 当前权威坐标，
    /// 虚拟模式必要时从投影范围一次性推导，供行计划与跳转按源码行定位。
    pub fn cached_root_source_starts(&self) -> Vec<usize> {
        let expected = self.root_count();
        let live = self.live_root_ranges_at_current();
        if !live.is_empty() && live.len() == expected {
            let starts: Vec<usize> = live
                .into_iter()
                .filter_map(|range| usize::try_from(range.start).ok())
                .collect();
            if starts.len() == expected {
                return starts;
            }
        }
        if self.virtual_state.is_some() {
            return self
                .virtual_projection_arc()
                .and_then(|projection| projection.root_ranges())
                .map(|ranges| {
                    ranges
                        .into_iter()
                        .filter_map(|range| usize::try_from(range.start).ok())
                        .collect()
                })
                .unwrap_or_default();
        }
        // 已安装投影必然带轻量 live bindings；缺失时返回空列表，调用方按 0 兜底。
        Vec::new()
    }

    /// 重建根块级 Markdown 序列化缓存，供定位与状态指标查询复用。
    pub fn rebuild_root_markdown_cache(&mut self, cx: &App) {
        self.root_markdown_cache = self
            .roots
            .iter()
            .map(|root| Self::build_root_markdown_cache(root.read(cx), cx))
            .collect();
    }

    /// 只重建轻量元数据；不做全量逐行序列化，避免每个根块常驻一份文档文本副本。
    pub(crate) fn build_root_markdown_cache(block: &Block, _cx: &App) -> RootMarkdownCache {
        RootMarkdownCache {
            is_empty_paragraph: Self::is_empty_root_paragraph(block),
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
    inherited_list_heading_anchor: Option<uuid::Uuid>,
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
        list_indent_chain: &mut Vec<ListIndentMarker>,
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
            inherited_list_heading_anchor,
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

            let (block_id, kind, children, is_empty_paragraph, is_source_blank) = {
                let block_ref = block.read(cx);
                (
                    block_ref.record.id,
                    block_ref.kind(),
                    block_ref.children.clone(),
                    block_ref.kind() == BlockKind::Paragraph
                        && block_ref.record.title.visible_text().is_empty()
                        && block_ref.children.is_empty(),
                    block_ref.record.is_source_blank(),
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
            // Explicit blank source records are transparent to ordered-list
            // numbering so loose lists keep incrementing instead of restarting.
            let list_ordinal = if is_source_blank {
                None
            } else if kind.is_numbered_list_item() {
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
            let list_heading_anchor = inherited_list_heading_anchor;
            // Every list item (not only HeadingListItem) establishes the
            // enclosing list-item scope for its descendants, so body-line
            // headings inside ordinary items can be folded/scoped correctly.
            let child_list_heading_anchor = if kind.is_list_item() {
                Some(block_id)
            } else {
                inherited_list_heading_anchor
            };
            let child_list_depth = list_depth + usize::from(kind.is_list_item());
            let list_group_separator_candidate = is_empty_paragraph && previous_was_list_item;
            let list_indent_snapshot = list_indent_chain.clone();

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
                block.list_indent_chain = list_indent_snapshot;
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
                block.list_heading_anchor = list_heading_anchor;
                block.parent_is_list_item = parent_is_list_item;
                block.list_ordinal = list_ordinal;
                block.list_group_separator_candidate = list_group_separator_candidate;
            });

            if !children.is_empty() {
                let pushed_marker = ListIndentMarker::from_kind(&kind, list_ordinal);
                if let Some(marker) = pushed_marker {
                    list_indent_chain.push(marker);
                }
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
                        inherited_list_heading_anchor: child_list_heading_anchor,
                    },
                    list_indent_chain,
                    cx,
                    snapshot,
                );
                if pushed_marker.is_some() {
                    list_indent_chain.pop();
                }
            }

            previous_was_list_item = kind.is_list_item();
        }
    }
}
