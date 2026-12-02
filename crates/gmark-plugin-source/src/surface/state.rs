// @author kongweiguang

//! Read-only state queries, detach guards, session serialization, accessibility, and command routing.

use std::path::PathBuf;

use gmark_config::{WorkspaceSessionPaneViewState, WorkspaceSessionSelection};
use gmark_document_core::{DocumentBackendKind, DocumentCapabilities, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_paged_document::SearchMatch;
use gmark_source_tools::SourceLanguage;
use gmark_ui::accessibility::{
    AccessibilityFold, AccessibilityFoldTarget, AccessibilityMode, PaneAccessibilityAction,
    PaneAccessibilitySnapshot,
};
use gmark_ui::text::SourceLine;
use gmark_plugin_sdk::{DetachGuard, DocumentCommand, StatusBarContribution};
use gpui::{App, Context, Entity, SharedString, Window, point, px};

use crate::folding::FoldProjectionIndex;
use crate::i18n;
use crate::shared_doc::SharedSourceDocument;
use crate::window::text_encoding_label;

use super::SourceSurfaceView;

/// Maximum byte span read synchronously to compute exact UTF-8 character count for the status bar.
const MAX_SELECTION_CHAR_COUNT_BYTES: u64 = 256 * 1024;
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

    /// Returns the display title derived from the file name or `"Untitled"`.
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| SharedString::from("Untitled"))
    }

    /// Returns the localized display title derived from the file name or locale-aware untitled label.
    #[must_use]
    pub fn localized_title(&self, cx: &App) -> SharedString {
        self.file_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| SharedString::from(name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| i18n::untitled_title(cx))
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

    /// Returns `true` when edits are blocked (e.g., non-UTF-8 read-only gate or reloading).
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.encoding_read_only_locked || self.reloading
    }

    /// Returns `true` when an external disk conflict awaits resolution.
    #[must_use]
    pub fn has_external_conflict(&self) -> bool {
        self.has_external_conflict
    }

    /// Marks external conflict state (used by file watchers and tests).
    pub fn set_external_conflict(&mut self, conflict: bool, cx: &mut Context<Self>) {
        self.has_external_conflict = conflict;
        cx.notify();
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

    /// Evaluates the strict detach guard (`Saving` / `Reloading` / `ActiveIme` / `Allowed`).
    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        if self.saving {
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
        caps.supports_folding = self.folding_enabled && self.source_language.supports_folding();
        caps.supports_formatting = !self.is_paged()
            && !self.encoding_read_only_locked
            && matches!(
                self.source_language,
                SourceLanguage::Json | SourceLanguage::JsonLines
            );
        if self.encoding_read_only_locked {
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
            cx.notify();
        }
    }

    /// Returns the measured/estimated maximum content line width in logical pixels.
    #[must_use]
    pub const fn max_content_width_px(&self) -> f32 {
        self.max_content_width_px
    }

    /// Builds strongly typed `WorkspaceSessionPaneViewState` for v10 session persistence.
    #[must_use]
    pub fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        let selection = WorkspaceSessionSelection::from_source_selection(self.document.selection());
        let scroll_y = {
            let handle = self.scroll_handle.0.borrow().base_handle.clone();
            f32::from(handle.offset().y)
        };
        let scroll_x = if self.source_window_start > 0 {
            self.source_window_start as f32
        } else {
            self.horizontal_scroll_px
        };
        WorkspaceSessionPaneViewState {
            selection: Some(selection),
            scroll_x: Some(scroll_x),
            scroll_y: Some(scroll_y),
            view_mode: Some("source".to_owned()),
            ..WorkspaceSessionPaneViewState::default()
        }
    }

    /// Restores selection, scroll offset, and horizontal window from a persisted session snapshot.
    pub fn restore_view_state(
        &mut self,
        state: &WorkspaceSessionPaneViewState,
        cx: &mut Context<Self>,
    ) {
        let doc_len = self.document.len();
        if let Some(sel) = &state.selection {
            let start = (sel.start as u64).min(doc_len) as usize;
            let end = (sel.end as u64).min(doc_len) as usize;
            let restored = sel.source_selection_for_range(start.min(end)..start.max(end));
            let _ = self.document.set_selection(restored);
            if let Some(line) = self.document.line_for_offset(restored.head.byte_offset) {
                let line_idx = line.min(usize::MAX as u64) as usize;
                self.active_line = line_idx;
                self.selection_anchor_line = Some(line_idx);
                self.selected_lines = Some(line_idx..line_idx.saturating_add(1));
            }
        }
        if let Some(scroll_x) = state.scroll_x {
            let clamped = scroll_x.max(0.0);
            if self.is_paged() {
                self.source_window_start = clamped as u64;
            } else {
                self.horizontal_scroll_px = clamped;
            }
        }
        if let Some(scroll_y) = state.scroll_y {
            self.scroll_handle
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.0), px(scroll_y)));
        }
        self.invalidate_row_cache();
        cx.notify();
    }

    /// Returns the currently selected text snapshot for `ExportSelection`, or `None` when empty.
    #[must_use]
    pub fn selected_text_snapshot(&self, _cx: &App) -> Option<String> {
        let range = self.document.selection().range();
        if range.is_empty() {
            return None;
        }
        let byte_len = range.end.saturating_sub(range.start);
        let clamped_end = range
            .start
            .saturating_add(byte_len.min(MAX_SELECTED_SNAPSHOT_BYTES));
        let bytes = self.document.read_range(range.start..clamped_end).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Counts selected Unicode scalar values (characters) rather than raw UTF-8 byte deltas.
    #[must_use]
    fn selection_char_count(&self) -> Option<usize> {
        let sel_range = self.document.selection().range();
        if sel_range.is_empty() {
            return None;
        }
        let byte_len = sel_range.end.saturating_sub(sel_range.start);
        if byte_len <= MAX_SELECTION_CHAR_COUNT_BYTES
            && let Ok(bytes) = self.document.read_range(sel_range)
        {
            let count = match std::str::from_utf8(&bytes) {
                Ok(text) => text.chars().count(),
                Err(_) => String::from_utf8_lossy(&bytes).chars().count(),
            };
            return Some(count);
        }
        Some(byte_len.min(usize::MAX as u64) as usize)
    }

    /// Builds bottom status-bar metadata for the focused pane.
    #[must_use]
    pub fn status_bar_contribution(&self) -> StatusBarContribution {
        let (line, col) = self.cursor_line_and_column();
        let selection_chars = self.selection_char_count();
        let mode_label = if self.is_paged() {
            "Paged Source"
        } else {
            "Source"
        };
        let language_label = i18n::format_language_label_for_path(
            self.format_id.clone(),
            self.file_path.as_deref(),
            self.source_language,
        );
        StatusBarContribution {
            mode_label: Some(SharedString::from(mode_label)),
            cursor_line: Some(line),
            cursor_column: Some(col),
            selection_chars,
            encoding_label: Some(SharedString::from(text_encoding_label(&self.encoding()))),
            line_ending_label: Some(SharedString::from(self.document.line_ending_label())),
            word_count: None,
            language_label: Some(SharedString::from(language_label)),
            read_only: self.is_read_only(),
            custom_segments: Vec::new(),
        }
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
