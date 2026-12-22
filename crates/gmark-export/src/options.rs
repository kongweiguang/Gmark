// @author kongweiguang

//! Configurable presentation options for Markdown HTML, PDF, and PNG export.

use std::path::{Path, PathBuf};

use gmark_markdown::{StandardMediaKind, StandardMediaLink};
use gmark_typst::TypstPaperSize;

use crate::chromium::normalize_export_base_dir;
use crate::{ExportCancellation, ExportTheme, ResolvedExportTemplate};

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

/// Language used for exported resource status badges (`Ready` / `就绪`, etc.).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExportLocale {
    /// Simplified Chinese status badges (historical default).
    #[default]
    ZhCn,
    /// English status badges.
    EnUs,
}

impl ExportLocale {
    /// Resolves an [`ExportLocale`] from a BCP-47 language tag (e.g. `"zh-CN"`, `"en-US"`).
    #[must_use]
    pub fn from_language_id(language_id: &str) -> Self {
        if language_id.trim().to_ascii_lowercase().starts_with("zh") {
            Self::ZhCn
        } else {
            Self::EnUs
        }
    }

    pub(crate) const fn status_ready(self) -> &'static str {
        match self {
            Self::ZhCn => "就绪",
            Self::EnUs => "Ready",
        }
    }

    pub(crate) const fn status_missing(self) -> &'static str {
        match self {
            Self::ZhCn => "文件不存在",
            Self::EnUs => "Missing",
        }
    }

    pub(crate) const fn status_unsupported_protocol(self) -> &'static str {
        match self {
            Self::ZhCn => "协议不支持",
            Self::EnUs => "Unsupported protocol",
        }
    }

    pub(crate) const fn status_online(self) -> &'static str {
        match self {
            Self::ZhCn => "在线",
            Self::EnUs => "Online",
        }
    }
}

/// Rendering engine used for paginated PDF and full-document PNG exports.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExportEngine {
    /// Pure-Rust Typst rendering engine (default).
    #[default]
    Typst,
    /// Local Chromium / Edge headless browser engine.
    Browser,
}

/// Export options accepted by `render_*_with_options`, `prepare_html_resources_with_options`,
/// and [`ExportRequest`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExportOptions {
    /// Per-category display policy for standard Markdown media and attachment links.
    pub media_display: ExportMediaDisplay,
    /// Language used for exported resource status badges (`Ready` / `就绪`, etc.).
    pub locale: ExportLocale,
    /// Optional workspace root bounding safe parent-relative (`..`) local image resolution.
    /// When `None`, all `..` path components are strictly rejected.
    pub allowed_root: Option<PathBuf>,
    /// Rendering engine selected for PDF and PNG export (default: [`ExportEngine::Typst`]).
    pub engine: ExportEngine,
    /// Paper size used for paginated Typst PDF and `.typ` export (default: [`TypstPaperSize::A4`]).
    pub paper_size: TypstPaperSize,
    /// Optional validated structured export template overriding HTML/Chromium and/or Typst output.
    pub template: Option<ResolvedExportTemplate>,
}

impl ExportOptions {
    /// Sets the media presentation policy.
    #[must_use]
    pub fn with_media_display(mut self, media_display: ExportMediaDisplay) -> Self {
        self.media_display = media_display;
        self
    }

    /// Sets the locale used for exported resource status badges.
    #[must_use]
    pub fn with_locale(mut self, locale: ExportLocale) -> Self {
        self.locale = locale;
        self
    }

    /// Sets an optional workspace root bounding safe `..` local image resolution.
    #[must_use]
    pub fn with_allowed_root(mut self, allowed_root: Option<PathBuf>) -> Self {
        self.allowed_root = allowed_root;
        self
    }

    /// Sets the export rendering engine.
    #[must_use]
    pub fn with_engine(mut self, engine: ExportEngine) -> Self {
        self.engine = engine;
        self
    }

    /// Sets the paper size used for paginated Typst PDF export.
    #[must_use]
    pub fn with_paper_size(mut self, paper_size: TypstPaperSize) -> Self {
        self.paper_size = paper_size;
        self
    }

    /// Sets an optional validated structured export template.
    #[must_use]
    pub fn with_template(mut self, template: Option<ResolvedExportTemplate>) -> Self {
        self.template = template;
        self
    }
}

/// Unified, extensible request describing one Markdown export operation.
#[derive(Clone, Debug)]
pub struct ExportRequest<'a> {
    /// Source Markdown document text.
    pub markdown: &'a str,
    /// UI-neutral theme tokens applied to exported output.
    pub theme: &'a ExportTheme,
    /// Document title (used for HTML `<title>` and print metadata).
    pub title: &'a str,
    /// Optional source file path or containing directory for relative asset resolution.
    pub base_path: Option<&'a Path>,
    /// Optional workspace root bounding safe parent-relative (`..`) local image resolution.
    /// Overrides [`ExportOptions::allowed_root`] when `Some`.
    pub allowed_root: Option<&'a Path>,
    /// Presentation, locale, root-bound, and engine options.
    pub options: ExportOptions,
}

impl<'a> ExportRequest<'a> {
    /// Creates an export request with default [`ExportOptions`].
    #[must_use]
    pub fn new(markdown: &'a str, theme: &'a ExportTheme, title: &'a str) -> Self {
        Self {
            markdown,
            theme,
            title,
            base_path: None,
            allowed_root: None,
            options: ExportOptions::default(),
        }
    }

    /// Sets the optional source file path or base directory.
    #[must_use]
    pub fn with_base_path(mut self, base_path: Option<&'a Path>) -> Self {
        self.base_path = base_path;
        self
    }

    /// Sets an optional workspace root bounding safe `..` local image resolution.
    #[must_use]
    pub fn with_allowed_root(mut self, allowed_root: Option<&'a Path>) -> Self {
        self.allowed_root = allowed_root;
        self
    }

    /// Replaces the request's [`ExportOptions`].
    #[must_use]
    pub fn with_options(mut self, options: ExportOptions) -> Self {
        self.options = options;
        self
    }

    /// Updates media presentation rules on the request.
    #[must_use]
    pub fn with_media_display(mut self, media_display: ExportMediaDisplay) -> Self {
        self.options.media_display = media_display;
        self
    }

    /// Updates resource badge locale on the request.
    #[must_use]
    pub fn with_locale(mut self, locale: ExportLocale) -> Self {
        self.options.locale = locale;
        self
    }

    /// Updates the export rendering engine on the request.
    #[must_use]
    pub fn with_engine(mut self, engine: ExportEngine) -> Self {
        self.options.engine = engine;
        self
    }

    /// Updates the Typst paper size on the request.
    #[must_use]
    pub fn with_paper_size(mut self, paper_size: TypstPaperSize) -> Self {
        self.options.paper_size = paper_size;
        self
    }

    /// Updates the structured export template on the request.
    #[must_use]
    pub fn with_template(mut self, template: Option<ResolvedExportTemplate>) -> Self {
        self.options.template = template;
        self
    }

    /// Resolves [`Self::base_path`] defensively to its containing directory.
    #[must_use]
    pub fn normalized_base_dir(&self) -> Option<&'a Path> {
        normalize_export_base_dir(self.base_path)
    }

    /// Returns the effective workspace root bounding local image traversal.
    #[must_use]
    pub fn effective_allowed_root(&self) -> Option<&Path> {
        self.allowed_root.or(self.options.allowed_root.as_deref())
    }
}

/// Pluggable backend boundary for rendering an [`ExportRequest`] to PDF or PNG bytes
/// (used to attach the pure-Rust Typst backend without introducing circular dependencies).
pub trait ExportBackend {
    /// Renders the request to PDF bytes.
    fn render_pdf(
        &self,
        request: &ExportRequest<'_>,
        cancelled: &dyn ExportCancellation,
    ) -> anyhow::Result<Vec<u8>>;

    /// Renders the request to full-document PNG bytes.
    fn render_png(
        &self,
        request: &ExportRequest<'_>,
        cancelled: &dyn ExportCancellation,
    ) -> anyhow::Result<Vec<u8>>;
}
