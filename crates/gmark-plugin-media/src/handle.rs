// @author kongweiguang

//! Non-reentrant `PaneItemHandle` wrapper (`MediaPaneItemHandle`) for `ImagePreviewView`,
//! `SvgPreviewView`, and `OpenFailureView`.
//!
//! Every method takes `&self` and delegates to its underlying GPUI `Entity<T>` so
//! `Workbench` never suffers mutable re-entrancy while rendering or traversing panes.

mod chrome;
mod commands;
mod menu;

use std::path::{Path, PathBuf};

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, DocumentRevision, FormatId,
    SourceSelection, TextEncoding,
};
use gmark_document_runtime::{DocumentHandle, DocumentId};
use gmark_plugin_sdk::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, ExportPayload, OutlineContribution, PaneItemHandle, PaneItemId,
    PanePersistencePolicy, PreparedSave, SaveMode, StatusBarContribution,
};
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gpui::{AnyView, App, Entity, FocusHandle, Focusable as _, SharedString, Window};

use crate::image_view::ImagePreviewView;
use crate::open_failure_view::OpenFailureView;
use crate::svg_document::SvgDocumentView;
use crate::svg_view::SvgPreviewView;

use chrome::{
    build_accessibility_snapshot, build_outline_contribution, build_status_bar_contribution,
};
use commands::{dispatch_media_command, fork_media_item};

pub use commands::{SAVE_AS_PATH_COMMAND_PREFIX, parse_save_as_path_command};

/// Typed GPUI entity wrapped by [`MediaPaneItemHandle`].
#[derive(Clone)]
pub enum MediaPaneItemKind {
    Image(Entity<ImagePreviewView>),
    Svg(Entity<SvgPreviewView>),
    SvgDocument {
        document: Entity<SvgDocumentView>,
        preview: Entity<SvgPreviewView>,
    },
    OpenFailure(Entity<OpenFailureView>),
}

/// `PaneItemHandle` implementation covering `FormatId::IMAGE`, `FormatId::SVG`, and `FormatId::OPEN_FAILURE`.
#[derive(Clone)]
pub struct MediaPaneItemHandle {
    item_id: PaneItemId,
    kind: MediaPaneItemKind,
}

impl MediaPaneItemHandle {
    /// Wraps an [`ImagePreviewView`] entity as a media pane item handle.
    #[must_use]
    pub const fn image(item_id: PaneItemId, view: Entity<ImagePreviewView>) -> Self {
        Self {
            item_id,
            kind: MediaPaneItemKind::Image(view),
        }
    }

    /// Wraps an [`SvgPreviewView`] entity as a media pane item handle.
    #[must_use]
    pub const fn svg(item_id: PaneItemId, view: Entity<SvgPreviewView>) -> Self {
        Self {
            item_id,
            kind: MediaPaneItemKind::Svg(view),
        }
    }

    /// Wraps a native three-mode [`SvgDocumentView`] (`Source` / `Split` / `Preview`) and its preview entity.
    #[must_use]
    pub const fn svg_document(
        item_id: PaneItemId,
        document: Entity<SvgDocumentView>,
        preview: Entity<SvgPreviewView>,
    ) -> Self {
        Self {
            item_id,
            kind: MediaPaneItemKind::SvgDocument { document, preview },
        }
    }

    /// Wraps an [`OpenFailureView`] entity as a media pane item handle.
    #[must_use]
    pub const fn open_failure(item_id: PaneItemId, view: Entity<OpenFailureView>) -> Self {
        Self {
            item_id,
            kind: MediaPaneItemKind::OpenFailure(view),
        }
    }

    /// Converts this typed handle into a type-erased [`AnyPaneItem`].
    #[must_use]
    pub fn into_any_item(self) -> AnyPaneItem {
        AnyPaneItem::new(self)
    }

    /// Returns the underlying typed media view variant.
    #[must_use]
    pub const fn kind(&self) -> &MediaPaneItemKind {
        &self.kind
    }

    /// Returns the wrapped [`ImagePreviewView`] entity if this handle represents an image preview.
    #[must_use]
    pub fn image_view(&self) -> Option<&Entity<ImagePreviewView>> {
        match &self.kind {
            MediaPaneItemKind::Image(view) => Some(view),
            _ => None,
        }
    }

    /// Returns the wrapped [`SvgPreviewView`] entity if this handle represents an SVG preview or document.
    #[must_use]
    pub fn svg_view(&self) -> Option<&Entity<SvgPreviewView>> {
        match &self.kind {
            MediaPaneItemKind::Svg(view) | MediaPaneItemKind::SvgDocument { preview: view, .. } => {
                Some(view)
            }
            _ => None,
        }
    }

    /// Returns the wrapped three-mode [`SvgDocumentView`] entity when opened as a resident SVG document.
    #[must_use]
    pub fn svg_document_view(&self) -> Option<&Entity<SvgDocumentView>> {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => Some(document),
            _ => None,
        }
    }

    /// Returns the wrapped [`OpenFailureView`] entity if this handle represents an open failure tab.
    #[must_use]
    pub fn open_failure_view(&self) -> Option<&Entity<OpenFailureView>> {
        match &self.kind {
            MediaPaneItemKind::OpenFailure(view) => Some(view),
            _ => None,
        }
    }
}

impl PaneItemHandle for MediaPaneItemHandle {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    fn format_id(&self) -> FormatId {
        match &self.kind {
            MediaPaneItemKind::Image(_) => FormatId::IMAGE,
            MediaPaneItemKind::Svg(_) | MediaPaneItemKind::SvgDocument { .. } => FormatId::SVG,
            MediaPaneItemKind::OpenFailure(_) => FormatId::OPEN_FAILURE,
        }
    }

    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        match &self.kind {
            MediaPaneItemKind::Image(view) => Some(view.read(cx).path().to_path_buf()),
            MediaPaneItemKind::Svg(view) => view.read(cx).path().map(PathBuf::from),
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).source_view().read(cx).file_path()
            }
            MediaPaneItemKind::OpenFailure(view) => Some(view.read(cx).path().to_path_buf()),
        }
    }

    fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        match &self.kind {
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => None,
            MediaPaneItemKind::Svg(view) => view.read(cx).shared_document_id(),
            MediaPaneItemKind::SvgDocument { document, .. } => document
                .read(cx)
                .source_view()
                .read(cx)
                .shared_document_id(),
        }
    }

    /// Only three-mode SVG documents expose the underlying shared text handle, allowing lossless reuse of the same session across plugin format switches.
    fn shared_text_handle(&self, cx: &App) -> Option<DocumentHandle> {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => {
                Some(document.read(cx).source_view().read(cx).document().handle())
            }
            MediaPaneItemKind::Image(_)
            | MediaPaneItemKind::Svg(_)
            | MediaPaneItemKind::OpenFailure(_) => None,
        }
    }

    /// Return the current byte selection of the SVG source view, used to restore the cursor after cross-plugin recreation.
    fn current_source_selection(&self, cx: &App) -> Option<SourceSelection> {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => document
                .read(cx)
                .source_view()
                .read(cx)
                .current_source_selection(),
            MediaPaneItemKind::Image(_)
            | MediaPaneItemKind::Svg(_)
            | MediaPaneItemKind::OpenFailure(_) => None,
        }
    }

    /// Sync the byte selection back into the SVG source view after taking over a shared lease across plugins (clone the entity first to avoid borrow reentrancy).
    fn restore_source_selection(&self, selection: SourceSelection, cx: &mut App) {
        if let MediaPaneItemKind::SvgDocument { document, .. } = &self.kind {
            let source = document.read(cx).source_view().clone();
            source.update(cx, |s, cx| s.restore_source_selection(selection, cx));
        }
    }

    /// Commit post-format-switch recovery metadata to the SVG source view's underlying restorer.
    fn commit_recovery_format_rebind(
        &self,
        format_id: &FormatId,
        source_language: Option<&str>,
        view_mode: &str,
        cx: &mut App,
    ) -> Result<()> {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => document
                .read(cx)
                .source_view()
                .read(cx)
                .rebind_source_recovery_format(format_id, source_language, view_mode),
            MediaPaneItemKind::Image(_)
            | MediaPaneItemKind::Svg(_)
            | MediaPaneItemKind::OpenFailure(_) => Ok(()),
        }
    }

    /// Synchronously release the shared lease held by `SvgDocument`'s embedded source view after an in-place cross-plugin replacement.
    fn release_replaced_lease(&self, cx: &mut App) {
        if let MediaPaneItemKind::SvgDocument { document, .. } = &self.kind {
            let source = document.read(cx).source_view().clone();
            source.update(cx, |view, _| view.release_replaced_lease());
        }
    }

    /// Forward the decision of whether a crash-recovered untitled SVG document must go through Save As.
    fn is_recovery_forced_save_as(&self, cx: &App) -> bool {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => document
                .read(cx)
                .source_view()
                .read(cx)
                .is_recovery_forced_save_as(),
            MediaPaneItemKind::Image(_)
            | MediaPaneItemKind::Svg(_)
            | MediaPaneItemKind::OpenFailure(_) => false,
        }
    }

    /// Delegate to `SvgDocument`'s source view for a localized title (with `.svg` extension when untitled), avoiding a fallback to hardcoded `"SVG"`.
    fn title(&self, cx: &App) -> SharedString {
        match &self.kind {
            MediaPaneItemKind::Image(view) => view.read(cx).title(),
            MediaPaneItemKind::Svg(view) => view.read(cx).title(),
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).source_view().read(cx).localized_title(cx)
            }
            MediaPaneItemKind::OpenFailure(view) => view.read(cx).title(),
        }
    }

    fn is_dirty(&self, cx: &App) -> bool {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).is_dirty(),
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).source_view().read(cx).is_dirty()
            }
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => false,
        }
    }

    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        match &self.kind {
            MediaPaneItemKind::Image(_) => DocumentCapabilities {
                has_document_sidebar: true,
                ..DocumentCapabilities::read_only_media()
            },
            MediaPaneItemKind::OpenFailure(_) => DocumentCapabilities::read_only_media(),
            MediaPaneItemKind::Svg(view) => {
                let is_shared_editable = view.read(cx).shared_document_id().is_some();
                DocumentCapabilities {
                    editable: false,
                    saveable: is_shared_editable,
                    has_document_sidebar: true,
                    can_split_same_document: true,
                    supports_view_modes: true,
                    read_only_forced: !is_shared_editable,
                    ..DocumentCapabilities::read_only_media()
                }
            }
            MediaPaneItemKind::SvgDocument { document, .. } => document.read(cx).capabilities(cx),
        }
    }

    fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        let strings = || {
            cx.try_global::<gmark_ui::i18n::I18nManager>()
                .map(gmark_ui::i18n::I18nManager::strings_arc)
                .unwrap_or_else(|| std::sync::Arc::new(gmark_ui::i18n::I18nStrings::en_us()))
        };
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).available_modes(cx)
            }
            MediaPaneItemKind::Svg(_) => {
                let i18n = strings();
                vec![
                    DocumentModeOption::new(
                        DocumentMode::Source,
                        i18n.status_bar_mode_source.clone(),
                    ),
                    DocumentModeOption::new(
                        DocumentMode::Preview,
                        i18n.status_bar_mode_preview.clone(),
                    ),
                ]
            }
            MediaPaneItemKind::Image(_) => {
                let i18n = strings();
                vec![DocumentModeOption::new(
                    DocumentMode::Preview,
                    i18n.status_bar_mode_preview.clone(),
                )]
            }
            MediaPaneItemKind::OpenFailure(_) => Vec::new(),
        }
    }

    fn active_mode(&self, cx: &App) -> Option<DocumentMode> {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => {
                Some(document.read(cx).mode().to_document_mode())
            }
            MediaPaneItemKind::Svg(_) | MediaPaneItemKind::Image(_) => Some(DocumentMode::Preview),
            MediaPaneItemKind::OpenFailure(_) => None,
        }
    }

    fn export_payload(&self, selection_only: bool, cx: &App) -> Option<ExportPayload> {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).export_payload(selection_only, cx)
            }
            MediaPaneItemKind::Image(_)
            | MediaPaneItemKind::Svg(_)
            | MediaPaneItemKind::OpenFailure(_) => None,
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
        dispatch_media_command(&self.kind, cmd, window, cx)
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).source_view().read(cx).can_detach(cx)
            }
            MediaPaneItemKind::Image(_)
            | MediaPaneItemKind::Svg(_)
            | MediaPaneItemKind::OpenFailure(_) => DetachGuard::Allowed,
        }
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id(),
            file_path: self.file_path(cx),
            shared_document_id: self.shared_document_id(cx),
            dirty: self.is_dirty(cx),
            view_state: self.serialize_view_state(cx),
        }
    }

    fn fork_view(&self, _window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        let state = self.serialize_view_state(cx);
        fork_media_item(&self.kind, state, cx)
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).prepare_save(mode),
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).prepare_save(mode, cx)
            }
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => Ok(
                PreparedSave::Unsupported("read-only media view cannot be saved".to_owned()),
            ),
        }
    }

    fn execute_save(
        &self,
        target_path: &Path,
        convert_to_utf8: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        match &self.kind {
            MediaPaneItemKind::Image(view) => {
                view.update(cx, |v, cx| v.execute_save_as_copy(target_path, window, cx))
            }
            MediaPaneItemKind::Svg(view) => view.update(cx, |v, cx| {
                v.execute_save(target_path, convert_to_utf8, window, cx)
            }),
            MediaPaneItemKind::SvgDocument { document, .. } => document.update(cx, |doc, cx| {
                doc.execute_save(target_path, convert_to_utf8, window, cx)
            }),
            MediaPaneItemKind::OpenFailure(_) => {
                Err(anyhow::anyhow!("read-only media view cannot be saved"))
            }
        }
    }

    fn encoding(&self, cx: &App) -> TextEncoding {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).encoding(),
            MediaPaneItemKind::SvgDocument { document, .. } => document.read(cx).encoding(cx),
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => {
                TextEncoding::Utf8 { bom: false }
            }
        }
    }

    /// Like text plugins, shared SVG documents expose the underlying controller's content revision, so encoding confirmation can refresh and re-validate
    /// when another view edited the body, never skipping revision checks via a default `None` and writing straight to disk.
    fn content_revision(&self, cx: &App) -> Option<DocumentRevision> {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).content_revision(),
            MediaPaneItemKind::SvgDocument { document, .. } => Some(DocumentRevision(
                document
                    .read(cx)
                    .source_view()
                    .read(cx)
                    .document()
                    .revision(),
            )),
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => None,
        }
    }

    fn has_external_conflict(&self, cx: &App) -> bool {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).has_external_conflict(),
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).has_external_conflict(cx)
            }
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => false,
        }
    }

    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<DiscardOutcome> {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => {
                view.update(cx, |v, cx| v.discard_unsaved(expected_owned_leases, cx))
            }
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.update(cx, |doc, cx| doc.discard_unsaved(expected_owned_leases, cx))
            }
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => {
                Ok(DiscardOutcome::NotDirty)
            }
        }
    }

    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        match &self.kind {
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.update(cx, |doc, cx| doc.checkpoint_discarded_recovery(cx))
            }
            _ => Ok(()),
        }
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        match &self.kind {
            MediaPaneItemKind::Image(view) => {
                view.update(cx, |v, cx| v.reload_from_disk(cx));
                Ok(())
            }
            MediaPaneItemKind::Svg(view) => view.update(cx, |v, cx| v.reload_from_disk(cx)),
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.update(cx, |doc, cx| doc.reload_from_disk(cx))
            }
            MediaPaneItemKind::OpenFailure(view) => {
                view.update(cx, |v, cx| v.clear_action_error(cx));
                Ok(())
            }
        }
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        build_status_bar_contribution(&self.kind, cx)
    }

    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        build_outline_contribution(&self.kind, cx)
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        build_accessibility_snapshot(&self.kind, cx)
    }

    fn dispatch_accessibility_action(
        &self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        match (&self.kind, action) {
            (MediaPaneItemKind::OpenFailure(view), PaneAccessibilityAction::ActivateError) => {
                view.update(cx, |view, cx| view.focus_primary_action(window, cx));
                true
            }
            (MediaPaneItemKind::SvgDocument { document, .. }, action) => {
                let (mode, source) = {
                    let doc = document.read(cx);
                    (doc.mode(), doc.source_view().clone())
                };
                if mode == crate::svg_document::SvgViewMode::Preview {
                    false
                } else {
                    source.update(cx, |src, cx| {
                        src.dispatch_accessibility_action(action, window, cx)
                    })
                }
            }
            _ => false,
        }
    }

    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        match &self.kind {
            MediaPaneItemKind::Image(view) => view.read(cx).serialize_view_state(),
            MediaPaneItemKind::Svg(view) => view.read(cx).serialize_view_state(),
            MediaPaneItemKind::SvgDocument { document, .. } => {
                document.read(cx).serialize_view_state(cx)
            }
            MediaPaneItemKind::OpenFailure(view) => view.read(cx).serialize_view_state(),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.kind {
            MediaPaneItemKind::Image(view) => view.read(cx).focus_handle(cx),
            MediaPaneItemKind::Svg(view) => view.read(cx).focus_handle(cx),
            MediaPaneItemKind::SvgDocument { document, .. } => document.read(cx).focus_handle(cx),
            MediaPaneItemKind::OpenFailure(view) => view.read(cx).focus_handle(cx),
        }
    }

    fn view(&self) -> AnyView {
        match &self.kind {
            MediaPaneItemKind::Image(view) => view.clone().into(),
            MediaPaneItemKind::Svg(view) => view.clone().into(),
            MediaPaneItemKind::SvgDocument { document, .. } => document.clone().into(),
            MediaPaneItemKind::OpenFailure(view) => view.clone().into(),
        }
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        match &self.kind {
            MediaPaneItemKind::Image(_)
            | MediaPaneItemKind::Svg(_)
            | MediaPaneItemKind::SvgDocument { .. } => Some("icon/ui/image.svg".into()),
            MediaPaneItemKind::OpenFailure(_) => Some("icon/ui/triangle-alert.svg".into()),
        }
    }

    fn document_menu_contribution(
        &self,
        cx: &App,
    ) -> Option<gmark_plugin_sdk::DocumentMenuContribution> {
        menu::build_media_menu_contribution(&self.kind, self.capabilities(cx), cx)
    }
}
