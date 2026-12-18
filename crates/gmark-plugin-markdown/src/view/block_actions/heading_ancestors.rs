// @author kongweiguang

//! 标题折叠祖先展开辅助：同时处理列表项标题父链与文档级章节标题。

use gpui::{Context, EntityId};

use super::super::MarkdownView;
use crate::blocks::BlockKind;
use crate::view_state::SharedMarkdownViewState;

/// 展开会隐藏目标块的已折叠祖先标题并同步至 `SharedMarkdownViewState`：
/// 列表项标题沿实际父链与 `list_heading_anchor` 向上，不依赖标题级别顺序；
/// 文档级标题继续沿可见块向前扫描层级链。
pub(super) fn expand_collapsed_heading_ancestors(
    view: &mut MarkdownView,
    target_id: EntityId,
    cx: &mut Context<MarkdownView>,
) {
    let mut keys_to_expand: Vec<String> = Vec::new();
    let mut visited = std::collections::HashSet::new();
    let mut pending = Vec::new();
    if let Some(parent) = view
        .tree
        .find_block_location(target_id)
        .and_then(|location| location.parent)
    {
        pending.push(parent.entity_id());
    }
    if let Some(anchor) = view
        .tree
        .block_entity_by_id(target_id)
        .and_then(|block| block.read(cx).list_heading_anchor)
        && let Some(anchor_entity) = view.tree.block_entity_by_record_id(anchor)
    {
        pending.push(anchor_entity.entity_id());
    }
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        let Some(block) = view.tree.block_entity_by_id(id) else {
            continue;
        };
        let (list_heading_anchor, parent_id, collapsed_key) = {
            let block_ref = block.read(cx);
            let collapsed_key =
                if block_ref.kind().heading_level().is_some() && block_ref.presentation_collapsed {
                    block_ref
                        .presentation_fold_key
                        .as_ref()
                        .map(gpui::SharedString::to_string)
                } else {
                    None
                };
            (
                block_ref.list_heading_anchor,
                view.tree
                    .find_block_location(id)
                    .and_then(|location| location.parent)
                    .map(|parent| parent.entity_id()),
                collapsed_key,
            )
        };
        if let Some(key) = collapsed_key
            && !keys_to_expand.contains(&key)
        {
            keys_to_expand.push(key);
        }
        if let Some(anchor) = list_heading_anchor
            && let Some(anchor_entity) = view.tree.block_entity_by_record_id(anchor)
        {
            pending.push(anchor_entity.entity_id());
        }
        if let Some(parent_id) = parent_id {
            pending.push(parent_id);
        }
    }

    if let Some(target_pos) = view.tree.visible_index_for_entity_id(target_id) {
        let all_blocks = view.tree.visible_blocks();
        let target_level = all_blocks
            .get(target_pos)
            .map(|visible| {
                visible
                    .entity
                    .read(cx)
                    .kind()
                    .heading_level()
                    .unwrap_or(u8::MAX)
            })
            .unwrap_or(u8::MAX);
        let mut min_level = target_level;
        for visible in all_blocks[..target_pos].iter().rev() {
            let block = visible.entity.read(cx);
            let BlockKind::Heading { level } = block.kind() else {
                continue;
            };
            if level < min_level {
                min_level = level;
                if block.presentation_collapsed
                    && let Some(key) = block.presentation_fold_key.as_ref()
                {
                    let key = key.to_string();
                    if !keys_to_expand.contains(&key) {
                        keys_to_expand.push(key);
                    }
                }
                if min_level <= 1 {
                    break;
                }
            }
        }
    }
    if keys_to_expand.is_empty() {
        return;
    }
    for key in keys_to_expand {
        view.view_state
            .collapsed_headings
            .insert(key.clone(), false);
        if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
            shared.set_heading_collapsed(view.tab_state_id, key, false);
        }
    }
    view.apply_presentation_state_to_blocks(cx);
}
