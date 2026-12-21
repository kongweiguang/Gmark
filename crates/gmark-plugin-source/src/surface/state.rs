// @author kongweiguang

//! Surface state queries, symbol-hover lifecycle, detach guards, and accessibility.

use std::ops::Range;

use gmark_document_core::{DocumentBackendKind, DocumentCapabilities, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_paged_document::SearchMatch;
use gmark_plugin_sdk::{
    DetachGuard, DocumentCommand, DocumentEditBlock, PaneItemEvent, SymbolNavigationAnchor,
};
use gmark_source_tools::SourceLanguage;
use gmark_ui::accessibility::{
    AccessibilityFold, AccessibilityFoldTarget, AccessibilityMode, PaneAccessibilityAction,
    PaneAccessibilitySnapshot,
};
use gmark_ui::text::{SourceLine, SourceLineEvent};
use gpui::{
    App, Context, Entity, Focusable as _, Modifiers, ModifiersChangedEvent, MouseExitEvent,
    MouseMoveEvent, Pixels, Point, SharedString, Window,
};
use std::path::PathBuf;

use crate::folding::FoldProjectionIndex;
use crate::i18n;
use crate::shared_doc::SharedSourceDocument;

use super::{SourceSurfaceEvent, SourceSurfaceView};

/// Maximum byte span returned by [`SourceSurfaceView::selected_text_snapshot`].
const MAX_SELECTED_SNAPSHOT_BYTES: u64 = 16 * 1024 * 1024;

/// The mounted row and shaped-window anchor for the current modifier-hover identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ActiveSymbolHover {
    pub(super) line: usize,
    pub(super) range: Range<usize>,
    pub(super) symbol: String,
    pub(super) anchor: SymbolNavigationAnchor,
    pub(super) revision: u64,
}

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

    /// Clears the painted underline and drops row-specific edit/blur subscriptions.
    pub(super) fn clear_symbol_hover(&mut self, cx: &mut Context<Self>) {
        let previous = self.symbol_hover.take();
        let had_hover = previous.is_some();
        let had_subscriptions = !self.symbol_hover_subscriptions.is_empty();
        self.symbol_hover_subscriptions.clear();
        if let Some(hover) = previous
            && let Some(entity) = self.row_lines.get(&hover.line).cloned()
        {
            entity.update(cx, |source_line, cx| {
                source_line.set_symbol_hover_range(None, cx);
            });
        }
        if had_hover || had_subscriptions {
            cx.notify();
        }
    }

    /// Invalidates hover geometry after any viewport scroll without forgetting the held modifier.
    pub(super) fn handle_viewport_scroll(&mut self, cx: &mut Context<Self>) {
        self.clear_symbol_hover(cx);
        self.last_pointer_position = None;
        self.emit_viewport_invalidated_if_changed();
    }

    /// Queues `PaneItemEvent::ViewportInvalidated` only when the viewport signature
    /// (visible top line, horizontal scroll offset, document revision) actually changed.
    ///
    /// This suppresses duplicate events on identical no-op frames while still catching
    /// every real scroll, edit, or row eviction that would orphan a viewport-anchored
    /// overlay (DefinitionPicker / DefinitionNotFound) over the wrong line.
    pub(super) fn emit_viewport_invalidated_if_changed(&mut self) {
        let signature = (
            self.visible_top_line(),
            self.horizontal_scroll_px.to_bits(),
            self.document.revision(),
        );
        if self.last_viewport_signature == Some(signature) {
            return;
        }
        self.last_viewport_signature = Some(signature);
        self.queue_pane_event(PaneItemEvent::ViewportInvalidated {
            item_id: self.item_id,
        });
    }

    /// Clears all pointer-dependent state when the editor row or window loses focus.
    pub(super) fn handle_editor_blur(&mut self, cx: &mut Context<Self>) {
        self.clear_symbol_hover(cx);
        self.last_pointer_position = None;
        self.last_pointer_pressed = false;
        self.link_modifier_active = false;
        cx.notify();
    }

    /// Installs window-activation and document-event observers for immediate hover cleanup.
    pub(super) fn ensure_symbol_hover_window_subscription(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.symbol_hover_event_subscription.is_none() {
            self.symbol_hover_event_subscription = Some(cx.subscribe_self(|this, event, cx| {
                if matches!(
                    event,
                    SourceSurfaceEvent::ContentChanged { .. } | SourceSurfaceEvent::Reloaded
                ) {
                    this.clear_symbol_hover(cx);
                    this.last_pointer_position = None;
                    // Content revision changed: anchored overlays must dismiss because
                    // their anchor line geometry may have shifted underneath them.
                    this.emit_viewport_invalidated_if_changed();
                }
            }));
        }
        if self.symbol_hover_window_subscription.is_some() {
            return;
        }
        self.symbol_hover_window_subscription =
            Some(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.handle_editor_blur(cx);
                }
            }));
    }

    /// Drops stale hover state before painting after edits, row eviction, or window deactivation.
    pub(super) fn reconcile_symbol_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_symbol_hover_window_subscription(window, cx);
        if !window.is_window_active() {
            if self.symbol_hover.is_some()
                || self.link_modifier_active
                || self.last_pointer_position.is_some()
            {
                self.handle_editor_blur(cx);
            }
            return;
        }
        self.clear_stale_symbol_hover(cx);
    }

    /// Clears hover whose document revision or mounted row is no longer current.
    pub(super) fn clear_stale_symbol_hover(&mut self, cx: &mut Context<Self>) {
        let stale = self.symbol_hover.as_ref().is_some_and(|hover| {
            hover.revision != self.document.revision() || !self.row_lines.contains_key(&hover.line)
        });
        if stale {
            self.clear_symbol_hover(cx);
            self.last_pointer_position = None;
        }
    }

    /// Re-hit-tests a resting pointer on modifier transitions and clears immediately on release.
    pub(super) fn handle_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = event.modifiers.control || event.modifiers.platform;
        self.link_modifier_active = active;
        if !active {
            self.clear_symbol_hover(cx);
            return;
        }
        let Some(position) = self.last_pointer_position else {
            self.clear_symbol_hover(cx);
            return;
        };
        let pressed = self.last_pointer_pressed;
        self.refresh_symbol_hover(position, event.modifiers, pressed, window, cx);
    }

    /// Tracks the latest pointer and refreshes modifier-hover only when no button is held.
    pub(super) fn handle_symbol_hover_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_pointer_pressed = event.pressed_button.is_some();
        self.refresh_symbol_hover(
            event.position,
            event.modifiers,
            event.pressed_button.is_some(),
            window,
            cx,
        );
    }

    /// Records button release without re-hovering the origin row after a definition click.
    pub(super) fn handle_symbol_hover_mouse_up(&mut self) {
        self.last_pointer_pressed = false;
    }

    /// Clears painted feedback as soon as the pointer leaves the source viewport.
    pub(super) fn handle_symbol_hover_mouse_exit(
        &mut self,
        event: &MouseExitEvent,
        cx: &mut Context<Self>,
    ) {
        self.last_pointer_pressed = event.pressed_button.is_some();
        self.clear_symbol_hover(cx);
        self.last_pointer_position = None;
    }

    /// Reconciles one pointer sample with strict row, identifier, and shaped-bounds hit-testing.
    fn refresh_symbol_hover(
        &mut self,
        position: Point<Pixels>,
        modifiers: Modifiers,
        pressed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_pointer_position = Some(position);
        self.link_modifier_active = modifiers.control || modifiers.platform;
        if !self.link_modifier_active
            || pressed
            || self.is_pointer_drag_active()
            || !window.is_window_active()
        {
            self.clear_symbol_hover(cx);
            return;
        }
        let Some(hit) = self.hit_test_navigable_identifier(position, window, cx) else {
            self.clear_symbol_hover(cx);
            return;
        };
        let changed = self.symbol_hover.as_ref().is_none_or(|hover| {
            hover.line != hit.line
                || hover.range != hit.identifier.range
                || hover.symbol != hit.identifier.name
                || hover.revision != self.document.revision()
        });
        if !changed {
            if let Some(hover) = self.symbol_hover.as_mut() {
                hover.anchor = hit.anchor;
            }
            return;
        }

        self.clear_symbol_hover(cx);
        let Some(entity) = self.row_lines.get(&hit.line).cloned() else {
            return;
        };
        let range = hit.identifier.range.clone();
        entity.update(cx, |source_line, cx| {
            source_line.set_symbol_hover_range(Some(range), cx);
        });
        self.symbol_hover = Some(ActiveSymbolHover {
            line: hit.line,
            range: hit.identifier.range,
            symbol: hit.identifier.name,
            anchor: hit.anchor,
            revision: self.document.revision(),
        });
        self.install_symbol_hover_subscriptions(&entity, window, cx);
        cx.notify();
    }

    /// Uses row events for synchronous edit cleanup and focus events for editor-blur cleanup.
    fn install_symbol_hover_subscriptions(
        &mut self,
        entity: &Entity<SourceLine>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.symbol_hover_subscriptions.clear();
        let edit = cx.subscribe(entity, |this, _, event, cx| {
            if matches!(event, SourceLineEvent::Edited { .. }) {
                this.clear_symbol_hover(cx);
                this.last_pointer_position = None;
            }
        });
        let focus_handle = entity
            .read(cx)
            .host_input_focus_handle()
            .cloned()
            .unwrap_or_else(|| entity.read(cx).focus_handle(cx));
        let blur = cx.on_blur(&focus_handle, window, |this, _, cx| {
            this.handle_editor_blur(cx);
        });
        let release = cx.observe_release(entity, |this, _, cx| {
            this.clear_symbol_hover(cx);
            this.last_pointer_position = None;
        });
        self.symbol_hover_subscriptions = vec![edit, blur, release];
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
