// @author kongweiguang

//! The cache of the rounded corners at the beginning and end of consecutive reference blocks is stored in a compact format, along with the YAML Frontmatter and the folded state of the property columns.

use std::collections::{HashMap, HashSet};

use gpui::{App, EntityId, Global};
use uuid::Uuid;

/// Record whether each block in a continuous reference group is the first/last block of the group.
/// This is used to ensure that only the first block `rounded_tr` and the last block `rounded_br`
/// are updated. Store data separately according to the view `EntityId`, to prevent the reference
/// boundaries of sibling panes from being cleared when updating data in split pane pane.
#[derive(Default)]
pub(crate) struct QuoteGroupEdgeStore {
    by_owner: HashMap<EntityId, HashMap<Uuid, (bool, bool)>>,
    /// It is compatible with old call entries that have not yet been migrated to `replace_for_owner`; it is completely isolated from `by_owner`.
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

    /// Only the reference boundary table owned by the specified view will be replaced, and it will not affect the sibling panes at all.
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

    /// When a tab is destroyed, its reference boundary tables are cleared to prevent memory leaks after the tab is closed.
    pub(crate) fn remove_owner(owner: EntityId, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().by_owner.remove(&owner);
        }
    }

    /// Read the reference boundary according to the associated view; if it is not found, fall back to `fallback`, and ultimately default to `(true, true)`.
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

    /// Read the reference boundary (preferred `fallback`; if unavailable, use entries in any active view). Default value: `(true, true)`.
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

/// Record the fold status of the compact property column for each YAML Frontmatter block.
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

    /// When the block entity is released, the fold state is removed to prevent UUIDs from accumulating indefinitely during long sessions.
    pub(crate) fn remove_block(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().collapsed.remove(&block_id);
        }
    }
}
