// @author kongweiguang

//! Theme-to-infrastructure adapter for HTML export.

use std::path::Path;

use gmark_config::{AttachmentDisplayMode, ImageDisplayMode, MediaDisplayPreferences};
pub(crate) use gmark_infrastructure::export::{
    ExportMediaDisplay, ExportMediaMode, ExportOptions,
};

use crate::theme::{Theme, export_theme};

/// 将配置域的 `MediaDisplayPreferences` 映射为导出域的 `ExportOptions`，使 HTML 导出遵循用户媒体展示偏好。
pub(crate) fn export_options_from_media_display(
    preferences: MediaDisplayPreferences,
) -> ExportOptions {
    ExportOptions {
        media_display: ExportMediaDisplay {
            image: match preferences.image_mode {
                ImageDisplayMode::Inline => ExportMediaMode::Inline,
                ImageDisplayMode::Card => ExportMediaMode::Card,
                ImageDisplayMode::Link => ExportMediaMode::Link,
            },
            video_audio: match preferences.video_audio_mode {
                AttachmentDisplayMode::Card => ExportMediaMode::Card,
                AttachmentDisplayMode::Link => ExportMediaMode::Link,
            },
            file: match preferences.file_mode {
                AttachmentDisplayMode::Card => ExportMediaMode::Card,
                AttachmentDisplayMode::Link => ExportMediaMode::Link,
            },
        },
    }
}

#[cfg(test)]
pub(crate) fn render_html(markdown: &str, theme: &Theme, title: &str) -> String {
    gmark_infrastructure::export::render_html(markdown, &export_theme(theme), title)
}

/// 携带源文档基目录与媒体展示选项渲染独立 HTML 文档。
pub(crate) fn render_html_with_options(
    markdown: &str,
    theme: &Theme,
    title: &str,
    base_dir: Option<&Path>,
    options: &ExportOptions,
) -> String {
    gmark_infrastructure::export::render_html_with_options(
        markdown,
        &export_theme(theme),
        title,
        base_dir,
        options,
    )
}

#[cfg(test)]
pub(crate) fn render_chromium_pdf_html_with_base_dir(
    markdown: &str,
    theme: &Theme,
    title: &str,
    base_dir: Option<&Path>,
) -> String {
    gmark_infrastructure::export::render_chromium_pdf_html_with_base_dir(
        markdown,
        &export_theme(theme),
        title,
        base_dir,
    )
}

#[cfg(test)]
#[path = "../../../tests/unit/export/html.rs"]
mod tests;
