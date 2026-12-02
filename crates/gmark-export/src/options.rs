// @author kongweiguang

//! Configurable presentation options for Markdown HTML, PDF, and PNG export.

use gmark_markdown::{StandardMediaKind, StandardMediaLink};

/// How one category of standard Markdown media or file link is presented on export.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExportMediaMode {
    /// Embed inline (`<img>` for images, `<video controls>` / `<audio controls>` for media).
    /// Generic files cannot be embedded natively and fall back to [`Self::Card`].
    Inline,
    /// Render as a structured GMark resource card (`<a class="gmark-resource-card">`).
    Card,
    /// Render as a standard HTML hyperlink (`<a href="...">label</a>`).
    Link,
}

/// Per-category export presentation settings for standard Markdown media and file links.
///
/// Defaults align with portable CommonMark expectations: images inline, video/audio as
/// structured cards, and local files as standard links.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ExportMediaDisplay {
    /// Presentation mode for Markdown images (`![alt](dest)`). Default: [`ExportMediaMode::Inline`].
    pub image: ExportMediaMode,
    /// Presentation mode for video and audio links (`[label](clip.mp4)`, `[label](song.mp3)`).
    /// Default: [`ExportMediaMode::Card`].
    pub video_audio: ExportMediaMode,
    /// Presentation mode for local generic file links (`[label](./doc.pdf)`).
    /// Default: [`ExportMediaMode::Link`].
    pub file: ExportMediaMode,
}

impl Default for ExportMediaDisplay {
    fn default() -> Self {
        Self {
            image: ExportMediaMode::Inline,
            video_audio: ExportMediaMode::Card,
            file: ExportMediaMode::Link,
        }
    }
}

impl ExportMediaDisplay {
    /// Returns the configured presentation mode for a given [`StandardMediaKind`].
    pub const fn mode_for(self, kind: StandardMediaKind) -> ExportMediaMode {
        match kind {
            StandardMediaKind::Image => self.image,
            StandardMediaKind::Video | StandardMediaKind::Audio => self.video_audio,
            StandardMediaKind::File => self.file,
        }
    }

    /// Resolves the effective export mode for a parsed standalone media/file link.
    ///
    /// Non-image links pointing to image files (`[Download](logo.png)`) stay in the file
    /// category so a text hyperlink never unexpectedly turns into an `<img>`. Legacy
    /// `"gmark:resource"` file links silently preserve card rendering for compatibility.
    pub(crate) fn effective_mode(self, link: &StandardMediaLink) -> ExportMediaMode {
        if link.is_image_syntax {
            return self.image;
        }
        match link.kind {
            StandardMediaKind::Video | StandardMediaKind::Audio => self.video_audio,
            StandardMediaKind::Image | StandardMediaKind::File => {
                if link.is_legacy_resource_marker {
                    ExportMediaMode::Card
                } else {
                    self.file
                }
            }
        }
    }
}

/// Export options accepted by `render_*_with_options` and `prepare_html_resources_with_options`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExportOptions {
    /// Per-category display policy for standard Markdown media and attachment links.
    pub media_display: ExportMediaDisplay,
}
