// @author kongweiguang

//! Extended media control, backdrop, file metadata, and SVG preview status copy for [`MediaStrings`].

use std::path::Path;

use gpui::SharedString;

use super::MediaStrings;
use crate::media_controls::MediaBackdropMode;

macro_rules! media_ctrl_pick {
    ($( $(#[$meta:meta])* $name:ident => ($zh:literal, $en:literal) ),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[must_use]
            pub fn $name(&self) -> SharedString {
                self.pick($zh, $en)
            }
        )+
    };
}

impl MediaStrings {
    media_ctrl_pick! {
        /// Localized status bar mode label for SVG Split view.
        split_mode_label => ("分屏", "Split"),
        /// Toolbar tooltip for rotating a raster image 90 degrees clockwise.
        rotate_clockwise_tooltip => ("顺时针旋转 90°", "Rotate 90° Clockwise"),
        /// Toolbar tooltip for copying the media file path to clipboard.
        copy_path_tooltip => ("复制文件路径", "Copy File Path"),
        /// Status bar tooltip for the file size segment.
        file_size_tooltip => ("文件大小", "File size"),
        /// Heading shown on the SVG error card when no previous valid preview exists.
        svg_preview_error_title => ("SVG 预览解析失败", "SVG Preview Parse Failed"),
        /// Loading caption displayed while the first async SVG rasterization is in flight.
        svg_preview_loading_label => ("正在渲染 SVG 预览…", "Rendering SVG preview..."),
    }

    /// Toolbar tooltip for cycling media canvas backdrops (`AutoChecker` / `Light` / `Dark`).
    #[must_use]
    pub fn backdrop_mode_tooltip(&self, mode: MediaBackdropMode) -> SharedString {
        match mode {
            MediaBackdropMode::AutoChecker => self.pick(
                "背景：透明棋盘格（点击切换浅色）",
                "Backdrop: Checkerboard (click for Light)",
            ),
            MediaBackdropMode::Light => self.pick(
                "背景：浅色（点击切换深色）",
                "Backdrop: Light (click for Dark)",
            ),
            MediaBackdropMode::Dark => self.pick(
                "背景：深色（点击切换棋盘格）",
                "Backdrop: Dark (click for Checkerboard)",
            ),
        }
    }

    /// Notice shown after copying a media file path to the clipboard.
    #[must_use]
    pub fn path_copied_notice(&self, path: &Path) -> SharedString {
        format!(
            "{}{}",
            self.pick_str("已复制路径：", "Copied path: "),
            path.display()
        )
        .into()
    }

    /// Toolbar tooltip for revealing the media file in the OS file manager.
    #[must_use]
    pub fn reveal_in_file_manager_tooltip(&self) -> SharedString {
        self.base.file_reveal_in_manager.clone().into()
    }

    /// Non-intrusive top banner message shown when live SVG editing has a parse error
    /// while continuing to display the last valid preview.
    #[must_use]
    pub fn svg_stale_preview_banner(&self, detail: &str) -> SharedString {
        format!(
            "{}{detail}",
            self.pick_str(
                "SVG 语法错误（已保留上次有效预览）：",
                "SVG syntax error (showing last valid preview): "
            )
        )
        .into()
    }
}
