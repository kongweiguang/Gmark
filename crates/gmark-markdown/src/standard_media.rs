// @author kongweiguang

//! Standard CommonMark media and local-file link classification with silent legacy compatibility.

use std::path::Path;

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

use crate::resource::{
    RESOURCE_MARKER, ResourceKind, ResourceLocation, ResourceRecord, classify_location,
    escape_destination, escape_label, is_unsafe_location, parse_legacy_resource_title,
    resolve_label,
};

/// Media/attachment category inferred from standard CommonMark syntax and file extension.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StandardMediaKind {
    /// Image syntax `![alt](dest)` or an image file destination.
    Image,
    /// Video media recognized by file extension or legacy explicit type.
    Video,
    /// Audio media recognized by file extension.
    Audio,
    /// Non-Markdown local attachment file or legacy generic resource.
    File,
}

impl StandardMediaKind {
    /// Returns a stable uppercase badge label suitable for cards and export markup.
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Image => "IMAGE",
            Self::Video => "VIDEO",
            Self::Audio => "AUDIO",
            Self::File => "FILE",
        }
    }
}

/// Pure, serializable description of one standalone CommonMark image, media, or local file link.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StandardMediaLink {
    /// Visible label or image alt text without Markdown delimiters.
    pub label: String,
    /// Original destination as authored in Markdown.
    pub destination: String,
    /// Optional standard Markdown link/image title; legacy `gmark:resource*` markers are stripped.
    pub title: Option<String>,
    /// Whether the source used Markdown image syntax `![alt](dest)`.
    pub is_image_syntax: bool,
    /// Whether the source carried a legacy `gmark:resource*` title marker.
    pub is_legacy_resource_marker: bool,
    /// Media/file category inferred from syntax, extension, or legacy explicit type.
    pub kind: StandardMediaKind,
    /// Lexically classified destination without filesystem or network I/O.
    pub location: ResourceLocation,
    /// Original standalone Markdown when parsed from source.
    pub source_markdown: Option<String>,
}

impl StandardMediaLink {
    /// Returns whether the target is lexical filesystem data.
    pub fn is_local(&self) -> bool {
        matches!(self.location, ResourceLocation::Local(_))
    }

    /// Returns a filesystem path only when the destination is local.
    pub fn local_path(&self) -> Option<&Path> {
        match &self.location {
            ResourceLocation::Local(path) => Some(path),
            ResourceLocation::Url(_) => None,
        }
    }

    /// Returns whether URL policy should block opening or embedding this target by default.
    pub fn is_unsafe_url(&self) -> bool {
        is_unsafe_location(&self.location)
    }

    /// Serializes this link back into clean standard CommonMark without proprietary markers.
    pub fn to_markdown(&self) -> String {
        format_standard_markdown_link(
            &self.label,
            &self.destination,
            self.title.as_deref(),
            self.is_image_syntax,
        )
    }

    /// Converts this link into the legacy-compatible [`ResourceRecord`] value.
    ///
    /// `ResourceKind` intentionally keeps only `File | Video` so existing downstream
    /// exhaustive matches stay source-compatible until renderers adopt [`StandardMediaKind`].
    pub fn to_resource_record(&self) -> ResourceRecord {
        let kind = match self.kind {
            StandardMediaKind::Video => ResourceKind::Video,
            StandardMediaKind::Image | StandardMediaKind::Audio | StandardMediaKind::File => {
                ResourceKind::File
            }
        };
        ResourceRecord {
            label: self.label.clone(),
            destination: self.destination.clone(),
            kind,
            explicit_kind: None,
            location: self.location.clone(),
            source_markdown: self.source_markdown.clone(),
        }
    }
}

/// Parses one standalone standard CommonMark image, media, or local-file link without I/O.
///
/// Legacy `[label](dest "gmark:resource...")` links are silently accepted with their
/// proprietary title marker stripped. Plain web links, fragment anchors, and local
/// Markdown/HTML document links return `None` so navigation links are never misclassified.
pub fn parse_standard_media_link(
    markdown: &str,
    base_dir: Option<&Path>,
) -> Option<StandardMediaLink> {
    let raw = parse_standalone_inline_element(markdown)?;
    let location = classify_location(&raw.destination, base_dir);

    if raw.is_image {
        let legacy_title = parse_legacy_resource_title(&raw.title);
        let title = if legacy_title.is_some() || raw.title.is_empty() {
            None
        } else {
            Some(raw.title)
        };
        let label = resolve_label(raw.label, &raw.destination, &location);
        return Some(StandardMediaLink {
            label,
            destination: raw.destination,
            title,
            is_image_syntax: true,
            is_legacy_resource_marker: legacy_title.is_some(),
            kind: StandardMediaKind::Image,
            location,
            source_markdown: Some(markdown.to_owned()),
        });
    }

    if let Some(explicit_kind) = parse_legacy_resource_title(&raw.title) {
        let kind = match explicit_kind {
            Some(ResourceKind::Video) => StandardMediaKind::Video,
            Some(ResourceKind::File) => StandardMediaKind::File,
            None => {
                infer_media_kind(&raw.destination, &location).unwrap_or(StandardMediaKind::File)
            }
        };
        let label = resolve_label(raw.label, &raw.destination, &location);
        return Some(StandardMediaLink {
            label,
            destination: raw.destination,
            title: None,
            is_image_syntax: false,
            is_legacy_resource_marker: true,
            kind,
            location,
            source_markdown: Some(markdown.to_owned()),
        });
    }

    let kind = classify_standard_link_kind(&raw.destination, &location)?;
    let title = (!raw.title.is_empty()).then_some(raw.title);
    let label = resolve_label(raw.label, &raw.destination, &location);
    Some(StandardMediaLink {
        label,
        destination: raw.destination,
        title,
        is_image_syntax: false,
        is_legacy_resource_marker: false,
        kind,
        location,
        source_markdown: Some(markdown.to_owned()),
    })
}

/// Alias for [`parse_standard_media_link`] for callers that read classification terminology.
pub fn classify_standard_media_link(
    markdown: &str,
    base_dir: Option<&Path>,
) -> Option<StandardMediaLink> {
    parse_standard_media_link(markdown, base_dir)
}

/// Returns whether a filesystem path has a recognized image file extension.
pub fn is_image_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(is_image_ext_str)
}

/// Returns whether a filesystem path has a recognized video file extension.
pub fn is_video_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(is_video_ext_str)
}

/// Returns whether a filesystem path has a recognized audio file extension.
pub fn is_audio_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(is_audio_ext_str)
}

/// Formats one standard CommonMark link or image with proper destination escaping.
///
/// Any title starting with the legacy `gmark:resource` marker is omitted so write paths
/// can never re-introduce proprietary syntax.
pub fn format_standard_markdown_link(
    label: &str,
    destination: &str,
    title: Option<&str>,
    is_image: bool,
) -> String {
    let prefix = if is_image { "!" } else { "" };
    let safe_title = title
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.starts_with(RESOURCE_MARKER));
    match safe_title {
        Some(value) => format!(
            "{prefix}[{}]({} \"{}\")",
            escape_label(label),
            escape_destination(destination),
            escape_title(value),
        ),
        None => format!(
            "{prefix}[{}]({})",
            escape_label(label),
            escape_destination(destination),
        ),
    }
}

pub(crate) struct StandaloneInlineElement {
    pub(crate) label: String,
    pub(crate) destination: String,
    pub(crate) title: String,
    pub(crate) is_image: bool,
}

/// Parses a single-line paragraph containing exactly one inline link or image.
pub(crate) fn parse_standalone_inline_element(markdown: &str) -> Option<StandaloneInlineElement> {
    if markdown.contains('\n') || markdown.contains('\r') {
        return None;
    }
    let mut element: Option<(String, String, bool)> = None;
    let mut depth = 0usize;
    let mut label = String::new();
    let mut outside_text = String::new();
    let mut saw_paragraph = false;
    let mut saw_end = false;

    for event in Parser::new_ext(markdown, Options::all()) {
        match event {
            Event::Start(Tag::Paragraph) => {
                if saw_paragraph || depth != 0 {
                    return None;
                }
                saw_paragraph = true;
            }
            Event::End(TagEnd::Paragraph) => {}
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                ..
            }) => {
                if element.is_some() || depth != 0 || link_type != LinkType::Inline {
                    return None;
                }
                element = Some((dest_url.into_string(), title.into_string(), false));
                depth = 1;
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                ..
            }) => {
                if element.is_some() || depth != 0 || link_type != LinkType::Inline {
                    return None;
                }
                element = Some((dest_url.into_string(), title.into_string(), true));
                depth = 1;
            }
            Event::End(TagEnd::Link | TagEnd::Image) if depth == 1 => {
                depth = 0;
                saw_end = true;
            }
            Event::Start(_) if depth > 0 => depth += 1,
            Event::End(_) if depth > 0 => depth = depth.saturating_sub(1),
            Event::Text(text) | Event::Code(text) if depth > 0 => label.push_str(&text),
            Event::Text(text) | Event::Code(text) => outside_text.push_str(&text),
            Event::SoftBreak | Event::HardBreak => {
                if depth > 0 {
                    label.push(' ');
                } else {
                    outside_text.push(' ');
                }
            }
            Event::Html(_) | Event::InlineHtml(_) | Event::FootnoteReference(_) => return None,
            _ if depth > 0 => {}
            _ => return None,
        }
    }

    if !saw_paragraph || depth != 0 || !saw_end || !outside_text.trim().is_empty() {
        return None;
    }
    let (destination, title, is_image) = element?;
    Some(StandaloneInlineElement {
        label,
        destination,
        title,
        is_image,
    })
}

/// Classifies a standard non-image link without proprietary markers.
///
/// Remote URLs are classified only when they carry an explicit video/audio extension so
/// regular web links remain plain hyperlinks. Local paths require a non-document file
/// extension so Markdown/HTML cross-links and fragment anchors stay untouched.
pub(crate) fn classify_standard_link_kind(
    destination: &str,
    location: &ResourceLocation,
) -> Option<StandardMediaKind> {
    let trimmed = destination.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || is_unsafe_location(location) {
        return None;
    }
    match location {
        ResourceLocation::Url(url) => {
            if !matches!(url.scheme().to_ascii_lowercase().as_str(), "http" | "https") {
                return None;
            }
            match infer_media_kind(trimmed, location) {
                Some(kind @ (StandardMediaKind::Video | StandardMediaKind::Audio)) => Some(kind),
                _ => None,
            }
        }
        ResourceLocation::Local(_) => {
            let extension = extract_extension(trimmed, location)?;
            if is_document_navigation_ext(&extension) {
                return None;
            }
            Some(classify_extension(&extension))
        }
    }
}

pub(crate) fn infer_media_kind(
    destination: &str,
    location: &ResourceLocation,
) -> Option<StandardMediaKind> {
    let extension = extract_extension(destination, location)?;
    Some(classify_extension(&extension))
}

fn escape_title(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn classify_extension(extension: &str) -> StandardMediaKind {
    if is_image_ext_str(extension) {
        StandardMediaKind::Image
    } else if is_video_ext_str(extension) {
        StandardMediaKind::Video
    } else if is_audio_ext_str(extension) {
        StandardMediaKind::Audio
    } else {
        StandardMediaKind::File
    }
}

fn extract_extension(destination: &str, location: &ResourceLocation) -> Option<String> {
    let raw_path = match location {
        ResourceLocation::Local(_) => destination.split(['?', '#']).next().unwrap_or(destination),
        ResourceLocation::Url(url) => url.path(),
    };
    if raw_path.ends_with('/') || raw_path.ends_with('\\') {
        return None;
    }
    let candidate = Path::new(raw_path)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty())?;
    if !candidate
        .chars()
        .all(|character| character.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(candidate.to_ascii_lowercase())
}

fn is_image_ext_str(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "avif" | "bmp" | "gif" | "ico" | "jpeg" | "jpg" | "png" | "svg" | "tif" | "tiff" | "webp"
    )
}

fn is_video_ext_str(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "avi" | "m4v" | "mkv" | "mov" | "mp4" | "mpeg" | "mpg" | "ogv" | "webm" | "wmv"
    )
}

fn is_audio_ext_str(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "aac" | "aiff" | "flac" | "m4a" | "mp3" | "oga" | "ogg" | "opus" | "wav" | "wma"
    )
}

/// Returns whether `source` is a valid credential-free HTTP(S) image URL.
///
/// Centralized here so both the Markdown plugin parser and the desktop HTTP
/// transport share the exact same URL safety policy without pulling `reqwest`
/// into pure parsing or plugin crates.
pub fn is_remote_image_source(source: &str) -> bool {
    let Ok(url) = url::Url::parse(source) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
}

fn is_document_navigation_ext(extension: &str) -> bool {
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "mkd" | "mdx" | "html" | "htm"
    )
}
