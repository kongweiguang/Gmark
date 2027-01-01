// @author kongweiguang

//! Document command dispatch for [`MediaPaneItemHandle`], covering zoom actions,
//! SVG save/view-mode transitions, `document:save_as_path:<path>`, and workspace
//! file rename/delete synchronization.

use std::path::PathBuf;

use anyhow::Result;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_plugin_sdk::workspace_commands::{
    parse_path_deleted_command, parse_path_renamed_command,
};
use gmark_plugin_sdk::{AnyPaneItem, CommandDispatchResult, DocumentCommand, PaneItemId};
use gpui::{App, AppContext as _, Window};

use super::{MediaPaneItemHandle, MediaPaneItemKind};
use crate::image_view::ImagePreviewView;
use crate::open_failure_view::OpenFailureView;
use crate::svg_view::SvgPreviewView;
use crate::zoom::MediaZoomAction;

/// Custom document command prefix used by the workbench to deliver a Save As destination path.
pub const SAVE_AS_PATH_COMMAND_PREFIX: &str = "document:save_as_path:";

/// Parses a `document:save_as_path:<path>` command payload into a non-empty target path.
#[must_use]
pub fn parse_save_as_path_command(raw: &str) -> Option<PathBuf> {
    let target = raw.strip_prefix(SAVE_AS_PATH_COMMAND_PREFIX)?.trim();
    (!target.is_empty()).then(|| PathBuf::from(target))
}

/// Dispatches a [`DocumentCommand`] against any media pane item variant.
pub(super) fn dispatch_media_command(
    kind: &MediaPaneItemKind,
    cmd: DocumentCommand,
    window: &mut Window,
    cx: &mut App,
) -> CommandDispatchResult {
    enum NonSvgMedia<'a> {
        Image(&'a gpui::Entity<ImagePreviewView>),
        Svg(&'a gpui::Entity<SvgPreviewView>),
        OpenFailure(&'a gpui::Entity<OpenFailureView>),
    }
    let non_svg = match kind {
        MediaPaneItemKind::SvgDocument { document, .. } => {
            return document.update(cx, |doc, cx| doc.dispatch_document_command(cmd, window, cx));
        }
        MediaPaneItemKind::Image(view) => NonSvgMedia::Image(view),
        MediaPaneItemKind::Svg(view) => NonSvgMedia::Svg(view),
        MediaPaneItemKind::OpenFailure(view) => NonSvgMedia::OpenFailure(view),
    };

    if let Some((_old_path, new_path)) = parse_path_renamed_command(&cmd) {
        match non_svg {
            NonSvgMedia::Image(view) => {
                view.update(cx, |v, cx| v.handle_path_renamed(new_path, window, cx));
            }
            NonSvgMedia::Svg(view) => {
                view.update(cx, |v, cx| v.handle_path_renamed(new_path, window, cx));
            }
            NonSvgMedia::OpenFailure(view) => {
                view.update(cx, |v, cx| v.handle_path_renamed(new_path, window, cx));
            }
        }
        return CommandDispatchResult::Handled;
    }

    if let Some(deleted_path) = parse_path_deleted_command(&cmd) {
        match non_svg {
            NonSvgMedia::Image(view) => {
                view.update(cx, |v, cx| v.handle_path_deleted(&deleted_path, window, cx));
            }
            NonSvgMedia::Svg(view) => {
                view.update(cx, |v, cx| v.handle_path_deleted(&deleted_path, window, cx));
            }
            NonSvgMedia::OpenFailure(view) => {
                view.update(cx, |v, cx| v.handle_path_deleted(&deleted_path, window, cx));
            }
        }
        return CommandDispatchResult::Handled;
    }

    match (kind, cmd) {
        (MediaPaneItemKind::Image(view), DocumentCommand::Custom(name)) => {
            if name.starts_with(SAVE_AS_PATH_COMMAND_PREFIX) {
                if let Some(target_path) = parse_save_as_path_command(&name) {
                    view.update(cx, |v, cx| {
                        v.handle_save_as_path_command(&target_path, window, cx);
                    });
                } else {
                    view.update(cx, |v, cx| v.emit_save_as_empty_path_error(window, cx));
                }
                CommandDispatchResult::Handled
            } else if let Some(action) = parse_zoom_command(&name) {
                view.update(cx, |v, cx| v.apply_zoom_action_with_last_fit(action, cx));
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Unsupported(format!(
                    "image preview does not support command '{name}'"
                ))
            }
        }
        (MediaPaneItemKind::Svg(view), DocumentCommand::Custom(name)) => {
            if name.starts_with(SAVE_AS_PATH_COMMAND_PREFIX) {
                if let Some(target_path) = parse_save_as_path_command(&name) {
                    view.update(cx, |v, cx| {
                        v.handle_save_as_path_command(&target_path, window, cx);
                    });
                } else {
                    view.update(cx, |v, cx| v.emit_save_as_empty_path_error(window, cx));
                }
                CommandDispatchResult::Handled
            } else if let Some(action) = parse_zoom_command(&name) {
                view.update(cx, |v, cx| v.apply_zoom_action_with_last_fit(action, cx));
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Unsupported(format!(
                    "SVG preview does not support command '{name}'"
                ))
            }
        }
        (MediaPaneItemKind::Image(_), DocumentCommand::ToggleViewMode) => {
            CommandDispatchResult::Handled
        }
        (MediaPaneItemKind::Image(_), DocumentCommand::SetViewMode(mode)) => {
            if mode.eq_ignore_ascii_case("preview") || mode.eq_ignore_ascii_case("image-preview") {
                CommandDispatchResult::Handled
            } else {
                CommandDispatchResult::Unsupported(format!(
                    "image preview does not support view mode '{mode}'"
                ))
            }
        }
        (MediaPaneItemKind::Svg(view), DocumentCommand::Save) => {
            view.update(cx, |v, cx| v.handle_save_command(window, cx));
            CommandDispatchResult::Handled
        }
        (MediaPaneItemKind::Svg(view), DocumentCommand::SaveAs) => {
            view.update(cx, |v, cx| v.handle_save_as_command(window, cx));
            CommandDispatchResult::Handled
        }
        (MediaPaneItemKind::Svg(view), DocumentCommand::ToggleViewMode) => {
            view.update(cx, |v, cx| {
                v.request_switch_to_source(window, cx);
            });
            CommandDispatchResult::Handled
        }
        (MediaPaneItemKind::Svg(view), DocumentCommand::SetViewMode(mode)) => {
            if mode.eq_ignore_ascii_case("source") {
                view.update(cx, |v, cx| {
                    v.request_switch_to_source(window, cx);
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

fn parse_zoom_command(name: &str) -> Option<MediaZoomAction> {
    match name {
        "media.zoom_out" => Some(MediaZoomAction::ZoomOut),
        "media.actual_size" | "media.zoom_reset" => Some(MediaZoomAction::ActualSize),
        "media.zoom_in" => Some(MediaZoomAction::ZoomIn),
        "media.fit_width" => Some(MediaZoomAction::FitWidth),
        _ => None,
    }
}

/// Forks any [`MediaPaneItemKind`] variant into a fresh [`AnyPaneItem`] preserving view state.
pub(super) fn fork_media_item(
    kind: &MediaPaneItemKind,
    state: WorkspaceSessionPaneViewState,
    cx: &mut App,
) -> Result<AnyPaneItem> {
    let next_id = PaneItemId::new();
    match kind {
        MediaPaneItemKind::Image(view) => {
            let (path, hooks) = {
                let current = view.read(cx);
                (current.path().to_path_buf(), current.hooks())
            };
            let forked =
                cx.new(|cx| ImagePreviewView::with_hooks(next_id, path, Some(&state), hooks, cx));
            Ok(MediaPaneItemHandle::image(next_id, forked).into_any_item())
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
                cx.new(|cx| SvgPreviewView::from_path(next_id, file_path, Some(&state), hooks, cx))
            };
            Ok(MediaPaneItemHandle::svg(next_id, forked).into_any_item())
        }
        MediaPaneItemKind::SvgDocument { document, .. } => {
            let (forked_doc, forked_preview) =
                crate::svg_document::SvgDocumentView::fork_document_view(document, next_id, cx)?;
            Ok(
                MediaPaneItemHandle::svg_document(next_id, forked_doc, forked_preview)
                    .into_any_item(),
            )
        }
        MediaPaneItemKind::OpenFailure(view) => {
            let (path, failure_kind, plugin_disabled, message, hooks) = {
                let current = view.read(cx);
                (
                    current.path().to_path_buf(),
                    current.kind().clone(),
                    current.plugin_disabled().cloned(),
                    current.message().to_owned(),
                    current.hooks(),
                )
            };
            let forked = if let Some(disabled) = plugin_disabled {
                cx.new(|cx| {
                    OpenFailureView::with_plugin_disabled(
                        next_id, path, disabled, message, hooks, cx,
                    )
                })
            } else {
                cx.new(|cx| OpenFailureView::new(next_id, path, failure_kind, message, hooks, cx))
            };
            Ok(MediaPaneItemHandle::open_failure(next_id, forked).into_any_item())
        }
    }
}
