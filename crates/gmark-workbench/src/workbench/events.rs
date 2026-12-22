// @author kongweiguang

//! `Workbench` 的防重入子视图事件通道、浮层控制转发与无障碍快照桥接。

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
    /// 原地替换指定窗格标签持有的视图项（如 SVG 预览 <-> 源码切换），保留 `TabId` 与共享租约连续性。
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

    /// 批量原子替换多个标签持有的视图项：先取消缩放拖拽，全量校验目标后再原地交换。
    ///
    /// 仅当焦点窗格的活动标签被替换时统一恢复一次焦点，并仅触发一次 `cx.notify()`，
    /// 保证同文档多窗格格式切换时不会出现半切换状态或多余焦点抖动。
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

    /// 汇总窗口级无障碍快照：聚焦项 `PaneAccessibilitySnapshot` + 窗口模态动作列表。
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

    /// 将无障碍语义动作路由至当前焦点窗格项。
    ///
    /// UIA `Save` 必须走与 Ctrl+S/文件菜单相同的壳层命令入口，才能命中已知冲突小框与
    /// 首次保存事件资格；直接下发给插件会绕过 B 的冲突拦截。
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

    /// 打开窗口级互斥模态弹窗，自动收起瞬态浮层并保存当前聚焦句柄。
    pub fn open_modal(&mut self, modal: ModalDialogState, cx: &mut Context<Self>) {
        self.open_modal_bound(modal, None, cx);
    }

    /// 打开模态弹窗并优先按发起请求的稳定条目身份捕获编码确认绑定。
    ///
    /// 旧调用方仍可经 [`Self::open_modal`] 打开弹窗，此时按弹窗内文档 ID/路径反查；
    /// 事件入口显式传入 item_id，避免焦点切换后把编码确认落到其他窗格。
    pub(super) fn open_modal_bound(
        &mut self,
        modal: ModalDialogState,
        preferred_encoding_item: Option<PaneItemId>,
        cx: &mut Context<Self>,
    ) {
        // 模态打开时同步取消任何进行中的缩放拖拽（包含工作台拖拽与同窗口嵌入式插件分屏拖拽）。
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
        // 导出进度刷新沿用同一模态焦点句柄，避免后台进度事件把用户焦点反复重置；
        // 其余弹窗每次打开都重建焦点生命周期并按默认安全操作重新聚焦。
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

    /// 按稳定条目身份或弹窗文档 ID/路径解析编码确认目标，绝不回退到当前焦点项。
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

    /// 在发起请求/打开确认时冻结目标条目身份、源路径、目标路径、编码与内容修订。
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

    /// 打开窗口级互斥瞬态浮层；若当前有模态弹窗打开则返回 `false`。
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

    /// 响应 Escape 收起顶层浮层或可取消模态，并在浮层栈清空时恢复原焦点。
    pub fn dismiss_escape(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> OverlayDismissOutcome {
        // 活动缩放预览优先由 Escape 取消：丢弃预览值绝不提交，且不落入后续浮层处理。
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

    /// 失焦时自动收起瞬态浮层（保留模态弹窗）。
    pub fn dismiss_on_blur(&mut self, cx: &mut Context<Self>) -> bool {
        let dismissed = self.overlays.dismiss_on_blur();
        if dismissed {
            self.clear_status_picker_runtime();
            cx.notify();
        }
        dismissed
    }

    /// 供插件子视图投递 `PaneItemEvent` 的防重入入口：强制通过 `window.defer` 延后到下一微任务执行。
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

    /// 消费已由 `window.defer` 解耦的 `PaneItemEvent`。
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
                    && self
                        .modal_aux
                        .document_diff
                        .as_ref()
                        .is_none_or(|active| active.request.document_id != Some(document_id))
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
                // 外部冲突期间插件旧警告不再挤占底栏：冲突入口统一由可点击冲突提示表达，
                // 避免用户同时看到旧“请重新加载/覆盖”通知与新入口两条文案。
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
                // 优先记录真实焦点句柄，确保补全/菜单取消后返回原输入块而不是仅回退到视图根节点。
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
                        // 新交互禁止回流旧差异模态：手动保存触发的首次冲突开轻量小框，
                        // 自动保存/后台检测只刷新状态重绘。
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
                    self.open_external_conflict_with_diff(
                        document_id,
                        target_path,
                        message,
                        false,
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
