// @author kongweiguang

//! `MarkdownView` semantic documentation for command routing, fold commands, and distribution of custom overlay commands.

use gmark_document::LineEnding;
use gmark_document_core::SourceSelection;
use gmark_plugin_sdk::{CommandDispatchResult, DocumentCommand, NoticeLevel, PaneItemEvent};
use gpui::{App, Context, Focusable as _, PathPromptOptions, SharedString, Window};

use crate::i18n::markdown_strings;
use crate::view_state::SharedMarkdownViewState;

use super::{MarkdownView, MarkdownViewMode};

impl MarkdownView {
    /// The consumption is precisely routed to the semantic document command in the current focus Markdown pane by `Workbench` (fixing BUG-05).
    pub fn dispatch_document_command(
        &mut self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        match cmd {
            DocumentCommand::Find => {
                self.open_find(false, window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Replace => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                self.open_find(true, window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindNext => {
                if !self.find_state.visible {
                    self.open_find(false, window, cx);
                }
                let _ = self.step_find(true, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindPrevious => {
                if !self.find_state.visible {
                    self.open_find(false, window, cx);
                }
                let _ = self.step_find(false, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::GoToLine => {
                self.open_go_to_line(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Save => {
                self.handle_save_command(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SaveAs => {
                let ui = markdown_strings(cx);
                self.emit_notice_deferred(NoticeLevel::Info, ui.save_as_requested, window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Undo => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                if self.has_active_ime_composition(cx) {
                    let _ = window.finish_ime_composition();
                    return CommandDispatchResult::Handled;
                }
                match self.document.undo() {
                    Ok(true) => {
                        let target_revision = self.document.revision();
                        let restored_selection = self.document.selection();
                        self.wake_shared_sync();
                        let _ = self.sync_from_shared_document(cx);
                        if self.prepared_projection_revision() == Some(target_revision)
                            && self.projection_runtime.pending_install.is_none()
                        {
                            self.pending_history_restore = None;
                            self.restore_focus_after_history_change(restored_selection, window, cx);
                        } else {
                            // During the async installation of the large document projection, the focus should be restored to prevent incorrect block positioning in the old tree (BUG-031).
                            self.pending_history_restore =
                                Some((target_revision, restored_selection));
                        }
                        self.emit_dirty_changed(window, cx);
                        CommandDispatchResult::Handled
                    }
                    Ok(false) => CommandDispatchResult::Ignored,
                    Err(error) => {
                        self.emit_notice_deferred(
                            NoticeLevel::Error,
                            error.to_string(),
                            window,
                            cx,
                        );
                        CommandDispatchResult::Ignored
                    }
                }
            }
            DocumentCommand::Redo => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                if self.has_active_ime_composition(cx) {
                    let _ = window.finish_ime_composition();
                    return CommandDispatchResult::Handled;
                }
                match self.document.redo() {
                    Ok(true) => {
                        let target_revision = self.document.revision();
                        let restored_selection = self.document.selection();
                        self.wake_shared_sync();
                        let _ = self.sync_from_shared_document(cx);
                        if self.prepared_projection_revision() == Some(target_revision)
                            && self.projection_runtime.pending_install.is_none()
                        {
                            self.pending_history_restore = None;
                            self.restore_focus_after_history_change(restored_selection, window, cx);
                        } else {
                            // During the async installation of the large document projection, the focus should be restored to prevent incorrect block positioning in the old tree (BUG-031).
                            self.pending_history_restore =
                                Some((target_revision, restored_selection));
                        }
                        self.emit_dirty_changed(window, cx);
                        CommandDispatchResult::Handled
                    }
                    Ok(false) => CommandDispatchResult::Ignored,
                    Err(error) => {
                        self.emit_notice_deferred(
                            NoticeLevel::Error,
                            error.to_string(),
                            window,
                            cx,
                        );
                        CommandDispatchResult::Ignored
                    }
                }
            }
            DocumentCommand::ToggleViewMode => {
                if self.has_pending_recovery_input() {
                    return CommandDispatchResult::Ignored;
                }
                let next = self.view_mode.next_toggle();
                self.set_view_mode(next, cx);
                self.restore_focus_for_view_mode(next, window, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(raw) => {
                if self.has_pending_recovery_input() {
                    return CommandDispatchResult::Ignored;
                }
                let Some(mode) = MarkdownViewMode::from_mode_str(&raw) else {
                    return CommandDispatchResult::Unsupported(format!(
                        "unsupported markdown view mode: {raw}"
                    ));
                };
                self.set_view_mode(mode, cx);
                self.restore_focus_for_view_mode(mode, window, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ToggleSoftWrap => {
                if self.view_mode.shows_source() {
                    let result = self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(
                            DocumentCommand::ToggleSoftWrap,
                            window,
                            cx,
                        )
                    });
                    cx.notify();
                    return result;
                }
                CommandDispatchResult::Unsupported(
                    "soft wrap toggle requires source or split view".to_owned(),
                )
            }
            DocumentCommand::CollapseFold => {
                if self.view_mode == MarkdownViewMode::Source {
                    return self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(DocumentCommand::CollapseFold, window, cx)
                    });
                }
                if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
                    return CommandDispatchResult::Ignored;
                }
                if self.set_active_fold_collapsed(true, cx) {
                    self.emit_accessibility_changed_deferred(window, cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            DocumentCommand::ExpandFold => {
                if self.view_mode == MarkdownViewMode::Source {
                    return self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(DocumentCommand::ExpandFold, window, cx)
                    });
                }
                if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
                    return CommandDispatchResult::Ignored;
                }
                if self.set_active_fold_collapsed(false, cx) {
                    self.emit_accessibility_changed_deferred(window, cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            DocumentCommand::CollapseAllFolds => {
                if self.view_mode == MarkdownViewMode::Source {
                    return self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(
                            DocumentCommand::CollapseAllFolds,
                            window,
                            cx,
                        )
                    });
                }
                if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
                    return CommandDispatchResult::Ignored;
                }
                self.set_all_folds_collapsed(true, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ExpandAllFolds => {
                if self.view_mode == MarkdownViewMode::Source {
                    return self.source_surface.update(cx, |source, cx| {
                        source.dispatch_document_command(
                            DocumentCommand::ExpandAllFolds,
                            window,
                            cx,
                        )
                    });
                }
                if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
                    return CommandDispatchResult::Ignored;
                }
                self.set_all_folds_collapsed(false, cx);
                self.emit_accessibility_changed_deferred(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::NormalizeLineEndings(raw) => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                let ending = match raw.trim().to_ascii_uppercase().as_str() {
                    "LF" => LineEnding::Lf,
                    "CRLF" => LineEnding::CrLf,
                    "CR" => LineEnding::Cr,
                    _ => {
                        return CommandDispatchResult::Unsupported(format!(
                            "unknown line ending: {raw}"
                        ));
                    }
                };
                match self.document.normalize_line_endings(ending) {
                    Ok(changed) => {
                        if changed {
                            // Re-synchronize the projection/derived/data from shared events and snapshots, to avoid keeping old recovery logs only by changing the session format.
                            let _ = self.sync_from_shared_document(cx);
                            self.sync_source_surface_from_shared(cx);
                            self.schedule_recovery_persist(cx);
                        }
                        self.emit_dirty_changed(window, cx);
                        cx.notify();
                        CommandDispatchResult::Handled
                    }
                    Err(error) => {
                        self.emit_notice_deferred(
                            NoticeLevel::Error,
                            error.to_string(),
                            window,
                            cx,
                        );
                        CommandDispatchResult::Ignored
                    }
                }
            }
            DocumentCommand::InsertResource => {
                if self.is_editing_blocked() {
                    return CommandDispatchResult::Ignored;
                }
                self.prompt_insert_resource(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::ShowDocumentInfo => {
                let ui = markdown_strings(cx);
                let (line, col) = self.cursor_line_and_column();
                let mode_label = match self.view_mode {
                    MarkdownViewMode::Live => ui.mode_live.as_str(),
                    MarkdownViewMode::Source => ui.mode_source.as_str(),
                    MarkdownViewMode::Split => ui.mode_split.as_str(),
                    MarkdownViewMode::Preview => ui.mode_preview.as_str(),
                };
                let body = ui.format_document_info(
                    mode_label,
                    self.document.line_count(),
                    line,
                    col,
                    self.is_dirty(),
                );
                self.emit_pane_event(
                    PaneItemEvent::RequestOverlay {
                        item_id: self.item_id,
                        request: gmark_plugin_sdk::OverlayRequest::OpenInfoModal {
                            title: self.localized_title(cx),
                            body,
                        },
                    },
                    window,
                    cx,
                );
                CommandDispatchResult::Handled
            }
            DocumentCommand::ShowDocumentOutline => CommandDispatchResult::Unsupported(
                "document outline sidebar is owned by workbench shell".to_owned(),
            ),
            DocumentCommand::Custom(custom) => self.dispatch_custom_command(&custom, window, cx),
            other => CommandDispatchResult::Unsupported(format!(
                "markdown view does not handle command: {other:?}"
            )),
        }
    }

    fn restore_focus_after_history_change(
        &mut self,
        restored_selection: SourceSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.view_mode {
            MarkdownViewMode::Live => {
                if let Some(block) =
                    self.restore_live_selection_from_document(restored_selection, cx)
                {
                    let handle = block.read(cx).focus_handle.clone();
                    window.focus(&handle, cx);
                } else {
                    self.restore_focus_for_view_mode(MarkdownViewMode::Live, window, cx);
                }
            }
            MarkdownViewMode::Source => {
                self.source_surface.update(cx, |source, cx| {
                    source.focus_active_selection_line(window, cx);
                });
            }
            MarkdownViewMode::Preview | MarkdownViewMode::Split => {}
        }
    }

    /// Restores the keyboard focus immediately after switching view modes:
    /// - `Source` Focus on the embedded source code editing interface;
    /// - `Live` focuses on the currently active block (by default, the first visible block), ensuring that the direction keys, `Ctrl+F`, and `Ctrl+C` are immediately available for use.
    /// - `Preview` / `Split` Focus on the main handle of the render container, to prevent the focus from remaining on the unmounted source surface.
    fn restore_focus_for_view_mode(
        &mut self,
        mode: MarkdownViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_focus_block = None;
        match mode {
            MarkdownViewMode::Source => {
                let handle = self.source_surface.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            MarkdownViewMode::Live => {
                let target = self
                    .active_block_id
                    .and_then(|id| self.tree.block_entity_by_id(id))
                    .or_else(|| {
                        self.visible_blocks_after_folds(cx)
                            .first()
                            .map(|visible| visible.entity.clone())
                    })
                    .or_else(|| {
                        self.tree
                            .visible_blocks()
                            .first()
                            .map(|visible| visible.entity.clone())
                    });
                if let Some(block) = target {
                    self.active_block_id = Some(block.entity_id());
                    let handle = block.read(cx).focus_handle.clone();
                    window.focus(&handle, cx);
                } else {
                    window.focus(&self.focus_handle, cx);
                }
            }
            MarkdownViewMode::Preview | MarkdownViewMode::Split => {
                window.focus(&self.focus_handle, cx);
            }
        }
    }

    /// Unified fold state writing path: Updates local `MarkdownViewState` and shared
    /// `SharedMarkdownViewState` simultaneously, and refreshes the block display state. Mouse fold,
    /// keyboard fold, and menu fold use the same path to avoid double-state drift.
    pub(crate) fn apply_fold_updates(
        &mut self,
        updates: impl IntoIterator<Item = (String, bool, bool)>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        for (key, heading, collapsed) in updates {
            let map = if heading {
                &mut self.view_state.collapsed_headings
            } else {
                &mut self.view_state.collapsed_callouts
            };
            let previous = map.get(&key).copied();
            if previous != Some(collapsed) {
                map.insert(key.clone(), collapsed);
                changed = true;
            }
            if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
                if heading {
                    shared.set_heading_collapsed(self.tab_state_id, key.clone(), collapsed);
                } else {
                    shared.set_callout_collapsed(self.tab_state_id, key, collapsed);
                }
            }
        }
        if changed {
            self.apply_presentation_state_to_blocks(cx);
            self.bump_accessibility_revision();
            cx.notify();
        }
        changed
    }

    /// Search for the nearest available fold object along the actual parent chain and at the anchor
    /// of the list heading, starting from the currently active block. Only actual foldable headings
    /// or Callouts are accepted; if none is found, return `None` and never fall back to the first
    /// block of the document.
    fn active_fold_target(&self, cx: &App) -> Option<(String, bool)> {
        let active = self.active_block_id?;
        let mut pending = vec![active];
        let mut visited = std::collections::HashSet::new();
        while let Some(id) = pending.pop() {
            if !visited.insert(id) {
                continue;
            }
            let Some(entity) = self.tree.block_entity_by_id(id) else {
                continue;
            };
            let block = entity.read(cx);
            let eligible = if block.kind().is_callout() {
                true
            } else {
                block.is_foldable_heading()
            };
            if eligible && let Some(key) = block.presentation_fold_key.as_ref() {
                return Some((key.to_string(), block.presentation_fold_heading));
            }
            if let Some(anchor) = block.list_heading_anchor
                && let Some(anchor_entity) = self.tree.block_entity_by_record_id(anchor)
            {
                pending.push(anchor_entity.entity_id());
            }
            if let Some(parent) = self
                .tree
                .find_block_location(id)
                .and_then(|location| location.parent)
            {
                pending.push(parent.entity_id());
            }
        }
        None
    }

    fn set_active_fold_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) -> bool {
        let Some((key, heading)) = self.active_fold_target(cx) else {
            return false;
        };
        self.apply_fold_updates([(key, heading, collapsed)], cx);
        true
    }

    fn set_all_folds_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        let updates: Vec<(String, bool, bool)> = self
            .tree
            .visible_blocks()
            .iter()
            .filter_map(|visible| {
                let blk = visible.entity.read(cx);
                blk.presentation_fold_key
                    .as_ref()
                    .map(|key| (key.to_string(), blk.presentation_fold_heading, collapsed))
            })
            .collect();
        self.apply_fold_updates(updates, cx);
    }

    /// Open the system file selector to select the local resource file to be inserted. After
    /// selection, open the resource heading editing window with the actual path. When the user
    /// cancels the selection, exit without any side effects, and never use the current `.md`
    /// document itself as the target of the resource.
    pub(super) fn prompt_insert_resource(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_editing_blocked() {
            return;
        }
        let ui = markdown_strings(cx);
        let prompt_title = SharedString::from(ui.insert_resource_prompt);
        let default_label = ui.resource_default_label.to_owned();
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt_title),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let Ok(Ok(Some(paths))) = prompt.await else {
                return;
            };
            let Some(selected_path) = paths.into_iter().next() else {
                return;
            };
            let default_title = selected_path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .filter(|stem| !stem.trim().is_empty())
                .unwrap_or(default_label);
            let _ = weak.update_in(cx, |this, window, cx| {
                if !this.is_editing_blocked() {
                    this.request_resource_title_overlay(&selected_path, default_title, window, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn emit_dirty_changed(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.emit_pane_event(
            PaneItemEvent::DirtyChanged {
                item_id: self.item_id,
                dirty: self.is_dirty(),
            },
            window,
            cx,
        );
    }
}
