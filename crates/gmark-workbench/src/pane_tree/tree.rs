// @author kongweiguang

//! The window-level unique single-track `PaneTree` state is managed by the Change Controller.
//!
//! Since the creation of the first frame, each window only maintains a single `PaneTree` (single
//! document = 1 leaf). The legacy `TabState` dual-track and `pane_canvas: bool` systems are
//! completely eliminated. All tag operations, cross-pane movements, and dirty document collection
//! are strictly based on the unique facts provided by `(PaneId, TabId)` and `AnyPaneItem`.

use std::collections::BTreeMap;
use std::path::Path;

use gpui::App;

use crate::contracts::{AnyPaneItem, PaneItemId};

use super::ids::{
    DEFAULT_SPLIT_RATIO, FocusDirection, MAX_PANES, PaneError, PaneId, PaneRect,
    PaneSplitDirection, RATIO_KEYBOARD_DELTA, RATIO_KEYBOARD_SHIFT_DELTA, SplitAxis, TabId,
};
use super::leaf::{PaneLeafState, PaneTabEntry};
use super::node::{
    PaneNode, balance_node, choose_adjacent_pane, collapse_branch, collect_ids,
    collect_ids_in_order, collect_pane_rects, collect_pane_rects_in_bounds, find_path,
    normalize_ratio, ratio_at_path, set_ratio_at_path, split_leaf,
};

/// The window-level unique track is `PaneTree`.
#[derive(Clone, Debug)]
pub struct PaneTree {
    root: PaneNode,
    panes: BTreeMap<PaneId, PaneLeafState>,
    focused_pane: PaneId,
    /// Monotonic topology revision counter incremented on any operation that changes `self.root`,
    /// used by in-flight drag lifecycles to detect structural changes (split/close/restore, etc.).
    topology_revision: u64,
}

impl Default for PaneTree {
    fn default() -> Self {
        Self::new()
    }
}

impl PaneTree {
    /// Created the first frame of the single leaf `PaneTree`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_root_id(PaneId::new())
    }

    /// Use explicit root-leaf IDs to create a single leaf `PaneTree`.
    #[must_use]
    pub fn with_root_id(root_id: PaneId) -> Self {
        let mut panes = BTreeMap::new();
        panes.insert(root_id, PaneLeafState::new());
        Self {
            root: PaneNode::Leaf(root_id),
            panes,
            focused_pane: root_id,
            topology_revision: 0,
        }
    }

    /// After validating the tree structure, the set of leaves, and the focus invariant, `PaneTree` can be restored.
    pub fn from_parts(
        root: PaneNode,
        panes: BTreeMap<PaneId, PaneLeafState>,
        focused_pane: PaneId,
    ) -> Result<Self, PaneError> {
        let ids = collect_ids(&root);
        if root.leaf_count() != ids.len()
            || ids.len() > MAX_PANES
            || ids.len() != panes.len()
            || !ids.iter().all(|id| panes.contains_key(id))
            || !panes.contains_key(&focused_pane)
        {
            return Err(PaneError::InvalidTree);
        }
        Ok(Self {
            root,
            panes,
            focused_pane,
            topology_revision: 0,
        })
    }

    #[must_use]
    pub fn root(&self) -> &PaneNode {
        &self.root
    }

    /// Returns the current topology revision number. Any structural mutations (split/close/replace_root/restore) will result in an increase in this number.
    #[must_use]
    pub const fn topology_revision(&self) -> u64 {
        self.topology_revision
    }

    /// After the structural changes, the topology revision number is incremented, so that ongoing drags can detect that the tree topology has become invalid.
    fn bump_topology_revision(&mut self) {
        self.topology_revision = self.topology_revision.wrapping_add(1);
    }

    #[must_use]
    pub fn focused_pane(&self) -> PaneId {
        self.focused_pane
    }

    #[must_use]
    pub fn pane_count(&self) -> usize {
        self.panes.len()
    }

    #[must_use]
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut ids = Vec::with_capacity(self.panes.len());
        collect_ids_in_order(&self.root, &mut ids);
        ids
    }

    #[must_use]
    pub fn pane_rects(&self) -> Vec<(PaneId, PaneRect)> {
        let mut rects = Vec::with_capacity(self.panes.len());
        collect_pane_rects(&self.root, PaneRect::ROOT, &mut rects);
        rects
    }

    #[must_use]
    pub fn pane(&self, pane_id: PaneId) -> Option<&PaneLeafState> {
        self.panes.get(&pane_id)
    }

    pub fn pane_mut(&mut self, pane_id: PaneId) -> Option<&mut PaneLeafState> {
        self.panes.get_mut(&pane_id)
    }

    #[must_use]
    pub fn tab(&self, pane_id: PaneId, tab_id: TabId) -> Option<&PaneTabEntry> {
        self.pane(pane_id).and_then(|leaf| leaf.tab(tab_id))
    }

    #[must_use]
    pub fn focused_tab(&self) -> Option<&PaneTabEntry> {
        self.pane(self.focused_pane)
            .and_then(PaneLeafState::active_tab)
    }

    #[must_use]
    pub fn focused_item(&self) -> Option<AnyPaneItem> {
        self.focused_tab().map(|entry| entry.item.clone())
    }

    /// Search for all instances of `(PaneId, &PaneTabEntry)` based on `TabId` stability.
    #[must_use]
    pub fn find_tab(&self, tab_id: TabId) -> Option<(PaneId, &PaneTabEntry)> {
        for pane_id in self.pane_ids() {
            if let Some(entry) = self.tab(pane_id, tab_id) {
                return Some((pane_id, entry));
            }
        }
        None
    }

    /// Search for `PaneItemId` globally to find items belonging to `(PaneId, TabId)`.
    #[must_use]
    pub fn find_item(&self, item_id: PaneItemId) -> Option<(PaneId, TabId)> {
        for pane_id in self.pane_ids() {
            if let Some(leaf) = self.pane(pane_id)
                && let Some(entry) = leaf.tabs().iter().find(|e| e.item.item_id() == item_id)
            {
                return Some((pane_id, entry.tab_id));
            }
        }
        None
    }

    /// Find opened tabs by disk path (for the workspace to open routed panes using existing panes).
    #[must_use]
    pub fn find_tab_by_path(&self, path: &Path, cx: &App) -> Option<(PaneId, TabId)> {
        for pane_id in self.pane_ids() {
            if let Some(leaf) = self.pane(pane_id) {
                for entry in leaf.tabs() {
                    if entry.item.file_path(cx).as_deref() == Some(path) {
                        return Some((pane_id, entry.tab_id));
                    }
                }
            }
        }
        None
    }

    /// Traverse all the tags of the `PaneTree` in order, according to the hierarchical structure of the tree.
    #[must_use]
    pub fn all_tabs(&self) -> Vec<(PaneId, &PaneTabEntry)> {
        let mut out = Vec::new();
        for pane_id in self.pane_ids() {
            if let Some(leaf) = self.pane(pane_id) {
                for entry in leaf.tabs() {
                    out.push((pane_id, entry));
                }
            }
        }
        out
    }

    /// Switch the pane with the focus.
    pub fn focus_pane(&mut self, pane_id: PaneId) -> Result<(), PaneError> {
        if !self.panes.contains_key(&pane_id) {
            return Err(PaneError::PaneNotFound(pane_id));
        }
        self.focused_pane = pane_id;
        Ok(())
    }

    /// Switch to the adjacent geometric pane by direction.
    pub fn focus_adjacent(&mut self, direction: FocusDirection) -> Result<PaneId, PaneError> {
        let from = self.focused_pane;
        let rects = self.pane_rects();
        let current = rects
            .iter()
            .find(|(id, _)| *id == from)
            .map(|(_, rect)| *rect)
            .ok_or(PaneError::PaneNotFound(from))?;
        let target = choose_adjacent_pane(from, current, direction, &rects)
            .ok_or(PaneError::NoAdjacentPane { from, direction })?;
        self.focused_pane = target;
        Ok(target)
    }

    /// Switch to the adjacent geometric pane by direction, and use the measured container dimensions and effective scale for analytical geometry.
    ///
    /// The differences from `focus_adjacent` are as follows: The rectangular projection is parsed
    /// into a valid scale through `ratio_resolver` (it should be `resolve_effective_split_ratio`).
    /// It uses exactly the same geometric calculations as `render_pane_node`, ensuring that the
    /// navigation with direction keys matches the actual render layout. `width`/`height` represent
    /// the actual pixel sizes of the pane containers.
    pub fn focus_adjacent_in_bounds(
        &mut self,
        direction: FocusDirection,
        width: f32,
        height: f32,
        ratio_resolver: &impl Fn(SplitAxis, f32, &PaneNode, &PaneNode, f32) -> f32,
    ) -> Result<PaneId, PaneError> {
        let from = self.focused_pane;
        let mut rects = Vec::with_capacity(self.panes.len());
        collect_pane_rects_in_bounds(&self.root, width, height, ratio_resolver, &mut rects);
        let current = rects
            .iter()
            .find(|(id, _)| *id == from)
            .map(|(_, rect)| *rect)
            .ok_or(PaneError::PaneNotFound(from))?;
        let target = choose_adjacent_pane(from, current, direction, &rects)
            .ok_or(PaneError::NoAdjacentPane { from, direction })?;
        self.focused_pane = target;
        Ok(target)
    }

    /// Switch to the adjacent geometric pane by direction, allowing the use of temporary overwrite values for the split ratio of the specified path.
    ///
    /// For use during the ongoing `PaneSplit` drag operation: The focus navigation of the direction
    /// keys must be exactly consistent with the currently rendered preview geometry
    /// (`preview_ratio`). Therefore, before calculating the rectangular projection, replace the
    /// path ratio specified by `ratio_override` with the preview value. The remaining paths remain
    /// at their persistent ratios.
    pub fn focus_adjacent_in_bounds_with_override(
        &mut self,
        direction: FocusDirection,
        width: f32,
        height: f32,
        ratio_override: Option<(&[bool], f32)>,
        ratio_resolver: &impl Fn(SplitAxis, f32, &PaneNode, &PaneNode, f32) -> f32,
    ) -> Result<PaneId, PaneError> {
        let from = self.focused_pane;
        let effective_root = match ratio_override {
            Some((path, ratio)) => {
                let mut root = self.root.clone();
                let _ = set_ratio_at_path(&mut root, path, ratio);
                root
            }
            None => self.root.clone(),
        };
        let mut rects = Vec::with_capacity(self.panes.len());
        collect_pane_rects_in_bounds(&effective_root, width, height, ratio_resolver, &mut rects);
        let current = rects
            .iter()
            .find(|(id, _)| *id == from)
            .map(|(_, rect)| *rect)
            .ok_or(PaneError::PaneNotFound(from))?;
        let target = choose_adjacent_pane(from, current, direction, &rects)
            .ok_or(PaneError::NoAdjacentPane { from, direction })?;
        self.focused_pane = target;
        Ok(target)
    }

    /// Insert and optionally activate a tag in the specified pane, while validating that `TabId` is globally unique.
    pub fn insert_tab(
        &mut self,
        pane_id: PaneId,
        entry: PaneTabEntry,
        activate: bool,
    ) -> Result<TabId, PaneError> {
        if !self.panes.contains_key(&pane_id) {
            return Err(PaneError::PaneNotFound(pane_id));
        }
        if self.find_tab(entry.tab_id).is_some() {
            return Err(PaneError::DuplicateTabId(entry.tab_id));
        }
        let tab_id = entry.tab_id;
        if let Some(leaf) = self.panes.get_mut(&pane_id) {
            leaf.push_tab(entry, activate);
        }
        if activate {
            self.focused_pane = pane_id;
        }
        Ok(tab_id)
    }

    /// Switch the active tab in the specified pane (and move the focus to that pane).
    pub fn set_active_tab(&mut self, pane_id: PaneId, tab_id: TabId) -> Result<(), PaneError> {
        self.panes
            .get_mut(&pane_id)
            .ok_or(PaneError::PaneNotFound(pane_id))?
            .set_active_tab(tab_id)?;
        self.focused_pane = pane_id;
        Ok(())
    }

    /// Replace the view item corresponding to `(pane_id, tab_id)`, and return the old item. Keep the tag position and active status unchanged.
    ///
    /// The caller should create a new view item first (after completing the sharing process
    /// `DocumentLease`), then call this method and discard the old item. This ensures that the
    /// lease count will never be reset during view switching.
    pub fn replace_tab_item(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        item: AnyPaneItem,
    ) -> Result<AnyPaneItem, PaneError> {
        self.panes
            .get_mut(&pane_id)
            .ok_or(PaneError::PaneNotFound(pane_id))?
            .replace_tab_item(tab_id, item)
            .ok_or(PaneError::TabNotFound(tab_id))
    }

    /// Batch atomic replacement of multiple `(pane_id, tab_id)` corresponding to view items, returning the list of old items.
    ///
    /// First, validate all target panes and tags to ensure there are no duplicate targets. Then
    /// perform in-place swaps to ensure that the tree state remains unchanged in case any target
    /// fails. Keep `TabId`, sequence, fixed markers, active pointers, and `recovery_id`.
    pub fn replace_tab_items(
        &mut self,
        replacements: Vec<(PaneId, TabId, AnyPaneItem)>,
    ) -> Result<Vec<(PaneId, TabId, AnyPaneItem)>, PaneError> {
        let mut seen = std::collections::HashSet::with_capacity(replacements.len());
        for (pane_id, tab_id, _) in &replacements {
            let leaf = self
                .panes
                .get(pane_id)
                .ok_or(PaneError::PaneNotFound(*pane_id))?;
            if leaf.tab(*tab_id).is_none() {
                return Err(PaneError::TabNotFound(*tab_id));
            }
            if !seen.insert((*pane_id, *tab_id)) {
                return Err(PaneError::DuplicateTabId(*tab_id));
            }
        }
        let mut previous = Vec::with_capacity(replacements.len());
        for (pane_id, tab_id, item) in replacements {
            let old = self
                .panes
                .get_mut(&pane_id)
                .and_then(|leaf| leaf.replace_tab_item(tab_id, item))
                .ok_or(PaneError::TabNotFound(tab_id))?;
            previous.push((pane_id, tab_id, old));
        }
        Ok(previous)
    }

    /// Split the specified pane and focus on the newly created empty leaf.
    pub fn split_pane(
        &mut self,
        pane_id: PaneId,
        direction: PaneSplitDirection,
        ratio: f32,
    ) -> Result<PaneId, PaneError> {
        let ratio = normalize_ratio(ratio)?;
        if self.panes.len() >= MAX_PANES {
            return Err(PaneError::TooManyPanes);
        }
        if !self.panes.contains_key(&pane_id) {
            return Err(PaneError::PaneNotFound(pane_id));
        }
        let new_id = PaneId::new();
        if !split_leaf(
            &mut self.root,
            pane_id,
            new_id,
            direction.axis(),
            ratio,
            direction.inserts_before(),
        ) {
            return Err(PaneError::PaneNotFound(pane_id));
        }
        self.panes.insert(new_id, PaneLeafState::new());
        self.focused_pane = new_id;
        self.bump_topology_revision();
        Ok(new_id)
    }

    /// Use the default `0.5` scale to split the current focus pane.
    pub fn split_focused(&mut self, direction: PaneSplitDirection) -> Result<PaneId, PaneError> {
        self.split_pane(self.focused_pane, direction, DEFAULT_SPLIT_RATIO)
    }

    /// Split along the axial direction: Horizontal -> Right, Vertical -> Down.
    pub fn split_axis(&mut self, pane_id: PaneId, axis: SplitAxis) -> Result<PaneId, PaneError> {
        let direction = match axis {
            SplitAxis::Horizontal => PaneSplitDirection::Right,
            SplitAxis::Vertical => PaneSplitDirection::Down,
        };
        self.split_pane(pane_id, direction, DEFAULT_SPLIT_RATIO)
    }

    /// Adjust the splitting ratio of the direct parent node that includes the specified leaf node.
    pub fn adjust_split_ratio(
        &mut self,
        pane_id: PaneId,
        increase: bool,
        shift: bool,
    ) -> Result<f32, PaneError> {
        let path = find_path(&self.root, pane_id).ok_or(PaneError::PaneNotFound(pane_id))?;
        if path.is_empty() {
            return Err(PaneError::NoSplitForPane(pane_id));
        }
        let split_path = &path[..path.len() - 1];
        let current =
            ratio_at_path(&self.root, split_path).ok_or(PaneError::NoSplitForPane(pane_id))?;
        let delta = if shift {
            RATIO_KEYBOARD_SHIFT_DELTA
        } else {
            RATIO_KEYBOARD_DELTA
        };
        let next = normalize_ratio(if increase {
            current + delta
        } else {
            current - delta
        })?;
        self.set_split_ratio_at_path(split_path, next).map(|_| next)
    }

    /// Set the ratio directly based on the path from the root node to the splitting node. This value is used for dragging the dividing bars.
    pub fn set_split_ratio_at_path(&mut self, path: &[bool], ratio: f32) -> Result<f32, PaneError> {
        let ratio = normalize_ratio(ratio)?;
        let old = ratio_at_path(&self.root, path).ok_or(PaneError::InvalidTree)?;
        if !set_ratio_at_path(&mut self.root, path, ratio) {
            return Err(PaneError::InvalidTree);
        }
        Ok(old)
    }

    /// Rebalance all the split ratios in the tree based on the number of leaves in each subtree.
    pub fn balance(&mut self) {
        let _ = balance_node(&mut self.root);
    }

    /// Reflow the specified tag within the same pane to `target_index`.
    pub fn reorder_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        target_index: usize,
    ) -> Result<bool, PaneError> {
        let leaf = self
            .panes
            .get_mut(&pane_id)
            .ok_or(PaneError::PaneNotFound(pane_id))?;
        leaf.reorder_tab(tab_id, target_index)
    }

    /// Move the tag across panes. Before execution, it is necessary to validate whether `can_detach(cx)` shares the document with the target pane.
    pub fn move_tab(
        &mut self,
        source: PaneId,
        target: PaneId,
        tab_id: TabId,
        cx: &App,
    ) -> Result<(), PaneError> {
        if source == target {
            return Err(PaneError::SamePane);
        }
        let source_entry = self.tab(source, tab_id).ok_or_else(|| {
            if self.pane(source).is_none() {
                PaneError::PaneNotFound(source)
            } else {
                PaneError::TabNotFound(tab_id)
            }
        })?;
        let guard = source_entry.item.can_detach(cx);
        if !guard.is_allowed() {
            return Err(PaneError::DetachBlocked(guard));
        }
        let source_doc_id = source_entry.item.shared_document_id(cx);
        let target_leaf = self.pane(target).ok_or(PaneError::PaneNotFound(target))?;
        if let Some(doc_id) = source_doc_id
            && target_leaf
                .tabs()
                .iter()
                .any(|candidate| candidate.item.shared_document_id(cx) == Some(doc_id))
        {
            return Err(PaneError::DuplicateDocument);
        }

        let moved = self
            .panes
            .get_mut(&source)
            .and_then(|leaf| leaf.remove_tab(tab_id))
            .ok_or(PaneError::TabNotFound(tab_id))?;
        if let Some(leaf) = self.panes.get_mut(&target) {
            leaf.push_tab(moved, true);
        }
        let _ = self.collapse_empty_leaf(source);
        self.focused_pane = target;
        Ok(())
    }

    /// Strictly remove the target tag according to `(pane_id, tab_id)`; if the root or leaf nodes are not empty, automatically fold them into the adjacent boundary nodes.
    pub fn close_tab_entry(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
    ) -> Result<PaneTabEntry, PaneError> {
        let leaf = self
            .panes
            .get_mut(&pane_id)
            .ok_or(PaneError::PaneNotFound(pane_id))?;
        let removed = leaf
            .remove_tab(tab_id)
            .ok_or(PaneError::TabNotFound(tab_id))?;
        if let Some(target) = self.collapse_empty_leaf(pane_id) {
            self.focused_pane = target;
        }
        Ok(removed)
    }

    /// Close the specified non-root leaves and merge the remaining tags into the adjacent boundary leaves.
    ///
    /// - The focus will only move to the adjacent target pane when the current focused pane is closed, to avoid losing the focus when background panes are closed (BUG-022).
    /// - During merging, you can use [`Self::close_pane_with_cx`] to additionally perform deduplication on shared documents.
    pub fn close_pane(&mut self, pane_id: PaneId) -> Result<PaneId, PaneError> {
        let was_focused = self.focused_pane == pane_id;
        let path = find_path(&self.root, pane_id).ok_or(PaneError::PaneNotFound(pane_id))?;
        if path.is_empty() {
            return Err(PaneError::CannotCloseLastPane);
        }
        let removed = self
            .panes
            .remove(&pane_id)
            .ok_or(PaneError::PaneNotFound(pane_id))?;
        let parent_path = &path[..path.len() - 1];
        let source_is_first = !path[path.len() - 1];
        let (root, target) = collapse_branch(
            std::mem::replace(&mut self.root, PaneNode::Leaf(pane_id)),
            parent_path,
            source_is_first,
        );
        self.root = root;
        if let Some(target_leaf) = self.panes.get_mut(&target) {
            for entry in removed.tabs {
                target_leaf.push_tab(entry, false);
            }
            if let Some(active) = removed.active_tab
                && target_leaf.tab(active).is_some()
            {
                target_leaf.active_tab = Some(active);
            }
        }
        if was_focused {
            self.focused_pane = target;
        }
        self.bump_topology_revision();
        Ok(target)
    }

    /// Close the specified non-root leaves and merge the remaining tags with the adjacent target leaves, while strictly maintaining the invariant of "unique shared document per pane" (BUG-022).
    ///
    /// If the target pane already holds a view with the same `shared_document_id`, skip the
    /// duplicate merging and retain the existing view of the target pane. The discarded entries are
    /// returned for the caller to release the lease or clear the status. The focus is only migrated
    /// when the focus pane is closed.
    pub fn close_pane_dedup(
        &mut self,
        pane_id: PaneId,
        cx: &App,
    ) -> Result<(PaneId, Vec<PaneTabEntry>), PaneError> {
        let was_focused = self.focused_pane == pane_id;
        let path = find_path(&self.root, pane_id).ok_or(PaneError::PaneNotFound(pane_id))?;
        if path.is_empty() {
            return Err(PaneError::CannotCloseLastPane);
        }
        let removed = self
            .panes
            .remove(&pane_id)
            .ok_or(PaneError::PaneNotFound(pane_id))?;
        let parent_path = &path[..path.len() - 1];
        let source_is_first = !path[path.len() - 1];
        let (root, target) = collapse_branch(
            std::mem::replace(&mut self.root, PaneNode::Leaf(pane_id)),
            parent_path,
            source_is_first,
        );
        self.root = root;
        let mut duplicates = Vec::new();
        if let Some(target_leaf) = self.panes.get_mut(&target) {
            let mut existing_docs: std::collections::HashSet<_> = target_leaf
                .tabs()
                .iter()
                .filter_map(|entry| entry.item.shared_document_id(cx))
                .collect();
            for entry in removed.tabs {
                if let Some(doc_id) = entry.item.shared_document_id(cx)
                    && !existing_docs.insert(doc_id)
                {
                    duplicates.push(entry);
                    continue;
                }
                target_leaf.push_tab(entry, false);
            }
            if let Some(active) = removed.active_tab
                && target_leaf.tab(active).is_some()
            {
                target_leaf.active_tab = Some(active);
            }
        }
        if was_focused {
            self.focused_pane = target;
        }
        self.bump_topology_revision();
        Ok((target, duplicates))
    }

    fn collapse_empty_leaf(&mut self, pane_id: PaneId) -> Option<PaneId> {
        if !self
            .panes
            .get(&pane_id)
            .is_some_and(PaneLeafState::is_empty)
            || self.panes.len() <= 1
        {
            return None;
        }
        let path = find_path(&self.root, pane_id)?;
        if path.is_empty() {
            return None;
        }
        let _ = self.panes.remove(&pane_id)?;
        let parent_path = &path[..path.len() - 1];
        let source_is_first = !path[path.len() - 1];
        let (root, target) = collapse_branch(
            std::mem::replace(&mut self.root, PaneNode::Leaf(pane_id)),
            parent_path,
            source_is_first,
        );
        self.root = root;
        self.bump_topology_revision();
        Some(target)
    }
}
