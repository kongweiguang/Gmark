// @author kongweiguang

//! 标题 / 列表项标题 / 列表内正文标题与 Callout 折叠可见性纯状态机。
//!
//! 设计原因：
//! - 物化块树与虚拟行计划必须使用同一套折叠判定，否则大纲、折叠与虚拟滚动会漂移；
//! - 结构折叠（列表项标题 / 列表项祖先）先于文档章节折叠，被隐藏的后代不得改写外层
//!   章节折叠状态；
//! - 列表项内正文标题只在所属列表项作用域内折叠，不能吞掉兄弟列表项或外部正文；
//! - 每个隐藏结果携带隐藏它的折叠键，供导航入口统一展开祖先并同步共享视图状态。

use std::collections::HashMap;

use uuid::Uuid;

use crate::blocks::BlockKind;
use crate::tree::VirtualBlockMeta;
use crate::view_state::{
    MarkdownViewState, callout_view_key, heading_key_from_normalized, normalized_heading_title,
};

/// 单个块参与折叠可见性判定所需的最小元数据；借用调用方字段以避免复制正文。
pub(super) struct FoldVisibilityEntry<'a> {
    pub(super) record_id: Uuid,
    pub(super) kind: &'a BlockKind,
    pub(super) collapsed: bool,
    pub(super) fold_key: Option<&'a str>,
    pub(super) list_heading_anchor: Option<Uuid>,
    pub(super) callout_anchor: Option<Uuid>,
}

/// 单个块的折叠判定结果；`hidden_by` 为空表示可见，否则列出遮盖它的折叠键。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct FoldVisibilityOutcome {
    pub(super) hidden_by: Vec<String>,
}

impl FoldVisibilityOutcome {
    pub(super) fn is_visible(&self) -> bool {
        self.hidden_by.is_empty()
    }
}

#[derive(Default)]
struct FoldState {
    /// 顶层普通标题章节折叠：`(level, fold_key)`。
    doc_heading: Option<(u8, String)>,
    /// 已折叠 Callout 锚点 -> 遮盖它的折叠键集合。
    hidden_callouts: HashMap<Uuid, Vec<String>>,
    /// 已折叠结构列表项（含标题列表项）的子树锚点 -> 遮盖它的折叠键集合。
    hidden_lists: HashMap<Uuid, Vec<String>>,
    /// 列表项作用域内正文标题折叠：`anchor -> (level, fold_key)`。
    scoped_headings: HashMap<Uuid, (u8, String)>,
}

impl FoldState {
    fn push_hidden<'a>(target: &mut Vec<String>, keys: impl IntoIterator<Item = &'a String>) {
        for key in keys {
            if !target.contains(key) {
                target.push(key.clone());
            }
        }
    }

    fn push_single(target: &mut Vec<String>, key: &str) {
        if !target.iter().any(|existing| existing == key) {
            target.push(key.to_owned());
        }
    }

    /// 被折叠的容器需要把自身作用域锚点继续传播给后代，并沿用同一组遮盖键，
    /// 保证嵌套列表 / Callout 的孙代不会因只检查直接父锚点而重新露出。
    fn propagate_hidden(
        &mut self,
        entry: &FoldVisibilityEntry<'_>,
        kind: &BlockKind,
        hidden_by: &[String],
    ) {
        if kind.is_list_item() {
            let keys = self.hidden_lists.entry(entry.record_id).or_default();
            for key in hidden_by {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
        if kind.is_callout() {
            let keys = self.hidden_callouts.entry(entry.record_id).or_default();
            for key in hidden_by {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
    }
}

/// 计算每个块是否被折叠隐藏及隐藏它的折叠键。
///
/// 判定顺序固定为：结构化列表祖先 -> Callout -> 文档章节折叠 -> 列表作用域章节折叠。
/// 任何结构/Callout 隐藏都会跳过章节状态读写，避免隐藏后代污染外层章节折叠。
pub(super) fn evaluate_fold_visibility(
    entries: &[FoldVisibilityEntry<'_>],
) -> Vec<FoldVisibilityOutcome> {
    let mut state = FoldState::default();
    let mut outcomes = Vec::with_capacity(entries.len());

    for entry in entries {
        let kind = entry.kind;
        let mut hidden_by = Vec::new();

        if let Some(anchor) = entry.list_heading_anchor
            && let Some(keys) = state.hidden_lists.get(&anchor)
        {
            FoldState::push_hidden(&mut hidden_by, keys);
        }
        if !kind.is_callout()
            && let Some(anchor) = entry.callout_anchor
            && let Some(keys) = state.hidden_callouts.get(&anchor)
        {
            FoldState::push_hidden(&mut hidden_by, keys);
        }

        let is_doc_heading =
            matches!(kind, BlockKind::Heading { .. }) && entry.list_heading_anchor.is_none();
        let is_scoped_heading =
            matches!(kind, BlockKind::Heading { .. }) && entry.list_heading_anchor.is_some();
        let heading_level = kind.heading_level();

        if !hidden_by.is_empty() {
            // 结构/Callout 已隐藏：绝不改写章节折叠状态，只补充仍生效的章节祖先键供导航展开。
            if let Some((active_level, key)) = &state.doc_heading {
                let would_hide =
                    !is_doc_heading || heading_level.is_some_and(|level| level > *active_level);
                if would_hide {
                    FoldState::push_single(&mut hidden_by, key);
                }
            }
            if let Some(anchor) = entry.list_heading_anchor
                && let Some((active_level, key)) = state.scoped_headings.get(&anchor)
            {
                let would_hide =
                    !is_scoped_heading || heading_level.is_some_and(|level| level > *active_level);
                if would_hide {
                    FoldState::push_single(&mut hidden_by, key);
                }
            }
            state.propagate_hidden(entry, kind, &hidden_by);
            outcomes.push(FoldVisibilityOutcome { hidden_by });
            continue;
        }

        if is_doc_heading {
            let level = heading_level.unwrap_or(1);
            if state
                .doc_heading
                .as_ref()
                .is_some_and(|(active_level, _)| level <= *active_level)
            {
                state.doc_heading = None;
            }
            if let Some((_, key)) = &state.doc_heading {
                FoldState::push_single(&mut hidden_by, key);
            }
        } else if let Some((_, key)) = &state.doc_heading {
            FoldState::push_single(&mut hidden_by, key);
        }

        if !hidden_by.is_empty() {
            if let Some(anchor) = entry.list_heading_anchor
                && let Some((_, key)) = state.scoped_headings.get(&anchor)
            {
                FoldState::push_single(&mut hidden_by, key);
            }
            state.propagate_hidden(entry, kind, &hidden_by);
            outcomes.push(FoldVisibilityOutcome { hidden_by });
            continue;
        }

        if is_scoped_heading && let Some(anchor) = entry.list_heading_anchor {
            let level = heading_level.unwrap_or(1);
            if state
                .scoped_headings
                .get(&anchor)
                .is_some_and(|(active_level, _)| level <= *active_level)
            {
                state.scoped_headings.remove(&anchor);
            }
            if let Some((_, key)) = state.scoped_headings.get(&anchor) {
                FoldState::push_single(&mut hidden_by, key);
            }
        } else if let Some(anchor) = entry.list_heading_anchor
            && let Some((_, key)) = state.scoped_headings.get(&anchor)
        {
            FoldState::push_single(&mut hidden_by, key);
        }

        if !hidden_by.is_empty() {
            state.propagate_hidden(entry, kind, &hidden_by);
            outcomes.push(FoldVisibilityOutcome { hidden_by });
            continue;
        }

        outcomes.push(FoldVisibilityOutcome::default());

        let Some(key) = entry.fold_key.filter(|_| entry.collapsed) else {
            continue;
        };
        if kind.is_heading_list_item() {
            state
                .hidden_lists
                .insert(entry.record_id, vec![key.to_owned()]);
        } else if kind.is_callout() {
            state
                .hidden_callouts
                .insert(entry.record_id, vec![key.to_owned()]);
        } else if is_doc_heading {
            state.doc_heading = Some((heading_level.unwrap_or(1), key.to_owned()));
        } else if is_scoped_heading && let Some(anchor) = entry.list_heading_anchor {
            state
                .scoped_headings
                .insert(anchor, (heading_level.unwrap_or(1), key.to_owned()));
        }
    }

    outcomes
}

/// 为虚拟逻辑元数据计算与物化路径一致的标题 / Callout 折叠键与折叠态。
pub(super) fn virtual_fold_states(
    metas: &[VirtualBlockMeta],
    view_state: &MarkdownViewState,
) -> Vec<(Option<String>, bool)> {
    let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
    let mut callout_counts: HashMap<(String, String), usize> = HashMap::new();
    let mut states = Vec::with_capacity(metas.len());
    for meta in metas {
        if let Some(level) = meta.kind.heading_level() {
            let text = meta.fold_text.clone().unwrap_or_default();
            let normalized_title = normalized_heading_title(&text);
            let count = heading_counts
                .entry((level, normalized_title.clone()))
                .or_insert(0);
            let occurrence = *count;
            *count += 1;
            let key = heading_key_from_normalized(level, &normalized_title, occurrence);
            let collapsed = view_state
                .collapsed_headings
                .get(&key)
                .copied()
                .unwrap_or(false);
            states.push((Some(key), collapsed));
        } else if let BlockKind::Callout(variant) = &meta.kind {
            let text = meta.fold_text.clone().unwrap_or_default();
            let variant_key = variant.marker().to_owned();
            let count = callout_counts
                .entry((variant_key.clone(), text.clone()))
                .or_insert(0);
            let occurrence = *count;
            *count += 1;
            let key = callout_view_key(&[], &variant_key, &text, occurrence);
            let collapsed = view_state
                .collapsed_callouts
                .get(&key)
                .copied()
                .unwrap_or(false);
            states.push((Some(key), collapsed));
        } else {
            states.push((None, false));
        }
    }
    states
}
