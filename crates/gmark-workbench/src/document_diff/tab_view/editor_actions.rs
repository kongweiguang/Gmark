// @author kongweiguang

use super::*;

impl ConflictDiffTabView {
    /// Handles operations the editor delegates to the host (undo/redo/Enter/clipboard/line operations): all go
    /// through the unified model edit pipeline and write text and selection back once on completion, avoiding
    /// re-entry of `Entity` subscription callbacks or missed manual-edit tracking.
    pub(super) fn handle_editor_host_action(
        &mut self,
        action: SourceLineHostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.can_edit_draft() {
            return;
        }
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let (selection, reversed) = {
            let line = editor.read(cx);
            (line.selected_range(), line.selection_reversed())
        };
        match action {
            SourceLineHostAction::Undo | SourceLineHostAction::Redo => {
                if editor.read(cx).has_ime_composition() {
                    editor.update(cx, |line, cx| {
                        let _ = line.finish_ime_composition(window, cx);
                    });
                    return;
                }
                let result = if matches!(action, SourceLineHostAction::Undo) {
                    self.model.undo()
                } else {
                    self.model.redo()
                };
                if let Some(result) = result {
                    let caret = clamp_caret(self.model.draft_text(), result.range.end);
                    self.sync_editor_after_model(Some(caret..caret), cx);
                    self.report_dirty_if_changed(cx);
                    cx.notify();
                }
            }
            SourceLineHostAction::InsertNewline => {
                self.apply_editor_edit(selection, "\n", None, cx);
            }
            SourceLineHostAction::Copy => {
                self.copy_editor_selection(&editor, &selection, cx);
            }
            SourceLineHostAction::Cut => {
                if self.copy_editor_selection(&editor, &selection, cx) {
                    self.apply_editor_edit(
                        selection.clone(),
                        "",
                        Some(selection.start..selection.start),
                        cx,
                    );
                }
            }
            SourceLineHostAction::Paste => {
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    let normalized = normalize_pasted_newlines(&text);
                    self.apply_editor_edit(selection, &normalized, None, cx);
                }
            }
            SourceLineHostAction::SelectAll => {
                editor.update(cx, |line, cx| {
                    let len = line.text().len();
                    line.set_selection(0..len, false, cx);
                });
            }
            SourceLineHostAction::LineOperation(operation) => {
                // The editor's Tab/Shift+Tab are bound as indent actions in the BlockEditor context;
                // in the Diff result editing area they become toolbar focus cycling instead, so users are neither trapped in the editor nor accidentally change indentation.
                match operation {
                    LineOperation::Indent => self.cycle_tab_focus(false, window, cx),
                    LineOperation::Outdent => self.cycle_tab_focus(true, window, cx),
                    _ => {
                        let text = self.model.draft_text().to_owned();
                        if let Some(edit) =
                            plan_line_operation(&text, selection.clone(), reversed, operation)
                        {
                            self.apply_editor_edit(
                                edit.range,
                                &edit.replacement,
                                Some(edit.selection),
                                cx,
                            );
                        }
                    }
                }
            }
            SourceLineHostAction::MoveToDocumentStart { .. } => {
                self.sync_editor_after_model(Some(0..0), cx);
                cx.notify();
            }
            SourceLineHostAction::MoveToDocumentEnd { .. } => {
                let caret = clamp_caret(self.model.draft_text(), self.model.draft_text().len());
                self.sync_editor_after_model(Some(caret..caret), cx);
                cx.notify();
            }
            // A single SourceLine already contains all hard lines; remaining boundary/paging actions do not change the draft and stay no-ops.
            SourceLineHostAction::MoveUp { .. }
            | SourceLineHostAction::MoveDown { .. }
            | SourceLineHostAction::MoveLeftBoundary { .. }
            | SourceLineHostAction::MoveRightBoundary { .. }
            | SourceLineHostAction::PageUp { .. }
            | SourceLineHostAction::PageDown { .. }
            | SourceLineHostAction::BackspaceAtStart
            | SourceLineHostAction::DeleteAtEnd => {}
        }
    }

    /// Executes one explicit edit from the editor through the model and syncs back to editor and selection, rolling back to the authoritative text on failure.
    pub(super) fn apply_editor_edit(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        preferred_selection: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.model.apply_user_edit(range, replacement) else {
            self.sync_editor_after_model(None, cx);
            cx.notify();
            return;
        };
        let selection = match preferred_selection {
            Some(selection) => clamp_selection(self.model.draft_text(), selection),
            None => {
                let caret = clamp_caret(self.model.draft_text(), result.range.end);
                caret..caret
            }
        };
        self.sync_editor_after_model(Some(selection), cx);
        self.report_dirty_if_changed(cx);
        cx.notify();
    }

    /// Copies the editor's current selection to the clipboard; an empty selection does not overwrite the clipboard and returns false.
    pub(super) fn copy_editor_selection(
        &self,
        editor: &Entity<SourceLine>,
        selection: &Range<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        if selection.is_empty() {
            return false;
        }
        let Some(selected) = editor
            .read(cx)
            .text()
            .get(selection.clone())
            .map(ToOwned::to_owned)
        else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(selected));
        true
    }

    /// Triggers "merge and save": after the model passes the gate, binding and draft are frozen and the port is
    /// called in the background; the result is installed by save generation — success auto-closes the Diff tab
    /// and refocuses the original document, failure/staleness keeps the draft and error.
    pub(super) fn request_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.model.begin_save() else {
            return;
        };
        self.save_generation = self.save_generation.wrapping_add(1);
        let generation = self.save_generation;
        let port = Arc::clone(&self.port);
        self.sync_editor_after_model(None, cx);
        cx.notify();
        let task: Task<()> = cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move { port.save_resolved(request) })
                .await;
            let _ = weak.update_in(cx, |view, window, cx| {
                view.finish_save(generation, result, window, cx);
            });
        });
        task.detach();
    }

    /// Installs the save result: a success receipt refreshes to saved and closes the tab; failure kinds record
    /// retryable or stale states, and any failure only updates state and hints — never discarding the draft or
    /// automatically re-arranging the comparison.
    pub(super) fn finish_save(
        &mut self,
        generation: u64,
        result: Result<ConflictSaveOutcome, ConflictSaveError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.save_generation {
            return;
        }
        match result {
            Ok(outcome) => {
                self.model.finish_save_ok(outcome);
                self.report_dirty_if_changed(cx);
                self.sync_editor_after_model(None, cx);
                self.close_tab_and_focus_origin(window, cx);
            }
            Err(error) => {
                self.model.finish_save_error(error);
                self.report_dirty_if_changed(cx);
                self.sync_editor_after_model(None, cx);
                cx.notify();
            }
        }
    }

    /// After a successful save, defers one tick before closing itself and switching back to the still-mounted
    /// original document tab: we are currently inside the view update callback, and taking the Workbench close
    /// path immediately would re-read our own `can_detach` and panic from re-entry, so `window.defer` first
    /// unwinds the update stack before the normal close path unmounts and restores focus to the original.
    pub(super) fn close_tab_and_focus_origin(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak_workbench = self.workbench.clone();
        let pane_id = self.pane_id;
        let tab_id = self.tab_id;
        let document_id = self.model.request().document_id;
        window.defer(cx, move |window, cx| {
            let Some(workbench_entity) = weak_workbench.upgrade() else {
                return;
            };
            workbench_entity.update(cx, |workbench, workbench_cx| {
                let origin = {
                    let focused = workbench.focused_pane_id();
                    let mut fallback = None;
                    for (pane, entry) in workbench.pane_tree().all_tabs() {
                        if entry.item.shared_document_id(workbench_cx) == Some(document_id) {
                            if pane == focused {
                                fallback = Some((pane, entry.tab_id));
                                break;
                            }
                            if fallback.is_none() {
                                fallback = Some((pane, entry.tab_id));
                            }
                        }
                    }
                    fallback
                };
                let _ = workbench.request_close_tab(pane_id, tab_id, window, workbench_cx);
                if let Some((pane, tab)) = origin {
                    let _ = workbench.set_active_tab(pane, tab, window, workbench_cx);
                }
            });
        });
    }

    /// Applies a per-block choice to the current active block, updating editor highlight/caret and syncing the tab dirty dot; rejected actions roll back to the authoritative draft.
    pub(super) fn apply_block_choice(
        &mut self,
        index: usize,
        choice: BlockChoice,
        cx: &mut Context<Self>,
    ) {
        match self.model.apply_block_choice(index, choice) {
            Ok(result) => {
                let caret = clamp_caret(self.model.draft_text(), result.range.end);
                self.sync_editor_after_model(Some(caret..caret), cx);
                self.report_dirty_if_changed(cx);
            }
            Err(_) => {
                self.sync_editor_after_model(None, cx);
            }
        }
        cx.notify();
    }

    /// Jumps up/down between diff blocks without wrapping; narrow windows scroll the inline diff, wide windows
    /// also scroll the disk line and the result editor's matching position into view, avoiding long documents
    /// where only the active block moves while neither side's target is visible.
    pub(super) fn navigate_block(
        &mut self,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = if next {
            self.model.next_block()
        } else {
            self.model.previous_block()
        };
        if let Some(index) = target {
            self.inline_scroll.scroll_to_item(index);
            if let Some(block) = self.model.block(index).cloned() {
                let disk_line = block
                    .new_lines
                    .start
                    .min(MAX_DISK_RENDER_LINES.saturating_sub(1));
                self.disk_scroll.scroll_to_item(disk_line);
                let draft_text = self.model.draft_text().to_owned();
                let target_line = match block.draft_range.as_ref() {
                    Some(range) => line_index_at_offset(&draft_text, range.start),
                    None => block
                        .old_lines
                        .start
                        .min(display_source_lines(&draft_text).len().saturating_sub(1)),
                };
                self.scroll_editor_to_line(&draft_text, target_line, window, cx);
            }
            cx.notify();
        }
    }

    /// Scrolls the result editor near the given hard line; only moves when the target is currently outside the
    /// viewport, avoiding pointless jumps when navigating short documents, while long documents position with a
    /// 1/4-viewport margin so the target line stays visible after soft wrapping.
    pub(super) fn scroll_editor_to_line(
        &mut self,
        text: &str,
        line_index: usize,
        window: &mut Window,
        cx: &App,
    ) {
        let small_size = self.last_small_size;
        let row_height = diff_row_height(small_size);
        let row_height_px = px(row_height);
        let editor_width = self.editor_width_slot.get();
        let hard_line_count = display_source_lines(text).len().max(1);
        let font_size_px = px(small_size);
        let gutter_width = source_line_number_gutter_width(hard_line_count, font_size_px);
        let target_y = if editor_width > 1.0 && !text.is_empty() {
            let wrap_width = (editor_width - f32::from(gutter_width)).max(1.0);
            let font_spec = diff_editor_font_spec(cx);
            let default_font = window.text_style().font();
            let style_font = Font {
                family: font_spec.family.unwrap_or(default_font.family),
                fallbacks: font_spec.fallbacks.or(default_font.fallbacks),
                ..default_font
            };
            let run = TextRun {
                len: text.len(),
                font: style_font,
                color: Hsla {
                    h: 0.0,
                    s: 0.0,
                    l: 0.0,
                    a: 1.0,
                },
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_text(
                    SharedString::from(text.to_owned()),
                    font_size_px,
                    &[run],
                    Some(px(wrap_width)),
                    None,
                )
                .ok()
                .and_then(|lines| {
                    let line_count = lines.len();
                    let clamped = line_index.min(line_count.saturating_sub(1));
                    lines.iter().take(clamped).try_fold(0.0_f32, |top, line| {
                        let height = f32::from(line.size(row_height_px).height);
                        (height > 0.0).then_some(top + height)
                    })
                })
                .unwrap_or(line_index as f32 * row_height)
        } else {
            line_index as f32 * row_height
        };
        let offset_top = -f32::from(self.draft_scroll.offset().y);
        let viewport_height =
            f32::from(self.draft_scroll.bounds().size.height).max(row_height * 6.0);
        if target_y >= offset_top && target_y + row_height <= offset_top + viewport_height {
            return;
        }
        let max_scroll = (-f32::from(self.draft_scroll.max_offset().y)).max(0.0);
        let desired = (target_y - viewport_height * 0.25).clamp(0.0, max_scroll);
        self.draft_scroll
            .set_offset(gpui::point(px(0.0), px(-desired)));
    }

    /// Cycles Tab focus from the result editor in visual order: editor -> navigation/block actions ->
    /// re-compare -> merge-save; only currently available controls enter the cycle, and disabled or invisible
    /// actions are skipped automatically so focus never gets stuck on a nonexistent button.
    pub(super) fn cycle_tab_focus(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handles = self.tab_focus_cycle_handles(cx);
        if handles.is_empty() {
            return;
        }
        let current = handles.iter().position(|handle| handle.is_focused(window));
        let next = match (current, backwards) {
            (Some(index), false) => (index + 1) % handles.len(),
            (Some(index), true) => (index + handles.len() - 1) % handles.len(),
            (None, false) => 0,
            (None, true) => handles.len() - 1,
        };
        window.focus(&handles[next], cx);
        cx.notify();
    }

    /// Builds the focus order by current visibility/availability; the editor always comes first, making it easy to cycle back from the toolbar into editing.
    pub(super) fn tab_focus_cycle_handles(&self, cx: &App) -> Vec<FocusHandle> {
        let mut handles = Vec::new();
        let editor_handle = self
            .editor
            .as_ref()
            .map(|editor| editor.read(cx).focus_handle(cx));
        handles.push(editor_handle.unwrap_or_else(|| self.focus_handle.clone()));
        let comparison_ready = self
            .model
            .comparison()
            .is_some_and(|comparison| comparison.result().is_some());
        let total = self.model.blocks().len();
        if comparison_ready {
            let active = self.model.active_block_index();
            if active.is_some_and(|index| index > 0) {
                handles.push(self.action_focus.prev.clone());
            }
            if active.is_some_and(|index| index + 1 < total) {
                handles.push(self.action_focus.next.clone());
            }
            if let Some(index) = active
                && self.model.can_apply_block(index)
            {
                handles.push(self.action_focus.use_disk.clone());
                handles.push(self.action_focus.keep_current.clone());
                handles.push(self.action_focus.keep_both.clone());
            }
            if self.can_recompare() {
                handles.push(self.action_focus.recompare.clone());
            }
        } else if matches!(
            self.model.load_state(),
            ConflictDiffLoadState::Failed { .. }
        ) && !self.model.capture_pending()
        {
            handles.push(self.action_focus.retry_capture.clone());
        }
        if self.model.has_rebase_conflict() && !self.model.capture_pending() {
            if self.confirm_discard {
                handles.push(self.action_focus.cancel_discard.clone());
                handles.push(self.action_focus.confirm_discard.clone());
            } else {
                handles.push(self.action_focus.discard_draft.clone());
            }
        }
        if self.model.can_save() {
            handles.push(self.action_focus.save.clone());
        }
        handles
    }

    /// Enable condition for the re-compare button and the top toolbar; re-comparison cannot be started again during capture or the saving/saved phases.
    pub(super) fn can_recompare(&self) -> bool {
        !self.model.capture_pending()
            && !matches!(
                self.model.save_state(),
                ConflictDiffSaveState::Saving | ConflictDiffSaveState::Saved { .. }
            )
    }

    /// Determines whether the current pane's actual width uses the narrow inline layout; defaults to wide layout before the first paint and corrects per the probe after the first frame.
    pub(super) fn use_inline_layout(&self) -> bool {
        conflict_diff_uses_inline_layout(self.width_slot.get())
    }

    /// Close/detach gate: closing is forbidden while saving so a late write result is never lost; when the editor has an active IME composition, the composition is finished first.
    pub(super) fn detach_guard(&self, cx: &App) -> DetachGuard {
        if matches!(self.model.save_state(), ConflictDiffSaveState::Saving) {
            return DetachGuard::Saving;
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).has_ime_composition())
        {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// Notifies the Workbench to repaint only when the dirty state changes, keeping the tab dirty dot timely without repainting the whole window shell on every keystroke.
    pub(super) fn report_dirty_if_changed(&mut self, cx: &mut Context<Self>) {
        let dirty = self.model.has_unsaved_draft();
        if dirty == self.last_reported_dirty {
            return;
        }
        self.last_reported_dirty = dirty;
        if let Some(workbench) = self.workbench.upgrade() {
            workbench.update(cx, |_workbench, cx| cx.notify());
        }
    }
}

impl Focusable for ConflictDiffTabView {
    /// The tab root focus handle, focused by the Workbench when switching tabs; actual text input can click into the result editor.
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for ConflictDiffTabView {
    /// Cleans up this window's registry entry on drop, so a closed tab no longer receives stale marks or occupies weak-reference slots.
    fn drop(&mut self) {
        let window_id = self.window_id;
        let document_id = self.model.request().document_id;
        CONFLICT_DIFF_TABS.with(|tabs| {
            let mut tabs = tabs.borrow_mut();
            tabs.retain(|(_, entry)| {
                entry.view.upgrade().is_some()
                    && !(entry.window_id == window_id && entry.document_id == document_id)
            });
        });
    }
}

/// `PaneItemHandle` wrapper: exposes only the tool-tab contract and takes no part in shared-document lease/session/path routing.
pub(super) struct ConflictDiffPaneItem {
    pub(super) item_id: PaneItemId,
    pub(super) view: Entity<ConflictDiffTabView>,
}
