// @author kongweiguang

//! Re-entrancy-proof `PaneItemHandle` host contract and the type-erased handle `AnyPaneItem`.
//!
//! All methods of `AnyPaneItem(Arc<dyn PaneItemHandle>)` take `&self`, ensuring the `Workbench` never
//! initiates mutable re-entry into child views while borrowing itself or rendering; child views notify the shell back uniformly via `PaneItemEvent`
//! delivered asynchronously with `window.defer`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, DocumentRevision, FormatId,
    SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentHandle, DocumentId};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gpui::{AnyView, App, FocusHandle, SharedString, Window};

use crate::ids::PaneItemId;
use crate::types::{
    CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome, DocumentCommand,
    DocumentEditBlock, DocumentMenuContribution, ExportPayload, OutlineContribution, PaneItemEvent,
    PanePersistencePolicy, PreparedSave, SaveMode, StatusBarContribution,
};

/// Callback handle type for plugins to asynchronously report `PaneItemEvent` to the shell.
pub type PaneItemEventSink = Arc<dyn Fn(PaneItemEvent, &mut Window, &mut App) + Send + Sync>;

/// Re-entrancy-proof host contract exposed by any document plugin item to the `Workbench`.
///
/// All methods take `&self` (concrete plugins internally delegate to their own `Entity<T>`), avoiding synchronous
/// mutable re-entry while the shell holds locks.
pub trait PaneItemHandle: Send + Sync {
    /// Return the stable identifier of this view instance.
    fn item_id(&self) -> PaneItemId;

    /// Return the document format identifier.
    fn format_id(&self) -> FormatId;

    /// Return the currently bound on-disk file path (unnamed documents return `None`).
    fn file_path(&self, cx: &App) -> Option<PathBuf>;

    /// Return the underlying shared document identifier (read-only items without a shared document model return `None`).
    fn shared_document_id(&self, cx: &App) -> Option<DocumentId>;

    /// Return the underlying shared text document handle, letting cross-plugin format switching take over the same session without reloading from disk.
    ///
    /// Defaults to `None` for compatibility with read-only views and tool tabs.
    fn shared_text_handle(&self, _cx: &App) -> Option<DocumentHandle> {
        None
    }

    /// Return the current view's source byte selection, used to losslessly restore cursor and selection after cross-plugin view rebuilds.
    ///
    /// Defaults to `None`; views without source coordinate semantics need not implement this.
    fn current_source_selection(&self, _cx: &App) -> Option<SourceSelection> {
        None
    }

    /// Restore the previous source byte selection after a cross-plugin view rebuild or lease takeover.
    ///
    /// Defaults to no-op; concrete plugins should clamp safely against their own document length before applying.
    fn restore_source_selection(&self, _selection: SourceSelection, _cx: &mut App) {}

    /// Commit the target format, optional source language, and view mode after a cross-plugin switch into restoration metadata,
    /// ensuring unnamed documents rebuild as the new type rather than the old type after a crash restart.
    ///
    /// Defaults to `Ok(())` for compatibility with views that do not support restoration or need no rebinding.
    fn commit_recovery_format_rebind(
        &self,
        _format_id: &FormatId,
        _source_language: Option<&str>,
        _view_mode: &str,
        _cx: &mut App,
    ) -> Result<()> {
        Ok(())
    }

    /// Return whether the current view still has inline editing state not yet committed to the shared document controller.
    ///
    /// The shell should verify this state before performing cross-plugin format switching, avoiding loss of uncommitted temporary input.
    fn has_pending_inline_edit(&self, _cx: &App) -> bool {
        false
    }

    /// Return the suggested default extension (without leading dot) for an unnamed document's save-as dialog.
    ///
    /// Defaults to `None`, letting the shell decide based on format descriptions or fallback rules.
    fn suggested_save_extension(&self, _cx: &App) -> Option<String> {
        None
    }

    /// Return whether the current restored document must take the save-as path and is forbidden from overwriting the original path directly.
    ///
    /// Defaults to `false`; views unable to confirm disk ownership or in isolated restoration state should override to `true`.
    fn is_recovery_forced_save_as(&self, _cx: &App) -> bool {
        false
    }

    /// Return the current view's canonical source language identifier and whether it is a manual override; views that are not plain text or do not support source languages return `None`.
    ///
    /// Used by the unnamed-document same-format fast path to determine "whether it is already the same manual language" and to roll back precisely when restoration metadata commits fail.
    fn source_language_state(&self, _cx: &App) -> Option<(String, bool)> {
        None
    }

    /// Set the source language and manual override flag without triggering restoration metadata rebinding.
    ///
    /// Only for the shell to initialize candidate views, synchronize split panes, or roll back on failure during unnamed document format/language switching transactions,
    /// ensuring the shell uniformly commits exactly one restoration rebinding per transaction; regular single-view language selection still goes through `DocumentCommand::SetSourceLanguage`.
    fn apply_source_language_without_recovery(
        &self,
        _language: &str,
        _manual: bool,
        _window: &mut Window,
        _cx: &mut App,
    ) -> CommandDispatchResult {
        CommandDispatchResult::Unsupported(
            "source language override is not supported for this pane item".to_owned(),
        )
    }

    /// Synchronously release the shared `DocumentLease` held by the old view after `replace_tab_items` replacement completes.
    ///
    /// GPUI reclaims dropped `Entity<T>` lazily (`dropped_entity_ids`); if the lease is not synchronously returned here,
    /// a second switch in the same or immediately following frame would misdetect a cross-window lease and incorrectly intercept.
    fn release_replaced_lease(&self, _cx: &mut App) {}

    /// Return the current title used for Tab and window title display.
    fn title(&self, cx: &App) -> SharedString;

    /// Return whether there are currently unsaved modifications.
    fn is_dirty(&self, cx: &App) -> bool;

    /// Return the set of actually available capabilities in the current document/view mode.
    fn capabilities(&self, cx: &App) -> DocumentCapabilities;

    /// Return the list of view mode candidates the current document can actually switch to (with localized names and icon paths).
    ///
    /// Defaults to an empty list; plugins supporting multiple view modes should override this so the status bar mode selector needs zero hardcoding.
    fn available_modes(&self, _cx: &App) -> Vec<DocumentModeOption> {
        Vec::new()
    }

    /// Return the currently active strongly-typed view mode; single-view or tool tabs return `None` by default.
    fn active_mode(&self, _cx: &App) -> Option<DocumentMode> {
        None
    }

    /// Extract the strongly-typed content payload for full-text or selection export on demand, eliminating `AnyView::downcast` coupling at the composition root.
    ///
    /// - When `selection_only == true` and there is no valid selection, must return `None` and must not silently fall back to the full text;
    /// - documents or views that do not support export return `None`.
    fn export_payload(&self, _selection_only: bool, _cx: &App) -> Option<ExportPayload> {
        None
    }

    /// Return the session persistence and single-instance policy of the current pane item, defaulting to regular `SessionDocument`.
    fn persistence_policy(&self) -> PanePersistencePolicy {
        PanePersistencePolicy::SessionDocument
    }

    /// Consume a semantic document command from the `Workbench`.
    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult;

    /// Evaluate whether this view may currently be unloaded, moved, or closed.
    fn can_detach(&self, cx: &App) -> DetachGuard;

    /// Return the precise reason the current view rejects diff merging; default allows, plugins must cover read-only/encoding-lock/IME gates.
    fn edit_block(&self, _cx: &App) -> Option<DocumentEditBlock> {
        None
    }

    /// After the host finishes writing the shared document to disk with a binding snapshot, synchronously notify the view to perform conflict cleanup, path sync, and recovery checkpointing.
    ///
    /// `saved_revision` is the revision of the binding write snapshot; the recovery log may only be cleaned when the current session still sits at that revision,
    /// preventing late acknowledgments from mistakenly deleting new recovery log entries typed during the write. Defaults to no-op for compatibility with tool items.
    fn acknowledge_bound_save(
        &self,
        _target_path: &Path,
        _saved_revision: DocumentRevision,
        _cx: &mut App,
    ) {
    }

    /// Collect a detachment snapshot for cross-pane migration or session persistence.
    fn detach_state(&self, cx: &App) -> DetachedPaneState;

    /// Create an independent view instance (independent cursor, scrolling, and view mode) for the same underlying shared document.
    fn fork_view(&self, window: &mut Window, cx: &mut App) -> Result<AnyPaneItem>;

    /// Evaluate and return the save preparation result (including save-as, non-UTF-8 encoding, and external conflict gates).
    fn prepare_save(
        &self,
        mode: SaveMode,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave>;

    /// Execute the on-disk save according to the final path given by the close workflow or save command.
    ///
    /// The default implementation first validates saveability through `prepare_save`: success only on `Ready`/`NotDirty`;
    /// if `Unsupported` or an unresolved gate state is returned, explicitly return `Err`, preventing the close flow from swallowing save failures and silently losing data.
    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        let mode = if convert_to_utf8 {
            SaveMode::SaveAsUtf8(target_path.to_path_buf())
        } else {
            SaveMode::SaveAs(target_path.to_path_buf())
        };
        match self.prepare_save(mode, window, cx)? {
            PreparedSave::Ready { .. } | PreparedSave::NotDirty => Ok(()),
            PreparedSave::Unsupported(reason) => Err(anyhow::anyhow!(reason)),
            PreparedSave::NeedsSaveAs => {
                Err(anyhow::anyhow!("save requires an explicit target path"))
            }
            PreparedSave::NeedsEncodingConfirmation { encoding, .. } => Err(anyhow::anyhow!(
                "encoding conversion confirmation required before saving ({encoding:?})"
            )),
            PreparedSave::NeedsExternalConflictResolution { target_path } => Err(anyhow::anyhow!(
                "external file conflict must be resolved before saving '{}'",
                target_path.display()
            )),
        }
    }

    /// Return the current document encoding; defaults to UTF-8 without BOM.
    fn encoding(&self, _cx: &App) -> TextEncoding {
        TextEncoding::Utf8 { bom: false }
    }

    /// Return the shared document's current content revision, so encoding confirmation and pre-write verification can re-check that target content is unmodified.
    ///
    /// Defaulting to None only accommodates tool items without shared body text; editable text views must override and return the
    /// Controller revision, otherwise cross-pane confirmation can only validate item and path but cannot reject stale confirmations.
    fn content_revision(&self, _cx: &App) -> Option<DocumentRevision> {
        None
    }

    /// Return whether there is currently an unresolved on-disk external conflict; default `false`.
    fn has_external_conflict(&self, _cx: &App) -> bool {
        false
    }

    /// Safely discard unsaved modifications after confirming the expected held lease count.
    fn discard_unsaved(&self, expected_owned_leases: usize, cx: &mut App)
    -> Result<DiscardOutcome>;

    /// After the shared document's modifications are discarded, notify associated views to synchronously clean up/checkpoint their recovery state.
    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()>;

    /// Reload the underlying document content from disk.
    fn reload_from_disk(&self, cx: &mut App) -> Result<()>;

    /// Contribute bottom status bar segment information.
    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution;

    /// Contribute document outline entries.
    fn outline_contribution(&self, cx: &App) -> OutlineContribution;

    /// Generate a pane snapshot for consumption by the platform accessibility bridge.
    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot;

    /// Consume pane semantic actions from the platform accessibility bridge.
    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool;

    /// Serialize strongly-typed view state compatible with `WorkspaceSession` v1-v10.
    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState;

    /// Return the GPUI focus handle of this item's main editing area or content container.
    fn focus_handle(&self, cx: &App) -> FocusHandle;

    /// Return the keyboard focus handle to restore after a modal/overlay closes; defaults to the main focus handle.
    /// Editable document items may override this with the currently actually focused block, avoiding paste and input landing nowhere due to temporary focus ownership.
    fn restore_focus_handle(&self, cx: &App) -> FocusHandle {
        self.focus_handle(cx)
    }

    /// Return the GPUI `AnyView` to mount into the pane body area.
    fn view(&self) -> AnyView;

    /// Optional Tab leading icon path (default `None`).
    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        None
    }

    /// Optional top-bar exclusive format menu contribution (default `None`, for which `gmark-workbench` automatically builds the standard menu by `FormatId`).
    fn document_menu_contribution(&self, _cx: &App) -> Option<DocumentMenuContribution> {
        None
    }
}

/// Lightweight `Clone` re-entrancy-proof handle wrapping `Arc<dyn PaneItemHandle>`.
#[derive(Clone)]
pub struct AnyPaneItem(pub Arc<dyn PaneItemHandle>);

impl std::fmt::Debug for AnyPaneItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnyPaneItem")
            .field("item_id", &self.0.item_id())
            .field("format_id", &self.0.format_id())
            .finish()
    }
}

impl PartialEq for AnyPaneItem {
    fn eq(&self, other: &Self) -> bool {
        self.0.item_id() == other.0.item_id()
    }
}

impl Eq for AnyPaneItem {}

impl AnyPaneItem {
    /// Construct a type-erased handle from a concrete `PaneItemHandle` implementation.
    #[must_use]
    pub fn new(handle: impl PaneItemHandle + 'static) -> Self {
        Self(Arc::new(handle))
    }

    /// Construct a handle from an existing `Arc`.
    #[must_use]
    pub fn from_arc(handle: Arc<dyn PaneItemHandle>) -> Self {
        Self(handle)
    }

    /// Return the underlying read-only trait object reference.
    #[must_use]
    pub fn as_handle(&self) -> &dyn PaneItemHandle {
        self.0.as_ref()
    }

    #[must_use]
    pub fn item_id(&self) -> PaneItemId {
        self.0.item_id()
    }

    #[must_use]
    pub fn format_id(&self) -> FormatId {
        self.0.format_id()
    }

    #[must_use]
    pub fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.0.file_path(cx)
    }

    #[must_use]
    pub fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        self.0.shared_document_id(cx)
    }

    /// Forward the underlying shared text handle query, letting cross-plugin format switching reuse the same document session.
    #[must_use]
    pub fn shared_text_handle(&self, cx: &App) -> Option<DocumentHandle> {
        self.0.shared_text_handle(cx)
    }

    /// Forward the current source byte selection snapshot query.
    #[must_use]
    pub fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        self.0.current_source_selection(cx)
    }

    /// Forward source byte selection restoration requests.
    pub fn restore_source_selection(&self, selection: SourceSelection, cx: &mut App) {
        self.0.restore_source_selection(selection, cx);
    }

    /// Forward restoration metadata format rebinding commit requests.
    pub fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &mut App,
    ) -> Result<()> {
        self.0
            .commit_recovery_format_rebind(format_id, source_language, view_mode, cx)
    }

    /// Forward uncommitted inline editing state checks.
    #[must_use]
    pub fn has_pending_inline_edit(&self, cx: &App) -> bool {
        self.0.has_pending_inline_edit(cx)
    }

    /// Forward the unnamed document suggested save extension query (without leading dot).
    #[must_use]
    pub fn suggested_save_extension(&self, cx: &App) -> Option<String> {
        self.0.suggested_save_extension(cx)
    }

    /// Forward the determination of whether a restored document forces save-as.
    #[must_use]
    pub fn is_recovery_forced_save_as(&self, cx: &App) -> bool {
        self.0.is_recovery_forced_save_as(cx)
    }

    /// Forward the current source language canonical name and manual override state query.
    #[must_use]
    pub fn source_language_state(&self, cx: &App) -> Option<(String, bool)> {
        self.0.source_language_state(cx)
    }

    /// Forward source language setting requests without restoration side effects (dedicated to unnamed switching transactions and rollback).
    pub fn apply_source_language_without_recovery(
        &self,
        language: &str,
        manual: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        self.0
            .apply_source_language_without_recovery(language, manual, window, cx)
    }

    /// Forward synchronous release requests for the replaced old view's shared lease.
    pub fn release_replaced_lease(&self, cx: &mut App) {
        self.0.release_replaced_lease(cx);
    }

    #[must_use]
    pub fn title(&self, cx: &App) -> SharedString {
        self.0.title(cx)
    }

    #[must_use]
    pub fn is_dirty(&self, cx: &App) -> bool {
        self.0.is_dirty(cx)
    }

    #[must_use]
    pub fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.0.capabilities(cx)
    }

    #[must_use]
    pub fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        self.0.available_modes(cx)
    }

    #[must_use]
    pub fn active_mode(&self, cx: &App) -> Option<DocumentMode> {
        self.0.active_mode(cx)
    }

    #[must_use]
    pub fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        self.0.export_payload(selection_only, cx)
    }

    #[must_use]
    pub fn persistence_policy(&self) -> PanePersistencePolicy {
        self.0.persistence_policy()
    }

    pub fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        self.0.dispatch_command(cmd, window, cx)
    }

    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        self.0.can_detach(cx)
    }

    #[must_use]
    pub fn edit_block(&self, cx: &App) -> Option<DocumentEditBlock> {
        self.0.edit_block(cx)
    }

    pub fn acknowledge_bound_save(
        &self,
        target_path: &Path,
        saved_revision: DocumentRevision,
        cx: &mut App,
    ) {
        self.0
            .acknowledge_bound_save(target_path, saved_revision, cx);
    }

    #[must_use]
    pub fn detach_state(&self, cx: &App) -> DetachedPaneState {
        self.0.detach_state(cx)
    }

    pub fn fork_view(&self, window: &mut Window, cx: &mut App) -> Result<Self> {
        self.0.fork_view(window, cx)
    }

    pub fn prepare_save(
        &self,
        mode: SaveMode,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        self.0.prepare_save(mode, window, cx)
    }

    pub fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        self.0
            .execute_save(target_path, convert_to_utf8, window, cx)
    }

    #[must_use]
    pub fn encoding(&self, cx: &App) -> TextEncoding {
        self.0.encoding(cx)
    }

    #[must_use]
    pub fn content_revision(&self, cx: &App) -> Option<DocumentRevision> {
        self.0.content_revision(cx)
    }

    #[must_use]
    pub fn has_external_conflict(&self, cx: &App) -> bool {
        self.0.has_external_conflict(cx)
    }

    pub fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<DiscardOutcome> {
        self.0.discard_unsaved(expected_owned_leases, cx)
    }

    pub fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.0.checkpoint_discarded_recovery(cx)
    }

    pub fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.0.reload_from_disk(cx)
    }

    #[must_use]
    pub fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        self.0.status_bar_contribution(cx)
    }

    #[must_use]
    pub fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.0.outline_contribution(cx)
    }

    #[must_use]
    pub fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        self.0.accessibility_snapshot(cx)
    }

    pub fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.0.dispatch_accessibility_action(action, window, cx)
    }

    #[must_use]
    pub fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        self.0.serialize_view_state(cx)
    }

    #[must_use]
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.0.focus_handle(cx)
    }

    /// Forward restore-focus requests: when a modal/overlay closes, prefer returning to the actually focused editing block inside the item;
    /// tool items not overriding this capability fall back to the main focus handle via the trait default implementation.
    #[must_use]
    pub fn restore_focus_handle(&self, cx: &App) -> FocusHandle {
        self.0.restore_focus_handle(cx)
    }

    #[must_use]
    pub fn view(&self) -> AnyView {
        self.0.view()
    }

    #[must_use]
    pub fn icon_path(&self, cx: &App) -> Option<SharedString> {
        self.0.icon_path(cx)
    }

    #[must_use]
    pub fn document_menu_contribution(&self, cx: &App) -> Option<DocumentMenuContribution> {
        self.0.document_menu_contribution(cx)
    }
}
