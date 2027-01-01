// @author kongweiguang

//! Save As and workspace path-sync command handlers for [`ImagePreviewView`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, bail};
use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gpui::{App, ClipboardItem, Context, SharedString, Window};

use super::ImagePreviewView;
use crate::i18n::MediaStrings;
use crate::image_decode::{
    ImageAssetKey, ImageAssetRefGuard, image_format_label_from_path, rotate_preview_asset_clockwise,
};
use crate::image_toolbar::ZoomToolbarExtraAction;

impl ImagePreviewView {
    /// Copies the viewed raster image file to `target_path` for host-driven `Save As`,
    /// returning the raw result so the host controls single-point notices and recent files.
    pub fn execute_save_as_copy(
        &mut self,
        target_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let strings = MediaStrings::for_app(cx);
        if !self.path.exists() {
            let detail = strings.source_image_missing_detail(&self.path);
            self.last_error = Some(strings.save_failed_notice(&detail).to_string());
            self.emit_pane_event(
                PaneItemEvent::AccessibilityChanged {
                    item_id: self.item_id,
                },
                window,
                cx,
            );
            cx.notify();
            bail!("{detail}");
        }
        if let Err(error) = copy_image_file(&self.path, target_path) {
            self.last_error = Some(strings.save_failed_notice(&error.to_string()).to_string());
            self.emit_pane_event(
                PaneItemEvent::AccessibilityChanged {
                    item_id: self.item_id,
                },
                window,
                cx,
            );
            cx.notify();
            return Err(error.into());
        }
        self.last_error = None;
        cx.notify();
        Ok(())
    }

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
        match self.execute_save_as_copy(target_path, window, cx) {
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
            }
        }
        cx.notify();
    }

    /// Rotates the viewed raster image 90 degrees clockwise.
    ///
    /// Direct BGRA (`<= 32MP`) images rotate strictly in memory without disk reads or PNG
    /// re-encoding; tiled or still-loading images fall back to swapping the refcounted asset key.
    pub fn rotate_clockwise(&mut self, cx: &mut Context<Self>) {
        if let Some(current) = self
            .rotated_direct_override
            .as_ref()
            .or(self.direct_asset.as_ref())
            .cloned()
            && let Some(rotated) = rotate_preview_asset_clockwise(&current)
        {
            let rotated = Arc::new(rotated);
            if let Some(prev_override) = self.rotated_direct_override.replace(Arc::clone(&rotated))
                && let Some(image) = prev_override.direct_image()
            {
                cx.drop_image(image, None);
            }
            self.release_asset_guard(cx);
            self.rotation = self.rotation.clockwise();
            self.asset_key = ImageAssetKey::for_path(
                self.path.clone(),
                self.reload_gen,
                self.rotation.quarter_turns(),
            );
            self.file_len = self.asset_key.file_len;
            self.asset_guard = Some(ImageAssetRefGuard::acquire_view(self.asset_key.clone()));
            self.last_error = None;
            self.last_dimensions = Some((rotated.width, rotated.height));
            self.last_notified_status = None;
            cx.notify();
            return;
        }
        self.release_assets(cx);
        self.rotation = self.rotation.clockwise();
        self.asset_key = ImageAssetKey::for_path(
            self.path.clone(),
            self.reload_gen,
            self.rotation.quarter_turns(),
        );
        self.file_len = self.asset_key.file_len;
        self.asset_guard = Some(ImageAssetRefGuard::acquire_view(self.asset_key.clone()));
        self.last_error = None;
        self.last_dimensions = None;
        self.last_notified_status = None;
        cx.notify();
    }

    /// Cycles the canvas backdrop (`AutoChecker -> Light -> Dark -> AutoChecker`).
    pub fn cycle_backdrop_mode(&mut self, cx: &mut Context<Self>) {
        self.backdrop_mode = self.backdrop_mode.next();
        cx.notify();
    }

    /// Copies the image path to the OS clipboard and surfaces a localized info notice.
    pub fn copy_path_to_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.path.display().to_string();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        let notice = MediaStrings::for_app(cx).path_copied_notice(&self.path);
        self.emit_notice(NoticeLevel::Info, notice, window, cx);
    }

    /// Reveals the image file in the host file manager, reporting any launcher error via notice.
    pub fn reveal_in_file_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.hooks.system_actions.reveal_in_file_manager(&self.path) {
            self.emit_notice(NoticeLevel::Error, error.to_string(), window, cx);
        }
    }

    /// Emits `PaneItemEvent::AccessibilityChanged` via `window.defer` whenever status bar metadata changes.
    pub(super) fn notify_status_if_changed(
        &mut self,
        actual_scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let status_key = (
            self.last_dimensions,
            self.last_format_label,
            self.file_len,
            (actual_scale * 100.0).round() as i32,
        );
        if self.last_notified_status != Some(status_key) {
            self.last_notified_status = Some(status_key);
            self.emit_pane_event(
                PaneItemEvent::AccessibilityChanged {
                    item_id: self.item_id,
                },
                window,
                cx,
            );
        }
    }

    /// Builds the four image-specific toolbar buttons: Rotate 90° CW, Backdrop, Copy Path, Reveal.
    pub(super) fn build_extra_toolbar_actions(
        &self,
        cx: &Context<Self>,
    ) -> Vec<ZoomToolbarExtraAction> {
        let media_strings = MediaStrings::for_app(cx);
        let weak_rotate = cx.entity().downgrade();
        let weak_backdrop = cx.entity().downgrade();
        let weak_copy = cx.entity().downgrade();
        let weak_reveal = cx.entity().downgrade();
        vec![
            ZoomToolbarExtraAction {
                id: "image-preview-rotate-cw",
                icon: "icon/ui/redo.svg",
                tooltip: media_strings.rotate_clockwise_tooltip(),
                focus_handle: self.extra_focus_handles[0].clone(),
                on_activate: Arc::new(move |_window: &mut Window, cx: &mut App| {
                    let _ = weak_rotate.update(cx, |view, cx| view.rotate_clockwise(cx));
                }),
            },
            ZoomToolbarExtraAction {
                id: "image-preview-backdrop-toggle",
                icon: self.backdrop_mode.icon_path(),
                tooltip: media_strings.backdrop_mode_tooltip(self.backdrop_mode),
                focus_handle: self.extra_focus_handles[1].clone(),
                on_activate: Arc::new(move |_window: &mut Window, cx: &mut App| {
                    let _ = weak_backdrop.update(cx, |view, cx| view.cycle_backdrop_mode(cx));
                }),
            },
            ZoomToolbarExtraAction {
                id: "image-preview-copy-path",
                icon: "icon/ui/copy.svg",
                tooltip: media_strings.copy_path_tooltip(),
                focus_handle: self.extra_focus_handles[2].clone(),
                on_activate: Arc::new(move |window: &mut Window, cx: &mut App| {
                    let _ =
                        weak_copy.update(cx, |view, cx| view.copy_path_to_clipboard(window, cx));
                }),
            },
            ZoomToolbarExtraAction {
                id: "image-preview-reveal",
                icon: "icon/workspace/folder.svg",
                tooltip: media_strings.reveal_in_file_manager_tooltip(),
                focus_handle: self.extra_focus_handles[3].clone(),
                on_activate: Arc::new(move |window: &mut Window, cx: &mut App| {
                    let _ =
                        weak_reveal.update(cx, |view, cx| view.reveal_in_file_manager(window, cx));
                }),
            },
        ]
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
        self.reload_gen = self.reload_gen.saturating_add(1);
        self.asset_key = ImageAssetKey::for_path(
            self.path.clone(),
            self.reload_gen,
            self.rotation.quarter_turns(),
        );
        self.file_len = self.asset_key.file_len;
        self.last_format_label = image_format_label_from_path(&self.path);
        self.asset_guard = Some(ImageAssetRefGuard::acquire_view(self.asset_key.clone()));
        self.deleted_from_disk = false;
        self.last_error = None;
        self.last_notified_status = None;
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
