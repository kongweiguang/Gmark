// @author kongweiguang

//! 窗口级唯一工作台总控 `Workbench`。
//!
//! 聚合单轨 `PaneTree`、窗口级唯一 `OverlayStack`、插件工厂注册表与可插拔
//! `Chrome` / `Workspace` 插槽，负责：
//! - 统一将全部 `DocumentCommand` 路由至当前焦点 `PaneItemHandle`（根治 BUG-05）；
//! - 保持每个窗格项独立视图状态且绝不广播覆盖（根治 BUG-07）；
//! - 通过 `window.defer` 异步接收子视图回传的 `PaneItemEvent`，彻底消除持锁重入；
//! - 委托 `close.rs` 执行按 `DocumentId` 去重的关闭工作流闭环（根治 BUG-01/02）。

mod close;
mod close_exec;
mod events;
mod hooks;
mod modal_actions;
mod modal_diagram_drop;
mod render;
mod resize_drag;
mod tab_actions;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use gmark_config::{WorkspaceSession, WorkspaceSessionPaneViewState, WorkspaceSessionTab};
use gmark_document_core::{DocumentCapabilities, FormatId};
use gpui::{App, Context, EventEmitter, FocusHandle, Focusable, SharedString, Window};
use uuid::Uuid;

use crate::chrome::{ChromeSnapshot, NoopChromeSlot, WorkbenchChromeSlot};
use crate::contracts::{
    AnyPaneItem, CommandDispatchResult, DocumentCommand, DocumentOpenRequest, NoticeLevel,
    PaneItemId, PluginFactoryRegistry,
};
use crate::overlay::OverlayStack;
use crate::pane_tree::{
    DEFAULT_SPLIT_RATIO, FocusDirection, PaneError, PaneId, PaneSplitDirection, PaneTabEntry,
    PaneTree, TabId, restore_pane_tree_session,
};
use crate::workspace::{NoopWorkspaceSlot, WorkbenchWorkspaceSlot};

pub use close::{CloseRequestOutcome, CloseStepOutcome};
pub use hooks::{
    ExportCommandHandler, ExternalDropHandler, SaveAsPromptHandler, SaveAsPromptRequest,
};

/// 关闭标签历史记录，供 `reopen_closed_tab` 完整还原格式与独立视图状态。
#[derive(Clone, Debug, PartialEq)]
pub struct ClosedTabRecord {
    pub format_id: FormatId,
    pub path: Option<PathBuf>,
    pub recovery_id: Option<Uuid>,
    pub view_state: WorkspaceSessionPaneViewState,
    pub pinned: bool,
    pub original_pane: PaneId,
}

/// `Workbench` 向宿主窗口或集成测试发出的高层事件。
#[derive(Clone, Debug, PartialEq)]
pub enum WorkbenchEvent {
    FocusedPaneChanged(PaneId),
    WindowCloseCompleted,
    WindowCloseAborted,
    Notice {
        level: NoticeLevel,
        message: SharedString,
    },
}

/// GMark 窗口级唯一工作台视图。
pub struct Workbench {
    window_id: Uuid,
    pub(super) pane_tree: PaneTree,
    pub(super) overlays: OverlayStack,
    active_close: Option<close::ActiveCloseWorkflow>,
    factories: Arc<PluginFactoryRegistry>,
    chrome_slot: Box<dyn WorkbenchChromeSlot>,
    workspace_slot: Box<dyn WorkbenchWorkspaceSlot>,
    focus_handle: FocusHandle,
    closed_tabs: Vec<ClosedTabRecord>,
    pub(super) window_close_completed: bool,
    last_notice: Option<(NoticeLevel, SharedString)>,
    host_hooks: hooks::WorkbenchHostHooks,
    modal_aux: hooks::WorkbenchModalAuxState,
}

impl Workbench {
    /// 以单叶子 `PaneTree` 与空工厂注册表创建工作台。
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::with_factories(Arc::new(PluginFactoryRegistry::new()), cx)
    }

    /// 以单叶子 `PaneTree` 与指定插件工厂注册表创建工作台。
    pub fn with_factories(factories: Arc<PluginFactoryRegistry>, cx: &mut Context<Self>) -> Self {
        Self {
            window_id: Uuid::new_v4(),
            pane_tree: PaneTree::new(),
            overlays: OverlayStack::new(),
            active_close: None,
            factories,
            chrome_slot: Box::new(NoopChromeSlot),
            workspace_slot: Box::new(NoopWorkspaceSlot),
            focus_handle: cx.focus_handle(),
            closed_tabs: Vec::new(),
            window_close_completed: false,
            last_notice: None,
            host_hooks: hooks::WorkbenchHostHooks::default(),
            modal_aux: hooks::WorkbenchModalAuxState::default(),
        }
    }

    /// 从强类型 v10 `WorkspaceSession` 完整恢复单轨 `PaneTree` 工作台。
    pub fn restore_from_session(
        session: &WorkspaceSession,
        factories: Arc<PluginFactoryRegistry>,
        build_request: impl FnMut(&WorkspaceSessionTab) -> DocumentOpenRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Self> {
        let pane_tree = restore_pane_tree_session(session, &factories, build_request, window, cx)?;
        Ok(Self {
            window_id: session.id,
            pane_tree,
            overlays: OverlayStack::new(),
            active_close: None,
            factories,
            chrome_slot: Box::new(NoopChromeSlot),
            workspace_slot: Box::new(NoopWorkspaceSlot),
            focus_handle: cx.focus_handle(),
            closed_tabs: Vec::new(),
            window_close_completed: false,
            last_notice: None,
            host_hooks: hooks::WorkbenchHostHooks::default(),
            modal_aux: hooks::WorkbenchModalAuxState::default(),
        })
    }

    /// 注入 Chrome 插槽（标题栏/状态栏/文档大纲侧栏）。
    pub fn set_chrome_slot(&mut self, slot: Box<dyn WorkbenchChromeSlot>, cx: &mut Context<Self>) {
        self.chrome_slot = slot;
        cx.notify();
    }

    /// 注入工作区侧栏插槽。
    pub fn set_workspace_slot(
        &mut self,
        slot: Box<dyn WorkbenchWorkspaceSlot>,
        cx: &mut Context<Self>,
    ) {
        self.workspace_slot = slot;
        cx.notify();
    }

    #[must_use]
    pub const fn window_id(&self) -> Uuid {
        self.window_id
    }

    #[must_use]
    pub fn pane_tree(&self) -> &PaneTree {
        &self.pane_tree
    }

    #[must_use]
    pub fn overlays(&self) -> &OverlayStack {
        &self.overlays
    }

    #[must_use]
    pub fn factories(&self) -> &Arc<PluginFactoryRegistry> {
        &self.factories
    }

    #[must_use]
    pub fn focused_pane_id(&self) -> PaneId {
        self.pane_tree.focused_pane()
    }

    #[must_use]
    pub fn focused_item(&self) -> Option<AnyPaneItem> {
        self.pane_tree.focused_item()
    }

    #[must_use]
    pub fn window_close_completed(&self) -> bool {
        self.window_close_completed
    }

    #[must_use]
    pub fn closed_tabs(&self) -> &[ClosedTabRecord] {
        &self.closed_tabs
    }

    /// 弹出最近关闭的一条标签历史，供 `ReopenClosedTab` 沿统一路由恢复。
    pub fn pop_closed_tab(&mut self) -> Option<ClosedTabRecord> {
        self.closed_tabs.pop()
    }

    #[must_use]
    pub fn last_notice(&self) -> Option<&(NoticeLevel, SharedString)> {
        self.last_notice.as_ref()
    }

    /// 按 `PaneItemId` 查询所属 `(PaneId, TabId)`，供测试和事件联动定位使用。
    #[must_use]
    pub fn locate_item(&self, item_id: PaneItemId) -> Option<(PaneId, TabId)> {
        self.pane_tree.find_item(item_id)
    }

    /// 在指定窗格插入 `AnyPaneItem` 并按需激活，返回稳定 `TabId`。
    pub fn open_item_in_pane(
        &mut self,
        pane_id: PaneId,
        item: AnyPaneItem,
        activate: bool,
        cx: &mut Context<Self>,
    ) -> Result<TabId, PaneError> {
        let entry = PaneTabEntry::from_item(item);
        let tab_id = self.pane_tree.insert_tab(pane_id, entry, activate)?;
        if activate {
            self.scroll_active_tab_into_view(pane_id);
            cx.emit(WorkbenchEvent::FocusedPaneChanged(pane_id));
        }
        cx.notify();
        Ok(tab_id)
    }

    /// 在当前焦点窗格打开 `AnyPaneItem` 并激活之。
    pub fn open_item_in_focused_pane(
        &mut self,
        item: AnyPaneItem,
        cx: &mut Context<Self>,
    ) -> Result<TabId, PaneError> {
        let pane_id = self.pane_tree.focused_pane();
        self.open_item_in_pane(pane_id, item, true, cx)
    }

    /// 通过 `PluginFactoryRegistry` 按请求创建文档项并打开到目标窗格（若路径已打开则直接复用）。
    pub fn open_document(
        &mut self,
        request: DocumentOpenRequest,
        target_pane: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, TabId)> {
        if let Some(path) = request.path.as_deref()
            && let Some((existing_pane, existing_tab)) = self.pane_tree.find_tab_by_path(path, cx)
        {
            self.set_active_tab(existing_pane, existing_tab, window, cx)?;
            return Ok((existing_pane, existing_tab));
        }
        let item = self.factories.create_item(request, window, cx)?;
        let pane_id = target_pane.unwrap_or_else(|| self.pane_tree.focused_pane());
        let tab_id = self.open_item_in_pane(pane_id, item, true, cx)?;
        Ok((pane_id, tab_id))
    }

    /// 切换指定窗格的活动标签并同步焦点句柄。
    pub fn set_active_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), PaneError> {
        self.pane_tree.set_active_tab(pane_id, tab_id)?;
        self.scroll_active_tab_into_view(pane_id);
        if let Some(item) = self.pane_tree.focused_item() {
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.emit(WorkbenchEvent::FocusedPaneChanged(pane_id));
        cx.notify();
        Ok(())
    }

    /// 切换焦点到指定窗格并同步其活动项焦点句柄。
    pub fn focus_pane(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), PaneError> {
        self.pane_tree.focus_pane(pane_id)?;
        if let Some(item) = self.pane_tree.focused_item() {
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.emit(WorkbenchEvent::FocusedPaneChanged(pane_id));
        cx.notify();
        Ok(())
    }

    /// 按几何方向切换焦点到相邻窗格。
    pub fn focus_adjacent(
        &mut self,
        direction: FocusDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<PaneId, PaneError> {
        let target = self.pane_tree.focus_adjacent(direction)?;
        if let Some(item) = self.pane_tree.focused_item() {
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.emit(WorkbenchEvent::FocusedPaneChanged(target));
        cx.notify();
        Ok(target)
    }

    /// 拆分当前焦点窗格：
    /// - `fork_current == true` 且当前存在焦点项时，调用 `fork_view` 生成共享同一底层文档的独立视图；
    /// - 否则使用 `new_item_request` 经工厂在新窗格打开文档（若为 `None` 则保留空叶子）。
    pub fn split_focused(
        &mut self,
        direction: PaneSplitDirection,
        fork_current: bool,
        new_item_request: Option<DocumentOpenRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, Option<TabId>)> {
        let source_pane = self.pane_tree.focused_pane();
        let next_item = if fork_current {
            if let Some(current) = self.pane_tree.focused_item() {
                Some(current.fork_view(window, cx)?)
            } else {
                None
            }
        } else if let Some(request) = new_item_request {
            Some(self.factories.create_item(request, window, cx)?)
        } else {
            None
        };

        let new_pane = self
            .pane_tree
            .split_pane(source_pane, direction, DEFAULT_SPLIT_RATIO)?;
        let new_tab = if let Some(item) = next_item {
            let tab_id =
                self.pane_tree
                    .insert_tab(new_pane, PaneTabEntry::from_item(item.clone()), true)?;
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
            Some(tab_id)
        } else {
            None
        };
        cx.emit(WorkbenchEvent::FocusedPaneChanged(new_pane));
        cx.notify();
        Ok((new_pane, new_tab))
    }

    /// 跨窗格移动标签（受 `can_detach(cx)` 门禁保护）。
    pub fn move_tab(
        &mut self,
        source: PaneId,
        target: PaneId,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Result<(), PaneError> {
        self.pane_tree.move_tab(source, target, tab_id, cx)?;
        cx.emit(WorkbenchEvent::FocusedPaneChanged(target));
        cx.notify();
        Ok(())
    }

    /// 在同一窗格内将指定标签拖拽重排至目标下标。
    pub fn reorder_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        target_index: usize,
        cx: &mut Context<Self>,
    ) -> Result<bool, PaneError> {
        let changed = self.pane_tree.reorder_tab(pane_id, tab_id, target_index)?;
        if changed {
            cx.notify();
        }
        Ok(changed)
    }

    /// 平衡整棵 `PaneTree` 的所有拆分比例。
    pub fn balance_panes(&mut self, cx: &mut Context<Self>) {
        self.pane_tree.balance();
        cx.notify();
    }

    /// 将任意 `DocumentCommand` 统一路由到当前焦点窗格的活动 `PaneItemHandle`（根治 BUG-05）。
    pub fn dispatch_document_command(
        &mut self,
        command: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if let DocumentCommand::Custom(raw) = &command {
            if self.dispatch_tab_context_command(raw, window, cx) {
                return CommandDispatchResult::Handled;
            }
            if let Some(action_id) =
                raw.strip_prefix(crate::chrome::STATUS_BAR_CUSTOM_ACTION_PREFIX)
            {
                if let Some(action) =
                    crate::chrome::status_bar_overflow::resolve_window_action(action_id, window, cx)
                {
                    window.dispatch_action(action, cx);
                    cx.notify();
                    return CommandDispatchResult::Handled;
                }
                if self.trigger_shell_action(
                    crate::chrome::ShellChromeAction::Custom(action_id.to_owned().into()),
                    window,
                    cx,
                ) {
                    cx.notify();
                    return CommandDispatchResult::Handled;
                }
                return CommandDispatchResult::Ignored;
            }
        }
        if matches!(command, DocumentCommand::ShowDocumentOutline)
            && self.trigger_shell_action(
                crate::chrome::ShellChromeAction::ToggleDocumentSidebar,
                window,
                cx,
            )
        {
            cx.notify();
            return CommandDispatchResult::Handled;
        }
        let Some(item) = self.pane_tree.focused_item() else {
            return CommandDispatchResult::Ignored;
        };
        match &command {
            DocumentCommand::SaveAs if item.capabilities(cx).saveable => {
                if self.trigger_host_save_as(false, None, window, cx) {
                    cx.notify();
                    return CommandDispatchResult::Handled;
                }
            }
            DocumentCommand::Save
                if item.file_path(cx).is_none() && item.capabilities(cx).saveable =>
            {
                if self.trigger_host_save_as(false, None, window, cx) {
                    cx.notify();
                    return CommandDispatchResult::Handled;
                }
            }
            DocumentCommand::ExportHtml
            | DocumentCommand::ExportPdf
            | DocumentCommand::ExportImage
            | DocumentCommand::ExportSelection => {
                if let Some(handler) = self.host_hooks.on_export_request.clone() {
                    handler(command, item, window, cx);
                    cx.notify();
                    return CommandDispatchResult::Handled;
                }
            }
            _ => {}
        }
        let is_doc_info = matches!(command, DocumentCommand::ShowDocumentInfo);
        let result = item.dispatch_command(command, window, cx);
        if is_doc_info && matches!(result, CommandDispatchResult::Unsupported(_)) {
            self.open_fallback_document_info_modal(&item, cx);
            return CommandDispatchResult::Handled;
        }
        cx.notify();
        result
    }

    /// 汇聚供 `WorkbenchChromeSlot` 渲染的实时快照（严格只反映焦点项，共享状态只进状态栏）。
    #[must_use]
    pub fn chrome_snapshot(&self, cx: &App) -> ChromeSnapshot {
        let focused_pane = Some(self.pane_tree.focused_pane());
        let focused_tab = self.pane_tree.focused_tab().map(|entry| entry.tab_id);
        let Some(item) = self.pane_tree.focused_item() else {
            return ChromeSnapshot {
                focused_pane,
                focused_tab,
                pane_count: self.pane_tree.pane_count(),
                notice: self.last_notice.clone(),
                ..ChromeSnapshot::default()
            };
        };
        let shared_views = item
            .shared_document_id(cx)
            .map(|doc_id| self.pane_tree.items_for_document(doc_id, cx).len())
            .unwrap_or(1);
        ChromeSnapshot {
            focused_pane,
            focused_tab,
            format_id: Some(item.format_id()),
            title: item.title(cx),
            dirty: item.is_dirty(cx),
            capabilities: item.capabilities(cx),
            status_bar: item.status_bar_contribution(cx),
            toolbar: crate::contracts::ToolbarContribution::default(),
            outline: item.outline_contribution(cx),
            shared_views_for_focused_document: shared_views,
            pane_count: self.pane_tree.pane_count(),
            notice: self.last_notice.clone(),
        }
    }

    /// 返回当前焦点窗格项的真实能力集合（供命令面板与快捷键门禁消费，根治 BUG-06）。
    #[must_use]
    pub fn focused_capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.pane_tree
            .focused_item()
            .map(|item| item.capabilities(cx))
            .unwrap_or_default()
    }
}

impl Focusable for Workbench {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<WorkbenchEvent> for Workbench {}
