// @author kongweiguang

//! Non-reentrant `PaneItemHandle` implementation (`TypstPaneItemHandle`) for [`TypstDocumentView`].
//!
//! Bridges view modes, real-time Typst outline headings, status bar segments (page count,
//! compile state, diagnostic badge), `ExportPayload::Typst` / `ExportPayload::PlainText`,
//! localized Typst top-level menu, session serialization, and accessibility into `gmark-plugin-sdk`.

use std::path::{Path, PathBuf};

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId, SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentHandle, DocumentId};
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentMenuContribution, ExportPayload, OutlineContribution,
    OutlineEntryContribution, PaneItemHandle, PaneItemId, PanePersistencePolicy, PreparedSave,
    SaveMode, StatusBarContribution, StatusBarSegment,
};
use gmark_ui::accessibility::{
    AccessibilityMode, PaneAccessibilityAction, PaneAccessibilitySnapshot,
};
use gpui::{AnyView, App, Entity, FocusHandle, Focusable as _, SharedString, Window};

use crate::document::{TypstDocumentView, TypstViewMode};
use crate::hooks::TypstRuntimePreferences;
use crate::i18n::TypstStrings;
use crate::menu::build_typst_menu_contribution;

/// Non-reentrant `PaneItemHandle` wrapping an `Entity<TypstDocumentView>`.
#[derive(Clone)]
pub struct TypstPaneItemHandle {
    item_id: PaneItemId,
    document: Entity<TypstDocumentView>,
}

impl TypstPaneItemHandle {
    /// Wraps a [`TypstDocumentView`] entity as a Typst pane item handle.
    #[must_use]
    pub const fn new(item_id: PaneItemId, document: Entity<TypstDocumentView>) -> Self {
        Self { item_id, document }
    }

    /// Converts this typed handle into a type-erased [`AnyPaneItem`].
    #[must_use]
    pub fn into_any_item(self) -> AnyPaneItem {
        AnyPaneItem::new(self)
    }

    /// Returns the wrapped [`TypstDocumentView`] entity.
    #[must_use]
    pub const fn document_view(&self) -> &Entity<TypstDocumentView> {
        &self.document
    }

    /// Applies updated live Typst runtime preferences to the underlying [`TypstDocumentView`].
    pub fn apply_runtime_preferences(&self, prefs: TypstRuntimePreferences, cx: &mut App) {
        self.document
            .update(cx, |doc, cx| doc.apply_runtime_preferences(prefs, cx));
    }
}

impl PaneItemHandle for TypstPaneItemHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        FormatId::TYPST
    }

    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.document.read(cx).source_view().read(cx).file_path()
    }

    fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        self.document
            .read(cx)
            .source_view()
            .read(cx)
            .shared_document_id()
    }

    /// Expose the underlying shared document handle, allowing for seamless switching between plugin formats without reloading the disk. This enables the same lease to be maintained during format changes.
    fn shared_text_handle(&self, cx: &App) -> Option<DocumentHandle> {
        Some(
            self.document
                .read(cx)
                .source_view()
                .read(cx)
                .document()
                .handle(),
        )
    }

    /// The source code allows for reading the byte-level selection, enabling lossless restoration of the caret after reconstructing the view across plugins.
    fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        self.document
            .read(cx)
            .source_view()
            .read(cx)
            .current_source_selection()
    }

    /// The source code allows for the restoration of byte-level selections, and these selections are securely constrained by the current document length.
    fn restore_source_selection(&self, selection: SourceSelection, cx: &mut App) {
        let source = self.document.read(cx).source_view().clone();
        source.update(cx, |s, cx| s.restore_source_selection(selection, cx));
    }

    /// The source code appears to write the new format and view mode into the recovery metadata, ensuring that it can be restored to its original state after a crash restart using Typst.
    fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &mut App,
    ) -> Result<()> {
        self.document
            .read(cx)
            .source_view()
            .read(cx)
            .rebind_source_recovery_format(format_id, source_language, view_mode)
    }

    /// Based on the source code, it is determined that there is no path available to restore the document. Therefore, it is necessary to choose the "Save As" option.
    fn is_recovery_forced_save_as(&self, cx: &App) -> bool {
        self.document
            .read(cx)
            .source_view()
            .read(cx)
            .is_recovery_forced_save_as()
    }

    /// After replacing the plugin in place, the shared lease held by `SourceSurfaceView` will be returned to its original owner.
    fn release_replaced_lease(&self, cx: &mut App) {
        let source = self.document.read(cx).source_view().clone();
        source.update(cx, |view, _| view.release_replaced_lease());
    }

    fn title(&self, cx: &App) -> SharedString {
        self.document
            .read(cx)
            .source_view()
            .read(cx)
            .localized_title(cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.document.read(cx).source_view().read(cx).is_dirty()
    }

    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.document.read(cx).capabilities(cx)
    }

    fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        self.document.read(cx).available_modes(cx)
    }

    fn active_mode(&self, cx: &App) -> Option<DocumentMode> {
        Some(self.document.read(cx).mode().to_document_mode())
    }

    fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        self.document.read(cx).export_payload(selection_only, cx)
    }

    fn persistence_policy(&self) -> PanePersistencePolicy {
        PanePersistencePolicy::SessionDocument
    }

    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        self.document
            .update(cx, |doc, cx| doc.dispatch_document_command(cmd, window, cx))
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.document.read(cx).source_view().read(cx).can_detach(cx)
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: FormatId::TYPST,
            file_path: self.file_path(cx),
            shared_document_id: self.shared_document_id(cx),
            dirty: self.is_dirty(cx),
            view_state: self.serialize_view_state(cx),
        }
    }

    fn fork_view(&self, _window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        let next_id = PaneItemId::new();
        let forked = TypstDocumentView::fork_document_view(&self.document, next_id, cx)?;
        Ok(TypstPaneItemHandle::new(next_id, forked).into_any_item())
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        self.document.read(cx).prepare_save(mode, cx)
    }

    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        self.document.update(cx, |doc, cx| {
            doc.execute_save(target_path, convert_to_utf8, window, cx)
        })
    }

    fn encoding(&self, cx: &App) -> TextEncoding {
        self.document.read(cx).encoding(cx)
    }

    fn content_revision(&self, cx: &App) -> Option<gmark_document_core::DocumentRevision> {
        Some(gmark_document_core::DocumentRevision(
            self.document
                .read(cx)
                .source_view()
                .read(cx)
                .document()
                .revision(),
        ))
    }

    fn has_external_conflict(&self, cx: &App) -> bool {
        self.document.read(cx).has_external_conflict(cx)
    }

    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<DiscardOutcome> {
        self.document
            .update(cx, |doc, cx| doc.discard_unsaved(expected_owned_leases, cx))
    }

    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.document
            .update(cx, |doc, cx| doc.checkpoint_discarded_recovery(cx))
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.document.update(cx, |doc, cx| doc.reload_from_disk(cx))
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        let strings = TypstStrings::for_app(cx);
        let doc = self.document.read(cx);
        let mode = doc.mode();
        let src_contrib = doc.source_view().read(cx).status_bar_contribution();
        let prev = doc.preview_view().read(cx);

        let mut custom_segments = Vec::new();
        let page_count = if prev.is_source_empty() {
            0
        } else {
            prev.layout().page_count()
        };
        if page_count > 0 {
            let current = prev
                .layout()
                .current_page()
                .saturating_add(1)
                .min(page_count);
            custom_segments.push(StatusBarSegment {
                id: "typst-pages".into(),
                label: strings.page_count_status(current, page_count),
                tooltip: Some(strings.page_status_tooltip()),
            });
        }
        if prev.is_compiling() {
            custom_segments.push(StatusBarSegment {
                id: "typst-compile-state".into(),
                label: strings.compiling_label(),
                tooltip: None,
            });
        }
        let (errors, warnings) = prev.diagnostic_counts();
        if errors > 0 || warnings > 0 {
            let diag_tooltip = prev.diagnostics().first().map(|d| {
                let mut parts = Vec::new();
                if let Some(p) = prev.format_diagnostic_path(d.path.as_deref()) {
                    parts.push(p);
                }
                if let Some(l) = d.line {
                    parts.push(format!("L{l}"));
                }
                if parts.is_empty() {
                    SharedString::from(d.message.clone())
                } else {
                    SharedString::from(format!("{} — {}", parts.join(":"), d.message))
                }
            });
            custom_segments.push(StatusBarSegment {
                id: "typst-diagnostics".into(),
                label: strings.error_count_badge(errors, warnings),
                tooltip: diag_tooltip,
            });
        }

        let mode_label = match mode {
            TypstViewMode::Source => strings.mode_source_label(),
            TypstViewMode::Split => strings.mode_split_label(),
            TypstViewMode::Preview => strings.mode_preview_label(),
        };

        match mode {
            TypstViewMode::Preview => StatusBarContribution {
                mode_label: Some(mode_label),
                encoding_label: src_contrib.encoding_label,
                line_ending_label: src_contrib.line_ending_label,
                language_label: Some("Typst".into()),
                read_only: true,
                custom_segments,
                ..StatusBarContribution::default()
            },
            TypstViewMode::Source | TypstViewMode::Split => {
                let mut contrib = src_contrib;
                contrib.mode_label = Some(mode_label);
                contrib.language_label = Some("Typst".into());
                // The Typst format strictly uses Typst semantics and compilation pipeline, explicitly disabling the status bar language selector.
                contrib.can_pick_language = false;
                contrib.custom_segments.extend(custom_segments);
                contrib
            }
        }
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        let strings = TypstStrings::for_app(cx);
        let doc = self.document.read(cx);
        let prev = doc.preview_view().read(cx);
        let outline = prev.outline();

        if !outline.is_empty() {
            let current_page = prev.layout().current_page();
            let cursor_line = doc.source_view().read(cx).cursor_line_and_column().0;
            let mut entries = Vec::with_capacity(outline.len());
            let mut active_entry_id: Option<SharedString> = None;

            for (idx, item) in outline.iter().enumerate() {
                let y_tenths = (item.y_pt * 10.0).round() as i32;
                let id: SharedString =
                    format!("typst:heading:{idx}:{}:{y_tenths}", item.page_index).into();
                // Gate source_line by `item.is_main_file` so `#include`d headings jump the preview
                // page without mis-jumping the main `.typ` source buffer to an unrelated line number.
                let main_source_line = item.is_main_file.then_some(item.source_line).flatten();
                let is_at_or_before = match doc.mode() {
                    TypstViewMode::Preview => item.page_index <= current_page,
                    TypstViewMode::Source | TypstViewMode::Split => {
                        main_source_line.is_some_and(|line| line <= cursor_line)
                            || (main_source_line.is_none() && item.page_index <= current_page)
                    }
                };
                if is_at_or_before {
                    active_entry_id = Some(id.clone());
                }
                entries.push(OutlineEntryContribution {
                    id,
                    title: item.title.clone().into(),
                    level: item.level.clamp(1, 6) as u8,
                    source_line: main_source_line.unwrap_or(0),
                });
            }
            return OutlineContribution {
                entries,
                active_entry_id,
            };
        }

        // Document Info fallback when no headings are present yet.
        let src = doc.source_view().read(cx);
        let base = strings.base();
        let page_count = if prev.is_source_empty() {
            0
        } else {
            prev.layout().page_count()
        };
        let mut entries = vec![
            info_entry("info:name", src.localized_title(cx)),
            info_entry(
                "info:format",
                format!("{}: Typst", base.document_sidebar_format),
            ),
            info_entry("info:pages", strings.info_pages_label(page_count)),
        ];
        if let Some(path) = src.file_path() {
            entries.push(info_entry("info:path", path.display().to_string()));
        }
        OutlineContribution {
            entries,
            active_entry_id: None,
        }
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        let doc = self.document.read(cx);
        if doc.mode() != TypstViewMode::Preview {
            return doc.source_view().read(cx).accessibility_snapshot(cx);
        }
        let prev = doc.preview_view().read(cx);
        let strings = TypstStrings::for_app(cx);
        let page_count = if prev.is_source_empty() {
            0
        } else {
            prev.layout().page_count()
        };
        let current = prev
            .layout()
            .current_page()
            .saturating_add(1)
            .min(page_count.max(1));
        let status = if page_count > 0 {
            strings.page_count_status(current, page_count).to_string()
        } else if prev.is_compiling() {
            strings.compiling_label().to_string()
        } else {
            strings.empty_preview_label().to_string()
        };
        let error = prev.diagnostics().first().map(|d| d.message.clone());
        PaneAccessibilitySnapshot {
            title: self.title(cx).to_string(),
            mode: AccessibilityMode::Preview,
            dirty: self.is_dirty(cx),
            status,
            error,
            busy: prev.is_compiling(),
            ..PaneAccessibilitySnapshot::default()
        }
        .bounded()
    }

    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let (mode, source) = {
            let doc = self.document.read(cx);
            (doc.mode(), doc.source_view().clone())
        };
        if mode == TypstViewMode::Preview {
            false
        } else {
            source.update(cx, |src, cx| {
                src.dispatch_accessibility_action(action, window, cx)
            })
        }
    }

    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        self.document.read(cx).serialize_view_state(cx)
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.document.read(cx).focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.document.clone().into()
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        Some("icon/ui/type.svg".into())
    }

    fn document_menu_contribution(&self, cx: &App) -> Option<DocumentMenuContribution> {
        let doc = self.document.read(cx);
        let has_diagnostics = !doc.preview_view().read(cx).diagnostics().is_empty();
        Some(build_typst_menu_contribution(
            doc.mode(),
            doc.can_preview(cx),
            has_diagnostics,
            doc.capabilities(cx),
            cx,
        ))
    }
}

fn info_entry(id: &'static str, title: impl Into<SharedString>) -> OutlineEntryContribution {
    OutlineEntryContribution {
        id: id.into(),
        title: title.into(),
        level: 1,
        source_line: 0,
    }
}
