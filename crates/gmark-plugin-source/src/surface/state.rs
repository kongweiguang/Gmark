// @author kongweiguang

//! Read-only state queries, detach guards, session serialization, accessibility, and command routing.

use std::path::PathBuf;

use gmark_config::{WorkspaceSessionPaneViewState, WorkspaceSessionSelection};
use gmark_document_core::{DocumentBackendKind, DocumentCapabilities, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_paged_document::SearchMatch;
use gmark_plugin_sdk::{DetachGuard, DocumentCommand, DocumentEditBlock, StatusBarContribution};
use gmark_source_tools::SourceLanguage;
use gmark_ui::accessibility::{
    AccessibilityFold, AccessibilityFoldTarget, AccessibilityMode, PaneAccessibilityAction,
    PaneAccessibilitySnapshot,
};
use gmark_ui::text::SourceLine;
use gpui::{App, Context, Entity, SharedString, Window, point, px};

use crate::folding::FoldProjectionIndex;
use crate::i18n;
use crate::shared_doc::SharedSourceDocument;
use crate::window::text_encoding_label;

use super::SourceSurfaceView;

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

    /// Returns the localized display title derived from the file name or locale-aware `"未命名.<ext>"` / `"Untitled.<ext>"`.
    ///
    /// 与 `MarkdownView::localized_title` 保持一致附带规范扩展名，使同屏打开多个不同格式的未命名标签（如 CSV 与 TSV）时可直接辨识。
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

    /// Returns the precise reason diff merge must be refused for this view.
    /// 编码锁定优先于普通只读，壳层据此提示用户先确认编码策略；保存/重载与 IME 也单独区分。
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
            // 与 Markdown 的待恢复门禁保持一致：共享文档存在尚未备份的 Live 输入时
            // 复用 Saving 拒绝差异合并/覆盖，避免绕过控制器保存门禁改写正文或磁盘。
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

    /// 返回当前未解冲突的保守分类，供状态栏/提示与保存门禁区分外删、重叠等。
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

    /// 设置静默监听冲突分类（供共享事件轮询与兄弟视图复制状态）。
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
            // 共享文档待恢复输入未清理前禁止关闭/分离，与 Markdown 的关闭门禁一致。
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
            let anchor_pt = self.point_for_doc_offset(restored.anchor.byte_offset);
            let focus_pt = self.point_for_doc_offset(restored.head.byte_offset);
            self.active_line = focus_pt.line;
            self.selection_anchor_line = Some(anchor_pt.line);
            let text_range = super::selection::SourceTextRange::new(anchor_pt, focus_pt);
            self.selected_lines = Some(text_range.line_span());
            self.cross_line_selection = (!text_range.is_empty()).then_some(text_range);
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
        self.read_bounded_selection_text(range, MAX_SELECTED_SNAPSHOT_BYTES)
    }

    /// Builds bottom status-bar metadata for the focused pane.
    #[must_use]
    pub fn status_bar_contribution(&self) -> StatusBarContribution {
        let (line, col) = self.cursor_line_and_column();
        let selection_chars = self.selection_grapheme_count();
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
            ..StatusBarContribution::default()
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

/// 返回未命名文档对应的规范文件扩展名，与 `Workbench::default_filename_for_format` 保持一致。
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
