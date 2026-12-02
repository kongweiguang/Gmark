// @author kongweiguang

//! 连续引用块首尾圆角边界缓存与 YAML Frontmatter 紧凑属性栏折叠态存储。

use std::collections::{HashMap, HashSet};

use gpui::{App, Global};
use uuid::Uuid;

/// 记录连续同组引用块中每个块是否为组首/组尾，用于仅首块 `rounded_tr`、末块 `rounded_br`。
#[derive(Default)]
pub(crate) struct QuoteGroupEdgeStore {
    edges: HashMap<Uuid, (bool, bool)>,
}

impl Global for QuoteGroupEdgeStore {}

impl QuoteGroupEdgeStore {
    pub(crate) fn replace_all(edges: HashMap<Uuid, (bool, bool)>, cx: &mut App) {
        cx.set_global(Self { edges });
    }

    pub(crate) fn edges_for(block_id: Uuid, cx: &App) -> (bool, bool) {
        cx.try_global::<Self>()
            .and_then(|store| store.edges.get(&block_id).copied())
            .unwrap_or((true, true))
    }
}

/// 记录每个 YAML Frontmatter 块的紧凑属性栏折叠状态。
#[derive(Default)]
pub(crate) struct FrontmatterCollapseStore {
    collapsed: HashSet<Uuid>,
}

impl Global for FrontmatterCollapseStore {}

impl FrontmatterCollapseStore {
    pub(crate) fn is_collapsed(block_id: Uuid, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|store| store.collapsed.contains(&block_id))
    }

    pub(crate) fn toggle(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        if !store.collapsed.remove(&block_id) {
            store.collapsed.insert(block_id);
        }
    }
}
