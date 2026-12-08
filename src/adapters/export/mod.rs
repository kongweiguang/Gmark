// @author kongweiguang

//! Main-package adapter mapping `gmark-config` media display preferences to `gmark-infrastructure::export`.

use gmark_config::{AttachmentDisplayMode, ImageDisplayMode, MediaDisplayPreferences};
pub(crate) use gmark_infrastructure::export::{ExportMediaDisplay, ExportMediaMode, ExportOptions};

/// 将配置域的 `MediaDisplayPreferences` 映射为导出域的 `ExportOptions`，使 HTML/PDF/PNG 导出遵循用户媒体展示偏好。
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
        ..ExportOptions::default()
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/export/html.rs"]
mod html_tests;

#[cfg(test)]
#[path = "../../../tests/unit/export/pdf.rs"]
mod pdf_tests;

#[cfg(test)]
#[path = "../../../tests/unit/export/image.rs"]
mod image_tests;
