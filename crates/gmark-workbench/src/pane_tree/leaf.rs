// @author kongweiguang

//! 单个叶子窗格内的标签条目 `PaneTabEntry` 与局部标签状态 `PaneLeafState`。
//!
//! 每个标签条目独立持有自己的 `AnyPaneItem` 句柄，使多窗格同文档视图模式互不覆盖。

use uuid::Uuid;

use crate::contracts::AnyPaneItem;

use super::ids::{PaneError, TabId};

/// 叶子窗格中的一个标签条目；独立持有 `AnyPaneItem` 实例，杜绝跨窗格视图状态广播覆盖。
#[derive(Clone, Debug)]
pub struct PaneTabEntry {
    pub tab_id: TabId,
    pub item: AnyPaneItem,
    pub pinned: bool,
    pub recovery_id: Option<Uuid>,
}

impl PaneTabEntry {
    /// 以 `item.item_id()` 对应的 UUID 作为稳定 `TabId` 构造标签条目。
    #[must_use]
    pub fn from_item(item: AnyPaneItem) -> Self {
        let tab_id = TabId::from_uuid(item.item_id().as_uuid());
        Self {
            tab_id,
            item,
            pinned: false,
            recovery_id: None,
        }
    }

    /// 使用显式 `TabId` 与固定标记构造标签条目（用于会话恢复）。
    #[must_use]
    pub fn with_id(tab_id: TabId, item: AnyPaneItem, pinned: bool) -> Self {
        Self {
            tab_id,
            item,
            pinned,
            recovery_id: None,
        }
    }
}

/// 单个叶子窗格的局部标签列表与活动标签指针。
#[derive(Clone, Debug, Default)]
pub struct PaneLeafState {
    pub(super) tabs: Vec<PaneTabEntry>,
    pub(super) active_tab: Option<TabId>,
}

impl PaneLeafState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_tabs(tabs: Vec<PaneTabEntry>, active_tab: Option<TabId>) -> Self {
        let active = active_tab
            .filter(|id| tabs.iter().any(|tab| tab.tab_id == *id))
            .or_else(|| tabs.first().map(|tab| tab.tab_id));
        Self {
            tabs,
            active_tab: active,
        }
    }

    #[must_use]
    pub fn tabs(&self) -> &[PaneTabEntry] {
        &self.tabs
    }

    #[must_use]
    pub fn tab(&self, tab_id: TabId) -> Option<&PaneTabEntry> {
        self.tabs.iter().find(|entry| entry.tab_id == tab_id)
    }

    pub fn tab_mut(&mut self, tab_id: TabId) -> Option<&mut PaneTabEntry> {
        self.tabs.iter_mut().find(|entry| entry.tab_id == tab_id)
    }

    #[must_use]
    pub fn active_tab_id(&self) -> Option<TabId> {
        self.active_tab
    }

    #[must_use]
    pub fn active_tab(&self) -> Option<&PaneTabEntry> {
        self.active_tab.and_then(|id| self.tab(id))
    }

    #[must_use]
    pub fn active_index(&self) -> Option<usize> {
        let active = self.active_tab?;
        self.tabs.iter().position(|entry| entry.tab_id == active)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn set_active_tab(&mut self, tab_id: TabId) -> Result<(), PaneError> {
        if self.tab(tab_id).is_none() {
            return Err(PaneError::TabNotFound(tab_id));
        }
        self.active_tab = Some(tab_id);
        Ok(())
    }

    pub(super) fn push_tab(&mut self, entry: PaneTabEntry, activate: bool) {
        let id = entry.tab_id;
        self.tabs.push(entry);
        if activate || self.active_tab.is_none() {
            self.active_tab = Some(id);
        }
    }

    /// 原地替换指定标签持有的 `AnyPaneItem`，保留原 `TabId`、顺序、固定标记与活动状态。
    pub(super) fn replace_tab_item(
        &mut self,
        tab_id: TabId,
        item: AnyPaneItem,
    ) -> Option<AnyPaneItem> {
        let entry = self.tab_mut(tab_id)?;
        Some(std::mem::replace(&mut entry.item, item))
    }

    pub(super) fn remove_tab(&mut self, tab_id: TabId) -> Option<PaneTabEntry> {
        let index = self.tabs.iter().position(|entry| entry.tab_id == tab_id)?;
        let removed_active = self.active_tab == Some(tab_id);
        let removed = self.tabs.remove(index);
        if removed_active {
            self.active_tab = self
                .tabs
                .get(index)
                .or_else(|| self.tabs.last())
                .map(|entry| entry.tab_id);
        } else if self
            .active_tab
            .is_some_and(|active| !self.tabs.iter().any(|entry| entry.tab_id == active))
        {
            self.active_tab = self.tabs.first().map(|entry| entry.tab_id);
        }
        Some(removed)
    }

    /// 在同一叶子窗格内将指定标签移动到 `target_index` 位置。
    pub(super) fn reorder_tab(
        &mut self,
        tab_id: TabId,
        target_index: usize,
    ) -> Result<bool, PaneError> {
        let Some(from_index) = self.tabs.iter().position(|entry| entry.tab_id == tab_id) else {
            return Err(PaneError::TabNotFound(tab_id));
        };
        let clamped = target_index.min(self.tabs.len().saturating_sub(1));
        if from_index == clamped {
            return Ok(false);
        }
        let entry = self.tabs.remove(from_index);
        self.tabs.insert(clamped, entry);
        Ok(true)
    }
}
