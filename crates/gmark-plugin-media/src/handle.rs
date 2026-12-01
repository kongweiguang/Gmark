// @author kongweiguang

//! Non-reentrant `PaneItemHandle` wrapper (`MediaPaneItemHandle`) for `ImagePreviewView`,
//! `SvgPreviewView`, and `OpenFailureView`.
//!
//! Every method takes `&self` and delegates to its underlying GPUI `Entity<T>` so
//! `Workbench` never suffers mutable re-entrancy while rendering or traversing panes.

mod chrome;

use std::path::{Path, PathBuf};

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentCapabilities, FormatId, TextEncoding};
use gmark_document_runtime::DocumentId;
use gmark_ui::accessibility::{PaneAccessibilityAction, PaneAccessibilitySnapshot};
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, OutlineContribution, PaneItemHandle, PaneItemId, PreparedSave, SaveMode,
    StatusBarContribution, ToolbarContribution,
};
use gpui::{
    AnyView, App, AppContext as _, Entity, FocusHandle, Focusable as _, SharedString, Window,
};

use crate::image_view::ImagePreviewView;
use crate::open_failure_view::OpenFailureView;
use crate::svg_view::SvgPreviewView;
use crate::zoom::MediaZoomAction;

use chrome::{
    build_accessibility_snapshot, build_status_bar_contribution, build_toolbar_contribution,
};

/// Typed GPUI entity wrapped by [`MediaPaneItemHandle`].
#[derive(Clone)]
pub enum MediaPaneItemKind {
    Image(Entity<ImagePreviewView>),
    Svg(Entity<SvgPreviewView>),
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

    /// Returns the wrapped [`SvgPreviewView`] entity if this handle represents an SVG preview.
    #[must_use]
    pub fn svg_view(&self) -> Option<&Entity<SvgPreviewView>> {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => Some(view),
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
            MediaPaneItemKind::Svg(_) => FormatId::SVG,
            MediaPaneItemKind::OpenFailure(_) => FormatId::OPEN_FAILURE,
        }
    }

    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        match &self.kind {
            MediaPaneItemKind::Image(view) => Some(view.read(cx).path().to_path_buf()),
            MediaPaneItemKind::Svg(view) => view.read(cx).path().map(PathBuf::from),
            MediaPaneItemKind::OpenFailure(view) => Some(view.read(cx).path().to_path_buf()),
        }
    }

    fn shared_document_id(&self, cx: &App) -> Option<DocumentId> {
        match &self.kind {
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => None,
            MediaPaneItemKind::Svg(view) => view.read(cx).shared_document_id(),
        }
    }

    fn title(&self, cx: &App) -> SharedString {
        match &self.kind {
            MediaPaneItemKind::Image(view) => view.read(cx).title(),
            MediaPaneItemKind::Svg(view) => view.read(cx).title(),
            MediaPaneItemKind::OpenFailure(view) => view.read(cx).title(),
        }
    }

    fn is_dirty(&self, cx: &App) -> bool {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).is_dirty(),
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => false,
        }
    }

    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        match &self.kind {
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => {
                DocumentCapabilities::read_only_media()
            }
            MediaPaneItemKind::Svg(_) => DocumentCapabilities {
                supports_view_modes: true,
                ..DocumentCapabilities::read_only_media()
            },
        }
    }

    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        match (&self.kind, cmd) {
            (MediaPaneItemKind::Image(view), DocumentCommand::Custom(name)) => {
                if let Some(action) = parse_zoom_command(&name) {
                    view.update(cx, |v, cx| v.apply_zoom_action_with_last_fit(action, cx));
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "image preview does not support command '{name}'"
                    ))
                }
            }
            (MediaPaneItemKind::Svg(view), DocumentCommand::Custom(name)) => {
                if let Some(action) = parse_zoom_command(&name) {
                    view.update(cx, |v, cx| v.apply_zoom_action_with_last_fit(action, cx));
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "SVG preview does not support command '{name}'"
                    ))
                }
            }
            (MediaPaneItemKind::Svg(view), DocumentCommand::Save)
                if view.read(cx).shared_document_id().is_some() =>
            {
                view.update(cx, |v, cx| v.handle_save_command(window, cx));
                CommandDispatchResult::Handled
            }
            (MediaPaneItemKind::Svg(view), DocumentCommand::ToggleViewMode) => {
                view.update(cx, |v, cx| {
                    let _ = v.request_switch_to_source(window, cx);
                });
                CommandDispatchResult::Handled
            }
            (MediaPaneItemKind::Svg(view), DocumentCommand::SetViewMode(mode)) => {
                if mode.eq_ignore_ascii_case("source") {
                    view.update(cx, |v, cx| {
                        let _ = v.request_switch_to_source(window, cx);
                    });
                    CommandDispatchResult::Handled
                } else if matches!(mode.as_str(), "preview" | "svg-preview") {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "SVG preview does not support view mode '{mode}'"
                    ))
                }
            }
            (MediaPaneItemKind::OpenFailure(view), DocumentCommand::Custom(name)) => {
                match name.as_str() {
                    "media.retry" => {
                        view.update(cx, |v, cx| v.trigger_retry(window, cx));
                        CommandDispatchResult::Handled
                    }
                    "media.open_with_system" => {
                        view.update(cx, |v, cx| v.trigger_open_with_system(cx));
                        CommandDispatchResult::Handled
                    }
                    "media.reveal_in_file_manager" => {
                        view.update(cx, |v, cx| v.trigger_reveal_in_file_manager(cx));
                        CommandDispatchResult::Handled
                    }
                    "media.close" => {
                        view.update(cx, |v, cx| v.trigger_close(window, cx));
                        CommandDispatchResult::Handled
                    }
                    _ => CommandDispatchResult::Unsupported(format!(
                        "open failure view does not support command '{name}'"
                    )),
                }
            }
            (_, other) => CommandDispatchResult::Unsupported(format!(
                "read-only media view does not support command '{other:?}'"
            )),
        }
    }

    fn can_detach(&self, _cx: &App) -> DetachGuard {
        DetachGuard::Allowed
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
        let next_id = PaneItemId::new();
        let state = self.serialize_view_state(cx);
        match &self.kind {
            MediaPaneItemKind::Image(view) => {
                let path = view.read(cx).path().to_path_buf();
                let forked = cx.new(|cx| ImagePreviewView::new(path, Some(&state), cx));
                Ok(Self::image(next_id, forked).into_any_item())
            }
            MediaPaneItemKind::Svg(view) => {
                let (path, shared_lease, standalone, hooks) = {
                    let current = view.read(cx);
                    (
                        current.path().map(PathBuf::from),
                        current.fork_shared_lease(),
                        current.standalone_source(),
                        current.hooks(),
                    )
                };
                let forked = if let Some((lease, document_id)) = shared_lease {
                    cx.new(|cx| {
                        SvgPreviewView::from_shared_lease(
                            next_id,
                            path,
                            lease,
                            document_id,
                            Some(&state),
                            hooks,
                            cx,
                        )
                    })
                } else if let Some((Ok(bytes), revision)) = standalone {
                    cx.new(|cx| {
                        SvgPreviewView::from_bytes(
                            next_id,
                            path,
                            bytes,
                            revision,
                            Some(&state),
                            hooks,
                            cx,
                        )
                    })
                } else {
                    let file_path = path.unwrap_or_default();
                    cx.new(|cx| {
                        SvgPreviewView::from_path(next_id, file_path, Some(&state), hooks, cx)
                    })
                };
                Ok(Self::svg(next_id, forked).into_any_item())
            }
            MediaPaneItemKind::OpenFailure(view) => {
                let (path, kind, message, hooks) = {
                    let current = view.read(cx);
                    (
                        current.path().to_path_buf(),
                        current.kind().clone(),
                        current.message().to_owned(),
                        current.hooks(),
                    )
                };
                let forked =
                    cx.new(|cx| OpenFailureView::new(next_id, path, kind, message, hooks, cx));
                Ok(Self::open_failure(next_id, forked).into_any_item())
            }
        }
    }

    fn prepare_save(
        &self,
        mode: SaveMode,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<PreparedSave> {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).prepare_save(mode),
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
            MediaPaneItemKind::Svg(view) => view.update(cx, |v, cx| {
                v.execute_save(target_path, convert_to_utf8, window, cx)
            }),
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => {
                Err(anyhow::anyhow!("read-only media view cannot be saved"))
            }
        }
    }

    fn encoding(&self, cx: &App) -> TextEncoding {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).encoding(),
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => {
                TextEncoding::Utf8 { bom: false }
            }
        }
    }

    fn has_external_conflict(&self, cx: &App) -> bool {
        match &self.kind {
            MediaPaneItemKind::Svg(view) => view.read(cx).has_external_conflict(),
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
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::OpenFailure(_) => {
                Ok(DiscardOutcome::NotDirty)
            }
        }
    }

    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> Result<()> {
        Ok(())
    }

    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        match &self.kind {
            MediaPaneItemKind::Image(view) => {
                view.update(cx, |v, cx| v.reload_from_disk(cx));
                Ok(())
            }
            MediaPaneItemKind::Svg(view) => view.update(cx, |v, cx| v.reload_from_disk(cx)),
            MediaPaneItemKind::OpenFailure(view) => {
                view.update(cx, |v, cx| v.clear_action_error(cx));
                Ok(())
            }
        }
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        build_status_bar_contribution(&self.kind, cx)
    }

    fn toolbar_contribution(&self, _cx: &App) -> ToolbarContribution {
        build_toolbar_contribution(&self.kind)
    }

    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        OutlineContribution::default()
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
            _ => false,
        }
    }

    fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        match &self.kind {
            MediaPaneItemKind::Image(view) => view.read(cx).serialize_view_state(),
            MediaPaneItemKind::Svg(view) => view.read(cx).serialize_view_state(),
            MediaPaneItemKind::OpenFailure(view) => view.read(cx).serialize_view_state(),
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.kind {
            MediaPaneItemKind::Image(view) => view.read(cx).focus_handle(cx),
            MediaPaneItemKind::Svg(view) => view.read(cx).focus_handle(cx),
            MediaPaneItemKind::OpenFailure(view) => view.read(cx).focus_handle(cx),
        }
    }

    fn view(&self) -> AnyView {
        match &self.kind {
            MediaPaneItemKind::Image(view) => view.clone().into(),
            MediaPaneItemKind::Svg(view) => view.clone().into(),
            MediaPaneItemKind::OpenFailure(view) => view.clone().into(),
        }
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        match &self.kind {
            MediaPaneItemKind::Image(_) | MediaPaneItemKind::Svg(_) => {
                Some("icon/ui/image.svg".into())
            }
            MediaPaneItemKind::OpenFailure(_) => Some("icon/ui/triangle-alert.svg".into()),
        }
    }
}

fn parse_zoom_command(name: &str) -> Option<MediaZoomAction> {
    match name {
        "media.zoom_out" => Some(MediaZoomAction::ZoomOut),
        "media.actual_size" => Some(MediaZoomAction::ActualSize),
        "media.zoom_in" => Some(MediaZoomAction::ZoomIn),
        "media.fit_width" | "media.zoom_reset" => Some(MediaZoomAction::FitWidth),
        _ => None,
    }
}
