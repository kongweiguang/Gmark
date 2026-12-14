// @author kongweiguang

//! `SourcePluginFactory` (`DocumentPluginFactory`) and `SourcePaneItemHandle` (`PaneItemHandle`).
//!
//! Covers `FormatId::PLAIN_TEXT` as well as `DocumentBackendKind::Paged` fallback opening for any
//! text format exceeding the resident threshold, strictly adhering to `&self` non-reentrant
//! workbench contracts and safe lease handoff invariants.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, DocumentService};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId, LoadingPolicy, TextEncoding,
};
use gmark_document_runtime::DocumentId;
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentEditBlock, DocumentOpenRequest, DocumentPluginFactory, ExportPayload,
    OutlineContribution, PaneItemEventSink, PaneItemHandle, PaneItemId, PanePersistencePolicy,
    PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gpui::{
    AnyView, App, AppContext as _, Entity, FocusHandle, Focusable as _, SharedString, Window,
};

use crate::shared_doc::SharedSourceDocument;
use crate::surface::{SourceSurfaceConfig, SourceSurfaceView};

/// Shared factory options controlling loading policy, recovery directory, and event callbacks.
#[derive(Clone, Default)]
pub struct SourceOpenOptions {
    pub service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
}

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

    fn title(&self, cx: &App) -> SharedString {
        self.surface.read(cx).localized_title(cx)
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
        let config = SourceSurfaceConfig {
            item_id: new_item_id,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        };
        let (forked_doc, probe, file_path, format_id, encoding_locked, has_conflict) = {
            let source_view = self.surface.read(cx);
            (
                source_view.document().fork_view_instance()?,
                source_view.probe.clone(),
                source_view.file_path(),
                source_view.format_id(),
                source_view.encoding_read_only_locked,
                source_view.has_external_conflict(),
            )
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

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        let path = match self.format_id.as_str() {
            "markdown" => "icon/workspace/markdown.svg",
            "json" => "icon/ui/code.svg",
            "json_lines" | "jsonl" => "icon/ui/list.svg",
            "csv" | "tsv" => "icon/ui/table.svg",
            "svg" => "icon/ui/image.svg",
            _ => "icon/ui/align-left.svg",
        };
        Some(path.into())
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

/// Plugin factory for `FormatId::PLAIN_TEXT` and arbitrary-format `DocumentBackendKind::Paged` fallback.
pub struct SourcePluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    options: SourceOpenOptions,
}

impl SourcePluginFactory {
    /// Constructs a factory matching the built-in `"gmark.source"` descriptor (`FormatId::PLAIN_TEXT`).
    #[must_use]
    pub fn new(options: SourceOpenOptions) -> Self {
        let descriptor = builtin_source_descriptor();
        let format_ids = descriptor
            .formats
            .iter()
            .map(|fmt| fmt.id.clone())
            .collect();
        Self {
            descriptor,
            format_ids,
            options,
        }
    }

    /// Returns a convenient `Arc<Self>` ready to register into `PluginFactoryRegistry`.
    #[must_use]
    pub fn into_arc(self) -> Arc<Self> {
        Arc::new(self)
    }

    /// Creates a concrete [`SourcePaneItemHandle`] for an open request (plain text or paged fallback).
    pub fn create_source_handle(
        &self,
        open: DocumentOpenRequest,
        cx: &mut App,
    ) -> Result<SourcePaneItemHandle> {
        self.create_source_handle_with_policy(open, self.options.loading_policy, cx)
    }

    /// Explicitly opens any text format as a `DocumentBackendKind::Paged` fallback source view.
    ///
    /// Used whenever a Markdown, JSON, CSV, or SVG file exceeds the 16 MiB resident threshold
    /// or the user requests "Open in Safe Source".
    pub fn create_paged_fallback_item(
        &self,
        open: DocumentOpenRequest,
        cx: &mut App,
    ) -> Result<SourcePaneItemHandle> {
        let mut policy = self.options.loading_policy;
        policy.force_safe_source = true;
        self.create_source_handle_with_policy(open, policy, cx)
    }

    fn create_source_handle_with_policy(
        &self,
        open: DocumentOpenRequest,
        policy: LoadingPolicy,
        cx: &mut App,
    ) -> Result<SourcePaneItemHandle> {
        let item_id = open.item_id.unwrap_or_default();
        let format_id = open.format_id;
        let config = SourceSurfaceConfig {
            item_id,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
            ..SourceSurfaceConfig::default()
        };
        let (doc, probe) = match open.path.as_deref() {
            Some(path) => SharedSourceDocument::open_path(
                path,
                format_id.clone(),
                policy,
                self.options.service.as_ref(),
            )?,
            None => SharedSourceDocument::new_untitled(format_id.clone(), "")?,
        };
        let file_path = open.path.clone();
        let view_state = open.view_state.clone();
        let view_format_id = format_id.clone();
        let surface = cx.new(|cx| {
            let mut view = SourceSurfaceView::new_from_shared(
                doc,
                probe,
                view_format_id,
                file_path,
                config,
                cx,
            );
            if let Some(state) = &view_state {
                view.restore_view_state(state, cx);
            }
            view
        });
        Ok(SourcePaneItemHandle::new(
            item_id,
            format_id,
            surface,
            self.options.clone(),
        ))
    }
}

impl DocumentPluginFactory for SourcePluginFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }

    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }

    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        // `OpenRouteOutcome::Paged` 与安全源码入口统一携带 `"paged-source"` 视图标识走分页回退路径，
        // 确保即使工厂构造期快照的驻留阈值不同也能稳定以 Paged 后端打开大文件。
        if open
            .initial_view
            .as_ref()
            .is_some_and(|view| view.as_str() == "paged-source")
        {
            return self
                .create_paged_fallback_item(open, cx)
                .map(SourcePaneItemHandle::into_any);
        }
        self.create_source_handle(open, cx)
            .map(SourcePaneItemHandle::into_any)
    }
}

/// Returns the canonical `"gmark.source"` plugin descriptor from `DocumentPluginRegistry`.
#[must_use]
pub fn builtin_source_descriptor() -> DocumentPluginDescriptor {
    let registry = DocumentPluginRegistry::builtin_default();
    if let Some(desc) = registry.get("gmark.source").cloned() {
        return desc;
    }
    let formats = gmark_document_core::FormatRegistry::builtin_default()
        .get(FormatId::PLAIN_TEXT)
        .cloned()
        .into_iter()
        .collect();
    DocumentPluginDescriptor {
        id: Cow::Borrowed("gmark.source"),
        display_name: Cow::Borrowed("Plain Text Source"),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed("Built-in plain text and large-file paged source host"),
        formats,
        provided_views: vec![gmark_document_core::DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: true,
        supports_external_watch: true,
    }
}
