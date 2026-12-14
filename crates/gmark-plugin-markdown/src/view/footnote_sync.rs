// @author kongweiguang

//! `MarkdownView` 文档级脚注注册表构建与双向跳转支持。
//!
//! 扫描当前 `DocumentTree` 的全部脚注定义块（顶层或引用容器内）与全部行内 `[^id]` 引用
//! （含普通块及原生表格单元格），分配文档顺序序号与首个引用回跳位置，确保行内上标与
//! 脚注定义编号、返回按钮实时一致。

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, Context, Entity, EntityId};
use uuid::Uuid;

use crate::blocks::{Block, BlockKind};
use crate::markdown::footnote::{
    FootnoteDefinitionBinding, FootnoteReferenceLocation, FootnoteRegistry,
    FootnoteResolvedOccurrence,
};
use crate::markdown::inline::InlineTextTree;
use crate::projection::PreparedBlockNode;
use crate::tree::DocumentTree;

use super::MarkdownView;

/// 从已构建的 `DocumentTree` 构造完整的文档级 [`FootnoteRegistry`]。
pub(super) fn build_footnote_registry(tree: &DocumentTree, cx: &App) -> Arc<FootnoteRegistry> {
    let visible = tree.visible_blocks();
    let mut definitions: HashMap<String, EntityId> = HashMap::new();

    for visible_block in visible {
        let block = visible_block.entity.read(cx);
        if block.kind() != BlockKind::FootnoteDefinition {
            continue;
        }
        let allow_definition = tree
            .find_block_location(visible_block.entity.entity_id())
            .is_some_and(|location| {
                location.parent.is_none()
                    || location
                        .parent
                        .as_ref()
                        .is_some_and(|parent| parent.read(cx).kind().is_quote_container())
            });
        if !allow_definition {
            continue;
        }
        definitions
            .entry(block.record.title.visible_text().to_string())
            .or_insert(visible_block.entity.entity_id());
    }

    let mut bindings: HashMap<String, FootnoteDefinitionBinding> = definitions
        .into_iter()
        .map(|(id, definition_entity_id)| {
            (
                id,
                FootnoteDefinitionBinding {
                    ordinal: None,
                    definition_entity_id,
                    first_reference: None,
                    definition_record_id: None,
                    definition_source_line: None,
                },
            )
        })
        .collect();

    let mut next_ordinal = 1usize;
    let mut occurrence_index = 0usize;
    let mut block_occurrences: HashMap<uuid::Uuid, Vec<FootnoteResolvedOccurrence>> =
        HashMap::new();

    for visible_block in visible {
        collect_block_footnote_occurrences(
            &visible_block.entity,
            &mut bindings,
            &mut next_ordinal,
            &mut occurrence_index,
            &mut block_occurrences,
            cx,
        );
        if visible_block.entity.read(cx).kind() == BlockKind::Table
            && let Some(runtime) = visible_block.entity.read(cx).shared_table_runtime()
        {
            for cell in &runtime.header {
                collect_block_footnote_occurrences(
                    cell,
                    &mut bindings,
                    &mut next_ordinal,
                    &mut occurrence_index,
                    &mut block_occurrences,
                    cx,
                );
            }
            for row in &runtime.rows {
                for cell in row {
                    collect_block_footnote_occurrences(
                        cell,
                        &mut bindings,
                        &mut next_ordinal,
                        &mut occurrence_index,
                        &mut block_occurrences,
                        cx,
                    );
                }
            }
        }
    }

    Arc::new(FootnoteRegistry {
        bindings,
        block_occurrences,
    })
}

fn collect_block_footnote_occurrences(
    entity: &Entity<Block>,
    bindings: &mut HashMap<String, FootnoteDefinitionBinding>,
    next_ordinal: &mut usize,
    occurrence_index: &mut usize,
    block_occurrences: &mut HashMap<uuid::Uuid, Vec<FootnoteResolvedOccurrence>>,
    cx: &App,
) {
    let block = entity.read(cx);
    let block_id = block.record.id;
    let entity_id = entity.entity_id();
    for fragment in &block.record.title.fragments {
        let Some(footnote) = fragment.footnote.as_ref() else {
            continue;
        };
        let ordinal = if let Some(binding) = bindings.get_mut(&footnote.id) {
            if binding.ordinal.is_none() {
                binding.ordinal = Some(*next_ordinal);
                *next_ordinal += 1;
            }
            if binding.first_reference.is_none() {
                binding.first_reference = Some(FootnoteReferenceLocation {
                    entity_id,
                    occurrence_index: *occurrence_index,
                    record_id: Some(block_id),
                    source_line: None,
                });
            }
            binding.ordinal
        } else {
            None
        };
        block_occurrences
            .entry(block_id)
            .or_default()
            .push(FootnoteResolvedOccurrence {
                id: footnote.id.clone(),
                ordinal,
                occurrence_index: *occurrence_index,
            });
        *occurrence_index += 1;
    }
}

/// 按前序遍历投影节点（只读借用、不克隆节点）；定义仅允许位于根层或引用容器直接子层。
fn walk_prepared_node_ref(
    node: &PreparedBlockNode,
    node_id: Uuid,
    is_root: bool,
    parent_is_quote: bool,
    visit: &mut impl FnMut(&PreparedBlockNode, Uuid, bool),
) {
    visit(node, node_id, is_root || parent_is_quote);
    let child_parent_is_quote = node.record.kind.is_quote_container();
    for (index, child) in node.children.iter().enumerate() {
        let child_id = crate::tree::derived_child_block_id(node_id, index);
        walk_prepared_node_ref(child, child_id, false, child_parent_is_quote, &mut *visit);
    }
}

/// 从投影节点/区域索引构建完整脚注语义注册表：不创建任何根实体、不复制全文；
/// 未物化目标记录稳定 ID 与投影行号，跳转时再按需物化单个根。
fn build_virtual_footnote_registry_view(view: &MarkdownView, _cx: &App) -> Arc<FootnoteRegistry> {
    let Some(projection) = view.tree.virtual_projection_arc() else {
        return Arc::new(FootnoteRegistry::default());
    };
    let total = view.tree.virtual_logical_root_count();
    let synthetic_empty = projection.root_count() == 0;
    let entity_id_for_record = |record_id: Uuid| -> EntityId {
        view.tree
            .block_entity_by_record_id(record_id)
            .map(|entity| entity.entity_id())
            .unwrap_or_else(|| EntityId::from(crate::tree::virtual_row_key(record_id.as_u128())))
    };
    let mut definitions: HashMap<String, (Uuid, usize)> = HashMap::new();
    if !synthetic_empty {
        for ordinal in 0..total {
            let Some(root_ref) = projection.root_ref(ordinal) else {
                continue;
            };
            let Some(node) = root_ref.node else {
                continue;
            };
            let root_id = view
                .tree
                .live_root_bindings()
                .get(ordinal)
                .map(|binding| Uuid::from_u128(binding.block_id))
                .unwrap_or(node.record.id);
            let source_line = root_ref.region.lines.start;
            walk_prepared_node_ref(node, root_id, true, false, &mut |block, node_id, allow| {
                if allow && block.record.kind == BlockKind::FootnoteDefinition {
                    definitions
                        .entry(block.record.title.visible_text())
                        .or_insert((node_id, source_line));
                }
            });
        }
    }
    let mut bindings: HashMap<String, FootnoteDefinitionBinding> = definitions
        .into_iter()
        .map(|(id, (record_id, source_line))| {
            (
                id,
                FootnoteDefinitionBinding {
                    ordinal: None,
                    definition_entity_id: entity_id_for_record(record_id),
                    first_reference: None,
                    definition_record_id: Some(record_id),
                    definition_source_line: Some(source_line),
                },
            )
        })
        .collect();
    let mut next_ordinal = 1usize;
    let mut occurrence_index = 0usize;
    let mut block_occurrences: HashMap<Uuid, Vec<FootnoteResolvedOccurrence>> = HashMap::new();
    let collect_inline =
        |title: &InlineTextTree,
         block_id: Uuid,
         source_line: usize,
         bindings: &mut HashMap<String, FootnoteDefinitionBinding>,
         next_ordinal: &mut usize,
         occurrence_index: &mut usize,
         block_occurrences: &mut HashMap<Uuid, Vec<FootnoteResolvedOccurrence>>| {
            let entity_id = entity_id_for_record(block_id);
            for fragment in &title.fragments {
                let Some(footnote) = fragment.footnote.as_ref() else {
                    continue;
                };
                let ordinal = if let Some(binding) = bindings.get_mut(&footnote.id) {
                    if binding.ordinal.is_none() {
                        binding.ordinal = Some(*next_ordinal);
                        *next_ordinal += 1;
                    }
                    if binding.first_reference.is_none() {
                        binding.first_reference = Some(FootnoteReferenceLocation {
                            entity_id,
                            occurrence_index: *occurrence_index,
                            record_id: Some(block_id),
                            source_line: Some(source_line),
                        });
                    }
                    binding.ordinal
                } else {
                    None
                };
                block_occurrences
                    .entry(block_id)
                    .or_default()
                    .push(FootnoteResolvedOccurrence {
                        id: footnote.id.clone(),
                        ordinal,
                        occurrence_index: *occurrence_index,
                    });
                *occurrence_index += 1;
            }
        };
    if !synthetic_empty {
        for ordinal in 0..total {
            let Some(root_ref) = projection.root_ref(ordinal) else {
                continue;
            };
            let Some(node) = root_ref.node else {
                continue;
            };
            let root_id = view
                .tree
                .live_root_bindings()
                .get(ordinal)
                .map(|binding| Uuid::from_u128(binding.block_id))
                .unwrap_or(node.record.id);
            let source_line = root_ref.region.lines.start;
            walk_prepared_node_ref(node, root_id, true, false, &mut |block, node_id, _allow| {
                collect_inline(
                    &block.record.title,
                    node_id,
                    source_line,
                    &mut bindings,
                    &mut next_ordinal,
                    &mut occurrence_index,
                    &mut block_occurrences,
                );
                if block.record.kind == BlockKind::Table
                    && let Some(table) = block.record.table.as_ref()
                {
                    for (column, title) in table.header.iter().enumerate() {
                        let cell_id = crate::tree::virtual_table_cell_id(
                            node_id,
                            crate::markdown::table::TableCellPosition { row: 0, column },
                        );
                        collect_inline(
                            title,
                            cell_id,
                            source_line,
                            &mut bindings,
                            &mut next_ordinal,
                            &mut occurrence_index,
                            &mut block_occurrences,
                        );
                    }
                    for (row_index, row) in table.rows.iter().enumerate() {
                        for (column, title) in row.iter().enumerate() {
                            let cell_id = crate::tree::virtual_table_cell_id(
                                node_id,
                                crate::markdown::table::TableCellPosition {
                                    row: row_index + 1,
                                    column,
                                },
                            );
                            collect_inline(
                                title,
                                cell_id,
                                source_line.saturating_add(row_index + 2),
                                &mut bindings,
                                &mut next_ordinal,
                                &mut occurrence_index,
                                &mut block_occurrences,
                            );
                        }
                    }
                }
            });
        }
    }
    Arc::new(FootnoteRegistry {
        bindings,
        block_occurrences,
    })
}

impl MarkdownView {
    /// 虚拟模式脚注注册表入口；调用方无需升级完整树。
    pub(super) fn build_virtual_footnote_registry(&self, cx: &App) -> Arc<FootnoteRegistry> {
        build_virtual_footnote_registry_view(self, cx)
    }

    /// 本地提交前的预刷新入口只登记依赖待检，由提交后的派生同步按 `[^` 触达决定是否重建。
    pub(super) fn refresh_footnote_registry(&mut self, _cx: &mut Context<Self>) {
        self.derived.request_footnote_refresh();
    }

    /// 依赖触达或完整回退时重建脚注注册表并把最新序号与回跳元数据同步到所有块。
    pub(super) fn rebuild_footnote_registry_now(&mut self, cx: &mut Context<Self>) {
        let next_registry = if self.tree.is_virtual() {
            self.build_virtual_footnote_registry(cx)
        } else {
            build_footnote_registry(&self.tree, cx)
        };
        if self.footnote_registry == next_registry {
            return;
        }
        self.footnote_registry = next_registry;
        let registry = Arc::clone(&self.footnote_registry);
        for visible in self.tree.visible_blocks() {
            visible.entity.update(cx, |block, cx| {
                block.sync_footnote_registry(Arc::clone(&registry));
                cx.notify();
            });
        }
        for binding in self.table_cells.values() {
            binding.cell.update(cx, |block, cx| {
                block.sync_footnote_registry(Arc::clone(&registry));
                cx.notify();
            });
        }
    }

    /// 跳转到指定脚注标识对应的定义块；若定义存在则返回 `true`。
    pub(super) fn jump_to_footnote_definition(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        self.sync_derived_state(cx);
        let Some(binding) = self.footnote_registry.binding(id).cloned() else {
            return false;
        };
        if self.tree.is_virtual() {
            return self.focus_virtual_footnote_target(
                binding.definition_record_id,
                binding.definition_source_line,
                binding.definition_entity_id,
                cx,
            );
        }
        self.focus_rendered_block_target(binding.definition_entity_id, None, cx)
    }

    /// 从脚注定义块跳回其在文档中的首个引用位置；若引用存在则返回 `true`。
    pub(super) fn jump_to_footnote_backref(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        self.sync_derived_state(cx);
        let Some((record_id, source_line, entity_id)) = self
            .footnote_registry
            .binding(id)
            .and_then(|binding| binding.first_reference.as_ref())
            .map(|reference| {
                (
                    reference.record_id,
                    reference.source_line,
                    reference.entity_id,
                )
            })
        else {
            return false;
        };
        if self.tree.is_virtual() {
            return self.focus_virtual_footnote_target(record_id, source_line, entity_id, cx);
        }
        self.focus_rendered_block_target(entity_id, None, cx)
    }

    /// 虚拟脚注跳转：先按记录 ID 复用已物化实体，否则按投影源码行物化目标根并定位稳定子块。
    fn focus_virtual_footnote_target(
        &mut self,
        record_id: Option<Uuid>,
        source_line: Option<usize>,
        fallback_entity: EntityId,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut target = record_id
            .and_then(|record_id| self.tree.block_entity_by_record_id(record_id))
            .map(|entity| entity.entity_id());
        let mut scroll_line = source_line;
        if target.is_none()
            && let Some(line) = source_line
        {
            let _ = self.ensure_virtual_root_for_source_line(line, cx);
            target = record_id
                .and_then(|record_id| self.tree.block_entity_by_record_id(record_id))
                .map(|entity| entity.entity_id())
                .or_else(|| self.block_entity_for_source_line(line, cx));
        }
        if target.is_none() && self.table_cells.contains_key(&fallback_entity) {
            target = Some(fallback_entity);
        }
        let Some(target) = target else {
            return false;
        };
        if scroll_line.is_none() {
            scroll_line = self
                .document
                .line_for_offset(self.block_start_byte(record_id, target, cx))
                .map(|line| line as usize);
        }
        self.focus_rendered_block_target(target, scroll_line, cx)
    }

    /// 解析目标块在权威快照中的起点；用于无显式行号的脚注/导航跳转滚动。
    fn block_start_byte(&self, record_id: Option<Uuid>, target: EntityId, cx: &App) -> u64 {
        if let Some(record_id) = record_id
            && let Some(ordinal) = self
                .virtual_record_root_index
                .get(&record_id.as_u128())
                .copied()
            && let Some(range) = self
                .prepared_projection
                .as_ref()
                .and_then(|projection| projection.root_range(ordinal))
        {
            return range.start;
        }
        let root_idx = self.tree.root_index_for_entity(target).unwrap_or(0);
        self.tree
            .cached_root_source_start(root_idx, cx)
            .unwrap_or(0) as u64
    }

    fn focus_rendered_block_target(
        &mut self,
        target: EntityId,
        source_line: Option<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tree.block_entity_by_id(target).is_none() && !self.table_cells.contains_key(&target)
        {
            return false;
        }
        self.active_block_id = Some(target);
        // 虚拟列表以行计划定位；统一交给渲染入口滚动，避免旧块 bounds 在滚动后过期。
        self.pending_rendered_scroll_target = Some(target);
        self.pending_rendered_scroll_source_line = source_line;
        self.bump_accessibility_revision();
        cx.notify();
        true
    }

    /// 公开只读访问当前文档级脚注注册表，供测试与外部检验引用关联结果。
    #[must_use]
    pub fn footnote_registry(&self) -> &FootnoteRegistry {
        &self.footnote_registry
    }
}
