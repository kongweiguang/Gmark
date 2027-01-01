// @author kongweiguang

//! The reentrancy guard of `Workbench`, the overlay control forwarding, and the seamless snapshot bridging.

use gmark_ui::accessibility::{EditorAccessibilitySnapshot, PaneAccessibilityAction};
use gpui::{App, Context, Focusable as _, SharedString, WeakEntity, Window};

use crate::chrome::WorkbenchChromeSlot;
use crate::contracts::{
    AnyPaneItem, DocumentCommand, NoticeLevel, OverlayRequest, PaneItemEvent, PaneItemId,
};
use crate::navigation::NavigationSpot;
use crate::overlay::{
    ContextMenuOverlay, EncodingConversionModal, ExportProgressModal, InfoModal, ModalDialogState,
    ModalFocusControl, ModalFocusState, OverlayDismissOutcome, TransientOverlayState,
};
use crate::pane_tree::{PaneError, PaneId, TabId};

use super::{Workbench, WorkbenchEvent};

impl Workbench {
    /// Replace the view items held by the specified pane label in place (such as switching between SVG preview and source code), while maintaining the continuity of `TabId` and shared leases.
    pub fn replace_tab_item(
        &mut self,
        pane_id: PaneId,
        tab_id: TabId,
        item: AnyPaneItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<AnyPaneItem, PaneError> {
        self.cancel_all_window_resize_drags(window, cx);
        let focus_target = item.focus_handle(cx);
        let previous = self.pane_tree.replace_tab_item(pane_id, tab_id, item)?;
        let is_focused_active = self.pane_tree.focused_pane() == pane_id
            && self
                .pane_tree
                .pane(pane_id)
                .and_then(|leaf| leaf.active_tab_id())
                == Some(tab_id);
        if is_focused_active {
            window.focus(&focus_target, cx);
        }
        cx.notify();
        Ok(previous)
    }

    /// Batch atomic replacement of view items held by multiple tags: First, cancel the zoom and drag operations. Then, perform a full validate on the target before swapping the items in place.
    ///
    /// The focus is reset once, and the `cx.notify()` event is triggered only when the active tab
    /// in the pane changes. This ensures that there is no situation where the focus is switched
    /// half-way or there are multiple focuses due to switching between multiple panes of the same
    /// document.
    pub fn replace_tab_items(
        &mut self,
        replacements: Vec<(PaneId, TabId, AnyPaneItem)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Vec<(PaneId, TabId, AnyPaneItem)>, PaneError> {
        self.cancel_all_window_resize_drags(window, cx);
        let focused_pane = self.pane_tree.focused_pane();
        let focused_active_tab = self
            .pane_tree
            .pane(focused_pane)
            .and_then(|leaf| leaf.active_tab_id());
        let focus_target = focused_active_tab.and_then(|active_tab| {
            replacements
                .iter()
                .find(|(pane_id, tab_id, _)| *pane_id == focused_pane && *tab_id == active_tab)
                .map(|(_, _, item)| item.focus_handle(cx))
        });
        let previous = self.pane_tree.replace_tab_items(replacements)?;
        if let Some(target) = focus_target {
            window.focus(&target, cx);
        }
        cx.notify();
        Ok(previous)
    }

    /// Summary window-level accessible snapshot: Focused items `PaneAccessibilitySnapshot` + Window modal action list.
    #[must_use]
    pub fn accessibility_snapshot(&self, cx: &App) -> EditorAccessibilitySnapshot {
        let pane_snapshot = self
            .pane_tree
            .focused_item()
            .map(|item| item.accessibility_snapshot(cx).bounded())
            .unwrap_or_default();
        let close_actions = self
            .overlays
            .modal()
            .map(ModalDialogState::accessibility_actions)
            .unwrap_or_default();
        pane_snapshot.into_editor_snapshot(Vec::new(), close_actions)
    }

    /// Route the accessible semantic actions to the current focus pane item.
    ///
    /// The UIA `Save` must use the same shell command entry as the Ctrl+S/file menu to trigger the
    /// known conflict dialog box and the first save event mechanism. Directing it to plugins would
    /// bypass the conflict detection of point B.
    pub fn dispatch_accessibility_action(
        &mut self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(action, PaneAccessibilityAction::ActivateSave) {
            let result = self.dispatch_document_command(DocumentCommand::Save, window, cx);
            let handled = !matches!(result, crate::contracts::CommandDispatchResult::Ignored);
            if handled {
                cx.notify();
            }
            return handled;
        }
        let Some(item) = self.pane_tree.focused_item() else {
            return false;
        };
        let handled = item.dispatch_accessibility_action(action, window, cx);
        if handled {
            cx.notify();
        }
        handled
    }

    /// Open a window-level mutual exclusion modal window, automatically collapse the transient overlay and save the current focused handle.
    pub fn open_modal(&mut self, modal: ModalDialogState, cx: &mut Context<Self>) {
        self.open_modal_bound(modal, None, cx);
    }

    /// Open the modal window, and prioritize submitting the request for identity capture and binding confirmation.
    ///
    /// The old caller can still open the pop-up through [`Self::open_modal`]. At this time, the
    /// document ID/path in the pop-up can be used for reverse lookup. The event entry explicitly
    /// passes in the item_id to prevent the encoding from being set to another pane after the focus
    /// changes.
    pub(super) fn open_modal_bound(
        &mut self,
        modal: ModalDialogState,
        preferred_encoding_item: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) {
        // When the modal is open, any ongoing zooming and dragging operations will be canceled (including workbench dragging and split pane dragging of embedded plugins in the same window).
        self.cancel_resize_drag(cx);
        if let Some(window_id) = self.modal_aux.last_window_id {
            gmark_ui::resize_drag::ResizeDragCoordinator::cancel_window(window_id, cx);
        }
        let encoding_snapshot = match &modal {
            ModalDialogState::EncodingConversion(data) => {
                Some((data.clone(), preferred_encoding_item))
            }
            _ => None,
        };
        // The focus handle used for the export progress refresh remains the same, to avoid
        // resetting the user's focus repeatedly due to background progress events. For other
        // pop-ups, the focus lifecycle is re-established each time it opens, and the focus is reset
        // according to the default security operations.
        let preserve_focus = matches!(&modal, ModalDialogState::ExportProgress(_))
            && self
                .overlays
                .modal()
                .is_some_and(|existing| existing.kind_name() == modal.kind_name());
        self.prepare_modal_aux_state(&modal, cx);
        let restore = self.current_restore_focus(cx);
        let preferred_default = match &modal {
            ModalDialogState::ConflictChooser(data) if data.confirm.is_none() => {
                if data.is_deleted() {
                    Some(ModalFocusControl::ConflictSaveCopy)
                } else {
                    Some(ModalFocusControl::ConflictViewDiff)
                }
            }
            _ => None,
        };
        let modal_focus = if preserve_focus {
            self.overlays
                .modal_focus_state()
                .cloned()
                .or_else(|| Some(ModalFocusState::new(cx, None)))
        } else {
            let input_handle = self
                .modal_aux
                .resource_title_input
                .as_ref()
                .map(|input| input.read(cx).focus_handle(cx));
            Some(ModalFocusState::new_with_default(
                cx,
                input_handle,
                preferred_default,
            ))
        };
        self.clear_status_picker_runtime();
        self.overlays
            .open_modal_with_focus(modal, restore, modal_focus);
        if let Some((data, _)) = encoding_snapshot
            && let Some(item) =
                self.resolve_encoding_target_item(&data, preferred_encoding_item, cx)
        {
            let binding = self.capture_encoding_binding(&item, &data, cx);
            self.modal_aux.encoding_confirmation = Some(binding);
        }
        cx.notify();
    }

    /// Confirm the target by using the stable entry identity or the pop-up document ID/path parsing code. Never fall back to the current focus item.
    fn resolve_encoding_target_item(
        &self,
        data: &EncodingConversionModal,
        preferred: Option<PaneItemId>,
        cx: &App,
    ) -> Option<AnyPaneItem> {
        if let Some(item_id) = preferred
            && let Some((pane_id, tab_id)) = self.pane_tree.find_item(item_id)
            && let Some(entry) = self.pane_tree.tab(pane_id, tab_id)
        {
            return Some(entry.item.clone());
        }
        let tabs = self.pane_tree.all_tabs();
        if let Some((_, entry)) = tabs.iter().find(|(_, entry)| {
            entry.item.shared_document_id(cx) == Some(data.document_id)
                && !data.target_path.as_os_str().is_empty()
                && entry
                    .item
                    .file_path(cx)
                    .is_some_and(|path| path.as_path() == data.target_path.as_path())
        }) {
            return Some(entry.item.clone());
        }
        if let Some((_, entry)) = tabs
            .iter()
            .find(|(_, entry)| entry.item.shared_document_id(cx) == Some(data.document_id))
        {
            return Some(entry.item.clone());
        }
        if !data.target_path.as_os_str().is_empty()
            && let Some((_, entry)) = tabs.iter().find(|(_, entry)| {
                entry
                    .item
                    .file_path(cx)
                    .is_some_and(|path| path.as_path() == data.target_path.as_path())
            })
        {
            return Some(entry.item.clone());
        }
        None
    }

    /// When initiating a request or confirming an action, it is necessary to freeze the target entry's identity, source path, target path, encoding, and content details.
    fn capture_encoding_binding(
        &self,
        item: &AnyPaneItem,
        data: &EncodingConversionModal,
        cx: &App,
    ) -> super::hooks::EncodingConfirmationBinding {
        let source_path = item.file_path(cx);
        let target_path = if data.target_path.as_os_str().is_empty() {
            source_path.clone().unwrap_or_default()
        } else {
            data.target_path.clone()
        };
        super::hooks::EncodingConfirmationBinding {
            item_id: item.item_id(),
            document_id: item.shared_document_id(cx).unwrap_or(data.document_id),
            source_path,
            target_path,
            encoding: data.encoding.clone(),
            revision: item.content_revision(cx),
            close_workflow_id: self.active_close.as_ref().map(|workflow| workflow.id),
        }
    }

    /// Open the window-level overlay temporarily; if there is already a modal pop-up window open, return `false`.
    pub fn open_transient(
        &mut self,
        transient: TransientOverlayState,
        cx: &mut Context<Self>,
    ) -> bool {
        let restore = self.current_restore_focus(cx);
        let opened = self.overlays.open_transient(transient, restore);
        if opened {
            cx.notify();
        }
        opened
    }

    /// Respond to Escape to collapse the overlay or cancel the modal, and restore the original focus when the overlay stack is cleared.
    pub fn dismiss_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> OverlayDismissOutcome {
        // The priority of activity zoom preview is canceled by Escape: The discarded preview values will not be submitted, and they will not be processed in the subsequent overlay step.
        if self.cancel_resize_drag(cx) {
            return OverlayDismissOutcome::DismissedTransient;
        }
        let was_export_progress = matches!(
            self.overlays.modal(),
            Some(ModalDialogState::ExportProgress(_))
        );
        let outcome = self.overlays.dismiss_escape(window, cx);
        if outcome == OverlayDismissOutcome::DismissedTransient {
            self.clear_status_picker_runtime();
        }
        if outcome == OverlayDismissOutcome::DismissedModal {
            if was_export_progress {
                self.modal_aux.cancel_export();
            }
            self.modal_aux.clear();
            if was_export_progress {
                let strings = crate::i18n::current_i18n(cx);
                self.push_notice(
                    crate::contracts::NoticeLevel::Info,
                    gpui::SharedString::from(strings.export_cancelled.clone()),
                    cx,
                );
            }
            if let Some(mut workflow) = self.active_close.take() {
                let is_window = workflow.state.scope()
                    == gmark_application::workflows::CloseTargetScope::Window;
                let _ = workflow.state.choose_cancel();
                if is_window {
                    cx.emit(WorkbenchEvent::WindowCloseAborted);
                }
            }
        }
        if outcome == OverlayDismissOutcome::NoneOpen
            && self.chrome_slot.dismiss_update_panel(window, cx)
        {
            cx.notify();
            return OverlayDismissOutcome::DismissedTransient;
        }
        if outcome == OverlayDismissOutcome::NoneOpen
            && self.responsive_layout(window).drawer_scrim_visible
            && self.dismiss_compact_drawers(cx)
        {
            return OverlayDismissOutcome::DismissedTransient;
        }
        if outcome != OverlayDismissOutcome::NoneOpen {
            cx.notify();
        }
        outcome
    }

    /// Automatically hides the overlay when there is a blur. (The modal window remains visible.)
    pub fn dismiss_on_blur(&mut self, cx: &mut Context<Self>) -> bool {
        let dismissed = self.overlays.dismiss_on_blur();
        if dismissed {
            self.clear_status_picker_runtime();
            cx.notify();
        }
        dismissed
    }

    /// The reentrancy guard for the entry point that delivers `PaneItemEvent` to the plugin sub-view: Forces a delay in execution to the next microtask through `window.defer`.
    pub fn enqueue_item_event(
        workbench: WeakEntity<Self>,
        event: PaneItemEvent,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.defer(cx, move |window, cx| {
            let _ = workbench.update(cx, |this, cx| {
                this.handle_item_event(event, window, cx);
            });
        });
    }

    /// The consumption of `PaneItemEvent` has been decoupled from `window.defer`.
    pub fn handle_item_event(
        &mut self,
        event: PaneItemEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PaneItemEvent::DirtyChanged { item_id, dirty } => {
                self.clear_manual_save_pending(item_id);
                if !dirty
                    && let Some(document_id) = self
                        .pane_tree
                        .find_item(item_id)
                        .and_then(|(pane_id, tab_id)| self.pane_tree.tab(pane_id, tab_id))
                        .and_then(|entry| entry.item.shared_document_id(cx))
                {
                    self.forget_diff_document_state(document_id, cx);
                }
                cx.notify();
            }
            PaneItemEvent::TitleChanged { .. } | PaneItemEvent::AccessibilityChanged { .. } => {
                cx.notify();
            }
            PaneItemEvent::ExportProgress {
                label,
                progress,
                finished,
                ..
            } => {
                if finished {
                    let _ = self.overlays.close_modal(window, cx);
                } else {
                    self.open_modal(
                        ModalDialogState::ExportProgress(ExportProgressModal {
                            label,
                            progress,
                            cancellable: true,
                        }),
                        cx,
                    );
                }
                cx.notify();
            }
            PaneItemEvent::RequestOverlay { item_id, request } => {
                self.apply_overlay_request(Some(item_id), request, window, cx);
            }
            PaneItemEvent::RequestSplit {
                item_id,
                direction,
                fork_current,
            } => {
                if let Some((pane_id, tab_id)) = self.pane_tree.find_item(item_id) {
                    let _ = self.set_active_tab(pane_id, tab_id, window, cx);
                    let _ = self.split_focused(direction, fork_current, None, window, cx);
                }
            }
            PaneItemEvent::RequestClose { item_id } => {
                if let Some((pane_id, tab_id)) = self.pane_tree.find_item(item_id) {
                    let _ = self.request_close_tab(pane_id, tab_id, window, cx);
                }
            }
            PaneItemEvent::RequestOpenLocalLink {
                item_id,
                path,
                anchor,
            } => {
                let pane_id = self
                    .pane_tree
                    .find_item(item_id)
                    .map(|(pane_id, _)| pane_id)
                    .unwrap_or_else(|| self.pane_tree.focused_pane());
                if let Some(handler) = self.host_hooks.on_open_local_link.clone() {
                    window.defer(cx, move |window, cx| {
                        handler(pane_id, path, anchor, window, cx);
                    });
                }
            }
            PaneItemEvent::CursorJumped {
                item_id,
                file_path,
                line,
                column,
                forced,
            } => {
                self.dismiss_definition_not_found(cx);
                self.observe_cursor_jump(
                    item_id,
                    NavigationSpot {
                        path: file_path,
                        line,
                        column,
                    },
                    forced,
                    cx,
                );
                cx.notify();
            }
            PaneItemEvent::RequestSymbolNavigation { item_id, request } => {
                self.start_symbol_navigation(item_id, request, window, cx);
            }
            PaneItemEvent::ViewportInvalidated { .. } => {
                // Viewport scrolled/edited/evicted: anchored overlays must dismiss
                // cleanly instead of floating orphaned over the wrong line.
                self.dismiss_anchored_symbol_overlays(cx);
            }
            PaneItemEvent::PathChanged { .. } => {
                // Save As / path identity changed: notify observers (e.g. sidebar
                // active-file sync) so derived state like focused_file_path refreshes.
                cx.notify();
            }
            PaneItemEvent::Notice {
                item_id,
                level,
                message,
            } => {
                // During external conflicts, old warnings from plugins no longer occupy the bottom
                // bar. Conflicts are now indicated by clickable alerts, preventing users from
                // seeing both old "Please reload/overwrite" notifications and new alerts at the
                // same time.
                let item_in_conflict = cx
                    .try_global::<crate::contracts::ConflictHostHandle>()
                    .is_some()
                    && self
                        .pane_tree
                        .find_item(item_id)
                        .and_then(|(pane_id, tab_id)| self.pane_tree.tab(pane_id, tab_id))
                        .is_some_and(|entry| entry.item.has_external_conflict(cx));
                if !item_in_conflict {
                    self.push_notice(level, message, cx);
                }
            }
        }
    }

    fn apply_overlay_request(
        &mut self,
        item_id: Option<crate::contracts::PaneItemId>,
        request: OverlayRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match request {
            OverlayRequest::OpenContextMenu {
                title,
                anchor_x,
                anchor_y,
                items,
            } => {
                // Prioritize recording the actual focus handle, ensuring that after completion/menu cancel, the system returns to the original input block instead of only reverting to the root view node.
                let restore = window
                    .focused(cx)
                    .or_else(|| self.current_restore_focus(cx));
                if self.overlays.open_transient(
                    TransientOverlayState::ContextMenu(ContextMenuOverlay {
                        title,
                        anchor_x,
                        anchor_y,
                        items,
                    }),
                    restore,
                ) {
                    cx.notify();
                }
            }
            OverlayRequest::OpenInfoModal { title, body } => {
                self.open_modal(
                    ModalDialogState::Info(InfoModal {
                        title,
                        body,
                        warning: false,
                    }),
                    cx,
                );
            }
            OverlayRequest::OpenCustomModal {
                kind,
                title,
                detail,
            } => {
                if kind.as_ref() == "encoding_conversion" {
                    let target = item_id
                        .and_then(|id| self.pane_tree.find_item(id))
                        .and_then(|(pane_id, tab_id)| {
                            self.pane_tree
                                .tab(pane_id, tab_id)
                                .map(|entry| entry.item.clone())
                        });
                    let Some(item) = target else {
                        self.push_notice(
                            NoticeLevel::Warning,
                            super::modal_actions::encoding_confirmation_notice(
                                cx,
                                "编码确认目标已失效，请重新保存",
                                "The encoding confirmation target is no longer available; please save again",
                            ),
                            cx,
                        );
                        return;
                    };
                    let modal = ModalDialogState::EncodingConversion(EncodingConversionModal {
                        document_id: item.shared_document_id(cx).unwrap_or_default(),
                        target_path: item.file_path(cx).unwrap_or_default(),
                        encoding: item.encoding(cx),
                    });
                    self.open_modal_bound(modal, Some(item.item_id()), cx);
                } else if kind.as_ref() == "external_conflict" {
                    if cx
                        .try_global::<crate::contracts::ConflictHostHandle>()
                        .is_some()
                    {
                        // New interactions now prevent the repaint of old discrepancy modes. Manual
                        // saving for the first conflict will trigger a lightweight notification
                        // box. Automatic saving/background detection ensures that only the state is
                        // refreshed during repaint.
                        self.handle_external_conflict_overlay_event(item_id, window, cx);
                        return;
                    }
                    let item = item_id
                        .and_then(|id| self.pane_tree.find_item(id))
                        .and_then(|(pane_id, tab_id)| {
                            self.pane_tree
                                .tab(pane_id, tab_id)
                                .map(|entry| entry.item.clone())
                        })
                        .or_else(|| self.focused_item());
                    let document_id = item
                        .as_ref()
                        .and_then(|entry| entry.shared_document_id(cx))
                        .unwrap_or_default();
                    let target_path = item
                        .as_ref()
                        .and_then(|entry| entry.file_path(cx))
                        .unwrap_or_default();
                    let message = if detail.trim().is_empty() {
                        SharedString::from(
                            crate::i18n::current_i18n(cx)
                                .shell
                                .external_change_disk_modified_template
                                .replace("{path}", &target_path.display().to_string()),
                        )
                    } else {
                        detail
                    };
                    self.open_modal_bound(
                        ModalDialogState::ExternalConflict(crate::overlay::ExternalConflictModal {
                            document_id,
                            target_path,
                            message,
                        }),
                        item_id,
                        cx,
                    );
                } else {
                    let modal = self.normalize_custom_modal(kind, title, detail, cx);
                    self.open_modal(modal, cx);
                }
            }
            OverlayRequest::DismissTransient => {
                if self.overlays.transient().is_some() {
                    let _ = self.complete_transient_overlay_command(None, window, cx);
                }
            }
        }
    }
}
