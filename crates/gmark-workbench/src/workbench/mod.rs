// @author kongweiguang

//! The unique workbench at the window level is `Workbench`.
//!
//! Aggregated single-track configuration `PaneTree`, unique window-level configuration
//! `OverlayStack`, plugin factory registry, and pluggable slots `Chrome`/`Workspace`. Responsible
//! for:
//! - All `DocumentCommand` routes are directed to the current focus `PaneItemHandle` (completely fixes BUG-05).
//! - Keep each pane item in a separate view state and never overwrite it (fully resolve BUG-07);
//! - Through `window.defer`, asynchronously receiving the `PaneItemEvent` returned by the sub-view, completely eliminating lock-reentrancy issues.
//! - Entrust `close.rs` to perform the end-to-end deduplicate closing workflow (completely resolve BUGs-01/02).

#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
mod client_window_decoration;
mod close;
mod close_exec;
mod code_reading_actions;
pub(crate) mod conflict_entry;
mod empty_state;
mod events;
mod hooks;
pub mod layout;
mod modal_actions;
mod modal_diagram_drop;
mod navigation_runtime;
mod render;
mod resize_drag;
mod resize_handles;
mod shared_chrome_slot;
pub mod sidebar_layout;
mod status_picker;
mod symbol_nav;
mod symbol_nav_model;
mod tab_actions;
mod untitled_format;

use std::sync::Arc;

use anyhow::Result;
use gmark_config::{WorkspaceSession, WorkspaceSessionTab};
use gmark_document_core::FormatId;
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, ScrollHandle, SharedString, Window,
};
use uuid::Uuid;

use crate::chrome::{NoopChromeSlot, WorkbenchChromeSlot};
use crate::contracts::{
    AnyPaneItem, CommandDispatchResult, DocumentCommand, DocumentOpenRequest, NoticeLevel,
    PaneItemId, PanePersistencePolicy, PluginFactoryRegistry,
};
use crate::navigation::NavigationHistory;
use crate::overlay::OverlayStack;
use crate::pane_tree::{
    DEFAULT_SPLIT_RATIO, FocusDirection, PaneError, PaneId, PaneSplitDirection, PaneTabEntry,
    PaneTree, TabId, restore_pane_tree_session,
};
use crate::workspace::{
    NoopWorkspaceSlot, WorkbenchWorkspaceSlot, WorkspaceLoadingPolicyProvider, WorkspaceOpenRouter,
};
use shared_chrome_slot::SharedChromeSlot;

pub use close::{CloseRequestOutcome, CloseStepOutcome};
pub use empty_state::{
    EMPTY_ACTION_FONT_SIZE, EMPTY_MAX_RECENT_FILES, EMPTY_RECENT_NAME_FONT_SIZE,
    EMPTY_RECENT_PATH_FONT_SIZE, EMPTY_SECTION_FONT_SIZE, EMPTY_SHORTCUT_FONT_SIZE,
    EMPTY_SUBTITLE_FONT_SIZE, EMPTY_TITLE_FONT_SIZE, EmptyWorkbenchActionItem,
    EmptyWorkbenchActionKind, EmptyWorkbenchModel, EmptyWorkbenchRecentItem, EmptyWorkbenchView,
    effective_default_new_file_format,
};
pub use gmark_plugin_sdk::ClosedTabRecord;
pub use hooks::{
    ExportCommandHandler, ExternalDropHandler, ExternalFolderDropHandler, OpenLocalLinkHandler,
    SaveAsPromptHandler, SaveAsPromptRequest, ViewModeFallbackHandler,
};
pub use layout::{
    ResponsiveWorkbenchLayout, SidebarPresentation, WORKBENCH_COMPACT_BREAKPOINT_PX,
    resolve_workbench_layout,
};
pub use sidebar_layout::{
    COMPACT_DRAWER_SCRIM_MARGIN, DOCUMENT_SIDEBAR_DEFAULT_WIDTH, DOCUMENT_SIDEBAR_MIN_WIDTH,
    PANE_LEAF_MIN_HEIGHT, PANE_LEAF_MIN_WIDTH, SIDEBAR_DRAG_COMMIT_EPSILON,
    SIDEBAR_WIDTH_STORAGE_MAX, SINGLE_EDITOR_MIN_WIDTH, SPLIT_DRAG_COMMIT_EPSILON, SidebarGeometry,
    SidebarSide, SidebarWidths, WORKSPACE_SIDEBAR_DEFAULT_WIDTH, WORKSPACE_SIDEBAR_MIN_WIDTH,
    allocate_two_widths, normalize_preferred_width, pane_tree_min_height, pane_tree_min_width,
    resolve_effective_split_ratio, resolve_sidebar_drag_width, resolve_sidebar_geometry,
    sanitize_runtime_width_update,
};
pub use symbol_nav_model::{
    SymbolNavigationCandidate, SymbolNavigationKind, SymbolNavigationPlan,
    filter_symbol_candidates, plan_symbol_navigation, symbol_language_badge,
};

/// `Workbench::closed_tabs` is the maximum number of historical records that can be retained (FIFO clip beyond the limit).
pub const MAX_CLOSED_TABS_HISTORY: usize = 32;

/// `Workbench` is a high-level event sent to the host window or integrated testing.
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

/// GMark is the unique workbench view at the window level.
pub struct Workbench {
    window_id: Uuid,
    pub(super) pane_tree: PaneTree,
    pub(super) overlays: OverlayStack,
    active_close: Option<close::ActiveCloseWorkflow>,
    factories: Arc<PluginFactoryRegistry>,
    chrome_slot: SharedChromeSlot,
    workspace_slot: Box<dyn WorkbenchWorkspaceSlot>,
    focus_handle: FocusHandle,
    closed_tabs: Vec<ClosedTabRecord>,
    pub(super) window_close_completed: bool,
    last_notice: Option<(NoticeLevel, SharedString)>,
    pub(super) navigation_history: NavigationHistory,
    pub(super) suppress_navigation_record: bool,
    navigation_suppression_depth: usize,
    pub(super) navigation_open_router: Option<Arc<dyn WorkspaceOpenRouter>>,
    pub(super) navigation_policy_provider: Option<WorkspaceLoadingPolicyProvider>,
    symbol_navigation: symbol_nav::SymbolNavigationState,
    host_hooks: hooks::WorkbenchHostHooks,
    modal_aux: hooks::WorkbenchModalAuxState,
    pub(super) status_picker_scroll_handle: ScrollHandle,
}

impl Workbench {
    /// Create a workbench by registering a single leaf `PaneTree` with an empty factory registry.
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::with_factories(Arc::new(PluginFactoryRegistry::new()), cx)
    }

    /// Create a workbench using the single leaf `PaneTree` and the specified plugin factory registry.
    pub fn with_factories(factories: Arc<PluginFactoryRegistry>, cx: &mut Context<Self>) -> Self {
        Self {
            window_id: Uuid::new_v4(),
            pane_tree: PaneTree::new(),
            overlays: OverlayStack::new(),
            active_close: None,
            factories,
            chrome_slot: SharedChromeSlot::new(Box::new(NoopChromeSlot)),
            workspace_slot: Box::new(NoopWorkspaceSlot),
            focus_handle: cx.focus_handle(),
            closed_tabs: Vec::new(),
            window_close_completed: false,
            last_notice: None,
            navigation_history: NavigationHistory::new(),
            suppress_navigation_record: false,
            navigation_suppression_depth: 0,
            navigation_open_router: None,
            navigation_policy_provider: None,
            symbol_navigation: symbol_nav::SymbolNavigationState::default(),
            host_hooks: hooks::WorkbenchHostHooks::default(),
            modal_aux: hooks::WorkbenchModalAuxState::default(),
            status_picker_scroll_handle: ScrollHandle::new(),
        }
    }

    /// Complete restoration of the single-track workbench from the strong-type v10 `WorkspaceSession`.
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
            chrome_slot: SharedChromeSlot::new(Box::new(NoopChromeSlot)),
            workspace_slot: Box::new(NoopWorkspaceSlot),
            focus_handle: cx.focus_handle(),
            closed_tabs: Vec::new(),
            window_close_completed: false,
            last_notice: None,
            navigation_history: NavigationHistory::new(),
            suppress_navigation_record: false,
            navigation_suppression_depth: 0,
            navigation_open_router: None,
            navigation_policy_provider: None,
            symbol_navigation: symbol_nav::SymbolNavigationState::default(),
            host_hooks: hooks::WorkbenchHostHooks::default(),
            modal_aux: hooks::WorkbenchModalAuxState::default(),
            status_picker_scroll_handle: ScrollHandle::new(),
        })
    }

    /// When replacing a slot, the old delayed snapshot is invalidated to prevent it from overwriting the new source.
    pub fn set_chrome_slot(&mut self, slot: Box<dyn WorkbenchChromeSlot>, cx: &mut Context<Self>) {
        self.chrome_slot = SharedChromeSlot::new(slot);
        self.host_hooks.recent_files_generation =
            self.host_hooks.recent_files_generation.wrapping_add(1);
        cx.notify();
    }

    /// Insert a sidebar slot into the workspace.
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
    /// Returns the current picker highlight for interaction diagnostics and regression tests.
    #[must_use]
    pub fn status_picker_selected_index(&self) -> Option<usize> {
        self.modal_aux.status_picker_selected
    }
    /// Returns the shared scroll handle whose direct children are the picker option rows.
    #[must_use]
    pub fn status_picker_scroll_handle(&self) -> ScrollHandle {
        self.status_picker_scroll_handle.clone()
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
    /// The history of recently closed tabs is displayed here, allowing `ReopenClosedTab` to resume operations via the same route.
    pub fn pop_closed_tab(&mut self) -> Option<ClosedTabRecord> {
        self.closed_tabs.pop()
    }
    #[must_use]
    pub fn last_notice(&self) -> Option<&(NoticeLevel, SharedString)> {
        self.last_notice.as_ref()
    }
    /// Use `PaneItemId` to search for items belonging to `(PaneId, TabId)`. This can be used for testing and determining the location of related events.
    #[must_use]
    pub fn locate_item(&self, item_id: PaneItemId) -> Option<(PaneId, TabId)> {
        self.pane_tree.find_item(item_id)
    }

    /// Insert `AnyPaneItem` in the specified pane and activate it as needed. Return to a stable state at `TabId`.
    pub fn open_item_in_pane(
        &mut self,
        pane_id: PaneId,
        item: AnyPaneItem,
        activate: bool,
        cx: &mut Context<Self>,
    ) -> Result<TabId, PaneError> {
        let navigation_checkpoint = if activate {
            self.capture_navigation_checkpoint(cx)
        } else {
            None
        };
        let entry = PaneTabEntry::from_item(item);
        let tab_id = self.pane_tree.insert_tab(pane_id, entry, activate)?;
        if activate {
            self.record_navigation_focus_change(navigation_checkpoint, cx);
            self.scroll_active_tab_into_view(pane_id);
            cx.emit(WorkbenchEvent::FocusedPaneChanged(pane_id));
        }
        cx.notify();
        Ok(tab_id)
    }

    /// The current focus pane has `AnyPaneItem` opened and activated.
    pub fn open_item_in_focused_pane(
        &mut self,
        item: AnyPaneItem,
        cx: &mut Context<Self>,
    ) -> Result<TabId, PaneError> {
        let pane_id = self.pane_tree.focused_pane();
        self.open_item_in_pane(pane_id, item, true, cx)
    }

    /// Create a document item through `PluginFactoryRegistry` and open it in the target pane (if the path is already open, it will be reused directly).
    pub fn open_document(
        &mut self,
        mut request: DocumentOpenRequest,
        target_pane: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, TabId)> {
        if let Some(path) = request.path.as_deref()
            && let Some((existing_pane, existing_tab)) = self.pane_tree.find_tab_by_path(path, cx)
        {
            let is_stale_failure = self
                .pane_tree
                .tab(existing_pane, existing_tab)
                .is_some_and(|entry| entry.item.format_id() == FormatId::OPEN_FAILURE);
            if !is_stale_failure || request.format_id == FormatId::OPEN_FAILURE {
                self.set_active_tab(existing_pane, existing_tab, window, cx)?;
                return Ok((existing_pane, existing_tab));
            }
            crate::settings::GlobalEditorSettings::apply_default_view_to_request(&mut request, cx);
            let item = self.factories.create_item(request, window, cx)?;
            let _ = self.replace_tab_item(existing_pane, existing_tab, item, window, cx)?;
            self.set_active_tab(existing_pane, existing_tab, window, cx)?;
            return Ok((existing_pane, existing_tab));
        }
        crate::settings::GlobalEditorSettings::apply_default_view_to_request(&mut request, cx);
        let item = self.factories.create_item(request, window, cx)?;
        let focus = item.focus_handle(cx);
        let pane_id = target_pane.unwrap_or_else(|| self.pane_tree.focused_pane());
        let tab_id = self.open_item_in_pane(pane_id, item, true, cx)?;
        window.focus(&focus, cx);
        Ok((pane_id, tab_id))
    }

    /// Create and activate an unnamed tab according to the user's preferences for "default file type creation".
    ///
    /// All newly created entries (tab bar `+`, `Ctrl+N`, menu, command panel, empty state page, and
    /// blank window) are consolidated here. If the test fixture is simplified or the target format
    /// factory is not registered during operation, it will automatically fall back to
    /// `FormatId::MARKDOWN` to ensure that no failures occur due to configuration issues.
    pub fn open_new_untitled_tab(
        &mut self,
        target_pane: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, TabId)> {
        let effective = effective_default_new_file_format(cx);
        let format_id = if self.factories.factory_for(&effective).is_some() {
            effective
        } else {
            FormatId::MARKDOWN
        };
        self.open_document(
            DocumentOpenRequest::new_untitled(format_id),
            target_pane,
            window,
            cx,
        )
    }

    /// Open or focus the single-instance tool tag identified by `PanePersistencePolicy::SingletonTool { key }`.
    ///
    /// Scan the current `PaneTree::all_tabs()`: If there is already a tool tag with the same `key`,
    /// directly activate that pane and tag. Otherwise, call `factory(window, cx)` to create a new
    /// pane in the current focus pane and focus on it.
    pub fn open_or_focus_singleton_item(
        &mut self,
        key: &str,
        factory: impl FnOnce(&mut Window, &mut App) -> Result<AnyPaneItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, TabId)> {
        let existing =
            self.pane_tree
                .all_tabs()
                .into_iter()
                .find_map(|(pane_id, entry)| match entry.item.persistence_policy() {
                    PanePersistencePolicy::SingletonTool { key: existing_key }
                        if existing_key.as_ref() == key =>
                    {
                        Some((pane_id, entry.tab_id))
                    }
                    _ => None,
                });
        if let Some((pane_id, tab_id)) = existing {
            self.set_active_tab(pane_id, tab_id, window, cx)?;
            return Ok((pane_id, tab_id));
        }
        let item = factory(window, cx)?;
        let pane_id = self.pane_tree.focused_pane();
        let focus = item.focus_handle(cx);
        let tab_id = self.open_item_in_pane(pane_id, item, true, cx)?;
        window.focus(&focus, cx);
        Ok((pane_id, tab_id))
    }

    /// Switch the active tab of the specified pane and synchronize the focus with the handle.
    pub fn set_active_tab(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), PaneError> {
        self.cancel_all_window_resize_drags(window, cx);
        let navigation_checkpoint = self.capture_navigation_checkpoint(cx);
        self.pane_tree.set_active_tab(pane_id, tab_id)?;
        self.record_navigation_focus_change(navigation_checkpoint, cx);
        self.scroll_active_tab_into_view(pane_id);
        if let Some(item) = self.pane_tree.focused_item() {
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.emit(WorkbenchEvent::FocusedPaneChanged(pane_id));
        cx.notify();
        Ok(())
    }

    /// Switch the focus to the specified pane and synchronize its active items.
    pub fn focus_pane(
        &mut self,
        pane_id: PaneId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), PaneError> {
        let navigation_checkpoint = self.capture_navigation_checkpoint(cx);
        self.pane_tree.focus_pane(pane_id)?;
        self.record_navigation_focus_change(navigation_checkpoint, cx);
        if let Some(item) = self.pane_tree.focused_item() {
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.emit(WorkbenchEvent::FocusedPaneChanged(pane_id));
        cx.notify();
        Ok(())
    }

    /// Switch the focus to the adjacent pane in geometric direction.
    ///
    /// Prioritize using the measured container size of the fallback pane and the effective ratio
    /// parsed from `resolve_effective_split_ratio` to ensure that the navigation with the direction
    /// key is completely consistent with the render geometry of `render_pane_node`; if there is an
    /// active `PaneSplit` drag at present, then use the `preview_ratio` of that drag as the
    /// proportional overlay for the corresponding path, so that the focus of the direction key is
    /// completely consistent with the currently rendered preview geometry; when the first frame has
    /// not been measured yet, revert to the normalized ratio projection.
    pub fn focus_adjacent(
        &mut self,
        direction: FocusDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<PaneId, PaneError> {
        let navigation_checkpoint = self.capture_navigation_checkpoint(cx);
        let target = if let Some(bounds) = self.modal_aux.last_pane_tree_bounds.get() {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            // If there is a active PaneSplit drag, set the drag path's proportion to preview_ratio,
            // ensuring that the focus of the direction keys uses exactly the same geometric
            // calculations as the render preview.
            let ratio_override = match &self.modal_aux.resize_drag {
                Some(resize_drag::WorkbenchResizeDrag::PaneSplit {
                    path,
                    preview_ratio,
                    ..
                }) => Some((path.as_slice(), *preview_ratio)),
                _ => None,
            };
            self.pane_tree.focus_adjacent_in_bounds_with_override(
                direction,
                w,
                h,
                ratio_override,
                &crate::workbench::sidebar_layout::resolve_effective_split_ratio,
            )?
        } else {
            self.pane_tree.focus_adjacent(direction)?
        };
        self.record_navigation_focus_change(navigation_checkpoint, cx);
        if let Some(item) = self.pane_tree.focused_item() {
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.emit(WorkbenchEvent::FocusedPaneChanged(target));
        cx.notify();
        Ok(target)
    }

    /// Split the current focus pane:
    /// - When `fork_current == true` is true and there is a focused item currently, call `fork_view` to generate independent views that share the same underlying document.
    /// - Otherwise, use `new_item_request` to open the document in a new pane via the factory (if it is `None`, leave the empty leaf blank).
    pub fn split_focused(
        &mut self,
        direction: PaneSplitDirection,
        fork_current: bool,
        new_item_request: Option<DocumentOpenRequest>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, Option<TabId>)> {
        let navigation_checkpoint = self.capture_navigation_checkpoint(cx);
        let source_pane = self.pane_tree.focused_pane();
        let next_item = if fork_current {
            if let Some(current) = self.pane_tree.focused_item() {
                if current.persistence_policy().singleton_key().is_some() {
                    anyhow::bail!("singleton tool tab cannot be split into a duplicate view");
                }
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
        if new_tab.is_some() {
            self.record_navigation_focus_change(navigation_checkpoint, cx);
        }
        cx.emit(WorkbenchEvent::FocusedPaneChanged(new_pane));
        cx.notify();
        Ok((new_pane, new_tab))
    }

    /// Move the tag across the pane (protected by `can_detach(cx)` gate).
    pub fn move_tab(
        &mut self,
        source: PaneId,
        target: PaneId,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Result<(), PaneError> {
        let navigation_checkpoint = self.capture_navigation_checkpoint(cx);
        self.pane_tree.move_tab(source, target, tab_id, cx)?;
        self.record_navigation_focus_change(navigation_checkpoint, cx);
        cx.emit(WorkbenchEvent::FocusedPaneChanged(target));
        cx.notify();
        Ok(())
    }

    /// Drag the specified label to the target pane within the same pane.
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

    /// Balance all the split ratios across the entire `PaneTree`.
    pub fn balance_panes(&mut self, cx: &mut Context<Self>) {
        self.pane_tree.balance();
        cx.notify();
    }

    /// The command is fixedly bound to the current focus item. The host callback is executed after
    /// the lease ends, to avoid reentrancy when writing the entity. In the registered mode,
    /// `Handled` indicates async processing; if the host refuses, an original Unsupported warning
    /// will be displayed.
    pub fn dispatch_document_command(
        &mut self,
        command: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        if let DocumentCommand::Custom(raw) = &command
            && let Some(result) = self.dispatch_symbol_candidate_command(raw, window, cx)
        {
            return result;
        }
        if let DocumentCommand::Custom(raw) = &command
            && raw == crate::chrome::OPEN_LANGUAGE_PICKER_COMMAND
        {
            return if self.open_untitled_or_language_picker(cx) {
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Ignored
            };
        }
        if let DocumentCommand::SetUntitledTarget(target) = command {
            return self.execute_untitled_format_switch(target, window, cx);
        }
        match &command {
            DocumentCommand::NavigateBack => {
                return if self.navigate_back(window, cx) {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                };
            }
            DocumentCommand::NavigateForward => {
                return if self.navigate_forward(window, cx) {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                };
            }
            _ => {}
        }
        if let DocumentCommand::Custom(raw) = &command
            && let Some(outcome) = self.dispatch_custom_shell_command(raw, window, cx)
        {
            return outcome;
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
        if matches!(command, DocumentCommand::Save)
            && self.intercept_conflicted_save(&item, window, cx)
        {
            cx.notify();
            return CommandDispatchResult::Handled;
        }
        if matches!(command, DocumentCommand::SaveAs)
            && self.intercept_conflicted_save_as(&item, window, cx)
        {
            cx.notify();
            return CommandDispatchResult::Handled;
        }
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
            | DocumentCommand::ExportTypst
            | DocumentCommand::ExportSvg
            | DocumentCommand::ExportMarkdown
            | DocumentCommand::ExportSelection => {
                if let Some(handler) = self.host_hooks.on_export_request.clone() {
                    window.defer(cx, move |window, cx| handler(command, item, window, cx));
                    cx.notify();
                    return CommandDispatchResult::Handled;
                }
            }
            _ => {}
        }
        let is_doc_info = matches!(command, DocumentCommand::ShowDocumentInfo);
        let fallback_mode = match &command {
            DocumentCommand::SetViewMode(m) => Some(m.clone()),
            _ => None,
        };
        if matches!(command, DocumentCommand::Save) {
            // Only regular manual saves are distributed to plugins: If a disk conflict is detected
            // during the first save, a small dialog box will appear when the plugin returns events.
            // Automatic saves and background watching do not go through this entry point, so they
            // will not interfere with the focus or trigger any pop-ups.
            self.note_manual_save_pending(item.item_id());
        }
        let result = item.dispatch_command(command, window, cx);
        if is_doc_info && matches!(result, CommandDispatchResult::Unsupported(_)) {
            self.open_fallback_document_info_modal(&item, cx);
            return CommandDispatchResult::Handled;
        }
        if let Some(mode) = fallback_mode
            && let CommandDispatchResult::Unsupported(reason) = &result
            && self.try_view_mode_fallback(item, mode, reason.clone(), window, cx)
        {
            cx.notify();
            return CommandDispatchResult::Handled;
        }
        cx.notify();
        result
    }
}
impl Focusable for Workbench {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
impl EventEmitter<WorkbenchEvent> for Workbench {}
