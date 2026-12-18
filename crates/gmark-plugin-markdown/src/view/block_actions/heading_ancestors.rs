// @author kongweiguang

//! 标题折叠祖先展开辅助：在共享导航路径中统一展开会隐藏目标块的结构化列表祖先、
//! 文档章节标题祖先与列表作用域正文标题祖先，并同步共享视图状态。

use std::collections::{HashMap, HashSet};

use gpui::{Context, EntityId};
use uuid::Uuid;

use super::super::MarkdownView;
use crate::blocks::BlockKind;
use crate::view::fold_visibility::{
    FoldVisibilityEntry, evaluate_fold_visibility, virtual_fold_states,
};

/// 展开会隐藏目标块的已折叠祖先标题并同步至 `SharedMarkdownViewState`。
///
/// 两条路径合并：
/// 1. 实际父链与 `list_heading_anchor` 链，覆盖任意层级的列表/列表标题祖先；
/// 2. 共享折叠状态机的遮盖键，覆盖文档章节标题与列表作用域正文标题，
///    即使祖先位于虚拟列表未物化根或目标被多层折叠同时遮盖。
pub(super) fn expand_collapsed_heading_ancestors(
    view: &mut MarkdownView,
    target_id: EntityId,
    cx: &mut Context<MarkdownView>,
) {
    let Some(target_record_id) = view
        .tree
        .block_entity_by_id(target_id)
        .map(|block| block.read(cx).record.id)
    else {
        return;
    };
    let mut keys: Vec<(String, bool)> = Vec::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    collect_structural_ancestor_keys(view, target_id, &mut keys, &mut seen_keys, cx);
    collect_hidden_by_keys(
        view,
        target_id,
        target_record_id,
        &mut keys,
        &mut seen_keys,
        cx,
    );
    if keys.is_empty() {
        return;
    }
    let updates = keys
        .into_iter()
        .filter(|(_, heading)| *heading)
        .map(|(key, heading)| (key, heading, false))
        .collect::<Vec<_>>();
    if updates.is_empty() {
        return;
    }
    view.apply_fold_updates(updates, cx);
}

fn push_key(
    keys: &mut Vec<(String, bool)>,
    seen: &mut HashSet<String>,
    key: String,
    heading: bool,
) {
    if seen.insert(key.clone()) {
        keys.push((key, heading));
    }
}

/// 沿实际父块链与列表标题锚点向上收集已折叠标题（不依赖标题级别顺序）。
fn collect_structural_ancestor_keys(
    view: &MarkdownView,
    target_id: EntityId,
    keys: &mut Vec<(String, bool)>,
    seen: &mut HashSet<String>,
    cx: &gpui::App,
) {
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
    let mut visited = HashSet::new();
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
        if let Some(key) = collapsed_key {
            push_key(keys, seen, key, true);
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
}

/// 普通文档章节标题候选；按文档顺序与折叠状态记录，用于回溯真正包围目标的章节链。
struct SectionAncestorCandidate {
    level: u8,
    collapsed: bool,
    fold_key: Option<String>,
}

/// 从目标向前回溯嵌套章节标题祖先。
///
/// 与折叠状态机不同，这里只看文档结构与标题级别，不因祖先当前被外层折叠隐藏就忽略
/// 其自身的折叠状态，因此 `H1 > H2 > H3` 全折叠时能一次展开完整祖先链，同时同级
/// 后续标题会截断更早的同级兄弟（保持无关折叠兄弟不变）。
fn collect_section_ancestor_keys(
    candidates: &[Option<SectionAncestorCandidate>],
    target_index: usize,
    target_kind: &BlockKind,
    target_is_nested: bool,
    keys: &mut Vec<(String, bool)>,
    seen: &mut HashSet<String>,
) {
    let mut threshold = match (target_kind.heading_level(), target_is_nested) {
        (Some(level), true) => level.saturating_add(1),
        (Some(level), false) => level,
        (None, _) => u8::MAX,
    };
    for candidate in candidates[..target_index].iter().rev().flatten() {
        if candidate.level >= threshold {
            continue;
        }
        threshold = candidate.level;
        if candidate.collapsed
            && let Some(key) = candidate.fold_key.as_ref()
        {
            push_key(keys, seen, key.clone(), true);
        }
    }
}

/// 用共享折叠状态机找出实际遮盖目标的折叠键（含未物化的虚拟祖先）。
fn collect_hidden_by_keys(
    view: &MarkdownView,
    target_id: EntityId,
    target_record_id: Uuid,
    keys: &mut Vec<(String, bool)>,
    seen: &mut HashSet<String>,
    cx: &gpui::App,
) {
    if view.tree.is_virtual() {
        let metas = view.tree.virtual_visible_block_metas(None);
        let fold_states = virtual_fold_states(&metas, &view.view_state);
        let entries: Vec<FoldVisibilityEntry<'_>> = metas
            .iter()
            .zip(fold_states.iter())
            .map(|(meta, (fold_key, collapsed))| FoldVisibilityEntry {
                record_id: meta.record_id,
                kind: &meta.kind,
                collapsed: *collapsed,
                fold_key: fold_key.as_deref(),
                list_heading_anchor: meta.list_heading_anchor,
                callout_anchor: meta.callout_anchor,
            })
            .collect();
        let outcomes = evaluate_fold_visibility(&entries);
        let heading_keys: HashMap<&str, bool> = metas
            .iter()
            .zip(fold_states.iter())
            .filter_map(|(meta, (fold_key, _))| {
                fold_key
                    .as_deref()
                    .map(|key| (key, meta.kind.heading_level().is_some()))
            })
            .collect();
        let Some(index) = metas
            .iter()
            .position(|meta| meta.record_id == target_record_id)
        else {
            return;
        };
        let section_candidates: Vec<Option<SectionAncestorCandidate>> = metas
            .iter()
            .zip(fold_states.iter())
            .map(|(meta, (fold_key, collapsed))| {
                let is_doc_heading = matches!(meta.kind, BlockKind::Heading { .. })
                    && meta.list_heading_anchor.is_none();
                is_doc_heading.then(|| SectionAncestorCandidate {
                    level: meta.kind.heading_level().unwrap_or(1),
                    collapsed: *collapsed,
                    fold_key: fold_key.clone(),
                })
            })
            .collect();
        collect_section_ancestor_keys(
            &section_candidates,
            index,
            &metas[index].kind,
            metas[index].kind.is_heading_list_item() || metas[index].list_heading_anchor.is_some(),
            keys,
            seen,
        );
        for key in &outcomes[index].hidden_by {
            let heading = heading_keys.get(key.as_str()).copied().unwrap_or(true);
            push_key(keys, seen, key.clone(), heading);
        }
        return;
    }

    let visible = view.tree.visible_blocks();
    let entries: Vec<FoldVisibilityEntry<'_>> = visible
        .iter()
        .map(|visible| {
            let block = visible.entity.read(cx);
            FoldVisibilityEntry {
                record_id: block.record.id,
                kind: &block.record.kind,
                collapsed: block.presentation_collapsed,
                fold_key: block.presentation_fold_key.as_deref(),
                list_heading_anchor: block.list_heading_anchor,
                callout_anchor: block.callout_anchor,
            }
        })
        .collect();
    let outcomes = evaluate_fold_visibility(&entries);
    let Some(index) = visible
        .iter()
        .position(|visible| visible.entity.entity_id() == target_id)
    else {
        return;
    };
    let section_candidates: Vec<Option<SectionAncestorCandidate>> = visible
        .iter()
        .map(|visible| {
            let block = visible.entity.read(cx);
            let is_doc_heading = matches!(block.record.kind, BlockKind::Heading { .. })
                && block.list_heading_anchor.is_none();
            is_doc_heading.then(|| SectionAncestorCandidate {
                level: block.record.kind.heading_level().unwrap_or(1),
                collapsed: block.presentation_collapsed,
                fold_key: block
                    .presentation_fold_key
                    .as_ref()
                    .map(ToString::to_string),
            })
        })
        .collect();
    {
        let target_block = visible[index].entity.read(cx);
        collect_section_ancestor_keys(
            &section_candidates,
            index,
            &target_block.record.kind,
            target_block.record.kind.is_heading_list_item()
                || target_block.list_heading_anchor.is_some(),
            keys,
            seen,
        );
    }
    let heading_keys: HashMap<&str, bool> = visible
        .iter()
        .filter_map(|visible| {
            let block = visible.entity.read(cx);
            block
                .presentation_fold_key
                .as_deref()
                .map(|key| (key, block.presentation_fold_heading))
        })
        .collect();
    for key in &outcomes[index].hidden_by {
        let heading = heading_keys.get(key.as_str()).copied().unwrap_or(true);
        push_key(keys, seen, key.clone(), heading);
    }
}
