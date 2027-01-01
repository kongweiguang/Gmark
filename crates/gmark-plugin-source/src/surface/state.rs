// @author kongweiguang

//! Surface state queries, detach guards, and accessibility.

use std::path::PathBuf;

use gmark_document_core::{DocumentBackendKind, DocumentCapabilities, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_paged_document::SearchMatch;
use gmark_plugin_sdk::{DetachGuard, DocumentCommand, DocumentEditBlock};
use gmark_source_tools::SourceLanguage;
use gmark_ui::accessibility::{
    AccessibilityFold, AccessibilityFoldTarget, AccessibilityMode, PaneAccessibilityAction,
    PaneAccessibilitySnapshot,
};
use gmark_ui::text::SourceLine;
use gpui::{App, Context, Entity, SharedString, Window};

use crate::folding::FoldProjectionIndex;
use crate::i18n;
use crate::shared_doc::SharedSourceDocument;

use super::SourceSurfaceView;
pub(super) use super::state_hover::ActiveSymbolHover;

/// Maximum byte span returned by [`SourceSurfaceView::selected_text_snapshot`].
const MAX_SELECTED_SNAPSHOT_BYTES: u64 = 16 * 1024 * 1024;

impl SourceSurfaceView {
    /// Returns the shared document handle wrapper (for Split embedding and tests).
    #[must_use]
    pub fn document(&self) -> &SharedSourceDocument {
        &self.document
    }

    /// Returns the shared `DocumentId` if locked cleanly.
    #[must_use]
    pub fn shared_document_id(&self) -> Option<DocumentId> {
        self.document.document_id()
    }

    /// Returns the bound file path, if any.
    #[must_use]
    pub fn file_path(&self) -> Option<PathBuf> {
        self.file_path.clone()
    }

    /// Returns the format identifier for this surface.
    #[must_use]
    pub fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }

    /// Returns the active detected or manually selected source language.
    #[must_use]
    pub const fn source_language(&self) -> SourceLanguage {
        self.source_language
    }

    /// Returns whether the user explicitly overrode path/format language detection.
    #[must_use]
    pub const fn source_language_manually_set(&self) -> bool {
        self.source_language_manual
    }

    /// Returns whether logical lines are currently rendered with soft wrap.
    #[must_use]
    pub fn soft_wrap_enabled(&self) -> bool {
        self.soft_wrap && !self.is_paged()
    }

    /// Returns the explicit per-tab soft-wrap override, or `None` when following global settings.
    #[must_use]
    pub const fn soft_wrap_manual_override(&self) -> Option<bool> {
        if self.soft_wrap_manual {
            Some(self.soft_wrap)
        } else {
            None
        }
    }

    /// Returns the number of currently mounted logical row entities.
    #[must_use]
    pub fn mounted_row_count(&self) -> usize {
        self.row_lines.len()
    }

    /// Returns cached sticky-scope headers from the latest fold refresh.
    #[must_use]
    pub fn scope_headers(&self) -> &[gmark_source_tools::ScopeHeader] {
        &self.scope_headers
    }

    /// Returns the rendered height in logical pixels of the active Sticky Scroll overlay.
    #[must_use]
    pub const fn sticky_overlay_height_px(&self) -> f32 {
        self.sticky_overlay_height_px
    }

    /// Marks soft-wrap measurements stale and resets stale scope headers after non-local edits
    /// (Undo/Redo, Replace All, Format, Reload, or shared-document sync).
    pub(super) fn mark_wrapped_full_remeasure_and_invalidate_scopes(&mut self) {
        self.scrollbars.wrapped_dirty.mark_full_remeasure();
        let line_count = self.line_count();
        self.scope_headers.retain(|h| h.start_line < line_count);
        for header in &mut self.scope_headers {
            header.end_line = header.end_line.min(line_count.saturating_sub(1));
        }
        self.rebuild_scope_index();
        self.fold_snapshot_revision = None;
    }

    /// Returns the live syntax-highlight spans resolved for a sticky header row, populating the
    /// revision-keyed sticky cache if needed (useful for verifying scrolled-past row coloring).
    pub fn sticky_header_highlight(
        &mut self,
        line: usize,
    ) -> Option<std::sync::Arc<gmark_ui::code_highlight::CodeHighlightResult>> {
        let win = crate::window::read_bounded_line_window(
            &self.document,
            line as u64,
            self.source_window_start,
        )
        .ok()
        .flatten()?;
        self.resolve_sticky_line_highlight(line, &std::sync::Arc::new(win))
    }

    /// Returns the number of entries currently cached in `sticky_highlights`.
    #[must_use]
    pub fn sticky_highlight_cache_len(&self) -> usize {
        self.sticky_highlights.len()
    }

    /// Returns the display title derived from the file name or `"Untitled.<ext>"` matching Markdown parity.
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| {
                SharedString::from(format!(
                    "Untitled.{}",
                    default_extension_for_format(&self.format_id)
                ))
            })
    }

    /// Returns the localized display title derived from the file name or locale-aware `"Untitled.<ext>"`.
    ///
    /// Keep the file extension consistent with `MarkdownView::localized_title`. This ensures that multiple unnamed files in different formats, such as CSV and TSV, can be recognized easily when displayed on the same screen.
    #[must_use]
    pub fn localized_title(&self, cx: &App) -> SharedString {
        self.file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| {
                SharedString::from(format!(
                    "{}.{}",
                    i18n::untitled_title(cx),
                    default_extension_for_format(&self.format_id)
                ))
            })
    }

    /// Returns `true` when the shared document has unsaved edits.
    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.document.is_dirty()
    }

    /// Returns current text encoding.
    #[must_use]
    pub fn encoding(&self) -> TextEncoding {
        self.document.encoding()
    }

    /// Returns active backend kind (`Resident` or `Paged`).
    #[must_use]
    pub fn backend_kind(&self) -> DocumentBackendKind {
        self.document.backend_kind()
    }

    /// Returns `true` when backed by the Paged (>16 MiB) disk-backed piece store.
    #[must_use]
    pub fn is_paged(&self) -> bool {
        self.backend_kind() == DocumentBackendKind::Paged
    }

    /// Returns `true` when embedded inside a split host (e.g. `gmark-plugin-structured`).
    #[must_use]
    pub const fn is_embedded_in_split(&self) -> bool {
        self.embedded_in_split
    }

    /// Returns `true` when edits are blocked (explicit read-only/preview, non-UTF-8 gate, or reloading).
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.explicit_read_only || self.encoding_read_only_locked || self.reloading
    }

    /// It returns the exact reason why diff merge must be refused for this view. Code lock is
    /// prioritized over regular read-only modes. The shell prompts users to confirm the coding
    /// strategy first. Saving/overloading operations are also distinguished from IME operations.
    #[must_use]
    pub fn edit_block(&self, cx: &App) -> Option<DocumentEditBlock> {
        if self.encoding_read_only_locked {
            return Some(DocumentEditBlock::EncodingLocked);
        }
        if self.reloading {
            return Some(DocumentEditBlock::Reloading);
        }
        if self.explicit_read_only {
            return Some(DocumentEditBlock::ReadOnly);
        }
        if self.saving || self.document.save_blocked_reason().is_some() {
            // Keep consistent with the gate that will be restored in Markdown: When there are Live
            // inputs in shared documents that have not been backed up, reuse the Saving function to
            // avoid merging/covering differences, thereby preventing the gate from being
            // overwritten by bypassing the controller. Do not modify the text or the disk.
            return Some(DocumentEditBlock::Saving);
        }
        if self.has_active_ime_composition(cx) {
            return Some(DocumentEditBlock::ActiveIme);
        }
        None
    }

    /// Toggles explicit read-only mode (for Preview or read-only large files) while preserving
    /// selection, double-click word selection, cross-line drag, select-all, and copy.
    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if self.explicit_read_only == read_only {
            return;
        }
        self.explicit_read_only = read_only;
        let effective = self.is_read_only();
        for entity in self.row_lines.values() {
            entity.update(cx, |source_line, _| {
                source_line.set_read_only(effective);
            });
        }
        cx.notify();
    }

    /// Returns `true` when an external disk conflict awaits resolution.
    #[must_use]
    pub fn has_external_conflict(&self) -> bool {
        self.has_external_conflict
    }

    /// Return to the currently unconflicted conservative categories, for use in the status bar/prompts, to distinguish between external deletion, overlap, etc., from saved gate controls.
    #[must_use]
    pub fn external_conflict_reason(
        &self,
    ) -> Option<gmark_document_runtime::ExternalConflictReason> {
        self.external_conflict_reason
    }

    /// Marks external conflict state (used by file watchers and tests).
    pub fn set_external_conflict(&mut self, conflict: bool, cx: &mut Context<Self>) {
        self.has_external_conflict = conflict;
        self.external_conflict_reason =
            conflict.then_some(gmark_document_runtime::ExternalConflictReason::DiskChanged);
        cx.notify();
    }

    /// Set the silent watch for conflict classification (used for shared event polling and sibling view replication status).
    pub fn set_external_conflict_reason(
        &mut self,
        reason: Option<gmark_document_runtime::ExternalConflictReason>,
    ) {
        self.has_external_conflict = reason.is_some();
        self.external_conflict_reason = reason;
    }

    /// Sets in-flight saving state (guarding `can_detach`).
    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        cx.notify();
    }

    /// Sets in-flight reloading state (guarding `can_detach`).
    pub fn set_reloading(&mut self, reloading: bool, cx: &mut Context<Self>) {
        self.reloading = reloading;
        cx.notify();
    }

    /// Returns `true` when any mounted `SourceLine` or bar `TextInput` has active IME composition.
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        if self.search_input.read(cx).has_ime_composition()
            || self.replace_input.read(cx).has_ime_composition()
            || self.go_to_input.read(cx).has_ime_composition()
        {
            return true;
        }
        self.row_lines
            .values()
            .any(|line| line.read(cx).has_ime_composition())
    }

    /// Evaluates the strict detach guard (`Saving`/pending recovery, `Reloading`, `ActiveIme`, `Allowed`).
    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        if self.saving || self.document.save_blocked_reason().is_some() {
            // The shared document needs to be restored. It cannot be closed/disolated until the cleanup is completed. This is consistent with the "close gate" function in Markdown.
            return DetachGuard::Saving;
        }
        if self.reloading {
            return DetachGuard::Reloading;
        }
        if self.has_active_ime_composition(cx) {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// Computes live capabilities reflecting read-only encoding gate, backend, and language.
    #[must_use]
    pub fn capabilities(&self) -> DocumentCapabilities {
        let mut caps = DocumentCapabilities::source_text();
        let paged = self.is_paged();
        caps.supports_folding =
            !paged && self.folding_enabled && self.source_language.supports_folding();
        caps.supports_formatting = !paged
            && !self.encoding_read_only_locked
            && matches!(
                self.source_language,
                SourceLanguage::Json | SourceLanguage::JsonLines
            );
        if self.explicit_read_only || self.encoding_read_only_locked {
            caps.editable = false;
            caps.replaceable = false;
            caps.read_only_forced = true;
        }
        caps
    }

    /// Returns current logical line count (at least 1).
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.document.line_count().min(usize::MAX as u64) as usize
    }

    /// Returns the currently active zero-based logical line index.
    #[must_use]
    pub const fn active_line(&self) -> usize {
        self.active_line
    }

    /// Returns the mounted `Entity<SourceLine>` for logical `line`, if materialized.
    #[must_use]
    pub fn mounted_line(&self, line: usize) -> Option<Entity<SourceLine>> {
        self.row_lines.get(&line).cloned()
    }

    /// Returns whether the Find bar is visible.
    #[must_use]
    pub const fn is_find_visible(&self) -> bool {
        self.search_visible
    }

    /// Returns whether the Replace row is visible.
    #[must_use]
    pub const fn is_replace_visible(&self) -> bool {
        self.replace_visible
    }

    /// Returns whether the Go-To-Line / Go-To-Byte bar is visible.
    #[must_use]
    pub const fn is_go_to_line_visible(&self) -> bool {
        self.go_to_visible
    }

    /// Returns current search matches.
    #[must_use]
    pub fn search_results(&self) -> &[SearchMatch] {
        &self.search_results
    }

    /// Returns the active search match index.
    #[must_use]
    pub const fn search_selected(&self) -> usize {
        self.search_selected
    }

    /// Returns the fold projection index for inspection and tests.
    #[must_use]
    pub fn fold_projection(&self) -> &FoldProjectionIndex {
        &self.fold_projection
    }

    /// Returns the monotonic syntax-highlight generation counter (for convergence tests).
    #[must_use]
    pub const fn highlight_generation(&self) -> u64 {
        self.highlight.generation
    }

    /// Returns last error message, if any.
    #[must_use]
    pub fn error_message(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// Returns 1-based `(line, column)` of the active caret in the shared document.
    #[must_use]
    pub fn cursor_line_and_column(&self) -> (usize, usize) {
        let head = self.document.selection().head.byte_offset;
        let line_u64 = self.document.line_for_offset(head).unwrap_or(0);
        let col = self
            .document
            .line_range(line_u64)
            .map(|range| head.saturating_sub(range.start))
            .unwrap_or(0);
        (
            line_u64.saturating_add(1).min(usize::MAX as u64) as usize,
            col.saturating_add(1).min(usize::MAX as u64) as usize,
        )
    }

    /// Returns whether a navigable identifier currently owns the modifier-hover underline.
    #[must_use]
    pub fn has_active_symbol_hover(&self) -> bool {
        self.symbol_hover.is_some()
    }

    /// Returns the logical row receiving the transient programmatic-jump highlight.
    #[must_use]
    pub const fn jump_flash_line(&self) -> Option<usize> {
        self.jump_flash_line
    }

    /// Returns the generation guarding the current jump-highlight timer.
    #[must_use]
    pub const fn jump_flash_generation(&self) -> u64 {
        self.jump_flash_generation
    }

    /// Returns current horizontal pixel scroll offset for unwrapped long lines.
    #[must_use]
    pub const fn horizontal_scroll_px(&self) -> f32 {
        self.horizontal_scroll_px
    }

    /// Sets the horizontal pixel scroll offset clamped to non-negative finite values.
    pub fn set_horizontal_scroll_px(&mut self, offset: f32, cx: &mut Context<Self>) {
        let clamped = if offset.is_finite() {
            offset.max(0.0)
        } else {
            0.0
        };
        if (self.horizontal_scroll_px - clamped).abs() > 0.25 {
            self.horizontal_scroll_px = clamped;
            self.handle_viewport_scroll(cx);
            cx.notify();
        }
    }

    /// Returns the measured/estimated maximum content line width in logical pixels.
    #[must_use]
    pub const fn max_content_width_px(&self) -> f32 {
        self.max_content_width_px
    }

    /// Returns the currently selected text snapshot for `ExportSelection`, or `None` when empty.
    #[must_use]
    pub fn selected_text_snapshot(&self, _cx: &App) -> Option<String> {
        let range = self.document.selection().range();
        self.read_bounded_selection_text(range, MAX_SELECTED_SNAPSHOT_BYTES)
    }

    /// Generates a bounded platform-independent accessibility snapshot.
    #[must_use]
    pub fn accessibility_snapshot(&self, _cx: &App) -> PaneAccessibilitySnapshot {
        let (line, col) = self.cursor_line_and_column();
        let mut lines = Vec::new();
        let start = self.last_visible_lines.start;
        let end = self
            .last_visible_lines
            .end
            .max(start.saturating_add(1))
            .min(self.line_count());
        for row_idx in start..end {
            if let Some(window) = self.row_cache.get(&row_idx) {
                lines.push((row_idx as u64, window.text.to_string()));
            }
        }
        let folds = self
            .fold_projection
            .regions()
            .iter()
            .map(|region| AccessibilityFold {
                start_line: region.start_line as u64,
                end_line: region.end_line as u64,
                collapsed: self.fold_projection.is_collapsed(region.id),
                target: Some(AccessibilityFoldTarget::SourceLine),
            })
            .collect();
        PaneAccessibilitySnapshot {
            title: self.title().to_string(),
            mode: AccessibilityMode::Source,
            dirty: self.is_dirty(),
            status: self
                .status_message
                .as_ref()
                .map(|s| s.to_string())
                .unwrap_or_default(),
            error: self.error.as_ref().map(|e| e.to_string()),
            busy: self.saving || self.reloading || self.format_running || self.search_running,
            search_visible: self.search_visible,
            navigation_visible: self.go_to_visible,
            caret: Some((line.saturating_sub(1) as u64, col.saturating_sub(1))),
            lines,
            folds,
            math: None,
        }
        .bounded()
    }

    /// Routes semantic accessibility actions to this source surface.
    pub fn dispatch_accessibility_action(
        &mut self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            PaneAccessibilityAction::ActivateFind => {
                self.open_find(window, cx);
                true
            }
            PaneAccessibilityAction::ActivateGoToLine => {
                self.open_go_to_line(window, cx);
                true
            }
            PaneAccessibilityAction::ActivateSave => {
                let _ = self.dispatch_document_command(DocumentCommand::Save, window, cx);
                true
            }
            PaneAccessibilityAction::ToggleFold { source_line, .. } => {
                self.toggle_fold_at_line(source_line, cx);
                true
            }
            _ => false,
        }
    }
}

/// Return the file extension corresponding to the unnamed document. This should be consistent with `Workbench::default_filename_for_format`.
fn default_extension_for_format(format_id: &FormatId) -> &'static str {
    match format_id.as_str() {
        "markdown" => "md",
        "typst" => "typ",
        "json" => "json",
        "json_lines" | "jsonl" => "jsonl",
        "csv" => "csv",
        "tsv" => "tsv",
        "svg" => "svg",
        _ => "txt",
    }
}
