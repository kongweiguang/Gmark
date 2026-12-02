// @author kongweiguang

//! Standard-Markdown resource-link parsing, silent legacy compatibility, and side-effect-free URL classification.

use std::path::{Path, PathBuf};

use url::Url;

use crate::standard_media::{
    StandardMediaKind, classify_standard_link_kind, infer_media_kind,
    parse_standalone_inline_element,
};

/// Legacy link-title marker retained strictly for silent backward-compatible reading of
/// historical GMark documents. Write paths must never emit this marker.
pub const RESOURCE_MARKER: &str = "gmark:resource";

/// The visual resource-card kind after automatic classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResourceKind {
    /// Generic file or unsupported media.
    File,
    /// Video media recognized from its extension or explicit legacy type.
    Video,
}

impl ResourceKind {
    /// Returns the canonical legacy title parameter value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Video => "video",
        }
    }

    fn from_type(value: &str) -> Option<Self> {
        match value {
            "file" => Some(Self::File),
            "video" => Some(Self::Video),
            _ => None,
        }
    }
}

/// Lexical resource destination classification. No path is opened or fetched.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceLocation {
    /// Filesystem path, optionally resolved against an adapter-supplied base directory.
    Local(PathBuf),
    /// Non-file URL retained for a caller-owned opener.
    Url(Url),
}

/// Runtime probe status kept separate from the serializable resource value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ResourceStatus {
    /// An adapter is probing metadata.
    Loading,
    /// Metadata was observed successfully.
    Ready { size: Option<u64> },
    /// The target was absent.
    Missing,
    /// The adapter lacked permission to inspect the target.
    PermissionDenied,
    /// URL policy rejected the target scheme.
    UnsafeScheme,
    /// The adapter failed to open the target for another reason.
    OpenFailed,
}

/// Pure, serializable resource-link description.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceRecord {
    /// Visible label without Markdown delimiters.
    pub label: String,
    /// Original link destination as authored.
    pub destination: String,
    /// Effective card kind after explicit legacy override or extension inference.
    pub kind: ResourceKind,
    /// Explicit legacy `type=file|video`; `None` uses automatic classification.
    pub explicit_kind: Option<ResourceKind>,
    /// Lexically classified destination.
    pub location: ResourceLocation,
    /// Original standalone Markdown when parsed from source.
    pub source_markdown: Option<String>,
}

impl ResourceRecord {
    /// Parses one standalone inline resource link, accepting both standard CommonMark
    /// media/local-file links and legacy `"gmark:resource*"` links silently.
    pub fn parse(markdown: &str, base_dir: Option<&Path>) -> Option<Self> {
        let parsed = parse_resource_parts(markdown)?;
        let mut record = Self::from_parts(
            parsed.label,
            parsed.destination,
            parsed.explicit_kind,
            base_dir,
        );
        record.source_markdown = Some(markdown.to_owned());
        Some(record)
    }

    /// Creates a new resource record from already separated values.
    pub fn from_parts(
        label: String,
        destination: String,
        explicit_kind: Option<ResourceKind>,
        base_dir: Option<&Path>,
    ) -> Self {
        let location = classify_location(&destination, base_dir);
        let kind = explicit_kind.unwrap_or_else(|| infer_kind(&destination, &location));
        let label = resolve_label(label, &destination, &location);
        Self {
            label,
            destination,
            kind,
            explicit_kind,
            location,
            source_markdown: None,
        }
    }

    /// Returns parsed source when available, otherwise canonical standard Markdown.
    pub fn source_or_canonical_markdown(&self) -> String {
        self.source_markdown
            .clone()
            .unwrap_or_else(|| self.to_markdown())
    }

    /// Reclassifies the destination for another lexical base directory.
    pub fn with_base_dir(&self, base_dir: Option<&Path>) -> Self {
        let mut record = Self::from_parts(
            self.label.clone(),
            self.destination.clone(),
            self.explicit_kind,
            base_dir,
        );
        record.source_markdown = self.source_markdown.clone();
        record
    }

    /// Returns clean standard CommonMark link syntax without any proprietary GMark title marker.
    ///
    /// Historical `"gmark:resource*"` markers are never emitted here so newly inserted or
    /// edited links remain 100% portable across CommonMark/GFM tools.
    pub fn to_markdown(&self) -> String {
        format!(
            "[{}]({})",
            escape_label(&self.label),
            escape_destination(&self.destination)
        )
    }

    /// Returns whether the target is lexical filesystem data.
    pub fn is_local(&self) -> bool {
        matches!(self.location, ResourceLocation::Local(_))
    }

    /// Returns a path only when the destination is local.
    pub fn local_path(&self) -> Option<&Path> {
        match &self.location {
            ResourceLocation::Local(path) => Some(path),
            ResourceLocation::Url(_) => None,
        }
    }

    /// Returns whether URL policy should block opening this target by default.
    pub fn is_unsafe_url(&self) -> bool {
        is_unsafe_location(&self.location)
    }
}

/// Parsed components of one standalone resource link.
///
/// This stays separate from [`ResourceRecord`] so syntax validation does not
/// need to choose a filesystem base directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedResource {
    label: String,
    destination: String,
    explicit_kind: Option<ResourceKind>,
}

impl ParsedResource {
    /// Returns the decoded visible link label.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the link destination as authored.
    pub fn destination(&self) -> &str {
        &self.destination
    }

    /// Returns any explicit legacy type override (`file` or `video`).
    pub const fn explicit_kind(&self) -> Option<ResourceKind> {
        self.explicit_kind
    }
}

/// Parses one standalone resource link without performing filesystem I/O.
///
/// Accepts both legacy `[label](dest "gmark:resource...")` links (silently stripping the
/// proprietary title marker) and standard CommonMark media/local-file links such as
/// `[clip](video.mp4)`, `[track](audio.mp3)`, and `[spec](./doc.pdf)`. Image syntax
/// (`![alt](img.png)`) returns `None`; use [`crate::parse_standard_media_link`] for images.
pub fn parse_resource_parts(markdown: &str) -> Option<ParsedResource> {
    let raw = parse_standalone_inline_element(markdown)?;
    if raw.is_image {
        return None;
    }
    if let Some(explicit_kind) = parse_legacy_resource_title(&raw.title) {
        return Some(ParsedResource {
            label: raw.label,
            destination: raw.destination,
            explicit_kind,
        });
    }
    let location = classify_location(&raw.destination, None);
    classify_standard_link_kind(&raw.destination, &location)?;
    Some(ParsedResource {
        label: raw.label,
        destination: raw.destination,
        explicit_kind: None,
    })
}

/// Parses legacy `"gmark:resource"` or `"gmark:resource;type=file|video|auto"` titles.
pub(crate) fn parse_legacy_resource_title(title: &str) -> Option<Option<ResourceKind>> {
    let mut parts = title.split(';').map(str::trim);
    if parts.next()? != RESOURCE_MARKER || title.trim().is_empty() {
        return None;
    }
    let mut explicit = None;
    for part in parts {
        if part.is_empty() {
            return None;
        }
        let (key, value) = part.split_once('=')?;
        if key.trim() != "type" || explicit.is_some() {
            return None;
        }
        explicit = Some(match value.trim() {
            "auto" => None,
            value => Some(ResourceKind::from_type(value)?),
        });
    }
    Some(explicit.flatten())
}

fn infer_kind(destination: &str, location: &ResourceLocation) -> ResourceKind {
    match infer_media_kind(destination, location) {
        Some(StandardMediaKind::Video) => ResourceKind::Video,
        _ => ResourceKind::File,
    }
}

/// Classifies a Markdown link destination lexically without performing filesystem or network I/O.
///
/// ASCII whitespace and control characters are stripped before scheme detection so smuggled
/// schemes like `< javascript:alert(1)>` or `<java&#x09;script:alert(1)>` are classified as
/// URLs rather than falling back to `ResourceLocation::Local`.
pub(crate) fn classify_location(destination: &str, base_dir: Option<&Path>) -> ResourceLocation {
    let trimmed = destination.trim();
    if is_windows_drive_path(trimmed) {
        return ResourceLocation::Local(PathBuf::from(trimmed));
    }
    let normalized = normalize_scheme_probe(destination);
    if has_url_scheme(&normalized) {
        if let Ok(url) = Url::parse(trimmed).or_else(|_| Url::parse(&normalized)) {
            if url.scheme().eq_ignore_ascii_case("file")
                && let Ok(path) = url.to_file_path()
            {
                return ResourceLocation::Local(path);
            }
            return ResourceLocation::Url(url);
        }
        if let Some((scheme, _)) = normalized.split_once(':')
            && let Ok(url) = Url::parse(&format!("{scheme}:invalid"))
        {
            return ResourceLocation::Url(url);
        }
    }
    let path = Path::new(destination);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else if let Some(base_dir) = base_dir {
        base_dir.join(path)
    } else {
        path.to_path_buf()
    };
    ResourceLocation::Local(path)
}

fn normalize_scheme_probe(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_ascii_whitespace() && !character.is_control())
        .collect()
}

pub(crate) fn is_unsafe_location(location: &ResourceLocation) -> bool {
    match location {
        ResourceLocation::Local(_) => false,
        ResourceLocation::Url(url) => matches!(
            url.scheme().to_ascii_lowercase().as_str(),
            "javascript" | "data" | "blob"
        ),
    }
}

pub(crate) fn resolve_label(
    label: String,
    destination: &str,
    location: &ResourceLocation,
) -> String {
    if label.trim().is_empty() {
        fallback_label(destination, location)
    } else {
        label
    }
}

fn fallback_label(destination: &str, location: &ResourceLocation) -> String {
    let candidate = match location {
        ResourceLocation::Local(path) => path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty()),
        ResourceLocation::Url(url) => url.host_str().filter(|host| !host.is_empty()),
    };
    candidate
        .map(str::to_owned)
        .or_else(|| {
            let trimmed = destination.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        })
        .unwrap_or_else(|| "resource".to_owned())
}

pub(crate) fn escape_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('[', "\\[")
        .replace(']', "\\]")
}

pub(crate) fn escape_destination(value: &str) -> String {
    if value
        .chars()
        .any(|character| character.is_whitespace() || matches!(character, '(' | ')' | '"'))
    {
        format!(
            "<{}>",
            value
                .replace('\\', "\\\\")
                .replace('<', "\\<")
                .replace('>', "\\>")
        )
    } else {
        value
            .replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
            .replace('<', "\\<")
            .replace('>', "\\>")
    }
}

fn has_url_scheme(value: &str) -> bool {
    let Some((scheme, _)) = value.split_once(':') else {
        return false;
    };
    !scheme.is_empty()
        && scheme.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_alphabetic()
                || (index > 0 && byte.is_ascii_digit())
                || matches!(byte, b'+' | b'-' | b'.')
        })
}

fn is_windows_drive_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}
