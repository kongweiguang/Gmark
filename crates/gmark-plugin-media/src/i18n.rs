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
        if language_id.trim().to_ascii_lowercase().starts_with("zh") {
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

/// Resolves the active [`MediaLocale`] strictly from `I18nManager::current_language_id()` (BUG-040).
#[must_use]
pub fn current_locale(cx: &App) -> MediaLocale {
    cx.try_global::<I18nManager>()
        .map(|manager| MediaLocale::from_language_id(manager.current_language_id()))
        .unwrap_or(MediaLocale::EnUs)
}

/// Locale-aware copy facade combining shared `I18nStrings` with media-specific text.
#[derive(Clone)]
pub struct MediaStrings {
    locale: MediaLocale,
    base: Arc<I18nStrings>,
}

macro_rules! media_pick_methods {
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

macro_rules! media_base_methods {
    ($( $(#[$meta:meta])* $name:ident => $field:ident ),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[must_use]
            pub fn $name(&self) -> SharedString {
                self.base.$field.clone().into()
            }
        )+
    };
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

    #[inline]
    fn pick(&self, zh: &'static str, en: &'static str) -> SharedString {
        if self.locale.is_zh() { zh } else { en }.into()
    }

    #[inline]
    fn pick_str(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.locale.is_zh() { zh } else { en }
    }

    /// Status bar mode label for SVG previews.
    #[must_use]
    pub fn svg_mode_label(&self) -> SharedString {
        format!("SVG {}", self.base.status_bar_mode_preview).into()
    }

    media_base_methods! {
        /// Status bar mode label for raster image previews.
        image_mode_label => image_placeholder,
        /// Status bar mode label for open-failure placeholder tabs.
        open_failed_mode_label => open_failed_title,
        /// Toolbar label/tooltip for zoom out.
        zoom_out_label => json_graph_zoom_out,
        /// Toolbar label/tooltip for zoom in.
        zoom_in_label => json_graph_zoom_in,
        /// Toolbar label/tooltip for fitting media to the safe canvas viewport.
        fit_label => json_graph_fit,
        /// Toolbar label for switching SVG preview to source mode.
        source_label => view_mode_source,
        /// Toolbar tooltip for switching SVG preview to source mode.
        switch_to_source_tooltip => view_mode_switch_to_source,
        /// Action label for retrying a failed file open.
        retry_label => export_retry,
        /// Action label for closing a tab or panel.
        close_label => ui_close,
        /// Notice shown when saving is blocked by an external file modification on disk.
        external_conflict_notice => external_change_save_as_message,
    }

    media_pick_methods! {
        /// Status bar tooltip for the zoom percentage segment.
        zoom_tooltip => ("缩放比例", "Zoom"),
        /// Toolbar tooltip for resetting to actual pixel size (100%).
        actual_size_tooltip => ("实际大小 (100%)", "Actual Size (100%)"),
        /// Status bar tooltip for raster image dimensions.
        image_dimensions_tooltip => ("图片尺寸", "Image dimensions"),
        /// Status bar tooltip for logical SVG preview dimensions.
        svg_dimensions_tooltip => ("SVG 预览尺寸", "SVG preview dimensions"),
        /// Concise status bar badge shown when the backing file was deleted from disk.
        file_deleted_badge => ("文件已删除", "Deleted"),
        /// Tooltip explaining the deleted-from-disk status bar badge.
        file_deleted_tooltip => ("磁盘上的原文件已被删除", "The file was deleted on disk"),
        /// Notice shown when a Save As command provides an empty path.
        save_as_empty_path_notice => ("另存为目标路径不能为空。", "Save As target path cannot be empty."),
        /// Notice shown when saving an untitled SVG requires choosing a Save As path.
        untitled_save_as_required_notice => ("未命名 SVG 文档需要指定另存为路径。", "Untitled SVG document requires a Save As path."),
        /// Notice shown when Save As is triggered on a named document without a target path.
        save_as_path_required_notice => ("请指定另存为目标路径。", "Please choose a Save As target path."),
        /// Notice shown when in-place save is attempted on a standalone read-only SVG preview.
        standalone_save_unsupported_notice => (
            "只读 SVG 预览不支持直接保存，请使用“另存为”。",
            "Standalone SVG preview cannot be saved in place; use Save As instead."
        ),
        /// Notice shown when switching SVG preview to source mode has no host handler configured.
        source_switch_unavailable_notice => (
            "当前窗格未配置源码视图切换。",
            "Switching to source view is not configured for this pane."
        ),
    }

    /// Localized display label for an [`OpenFailureKind`] category.
    #[must_use]
    pub fn open_failure_kind_label(&self, kind: &OpenFailureKind) -> SharedString {
        match kind {
            OpenFailureKind::NotFound => self.pick("文件不存在", "Not Found"),
            OpenFailureKind::PermissionDenied => self.pick("无访问权限", "Permission Denied"),
            OpenFailureKind::BinaryUnsupported { .. } => {
                self.pick("不支持的二进制文件", "Unsupported Binary")
            }
            OpenFailureKind::Corrupted => self.pick("文件已损坏", "Corrupted"),
            OpenFailureKind::Oversized => self.pick("文件过大", "Oversized"),
            OpenFailureKind::IoOrGeneric => self.pick("打开失败", "Open Failed"),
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
        self.format_media_accessibility(
            self.pick_str("图片预览", "Image preview"),
            zoom_pct,
            dimensions,
            deleted_from_disk,
        )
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
        self.format_media_accessibility(&prefix, zoom_pct, dimensions, deleted_from_disk)
    }

    fn format_media_accessibility(
        &self,
        prefix: &str,
        zoom_pct: i32,
        dimensions: Option<(u32, u32)>,
        deleted_from_disk: bool,
    ) -> String {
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
        format!("{}{}", self.pick_str("已保存：", "Saved: "), path.display()).into()
    }

    /// Notice shown after successfully saving a copy / saving as to a target path.
    #[must_use]
    pub fn saved_as_notice(&self, path: &Path) -> SharedString {
        format!(
            "{}{}",
            self.pick_str("已另存为：", "Saved as: "),
            path.display()
        )
        .into()
    }

    /// Notice shown when saving or Save As fails.
    #[must_use]
    pub fn save_failed_notice(&self, detail: &str) -> SharedString {
        format!(
            "{}{}{detail}",
            self.base.save_failed_title,
            self.pick_str("：", ": ")
        )
        .into()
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
                } else {
                    self.pick_str("未知编码", "Unknown").to_owned()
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

    /// Detail message shown when copying a raster image fails because the source file is missing.
    #[must_use]
    pub fn source_image_missing_detail(&self, path: &Path) -> String {
        if self.locale.is_zh() {
            format!("原图片文件不存在（{}）", path.display())
        } else {
            format!("source image does not exist ({})", path.display())
        }
    }

    /// Notice shown when reloading media from disk fails.
    #[must_use]
    pub fn reload_failed_notice(&self, detail: &str) -> SharedString {
        format!(
            "{}{detail}",
            self.pick_str("重新加载失败：", "Reload failed: ")
        )
        .into()
    }

    /// Warning notice shown when the workspace reports the backing file was deleted.
    #[must_use]
    pub fn file_deleted_notice(&self, path: &Path) -> SharedString {
        format!(
            "{}{}",
            self.pick_str("文件已从磁盘删除：", "File was deleted on disk: "),
            path.display()
        )
        .into()
    }

    /// Local error shown inside `OpenFailureView` when no retry callback was configured.
    #[must_use]
    pub fn retry_handler_missing_error(&self) -> String {
        self.pick_str(
            "当前窗格未配置重试处理程序",
            "Retry handler is not configured for this pane",
        )
        .to_owned()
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
