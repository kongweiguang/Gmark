// @author kongweiguang

//! `SourcePluginFactory` (`DocumentPluginFactory`) and `SourcePaneItemHandle` (`PaneItemHandle`).
//!
//! Covers `FormatId::PLAIN_TEXT` as well as `DocumentBackendKind::Paged` fallback opening for any
//! text format exceeding the resident threshold, strictly adhering to `&self` non-reentrant
//! workbench contracts and safe lease handoff invariants.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, DocumentService};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentCapabilities, FormatId, LoadingPolicy, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentOpenRequest, DocumentPluginFactory, OutlineContribution,
    PaneItemEventSink, PaneItemHandle, PaneItemId, PreparedSave, SaveMode, StatusBarContribution,
    ToolbarContribution,
};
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
        self.format_id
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

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        let view = self.surface.read(cx);
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id,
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
        let forked_surface = cx.new(|cx| {
            let mut view = SourceSurfaceView::new_from_shared(
                forked_doc, probe, format_id, file_path, config, cx,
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

    fn toolbar_contribution(&self, _cx: &App) -> ToolbarContribution {
        ToolbarContribution::default()
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        build_source_document_info(self.surface.read(cx), cx)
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
}

fn build_source_document_info(view: &SourceSurfaceView, cx: &App) -> OutlineContribution {
    use gmark_workbench::OutlineEntryContribution;
    let strings = cx
        .try_global::<gmark_ui::i18n::I18nManager>()
        .map(gmark_ui::i18n::I18nManager::strings_arc)
        .unwrap_or_else(|| std::sync::Arc::new(gmark_ui::i18n::I18nStrings::en_us()));
    let status = view.status_bar_contribution();
    let entry = |id: &'static str, title: String| OutlineEntryContribution {
        id: id.into(),
        title: title.into(),
        level: 1,
        source_line: 0,
    };
    let mut entries = vec![entry("info:name", view.localized_title(cx).to_string())];
    if let Some(lang) = status.language_label {
        entries.push(entry(
            "info:format",
            format!("{}: {lang}", strings.document_sidebar_format),
        ));
    }
    if let Some(enc) = status.encoding_label {
        entries.push(entry(
            "info:encoding",
            format!("{}: {enc}", strings.document_sidebar_encoding),
        ));
    }
    if let Some(eol) = status.line_ending_label {
        entries.push(entry(
            "info:eol",
            format!("{}: {eol}", strings.document_sidebar_line_endings),
        ));
    }
    entries.push(entry(
        "info:lines",
        format!("{}: {}", strings.document_sidebar_lines, view.line_count()),
    ));
    entries.push(entry(
        "info:size",
        format!(
            "{}: {}",
            strings.document_sidebar_size,
            format_byte_size(view.document().len())
        ),
    ));
    if let Some(path) = view.file_path() {
        entries.push(entry("info:path", path.display().to_string()));
    }
    OutlineContribution {
        entries,
        active_entry_id: None,
    }
}

fn format_byte_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{:.2} MiB", bytes as f64 / MIB)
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
        let format_ids = descriptor.formats.iter().map(|fmt| fmt.id).collect();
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
                format_id,
                policy,
                self.options.service.as_ref(),
            )?,
            None => SharedSourceDocument::new_untitled(format_id, "")?,
        };
        let file_path = open.path.clone();
        let view_state = open.view_state.clone();
        let surface = cx.new(|cx| {
            let mut view =
                SourceSurfaceView::new_from_shared(doc, probe, format_id, file_path, config, cx);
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
        id: "gmark.source",
        display_name: "Plain Text Source",
        version: "1.0.0",
        description: "Built-in plain text and large-file paged source host",
        formats,
        provided_views: vec![gmark_document_core::DocumentViewId::source()],
        capabilities: DocumentCapabilities::source_text(),
        supports_recovery: true,
        supports_external_watch: true,
    }
}
