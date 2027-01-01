// @author kongweiguang

//! `MarkdownPluginFactory` (implemented as `DocumentPluginFactory`) and reentrancy guard `MarkdownPaneItemHandle` (implemented as `PaneItemHandle`).
//!
//! Covers `FormatId::MARKDOWN` (large Markdown >16 MiB is automatically downgraded by `OpenRouter` to `gmark-plugin-source` Paged Source);
//! all `PaneItemHandle` methods strictly take `&self` to prevent reentrancy while the shell holds locks, with full v1-v10 typed session round-tripping.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, DocumentService};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentBackendKind, DocumentCapabilities, DocumentFormat, DocumentMode, DocumentModeOption,
    DocumentViewId, FormatId, FormatRegistry, LoadingPolicy, SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentHandle, DocumentId, DocumentLease, DocumentViewInstanceId};
use gmark_paged_document::{OpenProbe, OpenStrategy, ProbeOptions};
use gmark_plugin_sdk::{
    AnyPaneItem, CommandContribution, CommandDispatchResult, CommandId, DetachGuard,
    DetachedPaneState, DiscardOutcome, DocumentCommand, DocumentEditBlock, DocumentOpenRequest,
    DocumentPluginFactory, ExportPayload, OutlineContribution, PaneItemEventSink, PaneItemHandle,
    PaneItemId, PanePersistencePolicy, PluginId, PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gpui::{
    AnyView, App, AppContext as _, Entity, FocusHandle, Focusable as _, SharedString, Window,
};

use crate::link_completion::WorkspaceMarkdownProvider;
use crate::view::{
    DEFAULT_SPLIT_RATIO, MarkdownView, MarkdownViewConfig, MarkdownViewMode, SharedMarkdownDocument,
};

/// Constructing the injectable runtime options for `MarkdownPluginFactory`.
#[derive(Clone, Default)]
pub struct MarkdownOpenOptions {
    pub service: Option<DocumentService>,
    pub loading_policy: LoadingPolicy,
    pub recovery_dir: Option<PathBuf>,
    pub event_sink: Option<PaneItemEventSink>,
    /// Workplace files and snapshots; Wiki filters support Markdown, with standard links overwriting files/pictures and heading targets.
    pub workspace_markdown_provider: Option<WorkspaceMarkdownProvider>,
}

/// A strictly reentrancy guard for Markdown `PaneItemHandle` is delegated internally to `Entity<MarkdownView>`."
#[derive(Clone)]
pub struct MarkdownPaneItemHandle {
    item_id: PaneItemId,
    view: Entity<MarkdownView>,
    options: MarkdownOpenOptions,
}

impl MarkdownPaneItemHandle {
    /// Wrap the existing `Entity<MarkdownView>` as a reentrancy guard.
    #[must_use]
    pub fn new(
        item_id: PaneItemId,
        view: Entity<MarkdownView>,
        options: MarkdownOpenOptions,
    ) -> Self {
        Self {
            item_id,
            view,
            options,
        }
    }

    /// Return to the underlying level `Entity<MarkdownView>` for integration testing or direct observation by the host.
    #[must_use]
    pub fn markdown_view(&self) -> &Entity<MarkdownView> {
        &self.view
    }

    /// Converted to the `AnyPaneItem` type, which represents deletion.
    #[must_use]
    pub fn into_any(self) -> AnyPaneItem {
        AnyPaneItem::new(self)
    }
}

impl PaneItemHandle for MarkdownPaneItemHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        FormatId::MARKDOWN
    }

    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.view.read(cx).file_path()
    }

    fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        self.view.read(cx).shared_document_id()
    }

    fn shared_text_handle(&self, cx: &App) -> Option<DocumentHandle> {
        Some(self.view.read(cx).document().handle())
    }

    fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        self.view.read(cx).current_source_selection(cx)
    }

    fn restore_source_selection(&self, selection: SourceSelection, cx: &mut App) {
        self.view.update(cx, |view, cx| {
            view.restore_source_selection(selection, cx);
        });
    }

    fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &mut App,
    ) -> Result<()> {
        self.view.update(cx, |view, cx| {
            view.commit_recovery_format_rebind(format_id, source_language, view_mode, cx)
        })
    }

    fn has_pending_inline_edit(&self, cx: &App) -> bool {
        self.view.read(cx).has_pending_recovery_input()
    }

    fn is_recovery_forced_save_as(&self, cx: &App) -> bool {
        self.view.read(cx).is_recovery_forced_save_as()
    }

    fn release_replaced_lease(&self, cx: &mut App) {
        self.view
            .update(cx, |view, cx| view.release_replaced_lease(cx));
    }

    fn title(&self, cx: &App) -> SharedString {
        self.view.read(cx).localized_title(cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.view.read(cx).is_dirty()
    }

    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.view.read(cx).capabilities()
    }

    fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        let ui = crate::i18n::markdown_strings(cx);
        vec![
            DocumentModeOption::new(DocumentMode::Live, ui.mode_live),
            DocumentModeOption::new(DocumentMode::Source, ui.mode_source),
            DocumentModeOption::new(DocumentMode::Split, ui.mode_split),
            DocumentModeOption::new(DocumentMode::Preview, ui.mode_preview),
        ]
    }

    fn active_mode(&self, cx: &App) -> Option<DocumentMode> {
        Some(self.view.read(cx).view_mode().to_document_mode())
    }

    fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        let view = self.view.read(cx);
        if selection_only {
            view.selected_markdown_snapshot(cx)
                .filter(|selected| !selected.is_empty())
                .map(ExportPayload::Markdown)
        } else {
            Some(ExportPayload::Markdown(view.markdown_source_snapshot(cx)))
        }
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
        self.view.update(cx, |view, cx| {
            view.dispatch_document_command(cmd, window, cx)
        })
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.view.read(cx).can_detach(cx)
    }

    fn edit_block(&self, cx: &App) -> Option<DocumentEditBlock> {
        self.view.read(cx).edit_block(cx)
    }

    fn acknowledge_bound_save(
        &self,
        target_path: &Path,
        saved_revision: gmark_document_core::DocumentRevision,
        cx: &mut App,
    ) {
        self.view.update(cx, |view, cx| {
            view.apply_save_completion(target_path, saved_revision, cx)
        });
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        let view = self.view.read(cx);
        DetachedPaneState {
            item_id: self.item_id,
            format_id: FormatId::MARKDOWN,
            file_path: view.file_path(),
            shared_document_id: view.shared_document_id(),
            dirty: view.is_dirty(),
            view_state: view.serialize_view_state(cx),
        }
    }

    fn fork_view(&self, _window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        let new_item_id = PaneItemId::new();
        let (mode, split_ratio) = {
            let view = self.view.read(cx);
            (view.view_mode(), view.split_ratio())
        };
        let config = MarkdownViewConfig {
            item_id: new_item_id,
            initial_mode: mode,
            split_ratio,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
            workspace_markdown_provider: self.options.workspace_markdown_provider.clone(),
        };
        let forked_view = MarkdownView::fork_from_existing(&self.view, config, cx)?;
        Ok(MarkdownPaneItemHandle::new(new_item_id, forked_view, self.options.clone()).into_any())
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        self.view.read(cx).prepare_save(mode)
    }

    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        self.view.update(cx, |view, cx| {
            view.execute_save(target_path, convert_to_utf8, cx)
        })
    }

    fn encoding(&self, cx: &App) -> TextEncoding {
        self.view.read(cx).encoding()
    }

    fn content_revision(&self, cx: &App) -> Option<gmark_document_core::DocumentRevision> {
        Some(gmark_document_core::DocumentRevision(
            self.view.read(cx).document().revision(),
        ))
    }

    fn has_external_conflict(&self, cx: &App) -> bool {
        self.view.read(cx).has_external_conflict()
    }

    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<DiscardOutcome> {
        self.view
            .update(cx, |view, _| view.discard_unsaved(expected_owned_leases))
    }

    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.view
            .update(cx, |view, _| view.checkpoint_discarded_recovery())
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.view.update(cx, |view, cx| view.reload_from_disk(cx))
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        self.view.read(cx).status_bar_contribution_for_app(cx)
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.view.read(cx).outline_contribution(cx)
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        self.view.read(cx).accessibility_snapshot(cx)
    }

    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.view.update(cx, |view, cx| {
            view.dispatch_accessibility_action(action, window, cx)
        })
    }

    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        self.view.read(cx).serialize_view_state(cx)
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }

    /// After the focus mode/overlay is turned off, the actual focused block will be restored first,
    /// to avoid returning only to the root view, which could cause Ctrl+V and other input
    /// operations to fail. For regular tags, `focus_handle` is still used when switching between
    /// modes, to maintain the existing focus strategy.
    fn restore_focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).restore_focus_handle(cx)
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        Some("icon/workspace/markdown.svg".into())
    }

    fn document_menu_contribution(
        &self,
        cx: &App,
    ) -> Option<gmark_plugin_sdk::DocumentMenuContribution> {
        Some(self.view.read(cx).document_menu_contribution(cx))
    }
}

/// This module serves as a factory for handling embedded document plugins related to `FormatId::MARKDOWN`.
pub struct MarkdownPluginFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    options: MarkdownOpenOptions,
}

impl MarkdownPluginFactory {
    /// A plugin factory that is perfectly aligned with the `"gmark.markdown"` descriptor.
    #[must_use]
    pub fn new(options: MarkdownOpenOptions) -> Self {
        let descriptor = builtin_markdown_descriptor();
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

    /// The package is labeled as `Arc<Self>` in order to be registered with `PluginFactoryRegistry`.
    #[must_use]
    pub fn into_arc(self) -> Arc<Self> {
        Arc::new(self)
    }

    /// Based on the configuration of the "Open Request" and "Factory Options" views, it allows for the unified processing of disk opening and sharing lease management.
    fn build_view_config(&self, open: &DocumentOpenRequest) -> (PaneItemId, MarkdownViewConfig) {
        let item_id = open.item_id.unwrap_or_default();
        let initial_mode = open
            .view_state
            .as_ref()
            .and_then(|state| state.view_mode.as_deref())
            .and_then(MarkdownViewMode::from_mode_str)
            .or_else(|| {
                open.initial_view
                    .as_ref()
                    .map(MarkdownViewMode::from_document_view_id)
            })
            .unwrap_or(MarkdownViewMode::Live);
        let split_ratio = open
            .view_state
            .as_ref()
            .and_then(|state| state.split_ratio)
            .unwrap_or(DEFAULT_SPLIT_RATIO);

        let config = MarkdownViewConfig {
            item_id,
            initial_mode,
            split_ratio,
            recovery_dir: self.options.recovery_dir.clone(),
            event_sink: self.options.event_sink.clone(),
            workspace_markdown_provider: self.options.workspace_markdown_provider.clone(),
        };
        (item_id, config)
    }

    /// Press `DocumentOpenRequest` to open a disk document or create an empty, unnamed Markdown handle.
    pub fn create_markdown_handle(
        &self,
        open: DocumentOpenRequest,
        cx: &mut App,
    ) -> Result<MarkdownPaneItemHandle> {
        let (item_id, config) = self.build_view_config(&open);

        let (document, probe) = match open.path.as_deref() {
            Some(path) => SharedMarkdownDocument::open_path(
                path,
                self.options.loading_policy,
                self.options.service.as_ref(),
            )?,
            None => SharedMarkdownDocument::new_untitled("")?,
        };
        let file_path = open.path.clone();
        let view_state = open.view_state.clone();
        let view = cx.new(|cx| {
            let mut instance =
                MarkdownView::new_from_shared(document, probe, file_path, config, cx);
            if let Some(state) = &view_state {
                instance.restore_view_state(state, cx);
            }
            instance
        });
        Ok(MarkdownPaneItemHandle::new(
            item_id,
            view,
            self.options.clone(),
        ))
    }
}

impl DocumentPluginFactory for MarkdownPluginFactory {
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
        self.create_markdown_handle(open, cx)
            .map(MarkdownPaneItemHandle::into_any)
    }

    fn supports_shared_lease(&self, format: &FormatId) -> bool {
        *format == FormatId::MARKDOWN
    }

    /// When switching between plugins to Markdown, the existing shared leases are directly reused. This does not trigger any disk operations and the recovery format is not overwritten during the candidate construction period.
    ///
    /// After construction, it is necessary to verify that `MarkdownView` and the embedded
    /// `SourceSurfaceView` are both bound to the expected `DocumentId`. This prevents the
    /// underlying shared construction from failing, and ensures that the text and undo history are
    /// not silently lost when returning to a blank document.
    fn create_item_from_shared_lease(
        &self,
        open: DocumentOpenRequest,
        lease: DocumentLease,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        if open.format_id != FormatId::MARKDOWN {
            anyhow::bail!(
                "markdown plugin cannot adopt shared lease for format '{}'",
                open.format_id
            );
        }
        let handle = lease.handle();
        let (expected_doc_id, probe) = {
            let controller = handle
                .lock()
                .map_err(|error| anyhow::anyhow!(error.to_string()))?;
            let doc_id = controller.document_id();
            let session = controller.session();
            if session.store.kind() != DocumentBackendKind::Resident {
                anyhow::bail!("markdown shared-lease handoff requires a resident document backend");
            }
            let len = session.len();
            let encoding = session.profile.encoding.clone();
            let estimated_lines = session.line_count().max(1);
            let probe = OpenProbe {
                len,
                identity: gmark_paged_document::FileIdentity {
                    path: open.path.clone().unwrap_or_default(),
                    len,
                    modified_nanos: None,
                    os_file_id: None,
                },
                options: ProbeOptions::default(),
                format: DocumentFormat::Markdown,
                encoding,
                strategy: OpenStrategy::Resident,
                force_safe_source: false,
                estimated_lines,
                estimated_structural_units: 0,
            };
            (doc_id, probe)
        };

        let (item_id, mut config) = self.build_view_config(&open);
        // During the candidate construction period, recovery_dir is temporarily suspended to
        // prevent workers from starting up prematurely or sending outdated configuration data. The
        // formatting of submitted data is handled by commit_recovery_format_rebind after the
        // transaction is successfully completed.
        let recovery_dir = config.recovery_dir.take();
        let document =
            SharedMarkdownDocument::from_handle(handle, lease, DocumentViewInstanceId::new())?;
        let file_path = open.path.clone();
        let view_state = open.view_state.clone();
        let view = cx.new(|cx| {
            let mut instance =
                MarkdownView::new_from_shared(document, probe, file_path, config, cx);
            instance.set_recovery_dir(recovery_dir);
            if let Some(state) = &view_state {
                instance.restore_view_state(state, cx);
            }
            instance
        });

        let view_doc_id = view.read(cx).shared_document_id();
        let source_doc_id = view.read(cx).source_surface().read(cx).shared_document_id();
        if view_doc_id != Some(expected_doc_id) || source_doc_id != Some(expected_doc_id) {
            anyhow::bail!(
                "markdown shared-lease handoff lost document identity (expected {expected_doc_id:?}, view={view_doc_id:?}, source={source_doc_id:?})"
            );
        }

        Ok(MarkdownPaneItemHandle::new(item_id, view, self.options.clone()).into_any())
    }

    fn command_contributions(&self) -> Vec<CommandContribution> {
        use gmark_plugin_sdk::contributions::CommandCapability;
        let plugin_id = Some(PluginId::new("gmark.markdown"));
        let category = Some(SharedString::from("Markdown"));
        let format_ids = vec![FormatId::MARKDOWN];
        vec![
            CommandContribution {
                id: CommandId::new("markdown:toggle_focus_mode"),
                plugin_id: plugin_id.clone(),
                title: SharedString::from("Toggle Focus Mode"),
                category: category.clone(),
                shortcut: None,
                command: DocumentCommand::Custom("markdown:toggle_focus_mode".to_owned()),
                format_ids: format_ids.clone(),
                capability: CommandCapability::Always,
            },
            CommandContribution {
                id: CommandId::new("markdown:toggle_typewriter_mode"),
                plugin_id: plugin_id.clone(),
                title: SharedString::from("Toggle Typewriter Mode"),
                category: category.clone(),
                shortcut: None,
                command: DocumentCommand::Custom("markdown:toggle_typewriter_mode".to_owned()),
                format_ids: format_ids.clone(),
                capability: CommandCapability::Always,
            },
            CommandContribution {
                id: CommandId::new("markdown:insert_resource"),
                plugin_id,
                title: SharedString::from("Insert Resource"),
                category,
                shortcut: None,
                command: DocumentCommand::InsertResource,
                format_ids,
                capability: CommandCapability::Editable,
            },
        ]
    }
}

/// Returns the plugin descriptor `"gmark.markdown"`, ensuring it is consistent with `DocumentPluginRegistry::builtin_default()`.
#[must_use]
pub fn builtin_markdown_descriptor() -> DocumentPluginDescriptor {
    let registry = DocumentPluginRegistry::builtin_default();
    if let Some(descriptor) = registry.get("gmark.markdown").cloned() {
        return descriptor;
    }
    let formats = FormatRegistry::builtin_default()
        .get(FormatId::MARKDOWN)
        .cloned()
        .into_iter()
        .collect();
    DocumentPluginDescriptor {
        id: Cow::Borrowed("gmark.markdown"),
        display_name: Cow::Borrowed("Markdown"),
        version: Cow::Borrowed("1.0.0"),
        description: Cow::Borrowed("Built-in Markdown Live/Split/Source editor plugin"),
        formats,
        provided_views: vec![DocumentViewId::source(), DocumentViewId::markdown_live()],
        capabilities: DocumentCapabilities::markdown(),
        supports_recovery: true,
        supports_external_watch: true,
    }
}
