// @author kongweiguang

//! `StructuredPluginFactory` (`DocumentPluginFactory`) and `StructuredPaneItemHandle`
//! (`PaneItemHandle`) covering `FormatId::JSON`, `FormatId::JSON_LINES`, `FormatId::CSV`,
//! and `FormatId::TSV`.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, DocumentService};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, DocumentViewId, FormatId,
    FormatRegistry, LoadingPolicy, SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentHandle, DocumentId, DocumentLease};
use gmark_paged_document::OpenProbe;
use gmark_plugin_sdk::{
    AnyPaneItem, CommandContribution, CommandDispatchResult, CommandId, DetachGuard,
    DetachedPaneState, DiscardOutcome, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory,
    ExportPayload, OutlineContribution, PaneItemEventSink, PaneItemHandle, PaneItemId,
    PanePersistencePolicy, PluginId, PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_plugin_source::SharedSourceDocument;
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gpui::{
    AnyView, App, AppContext as _, Entity, FocusHandle, Focusable as _, SharedString, Window,
};

use crate::view::{
    DEFAULT_SPLIT_RATIO, StructuredSurfaceConfig, StructuredSurfaceView, StructuredViewMode,
};

/// Shared factory options controlling loading policy, recovery directory, and workbench callbacks.
#[derive(Clone, Default)]
pub struct StructuredOpenOptions {
    pub service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
}

/// Non-reentrant `PaneItemHandle` wrapping `Entity<StructuredSurfaceView>`.
///
/// Every method accepts `&self` so `Workbench` never mutably re-enters the item during render
/// or lifecycle workflows.
#[derive(Clone)]
pub struct StructuredPaneItemHandle {
    item_id: PaneItemId,
    format_id: FormatId,
    surface: Entity<StructuredSurfaceView>,
    options: StructuredOpenOptions,
}

impl StructuredPaneItemHandle {
    /// Wraps an existing `Entity<StructuredSurfaceView>` into a [`StructuredPaneItemHandle`].
    #[must_use]
    pub fn new(
        item_id: PaneItemId,
        format_id: FormatId,
        surface: Entity<StructuredSurfaceView>,
        options: StructuredOpenOptions,
    ) -> Self {
        Self {
            item_id,
            format_id,
            surface,
            options,
        }
    }

    /// Returns the underlying `Entity<StructuredSurfaceView>` for direct inspection and tests.
    #[must_use]
    pub fn surface(&self) -> &Entity<StructuredSurfaceView> {
        &self.surface
    }

    /// Returns the currently selected text snapshot for `ExportSelection`, or `None` when empty.
    #[must_use]
    pub fn selected_text_snapshot(&self, cx: &App) -> Option<String> {
        self.surface.read(cx).selected_text_snapshot(cx)
    }

    /// Converts this handle into a type-erased `AnyPaneItem`.
    #[must_use]
    pub fn into_any(self) -> AnyPaneItem {
        AnyPaneItem::new(self)
    }
}

impl PaneItemHandle for StructuredPaneItemHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        self.format_id.clone()
    }

    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.surface.read(cx).source_surface().read(cx).file_path()
    }

    fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        self.surface
            .read(cx)
            .source_surface()
            .read(cx)
            .shared_document_id()
    }

    /// Return the underlying shared text controller handle, allowing cross-plugin format switching to verify and preserve the same `DocumentId` and undo stack.
    fn shared_text_handle(&self, cx: &App) -> Option<DocumentHandle> {
        Some(
            self.surface
                .read(cx)
                .source_surface()
                .read(cx)
                .document()
                .handle(),
        )
    }

    /// Delegate to the embedded `SourceSurfaceView` to read the current source byte selection.
    fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        self.surface
            .read(cx)
            .source_surface()
            .read(cx)
            .current_source_selection()
    }

    /// Delegate to the embedded `SourceSurfaceView` to restore the source byte selection, safely clamped to the document length.
    fn restore_source_selection(&self, selection: SourceSelection, cx: &mut App) {
        let source_surface = self.surface.read(cx).source_surface().clone();
        source_surface.update(cx, |source, cx| {
            source.restore_source_selection(selection, cx);
        });
    }

    /// Delegate to the embedded `SourceSurfaceView` to atomically rebind format and view mode in crash restoration metadata.
    fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &mut App,
    ) -> Result<()> {
        self.surface
            .read(cx)
            .source_surface()
            .read(cx)
            .rebind_source_recovery_format(format_id, source_language, view_mode)
    }

    /// Read-only probe of whether the structured subdomain has uncommitted inline editing input.
    fn has_pending_inline_edit(&self, cx: &App) -> bool {
        self.surface.read(cx).domain().has_pending_inline_edit()
    }

    /// Delegate to the embedded `SourceSurfaceView` to determine whether a restored unnamed document must follow the save-as flow.
    fn is_recovery_forced_save_as(&self, cx: &App) -> bool {
        self.surface
            .read(cx)
            .source_surface()
            .read(cx)
            .is_recovery_forced_save_as()
    }

    /// Synchronously return the shared lease held by the embedded `SourceSurfaceView` after in-place cross-plugin replacement.
    fn release_replaced_lease(&self, cx: &mut App) {
        let source_surface = self.surface.read(cx).source_surface().clone();
        source_surface.update(cx, |source, _| source.release_replaced_lease());
    }

    fn title(&self, cx: &App) -> SharedString {
        self.surface
            .read(cx)
            .source_surface()
            .read(cx)
            .localized_title(cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.surface.read(cx).source_surface().read(cx).is_dirty()
    }

    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.surface.read(cx).capabilities(cx)
    }

    fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        self.surface.read(cx).available_modes(cx)
    }

    fn active_mode(&self, cx: &App) -> Option<DocumentMode> {
        Some(self.surface.read(cx).view_mode().to_document_mode())
    }

    fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        if !selection_only {
            return None;
        }
        self.surface
            .read(cx)
            .selected_text_snapshot(cx)
            .filter(|selected| !selected.is_empty())
            .map(ExportPayload::PlainText)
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

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        let view = self.surface.read(cx);
        let src = view.source_surface().read(cx);
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id.clone(),
            file_path: src.file_path(),
            shared_document_id: src.shared_document_id(),
            dirty: src.is_dirty(),
            view_state: view.serialize_view_state(cx),
        }
    }

    fn fork_view(&self, _window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        let new_item_id = PaneItemId::new();
        let (mode, split_ratio, source_entity, format_id) = {
            let view = self.surface.read(cx);
            (
                view.view_mode(),
                view.split_ratio(),
                view.source_surface().clone(),
                self.format_id.clone(),
            )
        };
        let config = StructuredSurfaceConfig {
            item_id: new_item_id,
            initial_mode: mode,
            split_ratio,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
        };
        let forked_surface = StructuredSurfaceView::fork_from_existing(
            &source_entity,
            format_id.clone(),
            config,
            cx,
        )?;
        Ok(StructuredPaneItemHandle::new(
            new_item_id,
            format_id,
            forked_surface,
            self.options.clone(),
        )
        .into_any())
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        self.surface
            .read(cx)
            .source_surface()
            .read(cx)
            .prepare_save(mode)
    }

    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        let source_surface = self.surface.read(cx).source_surface().clone();
        source_surface.update(cx, |source, cx| {
            source.execute_save(target_path, convert_to_utf8, cx)
        })?;
        self.surface.update(cx, |view, cx| {
            view.rebuild_projection(cx);
            cx.notify();
        });
        Ok(())
    }

    fn encoding(&self, cx: &App) -> TextEncoding {
        self.surface.read(cx).source_surface().read(cx).encoding()
    }

    fn content_revision(&self, cx: &App) -> Option<gmark_document_core::DocumentRevision> {
        Some(gmark_document_core::DocumentRevision(
            self.surface
                .read(cx)
                .source_surface()
                .read(cx)
                .document()
                .revision(),
        ))
    }

    fn has_external_conflict(&self, cx: &App) -> bool {
        self.surface
            .read(cx)
            .source_surface()
            .read(cx)
            .has_external_conflict()
    }

    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<DiscardOutcome> {
        let source_surface = self.surface.read(cx).source_surface().clone();
        source_surface.update(cx, |source, _| {
            source.discard_unsaved(expected_owned_leases)
        })
    }

    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        let source_surface = self.surface.read(cx).source_surface().clone();
        source_surface.update(cx, |source, _| source.checkpoint_discarded_recovery())
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        let source_surface = self.surface.read(cx).source_surface().clone();
        source_surface.update(cx, |source, cx| source.reload_from_disk(cx))?;
        self.surface.update(cx, |view, cx| {
            view.rebuild_projection(cx);
            cx.notify();
        });
        Ok(())
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        self.surface.read(cx).status_bar_contribution(cx)
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.surface.read(cx).outline_contribution(cx)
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
            "json" => "icon/ui/code.svg",
            "json_lines" | "jsonl" => "icon/ui/list.svg",
            "csv" | "tsv" => "icon/ui/table.svg",
            _ => "icon/ui/code.svg",
        };
        Some(path.into())
    }

    fn document_menu_contribution(
        &self,
        cx: &App,
    ) -> Option<gmark_plugin_sdk::DocumentMenuContribution> {
        Some(crate::menu::build_structured_menu_contribution(
            &self.format_id,
            self.capabilities(cx),
            cx,
        ))
    }
}

/// Plugin factory covering `FormatId::JSON`, `FormatId::JSON_LINES`, `FormatId::CSV`, and `FormatId::TSV`.
pub struct StructuredPluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    options: StructuredOpenOptions,
}

impl StructuredPluginFactory {
    /// Constructs a factory matching the built-in `"gmark.structured"` descriptor.
    #[must_use]
    pub fn new(options: StructuredOpenOptions) -> Self {
        let descriptor = builtin_structured_descriptor();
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

    /// Wraps this factory in `Arc<Self>` ready for `PluginFactoryRegistry::register`.
    #[must_use]
    pub fn into_arc(self) -> Arc<Self> {
        Arc::new(self)
    }

    /// Opens or creates a concrete [`StructuredPaneItemHandle`] for a structured format request.
    pub fn create_structured_handle(
        &self,
        open: DocumentOpenRequest,
        cx: &mut App,
    ) -> Result<StructuredPaneItemHandle> {
        let format_id = open.format_id.clone();
        let (doc, probe) = match open.path.as_deref() {
            Some(path) => SharedSourceDocument::open_path(
                path,
                format_id.clone(),
                self.options.loading_policy,
                self.options.service.as_ref(),
            )?,
            None => SharedSourceDocument::new_untitled(
                format_id.clone(),
                default_untitled_body(&format_id),
            )?,
        };
        Ok(self.build_handle_from_shared(open, doc, probe, cx))
    }

    /// Assemble the structured handle using an existing `SharedSourceDocument` and `OpenProbe`, ensuring normal open and
    /// shared lease takeover have consistent restoration behavior for `initial_view`, `split_ratio`, and `view_state`.
    fn build_handle_from_shared(
        &self,
        open: DocumentOpenRequest,
        doc: SharedSourceDocument,
        probe: OpenProbe,
        cx: &mut App,
    ) -> StructuredPaneItemHandle {
        let item_id = open.item_id.unwrap_or_default();
        let format_id = open.format_id;
        let initial_mode = open
            .view_state
            .as_ref()
            .and_then(|s| s.view_mode.as_deref())
            .and_then(StructuredViewMode::from_mode_str)
            .or_else(|| {
                open.initial_view
                    .as_ref()
                    .map(StructuredViewMode::from_document_view_id)
            })
            .unwrap_or(StructuredViewMode::Live);
        let split_ratio = open
            .view_state
            .as_ref()
            .and_then(|s| s.split_ratio)
            .unwrap_or(DEFAULT_SPLIT_RATIO);

        let config = StructuredSurfaceConfig {
            item_id,
            initial_mode,
            split_ratio,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
        };
        let file_path = open.path;
        let view_state = open.view_state;
        let view_format_id = format_id.clone();
        let surface = cx.new(|cx| {
            let mut view = StructuredSurfaceView::new_from_shared(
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
        StructuredPaneItemHandle::new(item_id, format_id, surface, self.options.clone())
    }
}

impl DocumentPluginFactory for StructuredPluginFactory {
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
        self.create_structured_handle(open, cx)
            .map(StructuredPaneItemHandle::into_any)
    }

    /// Declare zero-copy shared lease takeover support only for the structured formats handled by this plugin.
    fn supports_shared_lease(&self, format: &FormatId) -> bool {
        *format == FormatId::JSON
            || *format == FormatId::JSON_LINES
            || *format == FormatId::CSV
            || *format == FormatId::TSV
    }

    /// Take over a document based on an existing shared lease and construct a structured view.
    ///
    /// Strictly preserve the original bytes in the lease and never call `default_untitled_body` to inject `"{}\n"`,
    /// preventing cross-plugin format switching from breaking empty documents, undo stacks, or byte-level content consistency.
    fn create_item_from_shared_lease(
        &self,
        open: DocumentOpenRequest,
        lease: DocumentLease,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        if !self.supports_shared_lease(&open.format_id) {
            return Err(anyhow::anyhow!(
                "structured plugin does not support shared-lease creation for format '{}'",
                open.format_id
            ));
        }
        let (doc, probe) = SharedSourceDocument::from_existing_lease(
            lease,
            open.format_id.clone(),
            open.path.as_deref(),
        )?;
        Ok(self
            .build_handle_from_shared(open, doc, probe, cx)
            .into_any())
    }

    /// Declares built-in Structured Data commands scoped to `gmark.structured` formats.
    fn command_contributions(&self) -> Vec<CommandContribution> {
        use gmark_plugin_sdk::contributions::CommandCapability;
        let cmd = |id: &'static str,
                   title: &'static str,
                   command: DocumentCommand,
                   format_ids: Vec<FormatId>| CommandContribution {
            id: CommandId::new(id),
            plugin_id: Some(PluginId::new("gmark.structured")),
            title: title.into(),
            category: Some("Structured Data".into()),
            shortcut: None,
            command,
            format_ids,
            capability: CommandCapability::SupportsViewModes,
        };
        vec![
            cmd(
                "structured.show_structure",
                "Show Structure View",
                DocumentCommand::ShowStructureView,
                vec![
                    FormatId::JSON,
                    FormatId::JSON_LINES,
                    FormatId::CSV,
                    FormatId::TSV,
                ],
            ),
            cmd(
                "structured.toggle_inspector",
                "Toggle Structured Inspector",
                DocumentCommand::ShowStructuredInspector,
                vec![FormatId::JSON],
            ),
            cmd(
                "structured.focus_filter",
                "Focus Structured Filter",
                DocumentCommand::FocusStructuredFilter,
                vec![FormatId::JSON_LINES, FormatId::CSV, FormatId::TSV],
            ),
            cmd(
                "structured.focus_columns",
                "Focus Structured Columns",
                DocumentCommand::FocusStructuredColumns,
                vec![FormatId::CSV, FormatId::TSV],
            ),
        ]
    }
}

fn default_untitled_body(format_id: &FormatId) -> &'static str {
    if *format_id == FormatId::JSON {
        "{}\n"
    } else {
        ""
    }
}

/// Returns the canonical `"gmark.structured"` descriptor from `DocumentPluginRegistry`.
#[must_use]
pub fn builtin_structured_descriptor() -> DocumentPluginDescriptor {
    let registry = DocumentPluginRegistry::builtin_default();
    if let Some(desc) = registry.get("gmark.structured").cloned() {
        return desc;
    }
    let builtin_formats = FormatRegistry::builtin_default();
    let formats = [
        FormatId::JSON,
        FormatId::JSON_LINES,
        FormatId::CSV,
        FormatId::TSV,
    ]
    .into_iter()
    .filter_map(|id| builtin_formats.get(id).cloned())
    .collect();
    DocumentPluginDescriptor {
        id: Cow::Borrowed("gmark.structured"),
        display_name: Cow::Borrowed("Structured Data"),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed(
            "Built-in JSON, JSONL, CSV and TSV structured views (Live/Source/Split/Preview)",
        ),
        formats,
        provided_views: vec![
            DocumentViewId::source(),
            DocumentViewId::json_graph(),
            DocumentViewId::json_structure(),
            DocumentViewId::delimited_table(),
        ],
        capabilities: DocumentCapabilities::structured(),
        supports_recovery: true,
        supports_external_watch: true,
    }
}
