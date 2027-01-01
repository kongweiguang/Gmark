// @author kongweiguang

//! 窗口级唯一单轨 `PaneTree` 状态与变更控制器。
//!
//! 窗口从创建首帧起即只维护唯一一棵 `PaneTree`（单文档 = 1 叶子），彻底消灭 legacy
//! `TabState` 双轨与 `pane_canvas: bool`；所有标签关闭、跨窗格移动、脏文档收集均严格以
//! `(PaneId, TabId)` 与 `AnyPaneItem` 为唯一事实来源。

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

/// 窗口级唯一单轨 `PaneTree`。
#[derive(Clone, Debug)]
pub struct PaneTree {
    root: PaneNode,
    panes: BTreeMap<PaneId, PaneLeafState>,
    focused_pane: PaneId,
    /// 单调递增的拓扑修订计数器：任何改变 `self.root` 拓扑结构的操作都会递增，
    /// 供进行中的拖拽生命周期校验检测树结构是否已变化（拆分/关闭/恢复等）。
    topology_revision: u64,
}

impl Default for PaneTree {
    fn default() -> Self {
        Self::new()
    }
}

impl PaneTree {
    /// 创建首帧单叶子 `PaneTree`。
    #[must_use]
    pub fn new() -> Self {
        Self::with_root_id(PaneId::new())
    }

    /// 使用显式根叶子 ID 创建单叶子 `PaneTree`。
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

    /// 校验树结构、叶子集合与焦点不变量后还原 `PaneTree`。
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

    /// 返回当前拓扑修订号；任何结构性 mutations（split/close/replace_root/restore）都会递增。
    #[must_use]
    pub const fn topology_revision(&self) -> u64 {
        self.topology_revision
    }

    /// 结构性变更后递增拓扑修订号，使进行中的拖拽能够检测到树拓扑已失效。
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

    /// 按稳定 `TabId` 全局查找所属 `(PaneId, &PaneTabEntry)`。
    #[must_use]
    pub fn find_tab(&self, tab_id: TabId) -> Option<(PaneId, &PaneTabEntry)> {
        for pane_id in self.pane_ids() {
            if let Some(entry) = self.tab(pane_id, tab_id) {
                return Some((pane_id, entry));
            }
        }
        None
    }

    /// 按 `PaneItemId` 全局查找所属 `(PaneId, TabId)`。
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

    /// 按磁盘路径查找已打开标签（供工作区打开路由复用既有窗格 Tab）。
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

    /// 按确定性树顺序遍历整棵 `PaneTree` 的全部标签。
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

    /// 切换焦点窗格。
    pub fn focus_pane(&mut self, pane_id: PaneId) -> Result<(), PaneError> {
        if !self.panes.contains_key(&pane_id) {
            return Err(PaneError::PaneNotFound(pane_id));
        }
        self.focused_pane = pane_id;
        Ok(())
    }

    /// 按方向切换到相邻几何窗格。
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

    /// 按方向切换到相邻几何窗格，使用实测容器尺寸与有效比例解析几何。
    ///
    /// 与 `focus_adjacent` 的区别：矩形投影经过 `ratio_resolver`（应为
    /// `resolve_effective_split_ratio`）解析为有效比例，与 `render_pane_node`
    /// 使用完全相同的几何数学，保证方向键导航与实际渲染布局一致。
    /// `width`/`height` 为 pane 容器的实测像素尺寸。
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

    /// 按方向切换到相邻几何窗格，允许对指定路径的拆分比例使用临时覆盖值。
    ///
    /// 供进行中的 `PaneSplit` 拖拽使用：方向键焦点导航必须与当前渲染的预览几何
    /// （`preview_ratio`）完全一致，因此在计算矩形投影前先将 `ratio_override`
    /// 指定的路径比例替换为预览值，其余路径保持持久化比例。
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

    /// 在指定窗格插入并可选激活标签，同时校验 `TabId` 全局唯一。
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

    /// 在指定窗格切换活动标签（并将焦点切换到该窗格）。
    pub fn set_active_tab(&mut self, pane_id: PaneId, tab_id: TabId) -> Result<(), PaneError> {
        self.panes
            .get_mut(&pane_id)
            .ok_or(PaneError::PaneNotFound(pane_id))?
            .set_active_tab(tab_id)?;
        self.focused_pane = pane_id;
        Ok(())
    }

    /// 原地替换 `(pane_id, tab_id)` 对应的视图项并返回旧项，保留标签位置与活动状态。
    ///
    /// 调用方在先构造新视图项（完成共享 `DocumentLease` 交接）后再调用本方法并丢弃旧项，
    /// 可保证租约计数在视图切换期间永不归零。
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

    /// 批量原子替换多个 `(pane_id, tab_id)` 对应的视图项并返回旧项列表。
    ///
    /// 先全量校验每个目标窗格与标签均存在（且无重复目标），再执行原地交换，
    /// 保证任一目标失效时树状态零变化；保留 `TabId`、顺序、固定标记、活动指针与 `recovery_id`。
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

    /// 拆分指定窗格并聚焦新生成的空叶子。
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

    /// 使用默认 `0.5` 比例拆分当前焦点窗格。
    pub fn split_focused(&mut self, direction: PaneSplitDirection) -> Result<PaneId, PaneError> {
        self.split_pane(self.focused_pane, direction, DEFAULT_SPLIT_RATIO)
    }

    /// 按轴向拆分（Horizontal -> Right，Vertical -> Down）。
    pub fn split_axis(&mut self, pane_id: PaneId, axis: SplitAxis) -> Result<PaneId, PaneError> {
        let direction = match axis {
            SplitAxis::Horizontal => PaneSplitDirection::Right,
            SplitAxis::Vertical => PaneSplitDirection::Down,
        };
        self.split_pane(pane_id, direction, DEFAULT_SPLIT_RATIO)
    }

    /// 调整包含指定叶子的直接父级拆分比例。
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

    /// 按根到拆分节点的路径直接设置比例（供拖曳分隔条使用）。
    pub fn set_split_ratio_at_path(&mut self, path: &[bool], ratio: f32) -> Result<f32, PaneError> {
        let ratio = normalize_ratio(ratio)?;
        let old = ratio_at_path(&self.root, path).ok_or(PaneError::InvalidTree)?;
        if !set_ratio_at_path(&mut self.root, path, ratio) {
            return Err(PaneError::InvalidTree);
        }
        Ok(old)
    }

    /// 按各子树叶子数量重新平衡整棵树的所有拆分比例。
    pub fn balance(&mut self) {
        let _ = balance_node(&mut self.root);
    }

    /// 在同一叶子窗格内重排指定标签到 `target_index`。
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

    /// 跨窗格移动标签，执行前强制校验 `can_detach(cx)` 与目标窗格共享文档唯一性。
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

    /// 严格按 `(pane_id, tab_id)` 移除目标标签；若非根叶子变空则自动折叠至相邻边界叶子。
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

    /// 关闭指定非根叶子并将剩余标签合并至相邻边界叶子。
    ///
    /// - 仅当关闭的是当前焦点窗格时才将焦点迁至相邻目标窗格，避免关闭后台窗格时抢夺焦点（BUG-022）。
    /// - 合并时通过 [`Self::close_pane_with_cx`] 可额外执行共享文档去重。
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

    /// 关闭指定非根叶子并合并剩余标签至相邻目标叶子，严格维护“每窗格唯一共享文档”不变量（BUG-022）。
    ///
    /// 若目标窗格已持有相同 `shared_document_id` 的视图，跳过重复合并并保留目标窗格现有视图，
    /// 通过返回的被丢弃条目列表交由调用方释放租约或清理状态；仅关闭焦点窗格时迁移焦点。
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
