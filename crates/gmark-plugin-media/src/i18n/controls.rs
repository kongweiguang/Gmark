// @author kongweiguang

//! Extended media control, backdrop, file metadata, and SVG preview status copy for [`MediaStrings`].

use std::path::Path;

use gpui::SharedString;

use super::MediaStrings;
use crate::media_controls::MediaBackdropMode;

impl MediaStrings {
    /// Localized status bar mode label for SVG Split view.
    #[must_use]
    pub fn split_mode_label(&self) -> SharedString {
        if self.locale.is_zh() {
            "分屏".into()
        } else {
            "Split".into()
        }
    }

    /// Toolbar tooltip for cycling media canvas backdrops (`AutoChecker` / `Light` / `Dark`).
    #[must_use]
    pub fn backdrop_mode_tooltip(&self, mode: MediaBackdropMode) -> SharedString {
        match (self.locale.is_zh(), mode) {
            (true, MediaBackdropMode::AutoChecker) => "背景：透明棋盘格（点击切换浅色）".into(),
            (true, MediaBackdropMode::Light) => "背景：浅色（点击切换深色）".into(),
            (true, MediaBackdropMode::Dark) => "背景：深色（点击切换棋盘格）".into(),
            (false, MediaBackdropMode::AutoChecker) => {
                "Backdrop: Checkerboard (click for Light)".into()
            }
            (false, MediaBackdropMode::Light) => "Backdrop: Light (click for Dark)".into(),
            (false, MediaBackdropMode::Dark) => "Backdrop: Dark (click for Checkerboard)".into(),
        }
    }

    /// Toolbar tooltip for rotating a raster image 90 degrees clockwise.
    #[must_use]
    pub fn rotate_clockwise_tooltip(&self) -> SharedString {
        if self.locale.is_zh() {
            "顺时针旋转 90°".into()
        } else {
            "Rotate 90° Clockwise".into()
        }
    }

    /// Toolbar tooltip for copying the media file path to clipboard.
    #[must_use]
    pub fn copy_path_tooltip(&self) -> SharedString {
        if self.locale.is_zh() {
            "复制文件路径".into()
        } else {
            "Copy File Path".into()
        }
    }

    /// Notice shown after copying a media file path to the clipboard.
    #[must_use]
    pub fn path_copied_notice(&self, path: &Path) -> SharedString {
        if self.locale.is_zh() {
            format!("已复制路径：{}", path.display()).into()
        } else {
            format!("Copied path: {}", path.display()).into()
        }
    }

    /// Toolbar tooltip for revealing the media file in the OS file manager.
    #[must_use]
    pub fn reveal_in_file_manager_tooltip(&self) -> SharedString {
        self.base.file_reveal_in_manager.clone().into()
    }

    /// Status bar tooltip for the file size segment.
    #[must_use]
    pub fn file_size_tooltip(&self) -> SharedString {
        if self.locale.is_zh() {
            "文件大小".into()
        } else {
            "File size".into()
        }
    }

    /// Heading shown on the SVG error card when no previous valid preview exists.
    #[must_use]
    pub fn svg_preview_error_title(&self) -> SharedString {
        if self.locale.is_zh() {
            "SVG 预览解析失败".into()
        } else {
            "SVG Preview Parse Failed".into()
        }
    }

    /// Non-intrusive top banner message shown when live SVG editing has a parse error
    /// while continuing to display the last valid preview.
    #[must_use]
    pub fn svg_stale_preview_banner(&self, detail: &str) -> SharedString {
        if self.locale.is_zh() {
            format!("SVG 语法错误（已保留上次有效预览）：{detail}").into()
        } else {
            format!("SVG syntax error (showing last valid preview): {detail}").into()
        }
    }

    /// Loading caption displayed while the first async SVG rasterization is in flight.
    #[must_use]
    pub fn svg_preview_loading_label(&self) -> SharedString {
        if self.locale.is_zh() {
            "正在渲染 SVG 预览…".into()
        } else {
            "Rendering SVG preview...".into()
        }
    }
}
