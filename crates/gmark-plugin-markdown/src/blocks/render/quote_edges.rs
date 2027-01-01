// @author kongweiguang

//! 连续引用块首尾圆角边界缓存与 YAML Frontmatter 紧凑属性栏折叠态存储。

use std::collections::{HashMap, HashSet};

use gpui::{App, EntityId, Global};
use uuid::Uuid;

/// 记录连续同组引用块中每个块是否为组首/组尾，用于仅首块 `rounded_tr`、末块 `rounded_br`。
/// 按视图 `EntityId` 隔离存储，避免分屏窗格调用更新时相互清空兄弟窗格的引用边界。
#[derive(Default)]
pub(crate) struct QuoteGroupEdgeStore {
    by_owner: HashMap<EntityId, HashMap<Uuid, (bool, bool)>>,
    /// 兼容尚未迁移到 `replace_for_owner` 的旧调用入口；与 `by_owner` 完全隔离。
    fallback: HashMap<Uuid, (bool, bool)>,
}

impl Global for QuoteGroupEdgeStore {}

impl QuoteGroupEdgeStore {
    fn ensure(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }

    /// 仅替换指定视图拥有的引用边界表，绝不影响兄弟窗格。
    pub(crate) fn replace_for_owner(
        owner: EntityId,
        edges: HashMap<Uuid, (bool, bool)>,
        cx: &mut App,
    ) {
        let store = Self::ensure(cx);
        if edges.is_empty() {
            store.by_owner.remove(&owner);
        } else {
            store.by_owner.insert(owner, edges);
        }
    }

    /// 视图销毁时清理其引用边界表，防止关闭标签页后内存泄漏。
    pub(crate) fn remove_owner(owner: EntityId, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().by_owner.remove(&owner);
        }
    }

    /// 按所属视图读取引用边界；若未找到则回退到 `fallback`，最终默认 `(true, true)`。
    pub(crate) fn edges_for_owner(owner: EntityId, block_id: Uuid, cx: &App) -> (bool, bool) {
        cx.try_global::<Self>()
            .and_then(|store| {
                store
                    .by_owner
                    .get(&owner)
                    .and_then(|edges| edges.get(&block_id).copied())
                    .or_else(|| store.fallback.get(&block_id).copied())
            })
            .unwrap_or((true, true))
    }

    /// 读取引用边界（优先 `fallback`，其次任意活跃视图中的条目），默认 `(true, true)`。
    pub(crate) fn edges_for(block_id: Uuid, cx: &App) -> (bool, bool) {
        cx.try_global::<Self>()
            .and_then(|store| {
                store.fallback.get(&block_id).copied().or_else(|| {
                    store
                        .by_owner
                        .values()
                        .find_map(|edges| edges.get(&block_id).copied())
                })
            })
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

    /// 块实体释放时移除折叠状态，避免长期会话无限累积 UUID。
    pub(crate) fn remove_block(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().collapsed.remove(&block_id);
        }
    }
}
