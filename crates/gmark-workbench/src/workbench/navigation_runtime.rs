// @author kongweiguang

//! Workbench navigation-history integration and router-backed jump execution.
//!
//! `NavigationSpot` is zero-based while status contributions and `workspace:jump_line:`
//! commands are 1-based. Keeping conversion here prevents Quick Open, symbol navigation,
//! and back/forward restoration from developing different column conventions.

use std::path::Path;
use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_plugin_sdk::build_jump_line_col_command;
use gpui::{App, Context, NavigationDirection, Window};

use crate::contracts::{AnyPaneItem, CommandDispatchResult, NoticeLevel, PaneItemId};
use crate::navigation::{NavigationHistory, NavigationSpot};
use crate::overlay::TransientOverlayState;
use crate::settings::GlobalLoadingPolicy;
use crate::workspace::{
    WorkspaceLoadingPolicyProvider, WorkspaceOpenResult, WorkspaceOpenRouter, WorkspacePathOpen,
    paths_match,
};

use super::Workbench;

/// A cursor spot plus its document revision, captured before a focus change.
pub(super) type NavigationCheckpoint = (NavigationSpot, u64);

impl Workbench {
    /// Returns the bounded cross-file navigation history for diagnostics and tests.
    #[must_use]
    pub fn navigation_history(&self) -> &NavigationHistory {
        &self.navigation_history
    }

    /// Installs the same OpenRouter used by workspace files for history and symbol jumps.
    ///
    /// The policy provider is evaluated at open time so preference changes apply immediately.
    pub fn set_navigation_open_router(
        &mut self,
        router: Arc<dyn WorkspaceOpenRouter>,
        policy_provider: WorkspaceLoadingPolicyProvider,
    ) {
        self.navigation_open_router = Some(router);
        self.navigation_policy_provider = Some(policy_provider);
    }

    /// Captures the focused caret as a zero-based spot without changing history.
    #[must_use]
    pub fn capture_current_navigation_spot(&self, cx: &App) -> Option<NavigationSpot> {
        self.capture_navigation_checkpoint(cx).map(|(spot, _)| spot)
    }

    /// Returns whether a path can be reused or opened by the injected navigation router.
    #[must_use]
    pub fn can_open_navigation_path(&self, path: &Path, cx: &App) -> bool {
        self.find_navigation_tab(path, cx).is_some() || self.navigation_open_router.is_some()
    }

    /// Executes Alt+Left or Mouse Back without recording a feedback jump.
    pub fn navigate_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.navigate_history(false, window, cx)
    }

    /// Executes Alt+Right or Mouse Forward without recording a feedback jump.
    pub fn navigate_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.navigate_history(true, window, cx)
    }

    /// Centralized overlay policy gate for mouse side-button navigation.
    ///
    /// Root cause: the workbench root `capture_any_mouse_down` used to call
    /// `navigate_back`/`navigate_forward` unconditionally, letting the document
    /// underneath a modal dialog or interactive transient overlay switch out from
    /// under the user. This single gate enforces the policy:
    ///
    /// 1. **Modal open** → consume the side-button; the modal retains control and
    ///    navigation history is never mutated.
    /// 2. **Transient overlay open**:
    ///    - `DefinitionNotFound` (passive bubble) → dismiss it AND navigate; the
    ///      bubble is non-interactive so back/forward is the natural next action.
    ///    - Any interactive transient (`DefinitionPicker`, `CommandPalette`,
    ///      `ContextMenu`, `QuickOpen`, `StatusPicker`, ...) → dismiss the overlay
    ///      cleanly and stop; the user's first side-button press closes the menu
    ///      rather than navigating underneath it.
    /// 3. **No blocking overlay** → execute the requested back/forward navigation.
    pub fn handle_mouse_navigation_button(
        &mut self,
        direction: NavigationDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Modal dialog retains full control; never mutate history underneath it.
        if self.overlays.has_modal() {
            return false;
        }
        if let Some(transient) = self.overlays.transient() {
            if matches!(transient, TransientOverlayState::DefinitionNotFound(_)) {
                // Passive not-found bubble: dismiss it and still honour the
                // back/forward request — there is no interactive state to protect.
                self.dismiss_definition_not_found(cx);
            } else {
                // Interactive transient overlay (picker/menu/palette): dismiss it
                // cleanly and consume the event without navigating underneath.
                self.dismiss_anchored_symbol_overlays(cx);
                let _ = self.overlays.close_transient(window, cx);
                cx.notify();
                return false;
            }
        }
        match direction {
            NavigationDirection::Back => self.navigate_back(window, cx),
            NavigationDirection::Forward => self.navigate_forward(window, cx),
        }
    }

    /// Jumps to a 1-based line/column in the focused pane and optionally records the jump.
    pub fn jump_to_line_column(
        &mut self,
        line: usize,
        column: usize,
        record: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if line == 0 || column == 0 {
            return false;
        }
        if self.focused_item().is_none() {
            return false;
        }
        let target = NavigationSpot {
            path: self.focused_item().and_then(|item| item.file_path(cx)),
            line: line.saturating_sub(1),
            column: column.saturating_sub(1),
        };
        self.open_and_jump(target, record, window, cx)
    }

    /// Opens or activates `target`, jumps to it, and records origin/target when requested.
    pub fn open_and_jump(
        &mut self,
        target: NavigationSpot,
        record: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_and_jump_from(None, target, record, window, cx)
    }

    /// Variant with an explicit origin, used after live preview or a cross-file F12 request.
    ///
    /// Supplying the origin avoids recording the temporary preview position as the user's past.
    pub fn open_and_jump_from(
        &mut self,
        origin: Option<NavigationSpot>,
        target: NavigationSpot,
        record: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let origin_checkpoint = if record {
            origin
                .map(|spot| {
                    let revision = self.revision_for_spot(&spot, cx);
                    (spot, revision)
                })
                .or_else(|| self.capture_navigation_checkpoint(cx))
        } else {
            None
        };
        self.begin_navigation_suppression();
        let jumped = self.open_target_and_dispatch(&target, window, cx);
        if jumped && record {
            if let Some((spot, revision)) = origin_checkpoint {
                self.navigation_history.observe(spot, revision, true);
            }
            let revision = self
                .focused_item()
                .and_then(|item| item.content_revision(cx))
                .map_or(0, |revision| revision.0);
            self.navigation_history.observe(target, revision, true);
        }
        self.restore_navigation_suppression_deferred(window, cx);
        jumped
    }

    /// Dispatches an existing outline/search command while recording its logical jump target.
    ///
    /// Keeping the original command preserves plugin protocols; suppression drops the resulting
    /// cursor event so the same physical jump is not inserted twice.
    pub fn dispatch_recorded_navigation_command(
        &mut self,
        command: crate::contracts::DocumentCommand,
        origin: Option<NavigationSpot>,
        target: NavigationSpot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        let origin_checkpoint = origin
            .map(|spot| {
                let revision = self.revision_for_spot(&spot, cx);
                (spot, revision)
            })
            .or_else(|| self.capture_navigation_checkpoint(cx));
        self.begin_navigation_suppression();
        let result = self.dispatch_document_command(command, window, cx);
        if matches!(result, CommandDispatchResult::Handled) {
            if let Some((spot, revision)) = origin_checkpoint {
                self.navigation_history.observe(spot, revision, true);
            }
            let revision = self
                .focused_item()
                .and_then(|item| item.content_revision(cx))
                .map_or(0, |revision| revision.0);
            self.navigation_history.observe(target, revision, true);
        }
        self.restore_navigation_suppression_deferred(window, cx);
        result
    }

    /// Captures a revision-aware checkpoint before changing the active tab or pane.
    pub(super) fn capture_navigation_checkpoint(&self, cx: &App) -> Option<NavigationCheckpoint> {
        let item = self.pane_tree.focused_item()?;
        let status = item.status_bar_contribution(cx);
        let spot = NavigationSpot {
            path: item.file_path(cx),
            line: status.cursor_line.unwrap_or(1).saturating_sub(1),
            column: status.cursor_column.unwrap_or(1).saturating_sub(1),
        };
        let revision = item.content_revision(cx).map_or(0, |revision| revision.0);
        Some((spot, revision))
    }

    /// Records a pre-switch checkpoint unless a programmatic restoration is in flight.
    pub(super) fn record_navigation_checkpoint(&mut self, checkpoint: NavigationCheckpoint) {
        if self.suppress_navigation_record {
            return;
        }
        let (spot, revision) = checkpoint;
        self.navigation_history.observe(spot, revision, true);
    }

    /// Records both sides of a user-driven tab/pane focus change in one place.
    pub(super) fn record_navigation_focus_change(
        &mut self,
        previous: Option<NavigationCheckpoint>,
        cx: &App,
    ) {
        if let Some(checkpoint) = previous {
            self.record_navigation_checkpoint(checkpoint);
        }
        self.record_current_navigation_checkpoint(cx);
    }

    /// Records the newly focused tab/pane after a user-driven focus change.
    pub(super) fn record_current_navigation_checkpoint(&mut self, cx: &App) {
        if let Some(checkpoint) = self.capture_navigation_checkpoint(cx) {
            self.record_navigation_checkpoint(checkpoint);
        }
    }

    /// Consumes a pane cursor event, dropping events caused by our own programmatic jumps.
    pub(super) fn observe_cursor_jump(
        &mut self,
        item_id: PaneItemId,
        spot: NavigationSpot,
        forced: bool,
        cx: &App,
    ) {
        if self.suppress_navigation_record {
            return;
        }
        let revision = self
            .pane_tree
            .find_item(item_id)
            .and_then(|(pane, tab)| self.pane_tree.tab(pane, tab))
            .and_then(|entry| entry.item.content_revision(cx))
            .map_or(0, |revision| revision.0);
        self.navigation_history.observe(spot, revision, forced);
    }

    /// Restores one history entry through the shared keyboard/mouse pipeline.
    fn navigate_history(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.dismiss_definition_not_found(cx);
        let target = if forward {
            self.navigation_history.go_forward()
        } else {
            self.navigation_history.go_back()
        };
        let Some(target) = target else {
            let chinese = crate::i18n::is_chinese_strings(&crate::i18n::current_i18n(cx));
            let message = match (forward, chinese) {
                (false, true) => "没有更早的导航位置",
                (false, false) => "No earlier navigation location",
                (true, true) => "没有后续的导航位置",
                (true, false) => "No forward navigation location",
            };
            self.show_notice(NoticeLevel::Info, message, cx);
            return false;
        };
        if self.open_and_jump(target, false, window, cx) {
            return true;
        }
        // A failed open must not strand the history cursor on an unreachable entry.
        if forward {
            let _ = self.navigation_history.go_back();
        } else {
            let _ = self.navigation_history.go_forward();
        }
        false
    }

    fn open_target_and_dispatch(
        &mut self,
        target: &NavigationSpot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let item = if let Some(path) = target.path.as_deref() {
            match self.open_navigation_path(path, window, cx) {
                Ok(item) => item,
                Err(message) => {
                    self.show_notice(NoticeLevel::Warning, message, cx);
                    return false;
                }
            }
        } else {
            let Some(item) = self.focused_item() else {
                return false;
            };
            item
        };
        let focus = item.focus_handle(cx);
        window.focus(&focus, cx);
        // Both fields are 1-based on this wire protocol; NavigationSpot stores zero-based values.
        let command = build_jump_line_col_command(
            target.line.saturating_add(1),
            target.column.saturating_add(1),
        );
        if matches!(
            item.dispatch_command(command, window, cx),
            CommandDispatchResult::Handled
        ) {
            return true;
        }
        let chinese = crate::i18n::is_chinese_strings(&crate::i18n::current_i18n(cx));
        self.show_notice(
            NoticeLevel::Warning,
            if chinese {
                "当前文档不支持行列跳转"
            } else {
                "The target document does not support line/column jumps"
            },
            cx,
        );
        false
    }

    fn open_navigation_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<AnyPaneItem, String> {
        if let Some((pane, tab)) = self.find_navigation_tab(path, cx) {
            self.set_active_tab(pane, tab, window, cx)
                .map_err(|error| error.to_string())?;
            return self
                .pane_tree
                .tab(pane, tab)
                .map(|entry| entry.item.clone())
                .ok_or_else(|| "The navigation target tab is no longer available".to_owned());
        }
        let Some(router) = self.navigation_open_router.clone() else {
            return Err(format!(
                "No open router is registered for '{}'",
                path.display()
            ));
        };
        let policy_provider = self.navigation_policy_provider.clone();
        let policy = policy_provider
            .map_or_else(|| GlobalLoadingPolicy::current(cx), |provider| provider(cx));
        let open = WorkspacePathOpen::new(path, None, OpenEntryPoint::WorkspaceTree, policy);
        let result = self
            .open_path_via_router(open, router.as_ref(), window, cx)
            .map_err(|error| error.to_string())?;
        match result {
            WorkspaceOpenResult::ReusedExisting {
                pane_id, tab_id, ..
            }
            | WorkspaceOpenResult::OpenedNew {
                pane_id, tab_id, ..
            } => self
                .pane_tree
                .tab(pane_id, tab_id)
                .map(|entry| entry.item.clone())
                .ok_or_else(|| "The opened navigation target is unavailable".to_owned()),
            WorkspaceOpenResult::OpenedFailureTab { message, .. }
            | WorkspaceOpenResult::Failed { message, .. } => Err(message),
            WorkspaceOpenResult::Unsupported { reason, .. } => Err(format!("{reason:?}")),
        }
    }

    fn revision_for_spot(&self, spot: &NavigationSpot, cx: &App) -> u64 {
        spot.path
            .as_deref()
            .and_then(|path| self.find_navigation_tab(path, cx))
            .and_then(|(pane, tab)| self.pane_tree.tab(pane, tab))
            .and_then(|entry| entry.item.content_revision(cx))
            .map_or(0, |revision| revision.0)
    }

    /// Finds an open tab using the workspace's canonical, platform-aware path comparison.
    fn find_navigation_tab(&self, path: &Path, cx: &App) -> Option<(super::PaneId, super::TabId)> {
        if let Some(exact) = self.pane_tree.find_tab_by_path(path, cx) {
            return Some(exact);
        }
        self.pane_tree
            .all_tabs()
            .into_iter()
            .find_map(|(pane, entry)| {
                entry
                    .item
                    .file_path(cx)
                    .is_some_and(|open_path| paths_match(&open_path, path))
                    .then_some((pane, entry.tab_id))
            })
    }

    /// Nests programmatic jumps so preview -> restore -> commit cannot unwind out of order.
    fn begin_navigation_suppression(&mut self) {
        self.navigation_suppression_depth = self.navigation_suppression_depth.saturating_add(1);
        self.suppress_navigation_record = true;
    }

    /// Defers one depth-level release until pane events queued by that jump have been consumed.
    ///
    /// Plugins emit `CursorJumped` asynchronously: the embedded source surface queues the
    /// event during command dispatch, then flushes it from the render loop via
    /// `emit_pane_event` → `window.defer` → event sink → `enqueue_item_event` →
    /// `window.defer` → `handle_item_event`. A single `window.defer` releases suppression
    /// before that chain completes, so the replay echo truncates the forward stack.
    /// Waiting for the next frame plus one more defer lets the full plugin event chain
    /// drain while `suppress_navigation_record` is still active.
    fn restore_navigation_suppression_deferred(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            window.defer(cx, move |_window, cx| {
                let _ = weak.update(cx, move |wb, _cx| {
                    wb.navigation_suppression_depth =
                        wb.navigation_suppression_depth.saturating_sub(1);
                    wb.suppress_navigation_record = wb.navigation_suppression_depth > 0;
                });
            });
        });
    }
}
