// @author kongweiguang

//! Save As and workspace rename/delete synchronization handlers for [`SvgPreviewView`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gpui::{Context, Window};

use super::{SvgPreviewView, SvgSourceBacking};
use crate::i18n::MediaStrings;

impl SvgPreviewView {
    /// Handles `DocumentCommand::SaveAs` when invoked without a pre-selected path.
    pub fn handle_save_as_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let strings = MediaStrings::for_app(cx);
        let message = if self.path.is_some() {
            strings.save_as_path_required_notice()
        } else {
            strings.untitled_save_as_required_notice()
        };
        self.emit_notice(NoticeLevel::Info, message, window, cx);
    }

    /// Saves the current SVG source (shared-lease or standalone) to `target_path`, rebinding
    /// the path, clearing dirty state, and emitting a localized completion or error notice.
    pub fn handle_save_as_path_command(
        &mut self,
        target_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let strings = MediaStrings::for_app(cx);
        let result = match &self.backing {
            SvgSourceBacking::SharedLease { .. } | SvgSourceBacking::BorrowedHandle { .. } => {
                self.execute_save(target_path, false, window, cx)
            }
            SvgSourceBacking::Standalone { bytes, .. } => {
                let bytes = match bytes {
                    Ok(data) => Arc::clone(data),
                    Err(error) => {
                        let message = strings.save_failed_notice(error);
                        self.last_error = Some(message.to_string());
                        self.emit_notice(NoticeLevel::Error, message, window, cx);
                        cx.notify();
                        return;
                    }
                };
                write_standalone_svg(target_path, &bytes).map(|()| {
                    self.path = Some(target_path.to_path_buf());
                    self.deleted_from_disk = false;
                    self.last_error = None;
                    self.invalidate_raster_cache(cx);
                    self.emit_pane_event(
                        PaneItemEvent::TitleChanged {
                            item_id: self.item_id,
                            title: self.title(),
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
                })
            }
        };

        match result {
            Ok(()) => {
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
                cx.notify();
            }
        }
    }

    /// Emits a localized error notice when Save As receives an empty target path.
    pub fn emit_save_as_empty_path_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let message = MediaStrings::for_app(cx).save_as_empty_path_notice();
        self.last_error = Some(message.to_string());
        self.emit_notice(NoticeLevel::Error, message, window, cx);
        cx.notify();
    }

    /// Synchronizes the bound path and tab title after a workspace file rename or move.
    pub fn handle_path_renamed(
        &mut self,
        new_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.path = Some(new_path);
        self.deleted_from_disk = false;
        self.invalidate_raster_cache(cx);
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

    /// Marks the backing SVG as deleted on disk and emits a localized warning notice.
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
}

fn write_standalone_svg(target_path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(target_path, bytes)?;
    Ok(())
}
