// @author kongweiguang

//! `MarkdownView` read-only state queries, detach gating, and shell contributions (status bar/outline).

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use gmark_document_core::{
    DocumentCapabilities, FormatId, SourceAnchor, SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentId, ExternalConflictReason};
use gmark_plugin_sdk::{
    DetachGuard, DocumentEditBlock, OutlineContribution, StatusBarContribution,
};
use gpui::{App, Context, EntityId, SharedString};

use crate::find_replace::MarkdownFindState;
use crate::link_completion::WorkspaceLinkCompletionState;
use crate::table::TableCellRectangle;
use crate::tree::DocumentTree;

use super::mode::{MarkdownNavigationEntry, clamp_split_ratio};
use super::shared_doc::{SharedMarkdownDocument, markdown_encoding_label};
use super::{CrossBlockSelection, MarkdownView, MarkdownViewEvent, MarkdownViewMode};

impl MarkdownView {
    /// Return the underlying shared-document lease handle (for test and integration verification).
    #[must_use]
    pub fn document(&self) -> &SharedMarkdownDocument {
        &self.document
    }

    /// Return the current shared document identity.
    #[must_use]
    pub fn shared_document_id(&self) -> Option<DocumentId> {
        self.document.document_id()
    }

    /// Return the currently bound disk file path (`None` for unnamed documents).
    #[must_use]
    pub fn file_path(&self) -> Option<PathBuf> {
        self.file_path.clone()
    }

    /// Return the current document display title.
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| SharedString::from("Untitled.md"))
    }

    /// Return the document display title localized to the current UI language (unnamed documents follow the Chinese/English switch).
    #[must_use]
    pub fn localized_title(&self, cx: &App) -> SharedString {
        if let Some(name) = self
            .file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
        {
            return name;
        }
        SharedString::from(crate::i18n::markdown_strings(cx).untitled_document)
    }

    /// Whether there are unsaved changes.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty()
    }

    /// Return the current document encoding.
    #[must_use]
    pub fn encoding(&self) -> TextEncoding {
        self.document.encoding()
    }

    /// Return this pane's private Markdown view mode (never shared with sibling panes).
    #[must_use]
    pub const fn view_mode(&self) -> MarkdownViewMode {
        self.view_mode
    }

    /// After cross-plugin in-place replacement, cancel the undo debounce task, mark the view as replaced, and return the embedded source lease.
    ///
    /// Avoids inflated `lease_count` during GPUI's deferred `Drop` while preventing the eventual real reclaim from falsely triggering the close recovery barrier.
    pub fn release_replaced_lease(&mut self, cx: &mut Context<Self>) {
        self.recovery_debounce_task = None;
        self.document.mark_replaced();
        let source = self.source_surface.clone();
        source.update(cx, |view, _| view.release_replaced_lease());
    }

    /// Before switching modes, end rendered-column and table gestures, avoiding missed mouse releases after unload and reuse of frozen scroll ranges.
    pub fn set_view_mode(&mut self, mode: MarkdownViewMode, cx: &mut Context<Self>) {
        if self.view_mode == mode || self.has_pending_recovery_input() {
            return;
        }
        if self.view_mode == MarkdownViewMode::Split && mode != MarkdownViewMode::Split {
            self.split_host.update(cx, |host, cx| {
                host.cancel_drag(cx);
            });
        }
        self.end_rendered_scrollbar_drag();
        self.before_reading_mode_change(cx);
        for entry in self.tree.visible_blocks() {
            entry.entity.update(cx, |block, cx| {
                block.finish_table_column_resize(cx);
            });
        }
        self.view_mode = mode;
        self.rendered_plan_dirty = true;
        // After the mode switch, the reading anchor / legacy pixel restore takes over positioning; the pre-switch table reveal target must not scroll backwards in the new layout.
        self.pending_table_cell_reveal = None;
        self.cancel_pending_sticky_header_jump();
        self.cancel_pending_table_navigation_verify();
        self.table_frame_state.borrow_mut().clear();
        self.active_sticky_table
            .set(super::sticky_table_header::ActiveStickyTableState::default());
        if mode.is_read_only_projection() {
            self.find_state.replace_visible = false;
        }
        if mode.shows_source() {
            self.sync_source_surface_from_shared(cx);
            if self.find_state.visible {
                self.sync_source_surface_search_highlights(cx);
            }
        }
        if mode == MarkdownViewMode::Source {
            self.clear_cross_block_selection(cx);
        }
        let read_only = self.is_editing_blocked();
        self.set_all_blocks_read_only(read_only, cx);
        self.sync_live_cursor_and_selection(cx);
        self.sync_spellcheck_state(cx);
        self.after_reading_mode_change(mode, cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ViewModeChanged(mode));
        cx.notify();
    }

    /// Return the source/preview column split ratio in Split mode.
    #[must_use]
    pub const fn split_ratio(&self) -> f32 {
        self.split_ratio
    }

    /// Update this pane's independent Split ratio and sync the embedded `SplitViewHost`.
    pub fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        let clamped = clamp_split_ratio(ratio);
        self.split_host
            .update(cx, |host, cx| host.set_ratio(clamped, cx));
        if (self.split_ratio - clamped).abs() < f32::EPSILON {
            return;
        }
        self.split_ratio = clamped;
        cx.notify();
    }

    /// Whether writes are currently forbidden due to non-UTF-8 encoding lock or an in-progress reload.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.encoding_read_only_locked || self.reloading
    }

    /// Whether this view currently forbids all content modification (including non-UTF-8 lock, in-progress disk reload, and `Preview` read-only mode).
    #[must_use]
    pub fn is_editing_blocked(&self) -> bool {
        self.is_read_only() || self.view_mode.is_read_only_projection()
    }

    /// Return the precise gating reason for rejecting before a diff merge, prioritizing encoding lock over ordinary read-only projection.
    #[must_use]
    pub fn edit_block(&self, cx: &App) -> Option<DocumentEditBlock> {
        if self.encoding_read_only_locked {
            return Some(DocumentEditBlock::EncodingLocked);
        }
        if self.reloading {
            return Some(DocumentEditBlock::Reloading);
        }
        if self.view_mode.is_read_only_projection() {
            return Some(DocumentEditBlock::ReadOnly);
        }
        if self.saving {
            return Some(DocumentEditBlock::Saving);
        }
        if self.has_pending_recovery_input() || self.document.has_pending_recovery_input() {
            // Consistent with can_detach: the SDK has no dedicated recovery variant yet, so reuse Saving to prevent
            // diff merges/overwrites from bypassing the persistence gate while pending-recovery input is not yet backed up.
            return Some(DocumentEditBlock::Saving);
        }
        if self.has_active_ime_composition(cx) {
            return Some(DocumentEditBlock::ActiveIme);
        }
        None
    }

    /// Whether the view is in the non-UTF-8 read-only gate-locked state.
    #[must_use]
    pub const fn is_encoding_read_only_locked(&self) -> bool {
        self.encoding_read_only_locked
    }

    /// Whether there is an unresolved external disk conflict.
    #[must_use]
    pub const fn has_external_conflict(&self) -> bool {
        self.has_external_conflict
    }

    /// Return the conservative classification of the current unresolved conflict, letting the status bar/prompts and save gate distinguish external deletion, overlap, etc.
    #[must_use]
    pub const fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.external_conflict_reason
    }

    /// Mark the external disk-conflict state (called by file watching and regression tests).
    pub fn set_external_conflict(&mut self, conflict: bool, cx: &mut Context<Self>) {
        self.has_external_conflict = conflict;
        self.external_conflict_reason = conflict.then_some(ExternalConflictReason::DiskChanged);
        cx.notify();
    }

    /// Mark the in-progress save state (drives `can_detach` protection).
    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        cx.notify();
    }

    /// Mark the in-progress disk reload state (drives `can_detach` protection).
    pub fn set_reloading(&mut self, reloading: bool, cx: &mut Context<Self>) {
        self.reloading = reloading;
        cx.notify();
    }

    /// Return the current read-only document block tree reference.
    #[must_use]
    pub fn tree(&self) -> &DocumentTree {
        &self.tree
    }

    /// Return the rendered column (Live / Preview / Split right side) scroll handle, letting tests and peripheral diagnostics verify real viewport scrolling.
    #[must_use]
    pub fn rendered_scroll_handle(&self) -> &gpui::ScrollHandle {
        &self.rendered_scroll_handle
    }

    /// Return the current find-and-replace state machine reference.
    #[must_use]
    pub fn find_state(&self) -> &MarkdownFindState {
        &self.find_state
    }

    /// Return the active link-completion session state (if any).
    #[must_use]
    pub fn link_completion(&self) -> Option<&WorkspaceLinkCompletionState> {
        self.link_completion.as_ref()
    }

    /// Return the current active block ID.
    #[must_use]
    pub const fn active_block_id(&self) -> Option<EntityId> {
        self.active_block_id
    }

    /// Set the current active block ID (for accessibility and test positioning).
    pub fn set_active_block_id(&mut self, id: Option<EntityId>, cx: &mut Context<Self>) {
        self.active_block_id = id;
        self.sync_live_cursor_and_selection(cx);
        self.request_typewriter_scroll();
        self.bump_accessibility_revision();
        cx.notify();
    }

    /// Return the backward navigation history stack.
    #[must_use]
    pub fn back_history(&self) -> &[MarkdownNavigationEntry] {
        &self.back_history
    }

    /// Return the forward navigation history stack.
    #[must_use]
    pub fn forward_history(&self) -> &[MarkdownNavigationEntry] {
        &self.forward_history
    }

    /// Return the accessibility revision (monotonically increasing on mode, folding, or content changes).
    #[must_use]
    pub const fn accessibility_revision(&self) -> u64 {
        self.accessibility_revision
    }

    /// Whether the Go-To-Line floating bar is open.
    #[must_use]
    pub const fn is_go_to_line_visible(&self) -> bool {
        self.go_to_visible
    }

    /// Return the current cross-block selection snapshot (if any).
    #[must_use]
    pub fn cross_block_selection(&self) -> Option<&CrossBlockSelection> {
        self.cross_block_selection.as_ref()
    }

    /// Set or clear the current cross-block selection, syncing the stable UUID mirror and projecting visual highlights onto visible blocks.
    pub fn set_cross_block_selection(
        &mut self,
        selection: Option<CrossBlockSelection>,
        cx: &mut Context<Self>,
    ) {
        self.cross_block_selection = selection;
        self.sync_stable_cross_block_selection(cx);
        self.sync_cross_block_selection_projection(cx);
        self.sync_live_cursor_and_selection(cx);
        cx.notify();
    }

    /// Return the current active table cell rectangle selection (if any).
    #[must_use]
    pub fn table_selection(&self) -> Option<(EntityId, &TableCellRectangle)> {
        self.table_selection
            .as_ref()
            .map(|(entity_id, rect)| (*entity_id, rect))
    }

    /// Update the current table cell rectangle selection.
    pub fn set_table_selection(
        &mut self,
        selection: Option<(EntityId, TableCellRectangle)>,
        cx: &mut Context<Self>,
    ) {
        self.table_selection = selection;
        cx.notify();
    }

    /// Return the currently configured recovery directory (if any).
    #[must_use]
    pub fn recovery_dir(&self) -> Option<&Path> {
        self.recovery_dir.as_deref()
    }

    /// Set the recovery directory a candidate view takes over after passing identity validation; avoids starting/configuring recovery threads early during candidate construction.
    pub(crate) fn set_recovery_dir(&mut self, recovery_dir: Option<PathBuf>) {
        self.recovery_dir = recovery_dir;
    }

    /// Return this view's authoritative source byte selection, used to preserve cursor and selection losslessly across cross-plugin format switches.
    ///
    /// `Source`/`Split` prefer reading the embedded `SourceSurfaceView`; other modes read the shared selection synced by Live mapping.
    #[must_use]
    pub fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        if self.view_mode.shows_source() {
            return self
                .source_surface
                .read(cx)
                .current_source_selection()
                .or_else(|| Some(self.document.selection()));
        }
        Some(self.document.selection())
    }

    /// Restore the source byte selection after a cross-plugin switch or lease takeover, syncing it to the shared controller and the embedded source surface.
    pub fn restore_source_selection(&mut self, selection: SourceSelection, cx: &mut Context<Self>) {
        let doc_len = self.document.len();
        let anchor_offset = selection.anchor.byte_offset.min(doc_len);
        let head_offset = selection.head.byte_offset.min(doc_len);
        let clamped = SourceSelection {
            anchor: SourceAnchor::new(anchor_offset, selection.anchor.affinity),
            head: SourceAnchor::new(head_offset, selection.head.affinity),
        };
        let _ = self.document.set_selection(clamped);
        self.active_source_line = self
            .document
            .line_for_offset(clamped.head.byte_offset)
            .unwrap_or(0) as usize;
        self.source_surface.update(cx, |source, cx| {
            source.restore_source_selection(clamped, cx);
        });
        cx.notify();
    }

    /// Cancel the pending debounced snapshot only after the recovery rebind succeeds, ensuring failed rebinds still have the existing timer as fallback for unpersisted edits.
    pub fn commit_recovery_format_rebind(
        &mut self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &App,
    ) -> Result<()> {
        let recovery = self.document.recovery_state();
        if recovery.is_discarded() {
            bail!("markdown recovery session is discarded");
        }
        if self.recovery_dir.is_none() && !recovery.has_active_worker() {
            return Ok(());
        }
        let snapshot = recovery.capture_controller_snapshot(self.file_path.as_deref())?;
        if snapshot.source_format.is_none() {
            bail!("format rebind requires a resident document backend");
        }
        let selection = self.current_source_selection(cx).unwrap_or_default();
        let dirty = self.document.is_dirty();
        recovery.rebind_format(
            self.recovery_dir.as_deref(),
            self.file_path.as_deref(),
            format_id.as_str(),
            source_language,
            snapshot,
            selection,
            Some(selection.anchor.affinity),
            Some(selection.head.affinity),
            view_mode,
            dirty,
        )?;
        self.recovery_debounce_task = None;
        Ok(())
    }

    /// Whether a crash-recovered document not yet bound to a disk path must go through the Save-As path.
    #[must_use]
    pub fn is_recovery_forced_save_as(&self) -> bool {
        self.is_recovered_from_crash() && self.file_path.is_none()
    }

    /// Check whether any visible `Block`, embedded `SourceSurfaceView`, or find/replace/jump `TextInput` has an active IME composition.
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        if self.find_state.has_active_ime(cx) || self.go_to_input.read(cx).has_ime_composition() {
            return true;
        }
        if self.source_surface.read(cx).has_active_ime_composition(cx) {
            return true;
        }
        if self
            .table_cells
            .values()
            .any(|binding| binding.cell.read(cx).has_ime_composition())
        {
            return true;
        }
        self.tree
            .visible_blocks()
            .iter()
            .any(|visible| visible.entity.read(cx).has_ime_composition())
    }

    /// Evaluate the unload-prevention gate: intercept `saving || reloading || active_ime`.
    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        if self.saving {
            return DetachGuard::Saving;
        }
        if self.reloading {
            return DetachGuard::Reloading;
        }
        if self.has_pending_recovery_input() {
            // The SDK has no dedicated recovery variant yet; reuse Saving to block all close/move/auto-save entries —
            // the concrete reason is shown by the view-top recovery bar and pending_recovery_error.
            return DetachGuard::Saving;
        }
        if self.has_active_ime_composition(cx) {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// Compute real usable document capabilities from the current view mode and non-UTF-8 read-only gate (consumed by command palette/menus, root-fixing BUG-06).
    #[must_use]
    pub fn capabilities(&self) -> DocumentCapabilities {
        let mut caps = DocumentCapabilities::markdown();
        if self.encoding_read_only_locked {
            caps.editable = false;
            caps.replaceable = false;
            caps.read_only_forced = true;
        } else if self.view_mode.is_read_only_projection() {
            caps.editable = false;
            caps.replaceable = false;
        }
        caps
    }

    /// Return the cursor's 1-based `(line, column)` (Live / Split render area follows the active block; other modes compute by grapheme column from the shared selection).
    #[must_use]
    pub fn cursor_line_and_column(&self) -> (usize, usize) {
        if matches!(
            self.view_mode,
            MarkdownViewMode::Live | MarkdownViewMode::Split
        ) && let Some(pos) = self.live_cursor_position
        {
            return pos;
        }
        self.source_cursor_line_and_column()
    }

    /// Produce the bottom status-bar contribution (shared-document state only lives in the bottom status bar — no persistent strip between tab and body).
    #[must_use]
    pub fn status_bar_contribution(&self) -> StatusBarContribution {
        let (cursor_line, cursor_column) = if self.view_mode == MarkdownViewMode::Preview {
            (None, None)
        } else {
            let (line, column) = self.cursor_line_and_column();
            (Some(line), Some(column))
        };
        let selection_chars = if self.view_mode == MarkdownViewMode::Source {
            self.source_selection_character_count()
        } else {
            self.live_selection_chars
                .or_else(|| self.source_selection_character_count())
        };
        let word_count = self.derived_character_count();
        // The `Workbench` status bar's left side already shows the localized "shared document · N views", so the right side no longer repeats the English `Shared (N)`.
        let custom_segments = Vec::new();
        StatusBarContribution {
            mode_label: Some(SharedString::from(self.view_mode.status_label())),
            cursor_line,
            cursor_column,
            selection_chars,
            encoding_label: Some(SharedString::from(markdown_encoding_label(
                &self.document.encoding(),
            ))),
            line_ending_label: Some(SharedString::from(self.document.line_ending_label())),
            word_count: Some(word_count),
            language_label: Some(SharedString::from("Markdown")),
            read_only: self.is_rendered_read_only(),
            custom_segments,
            ..StatusBarContribution::default()
        }
    }

    /// Produce the status-bar contribution localized to the current UI language (the four mode names are strictly unified as `Live`/`Source`/`Split`/`Preview` and their localized equivalents).
    /// Only expose soft-wrap state and toggling in modes containing a source editing column (`Source`/`Split`), avoiding misleading users in pure render views.
    #[must_use]
    pub fn status_bar_contribution_for_app(&self, cx: &App) -> StatusBarContribution {
        let mut contribution = self.status_bar_contribution();
        contribution.mode_label = Some(SharedString::from(self.view_mode.localized_label(cx)));
        if self.view_mode.shows_source() {
            let source = self.source_surface.read(cx);
            contribution.soft_wrap = Some(source.soft_wrap_enabled());
            contribution.can_toggle_soft_wrap = !source.is_paged();
        }
        contribution
    }

    /// Whether focus mode is enabled.
    #[must_use]
    pub const fn is_focus_mode(&self) -> bool {
        self.focus_mode
    }

    /// Whether typewriter mode is enabled.
    #[must_use]
    pub const fn is_typewriter_mode(&self) -> bool {
        self.typewriter_mode
    }

    /// Produce the current contribution from the cached outline projection; unchanged headings no longer trigger full-document line scans or whole-tree walks.
    #[must_use]
    pub fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.derived_outline_contribution(cx)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/view/state.rs"]
mod tests;
