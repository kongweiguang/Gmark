// @author kongweiguang

//! Save As and workspace path-sync command handlers for [`ImagePreviewView`].

use std::path::{Path, PathBuf};

use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gpui::{Context, SharedString, Window};

use super::ImagePreviewView;
use crate::i18n::MediaStrings;

impl ImagePreviewView {
    /// Copies the viewed raster image file to `target_path` and emits a localized notice.
    ///
    /// Keeps the original read-only preview bound to its source file while safely handling
    /// parent directory creation, self-copy no-ops, and visible error reporting.
    pub fn handle_save_as_path_command(
        &mut self,
        target_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let strings = MediaStrings::for_app(cx);
        if !self.path.exists() {
            let detail = strings.source_image_missing_detail(&self.path);
            let message = strings.save_failed_notice(&detail);
            self.last_error = Some(message.to_string());
            self.emit_notice(NoticeLevel::Error, message, window, cx);
            self.emit_pane_event(
                PaneItemEvent::AccessibilityChanged {
                    item_id: self.item_id,
                },
                window,
                cx,
            );
            cx.notify();
            return;
        }
        match copy_image_file(&self.path, target_path) {
            Ok(()) => {
                self.last_error = None;
                self.emit_notice(
                    NoticeLevel::Info,
                    strings.saved_as_notice(target_path),
                    window,
                    cx,
                );
            }
            Err(error) => {
                let message = strings.save_failed_notice(&error.to_string());
                self.last_error = Some(message.to_string());
                self.emit_notice(NoticeLevel::Error, message, window, cx);
                self.emit_pane_event(
                    PaneItemEvent::AccessibilityChanged {
                        item_id: self.item_id,
                    },
                    window,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Emits a visible localized error notice when Save As receives an empty target path.
    pub fn emit_save_as_empty_path_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = MediaStrings::for_app(cx).save_as_empty_path_notice();
        self.last_error = Some(message.to_string());
        self.emit_notice(NoticeLevel::Error, message, window, cx);
        cx.notify();
    }

    /// Updates the bound file path and tab title when the workspace renames or moves this image.
    pub fn handle_path_renamed(
        &mut self,
        new_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.release_assets(cx);
        self.path = new_path;
        self.deleted_from_disk = false;
        self.last_error = None;
        let title = self.title();
        self.emit_pane_event(
            PaneItemEvent::TitleChanged {
                item_id: self.item_id,
                title,
            },
            window,
            cx,
        );
        self.emit_pane_event(
            PaneItemEvent::AccessibilityChanged {
                item_id: self.item_id,
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// Marks the image as deleted on disk and surfaces a localized warning notice.
    pub fn handle_path_deleted(
        &mut self,
        deleted_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let message = MediaStrings::for_app(cx).file_deleted_notice(deleted_path);
        self.deleted_from_disk = true;
        self.last_error = Some(message.to_string());
        self.emit_notice(NoticeLevel::Warning, message, window, cx);
        self.emit_pane_event(
            PaneItemEvent::AccessibilityChanged {
                item_id: self.item_id,
            },
            window,
            cx,
        );
        cx.notify();
    }

    fn emit_pane_event(&self, event: PaneItemEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sink) = self.hooks.event_sink.clone() else {
            return;
        };
        window.defer(cx, move |window, cx| {
            sink(event, window, cx);
        });
    }

    fn emit_notice(
        &self,
        level: NoticeLevel,
        message: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_pane_event(
            PaneItemEvent::Notice {
                item_id: self.item_id,
                level,
                message: message.into(),
            },
            window,
            cx,
        );
    }
}

fn copy_image_file(source: &Path, target: &Path) -> std::io::Result<()> {
    if paths_refer_to_same_file(source, target) {
        return Ok(());
    }
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(source, target)?;
    Ok(())
}

fn paths_refer_to_same_file(source: &Path, target: &Path) -> bool {
    if source == target {
        return true;
    }
    match (std::fs::canonicalize(source), std::fs::canonicalize(target)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}
