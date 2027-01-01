// @author kongweiguang

//! `SourcePluginFactory` (`DocumentPluginFactory`) and `SourcePaneItemHandle` (`PaneItemHandle`).
//!
//! Covers `FormatId::PLAIN_TEXT` as well as `DocumentBackendKind::Paged` fallback opening for any
//! text format exceeding the resident threshold, strictly adhering to `&self` non-reentrant
//! workbench contracts and safe lease handoff invariants.

mod factory;
mod icons;

pub use factory::{SourceOpenOptions, SourcePluginFactory, builtin_source_descriptor};
pub(crate) use icons::source_icon_path;

use std::path::{Path, PathBuf};

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId, SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentHandle, DocumentId};
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentEditBlock, ExportPayload, OutlineContribution, PaneItemHandle,
    PaneItemId, PanePersistencePolicy, PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gpui::{
    AnyView, App, AppContext as _, Entity, FocusHandle, Focusable as _, SharedString, Window,
};

use crate::surface::{SourceSurfaceConfig, SourceSurfaceView};

/// Non-reentrant `PaneItemHandle` wrapping an `Entity<SourceSurfaceView>`.
///
/// Every trait method accepts `&self` and delegates cleanly to `self.surface`, ensuring the
/// `Workbench` never mutably re-enters the item during render or close workflows.
#[derive(Clone)]
pub struct SourcePaneItemHandle {
    item_id: PaneItemId,
    format_id: FormatId,
    surface: Entity<SourceSurfaceView>,
    options: SourceOpenOptions,
}

impl SourcePaneItemHandle {
    /// Wraps an existing `Entity<SourceSurfaceView>` into a [`SourcePaneItemHandle`].
    #[must_use]
    pub fn new(
        item_id: PaneItemId,
        format_id: FormatId,
        surface: Entity<SourceSurfaceView>,
        options: SourceOpenOptions,
    ) -> Self {
        Self {
            item_id,
            format_id,
            surface,
            options,
        }
    }

    /// Returns the underlying `Entity<SourceSurfaceView>` for tests or direct host inspection.
    #[must_use]
    pub fn surface(&self) -> &Entity<SourceSurfaceView> {
        &self.surface
    }

    /// Returns the currently selected text snapshot for `ExportSelection`, or `None` when empty.
    #[must_use]
    pub fn selected_text_snapshot(&self, cx: &App) -> Option<String> {
        self.surface.read(cx).selected_text_snapshot(cx)
    }

    /// Applies updated runtime editor settings to the hosted [`SourceSurfaceView`].
    pub fn set_editor_settings(
        &self,
        settings: gmark_application::EditorSettingsState,
        cx: &mut App,
    ) {
        self.surface
            .update(cx, |view, cx| view.set_editor_settings(settings, cx));
    }

    /// Converts this handle into a type-erased `AnyPaneItem`.
    #[must_use]
    pub fn into_any(self) -> AnyPaneItem {
        AnyPaneItem::new(self)
    }
}

impl PaneItemHandle for SourcePaneItemHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }

    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.surface.read(cx).file_path()
    }

    fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        self.surface.read(cx).shared_document_id()
    }

    fn shared_text_handle(&self, cx: &App) -> Option<DocumentHandle> {
        Some(self.surface.read(cx).document().handle())
    }

    fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        self.surface.read(cx).current_source_selection()
    }

    fn restore_source_selection(&self, selection: SourceSelection, cx: &mut App) {
        self.surface
            .update(cx, |view, cx| view.restore_source_selection(selection, cx));
    }

    fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &mut App,
    ) -> Result<()> {
        self.surface
            .read(cx)
            .rebind_source_recovery_format(format_id, source_language, view_mode)
    }

    fn suggested_save_extension(&self, cx: &App) -> Option<String> {
        self.surface.read(cx).suggested_save_extension()
    }

    fn is_recovery_forced_save_as(&self, cx: &App) -> bool {
        self.surface.read(cx).is_recovery_forced_save_as()
    }

    /// The standard source code for returning the plain text view, including the language payload and manual overwrite bits; non-plain text is represented by a fixed format semantic, returning `None`.
    fn source_language_state(&self, cx: &App) -> Option<(String, bool)> {
        let view = self.surface.read(cx);
        if view.format_id() != FormatId::PLAIN_TEXT {
            return None;
        }
        let lang = view.source_language();
        let canonical = if lang == gmark_source_tools::SourceLanguage::JsonLines {
            "jsonlines"
        } else {
            lang.canonical_name()
        };
        Some((canonical.to_owned(), view.source_language_manually_set()))
    }

    /// Forwarding of the source code without any side effects requires a shell to uniformly submit and restore the re-binding process for the switching of the unnamed document.
    fn apply_source_language_without_recovery(
        &self,
        language: &str,
        manual: bool,
        _window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        self.surface.update(cx, |view, cx| {
            view.apply_source_language_without_recovery(language, manual, cx)
        })
    }

    fn release_replaced_lease(&self, cx: &mut App) {
        self.surface
            .update(cx, |view, _| view.release_replaced_lease());
    }

    fn title(&self, cx: &App) -> SharedString {
        let surface = self.surface.read(cx);
        if surface.file_path().is_none()
            && let Some(ext) = surface.suggested_save_extension()
        {
            let chinese = cx
                .try_global::<gmark_ui::i18n::I18nManager>()
                .is_some_and(|m| m.current_language_id().starts_with("zh"));
            return SharedString::from(if chinese {
                format!("未命名.{ext}")
            } else {
                format!("Untitled.{ext}")
            });
        }
        surface.localized_title(cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.surface.read(cx).is_dirty()
    }

    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.surface.read(cx).capabilities()
    }

    fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        let label = cx
            .try_global::<gmark_ui::i18n::I18nManager>()
            .map(|m| m.strings().status_bar_mode_source.clone())
            .unwrap_or_else(|| "Source".to_owned());
        vec![
            DocumentModeOption::new(DocumentMode::Source, label)
                .with_read_only(self.surface.read(cx).is_read_only()),
        ]
    }

    fn active_mode(&self, _cx: &App) -> Option<DocumentMode> {
        Some(DocumentMode::Source)
    }

    fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        let view = self.surface.read(cx);
        if selection_only {
            let selected = view.selected_text_snapshot(cx)?;
            if selected.is_empty() {
                return None;
            }
            return if self.format_id == FormatId::MARKDOWN {
                Some(ExportPayload::Markdown(selected))
            } else {
                Some(ExportPayload::PlainText(selected))
            };
        }
        if self.format_id == FormatId::MARKDOWN
            && let Some(snap) = view
                .document()
                .handle()
                .lock()
                .ok()
                .and_then(|ctrl| ctrl.session().resident_snapshot())
        {
            return Some(ExportPayload::Markdown(snap.text()));
        }
        None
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
        self.surface.update(cx, |view, cx| {
            view.dispatch_document_command(cmd, window, cx)
        })
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.surface.read(cx).can_detach(cx)
    }

    fn edit_block(&self, cx: &App) -> Option<DocumentEditBlock> {
        self.surface.read(cx).edit_block(cx)
    }

    fn acknowledge_bound_save(
        &self,
        target_path: &Path,
        saved_revision: gmark_document_core::DocumentRevision,
        cx: &mut App,
    ) {
        self.surface.update(cx, |view, cx| {
            view.apply_save_completion(target_path, saved_revision, cx)
        });
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        let view = self.surface.read(cx);
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id.clone(),
            file_path: view.file_path(),
            shared_document_id: view.shared_document_id(),
            dirty: view.is_dirty(),
            view_state: view.serialize_view_state(cx),
        }
    }

    fn fork_view(&self, _window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        let new_item_id = PaneItemId::new();
        let (
            forked_doc,
            probe,
            file_path,
            format_id,
            encoding_locked,
            has_conflict,
            source_language,
            source_language_manual,
            soft_wrap,
            soft_wrap_manual,
            on_ctrl_click,
            extra_context_menu_entries,
        ) = {
            let source_view = self.surface.read(cx);
            (
                source_view.document().fork_view_instance()?,
                source_view.probe.clone(),
                source_view.file_path(),
                source_view.format_id(),
                source_view.encoding_read_only_locked,
                source_view.has_external_conflict(),
                source_view.source_language(),
                source_view.source_language_manually_set(),
                source_view.soft_wrap,
                source_view.soft_wrap_manual,
                source_view.on_ctrl_click.clone(),
                source_view.extra_context_menu_entries.clone(),
            )
        };
        let config = SourceSurfaceConfig {
            item_id: new_item_id,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
            soft_wrap: soft_wrap_manual.then_some(soft_wrap),
            on_ctrl_click,
            extra_context_menu_entries,
            ..SourceSurfaceConfig::default()
        };
        let view_format_id = format_id.clone();
        let forked_surface = cx.new(|cx| {
            let mut view = SourceSurfaceView::new_from_shared(
                forked_doc,
                probe,
                view_format_id,
                file_path,
                config,
                cx,
            );
            view.encoding_read_only_locked = encoding_locked;
            view.has_external_conflict = has_conflict;
            view.copy_source_language_state(source_language, source_language_manual, cx);
            view
        });
        Ok(
            SourcePaneItemHandle::new(new_item_id, format_id, forked_surface, self.options.clone())
                .into_any(),
        )
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        self.surface.read(cx).prepare_save(mode)
    }

    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        self.surface.update(cx, |view, cx| {
            view.execute_save(target_path, convert_to_utf8, cx)
        })
    }

    fn encoding(&self, cx: &App) -> TextEncoding {
        self.surface.read(cx).encoding()
    }

    fn content_revision(&self, cx: &App) -> Option<gmark_document_core::DocumentRevision> {
        Some(gmark_document_core::DocumentRevision(
            self.surface.read(cx).document().revision(),
        ))
    }

    fn has_external_conflict(&self, cx: &App) -> bool {
        self.surface.read(cx).has_external_conflict()
    }

    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<DiscardOutcome> {
        self.surface
            .update(cx, |view, _| view.discard_unsaved(expected_owned_leases))
    }

    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.surface
            .update(cx, |view, _| view.checkpoint_discarded_recovery())
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.surface
            .update(cx, |view, cx| view.reload_from_disk(cx))
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        self.surface.read(cx).status_bar_contribution()
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        crate::info::build_source_document_info(self.surface.read(cx), cx)
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        self.surface.read(cx).accessibility_snapshot(cx)
    }

    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.surface.update(cx, |view, cx| {
            view.dispatch_accessibility_action(action, window, cx)
        })
    }

    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        self.surface.read(cx).serialize_view_state(cx)
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.surface.read(cx).focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.surface.clone().into()
    }

    fn icon_path(&self, cx: &App) -> Option<SharedString> {
        let view = self.surface.read(cx);
        Some(
            source_icon_path(
                self.format_id.as_str(),
                view.file_path().as_deref(),
                view.source_language(),
            )
            .into(),
        )
    }

    fn document_menu_contribution(
        &self,
        cx: &App,
    ) -> Option<gmark_plugin_sdk::DocumentMenuContribution> {
        Some(crate::menu::build_source_menu_contribution(
            self.capabilities(cx),
            cx,
        ))
    }
}
