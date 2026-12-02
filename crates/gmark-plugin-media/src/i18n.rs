// @author kongweiguang

//! Locale-aware localization helpers for `gmark-plugin-media`.
//!
//! Reuses existing keys from `gmark_ui::i18n::I18nStrings` whenever available and
//! supplies dedicated Simplified Chinese / English strings for media- and SVG-specific
//! tooltips, status bar metadata, accessibility summaries, and persistence notices
//! without modifying `crates/gmark-i18n`.

mod controls;

use std::path::Path;
use std::sync::Arc;

use gmark_document_core::TextEncoding;
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

use crate::view_state::OpenFailureKind;

/// Active display locale resolved from `I18nManager` for media-specific copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaLocale {
    EnUs,
    ZhCn,
}

impl MediaLocale {
    /// Resolves `MediaLocale` from a BCP-47 language tag (e.g. `"zh-CN"`, `"en-US"`).
    #[must_use]
    pub fn from_language_id(language_id: &str) -> Self {
        let lower = language_id.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Self::ZhCn
        } else {
            Self::EnUs
        }
    }

    /// Returns `true` when the active locale is Simplified/Traditional Chinese.
    #[must_use]
    pub const fn is_zh(self) -> bool {
        matches!(self, Self::ZhCn)
    }
}

/// Returns the active global `I18nStrings` snapshot, falling back to `en-US` in minimal tests.
#[must_use]
pub fn current_strings(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}

/// Resolves the active [`MediaLocale`] from `I18nManager::current_language_id()`.
#[must_use]
pub fn current_locale(cx: &App) -> MediaLocale {
    if let Some(manager) = cx.try_global::<I18nManager>() {
        let locale = MediaLocale::from_language_id(manager.current_language_id());
        if locale.is_zh() || manager.strings().menu_file == "文件" {
            return MediaLocale::ZhCn;
        }
        return MediaLocale::EnUs;
    }
    MediaLocale::EnUs
}

/// Locale-aware copy facade combining shared `I18nStrings` with media-specific text.
#[derive(Clone)]
pub struct MediaStrings {
    locale: MediaLocale,
    base: Arc<I18nStrings>,
}

impl MediaStrings {
    /// Builds a [`MediaStrings`] snapshot for the current GPUI `App` locale.
    #[must_use]
    pub fn for_app(cx: &App) -> Self {
        Self {
            locale: current_locale(cx),
            base: current_strings(cx),
        }
    }

    /// Builds a [`MediaStrings`] snapshot for an explicit locale and base string table.
    #[must_use]
    pub fn for_locale(locale: MediaLocale, base: Arc<I18nStrings>) -> Self {
        Self { locale, base }
    }

    /// Returns the resolved [`MediaLocale`].
    #[must_use]
    pub const fn locale(&self) -> MediaLocale {
        self.locale
    }

    /// Returns the underlying global [`I18nStrings`] bundle.
    #[must_use]
    pub fn base(&self) -> &I18nStrings {
        &self.base
    }

    /// Status bar mode label for raster image previews.
    #[must_use]
    pub fn image_mode_label(&self) -> SharedString {
        self.base.image_placeholder.clone().into()
    }

    /// Status bar mode label for SVG previews.
    #[must_use]
    pub fn svg_mode_label(&self) -> SharedString {
        format!("SVG {}", self.base.status_bar_mode_preview).into()
    }

    /// Status bar mode label for open-failure placeholder tabs.
    #[must_use]
    pub fn open_failed_mode_label(&self) -> SharedString {
        self.base.open_failed_title.clone().into()
    }

    /// Status bar tooltip for the zoom percentage segment.
    #[must_use]
    pub fn zoom_tooltip(&self) -> SharedString {
        if self.locale.is_zh() {
            "缩放比例".into()
        } else {
            "Zoom".into()
        }
    }

    /// Toolbar tooltip for resetting to actual pixel size (100%).
    #[must_use]
    pub fn actual_size_tooltip(&self) -> SharedString {
        if self.locale.is_zh() {
            "实际大小 (100%)".into()
        } else {
            "Actual Size (100%)".into()
        }
    }

    /// Toolbar label/tooltip for zoom out.
    #[must_use]
    pub fn zoom_out_label(&self) -> SharedString {
        self.base.json_graph_zoom_out.clone().into()
    }

    /// Toolbar label/tooltip for zoom in.
    #[must_use]
    pub fn zoom_in_label(&self) -> SharedString {
        self.base.json_graph_zoom_in.clone().into()
    }

    /// Toolbar label/tooltip for fitting media to the safe canvas viewport.
    #[must_use]
    pub fn fit_label(&self) -> SharedString {
        self.base.json_graph_fit.clone().into()
    }

    /// Toolbar label for switching SVG preview to source mode.
    #[must_use]
    pub fn source_label(&self) -> SharedString {
        self.base.view_mode_source.clone().into()
    }

    /// Toolbar tooltip for switching SVG preview to source mode.
    #[must_use]
    pub fn switch_to_source_tooltip(&self) -> SharedString {
        self.base.view_mode_switch_to_source.clone().into()
    }

    /// Action label for retrying a failed file open.
    #[must_use]
    pub fn retry_label(&self) -> SharedString {
        self.base.export_retry.clone().into()
    }

    /// Action label for closing a tab or panel.
    #[must_use]
    pub fn close_label(&self) -> SharedString {
        self.base.ui_close.clone().into()
    }

    /// Status bar tooltip for raster image dimensions.
    #[must_use]
    pub fn image_dimensions_tooltip(&self) -> SharedString {
        if self.locale.is_zh() {
            "图片尺寸".into()
        } else {
            "Image dimensions".into()
        }
    }

    /// Status bar tooltip for logical SVG preview dimensions.
    #[must_use]
    pub fn svg_dimensions_tooltip(&self) -> SharedString {
        if self.locale.is_zh() {
            "SVG 预览尺寸".into()
        } else {
            "SVG preview dimensions".into()
        }
    }

    /// Concise status bar badge shown when the backing file was deleted from disk.
    #[must_use]
    pub fn file_deleted_badge(&self) -> SharedString {
        if self.locale.is_zh() {
            "文件已删除".into()
        } else {
            "Deleted".into()
        }
    }

    /// Tooltip explaining the deleted-from-disk status bar badge.
    #[must_use]
    pub fn file_deleted_tooltip(&self) -> SharedString {
        if self.locale.is_zh() {
            "磁盘上的原文件已被删除".into()
        } else {
            "The file was deleted on disk".into()
        }
    }

    /// Localized display label for an [`OpenFailureKind`] category.
    #[must_use]
    pub fn open_failure_kind_label(&self, kind: &OpenFailureKind) -> SharedString {
        match (self.locale, kind) {
            (MediaLocale::ZhCn, OpenFailureKind::NotFound) => "文件不存在".into(),
            (MediaLocale::EnUs, OpenFailureKind::NotFound) => "Not Found".into(),
            (MediaLocale::ZhCn, OpenFailureKind::PermissionDenied) => "无访问权限".into(),
            (MediaLocale::EnUs, OpenFailureKind::PermissionDenied) => "Permission Denied".into(),
            (MediaLocale::ZhCn, OpenFailureKind::BinaryUnsupported { .. }) => {
                "不支持的二进制文件".into()
            }
            (MediaLocale::EnUs, OpenFailureKind::BinaryUnsupported { .. }) => {
                "Unsupported Binary".into()
            }
            (MediaLocale::ZhCn, OpenFailureKind::Corrupted) => "文件已损坏".into(),
            (MediaLocale::EnUs, OpenFailureKind::Corrupted) => "Corrupted".into(),
            (MediaLocale::ZhCn, OpenFailureKind::Oversized) => "文件过大".into(),
            (MediaLocale::EnUs, OpenFailureKind::Oversized) => "Oversized".into(),
            (MediaLocale::ZhCn, OpenFailureKind::IoOrGeneric) => "打开失败".into(),
            (MediaLocale::EnUs, OpenFailureKind::IoOrGeneric) => "Open Failed".into(),
        }
    }

    /// Accessibility status summary for an image preview.
    #[must_use]
    pub fn image_accessibility_status(
        &self,
        zoom_pct: i32,
        dimensions: Option<(u32, u32)>,
        deleted_from_disk: bool,
    ) -> String {
        let prefix = if self.locale.is_zh() {
            "图片预览"
        } else {
            "Image preview"
        };
        let mut status = match dimensions {
            Some((w, h)) => format!("{prefix} · {zoom_pct}% · {w}×{h}"),
            None => format!("{prefix} · {zoom_pct}%"),
        };
        if deleted_from_disk {
            status.push_str(" · ");
            status.push_str(self.file_deleted_badge().as_ref());
        }
        status
    }

    /// Accessibility status summary for an SVG preview.
    #[must_use]
    pub fn svg_accessibility_status(
        &self,
        zoom_pct: i32,
        dimensions: Option<(u32, u32)>,
        deleted_from_disk: bool,
    ) -> String {
        let prefix = self.svg_mode_label();
        let mut status = match dimensions {
            Some((w, h)) => format!("{prefix} · {zoom_pct}% · {w}×{h}"),
            None => format!("{prefix} · {zoom_pct}%"),
        };
        if deleted_from_disk {
            status.push_str(" · ");
            status.push_str(self.file_deleted_badge().as_ref());
        }
        status
    }

    /// Accessibility status summary for an open-failure view.
    #[must_use]
    pub fn open_failure_accessibility_status(&self, kind: &OpenFailureKind) -> String {
        let kind_label = self.open_failure_kind_label(kind);
        if self.locale.is_zh() {
            format!("{}（{kind_label}）", self.base.open_failed_title)
        } else {
            format!("{} ({kind_label})", self.base.open_failed_title)
        }
    }

    /// Notice shown after successfully saving an SVG file.
    #[must_use]
    pub fn saved_notice(&self, path: &Path) -> SharedString {
        if self.locale.is_zh() {
            format!("已保存：{}", path.display()).into()
        } else {
            format!("Saved: {}", path.display()).into()
        }
    }

    /// Notice shown after successfully saving a copy / saving as to a target path.
    #[must_use]
    pub fn saved_as_notice(&self, path: &Path) -> SharedString {
        if self.locale.is_zh() {
            format!("已另存为：{}", path.display()).into()
        } else {
            format!("Saved as: {}", path.display()).into()
        }
    }

    /// Notice shown when saving or Save As fails.
    #[must_use]
    pub fn save_failed_notice(&self, detail: &str) -> SharedString {
        if self.locale.is_zh() {
            format!("{}：{detail}", self.base.save_failed_title).into()
        } else {
            format!("{}: {detail}", self.base.save_failed_title).into()
        }
    }

    /// Notice shown when a Save As command provides an empty path.
    #[must_use]
    pub fn save_as_empty_path_notice(&self) -> SharedString {
        if self.locale.is_zh() {
            "另存为目标路径不能为空。".into()
        } else {
            "Save As target path cannot be empty.".into()
        }
    }

    /// Human-readable display label for a [`TextEncoding`] without exposing Rust Debug syntax.
    #[must_use]
    pub fn encoding_display_name(&self, encoding: &TextEncoding) -> String {
        match encoding {
            TextEncoding::Utf8 { bom: false } => "UTF-8".to_owned(),
            TextEncoding::Utf8 { bom: true } => "UTF-8 (BOM)".to_owned(),
            TextEncoding::Utf16Le => "UTF-16 LE".to_owned(),
            TextEncoding::Utf16Be => "UTF-16 BE".to_owned(),
            TextEncoding::Legacy(name) => {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    trimmed.to_owned()
                } else if self.locale.is_zh() {
                    "未知编码".to_owned()
                } else {
                    "Unknown".to_owned()
                }
            }
        }
    }

    /// Notice shown when saving requires confirming non-UTF-8 encoding conversion.
    #[must_use]
    pub fn encoding_confirmation_notice(&self, encoding: &TextEncoding) -> SharedString {
        let label = self.encoding_display_name(encoding);
        if self.locale.is_zh() {
            format!("保存前请先确认将编码（{label}）转换为 UTF-8。").into()
        } else {
            format!("Confirm encoding conversion from {label} to UTF-8 before saving.").into()
        }
    }

    /// Notice shown when saving is blocked by an external file modification on disk.
    #[must_use]
    pub fn external_conflict_notice(&self) -> SharedString {
        self.base.external_change_save_as_message.clone().into()
    }

    /// Notice shown when saving an untitled SVG requires choosing a Save As path.
    #[must_use]
    pub fn untitled_save_as_required_notice(&self) -> SharedString {
        if self.locale.is_zh() {
            "未命名 SVG 文档需要指定另存为路径。".into()
        } else {
            "Untitled SVG document requires a Save As path.".into()
        }
    }

    /// Notice shown when Save As is triggered on a named document without a target path.
    #[must_use]
    pub fn save_as_path_required_notice(&self) -> SharedString {
        if self.locale.is_zh() {
            "请指定另存为目标路径。".into()
        } else {
            "Please choose a Save As target path.".into()
        }
    }

    /// Detail message shown when copying a raster image fails because the source file is missing.
    #[must_use]
    pub fn source_image_missing_detail(&self, path: &Path) -> String {
        if self.locale.is_zh() {
            format!("原图片文件不存在（{}）", path.display())
        } else {
            format!("source image does not exist ({})", path.display())
        }
    }

    /// Notice shown when in-place save is attempted on a standalone read-only SVG preview.
    #[must_use]
    pub fn standalone_save_unsupported_notice(&self) -> SharedString {
        if self.locale.is_zh() {
            "只读 SVG 预览不支持直接保存，请使用“另存为”。".into()
        } else {
            "Standalone SVG preview cannot be saved in place; use Save As instead.".into()
        }
    }

    /// Notice shown when reloading media from disk fails.
    #[must_use]
    pub fn reload_failed_notice(&self, detail: &str) -> SharedString {
        if self.locale.is_zh() {
            format!("重新加载失败：{detail}").into()
        } else {
            format!("Reload failed: {detail}").into()
        }
    }

    /// Warning notice shown when the workspace reports the backing file was deleted.
    #[must_use]
    pub fn file_deleted_notice(&self, path: &Path) -> SharedString {
        if self.locale.is_zh() {
            format!("文件已从磁盘删除：{}", path.display()).into()
        } else {
            format!("File was deleted on disk: {}", path.display()).into()
        }
    }

    /// Notice shown when switching SVG preview to source mode has no host handler configured.
    #[must_use]
    pub fn source_switch_unavailable_notice(&self) -> SharedString {
        if self.locale.is_zh() {
            "当前窗格未配置源码视图切换。".into()
        } else {
            "Switching to source view is not configured for this pane.".into()
        }
    }

    /// Local error shown inside `OpenFailureView` when no retry callback was configured.
    #[must_use]
    pub fn retry_handler_missing_error(&self) -> String {
        if self.locale.is_zh() {
            "当前窗格未配置重试处理程序".to_owned()
        } else {
            "Retry handler is not configured for this pane".to_owned()
        }
    }

    /// Fallback open-failure message when session restoration lacks a stored reason.
    #[must_use]
    pub fn open_failed_fallback_message(&self, path: &Path) -> String {
        if self.locale.is_zh() {
            format!("无法打开“{}”", path.display())
        } else {
            format!("Failed to open '{}'", path.display())
        }
    }
}
