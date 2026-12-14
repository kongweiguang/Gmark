// @author kongweiguang

//! `MarkdownView` 文档级脚注注册表构建与双向跳转支持。
//!
//! 扫描当前 `DocumentTree` 的全部脚注定义块（顶层或引用容器内）与全部行内 `[^id]` 引用
//! （含普通块及原生表格单元格），分配文档顺序序号与首个引用回跳位置，确保行内上标与
//! 脚注定义编号、返回按钮实时一致。

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, Context, Entity, EntityId};

use crate::blocks::{Block, BlockKind};
use crate::markdown::footnote::{
    FootnoteDefinitionBinding, FootnoteReferenceLocation, FootnoteRegistry,
    FootnoteResolvedOccurrence,
};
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
            && let Some(runtime) = visible_block.entity.read(cx).table_runtime.clone()
        {
            for cell in runtime.header {
                collect_block_footnote_occurrences(
                    &cell,
                    &mut bindings,
                    &mut next_ordinal,
                    &mut occurrence_index,
                    &mut block_occurrences,
                    cx,
                );
            }
            for row in runtime.rows {
                for cell in row {
                    collect_block_footnote_occurrences(
                        &cell,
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

impl MarkdownView {
    /// 本地提交前的预刷新入口只登记依赖待检，由提交后的派生同步按 `[^` 触达决定是否重建。
    pub(super) fn refresh_footnote_registry(&mut self, _cx: &mut Context<Self>) {
        self.derived.request_footnote_refresh();
    }

    /// 依赖触达或完整回退时重建脚注注册表并把最新序号与回跳元数据同步到所有块。
    pub(super) fn rebuild_footnote_registry_now(&mut self, cx: &mut Context<Self>) {
        let next_registry = build_footnote_registry(&self.tree, cx);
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
            if visible.entity.read(cx).kind() == BlockKind::Table
                && let Some(runtime) = visible.entity.read(cx).table_runtime.clone()
            {
                for cell in runtime.header {
                    cell.update(cx, |block, cx| {
                        block.sync_footnote_registry(Arc::clone(&registry));
                        cx.notify();
                    });
                }
                for row in runtime.rows {
                    for cell in row {
                        cell.update(cx, |block, cx| {
                            block.sync_footnote_registry(Arc::clone(&registry));
                            cx.notify();
                        });
                    }
                }
            }
        }
    }

    /// 跳转到指定脚注标识对应的定义块；若定义存在则返回 `true`。
    pub(super) fn jump_to_footnote_definition(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        self.sync_derived_state(cx);
        let Some(target) = self
            .footnote_registry
            .binding(id)
            .map(|binding| binding.definition_entity_id)
        else {
            return false;
        };
        self.focus_rendered_block_target(target, cx)
    }

    /// 从脚注定义块跳回其在文档中的首个引用位置；若引用存在则返回 `true`。
    pub(super) fn jump_to_footnote_backref(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        self.sync_derived_state(cx);
        let Some(target) = self
            .footnote_registry
            .binding(id)
            .and_then(|binding| binding.first_reference.as_ref())
            .map(|reference| reference.entity_id)
        else {
            return false;
        };
        self.focus_rendered_block_target(target, cx)
    }

    fn focus_rendered_block_target(&mut self, target: EntityId, cx: &mut Context<Self>) -> bool {
        let Some(entity) = self.tree.block_entity_by_id(target).or_else(|| {
            self.table_cells
                .get(&target)
                .map(|binding| binding.cell.clone())
        }) else {
            return false;
        };
        self.active_block_id = Some(target);
        if let Some(bounds) = entity.read(cx).last_bounds {
            let current_y = -f32::from(self.rendered_scroll_handle.offset().y);
            let viewport_top = f32::from(self.rendered_scroll_handle.bounds().origin.y);
            let next_y = (current_y + f32::from(bounds.origin.y) - viewport_top - 48.0).max(0.0);
            self.rendered_scroll_handle
                .set_offset(gpui::point(gpui::px(0.0), gpui::px(-next_y)));
        } else {
            self.pending_rendered_scroll_target = Some(target);
        }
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
