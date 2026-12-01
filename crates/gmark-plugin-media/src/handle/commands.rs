// @author kongweiguang

//! Document command dispatch for [`MediaPaneItemHandle`], covering zoom actions,
//! SVG save/view-mode transitions, `document:save_as_path:<path>`, and workspace
//! file rename/delete synchronization.

use std::path::PathBuf;

use gmark_workbench::workspace::{parse_path_deleted_command, parse_path_renamed_command};
use gmark_workbench::{CommandDispatchResult, DocumentCommand};
use gpui::{App, Window};

use super::MediaPaneItemKind;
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
    if let Some((_old_path, new_path)) = parse_path_renamed_command(&cmd) {
        match kind {
            MediaPaneItemKind::Image(view) => {
                view.update(cx, |v, cx| v.handle_path_renamed(new_path, window, cx));
            }
            MediaPaneItemKind::Svg(view) => {
                view.update(cx, |v, cx| v.handle_path_renamed(new_path, window, cx));
            }
            MediaPaneItemKind::OpenFailure(view) => {
                view.update(cx, |v, cx| v.handle_path_renamed(new_path, window, cx));
            }
        }
        return CommandDispatchResult::Handled;
    }

    if let Some(deleted_path) = parse_path_deleted_command(&cmd) {
        match kind {
            MediaPaneItemKind::Image(view) => {
                view.update(cx, |v, cx| v.handle_path_deleted(&deleted_path, window, cx));
            }
            MediaPaneItemKind::Svg(view) => {
                view.update(cx, |v, cx| v.handle_path_deleted(&deleted_path, window, cx));
            }
            MediaPaneItemKind::OpenFailure(view) => {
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
        "media.actual_size" => Some(MediaZoomAction::ActualSize),
        "media.zoom_in" => Some(MediaZoomAction::ZoomIn),
        "media.fit_width" | "media.zoom_reset" => Some(MediaZoomAction::FitWidth),
        _ => None,
    }
}
