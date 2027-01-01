// @author kongweiguang

//! Standalone image syntax, references, and source resolution.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use gpui::SharedUri;

use gmark_markdown::is_remote_image_source;

/// Active fenced code block while scanning for image reference definitions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FenceInfo {
    ch: char,
    len: usize,
}

/// HTML block start that suppresses reference-definition scanning.
enum HtmlBlockStart {
    /// HTML comment beginning with `<!--`.
    Comment,
    /// HTML tag block whose closing behavior depends on the tag.
    Tag {
        name: String,
        self_closing: bool,
        closes_same_line: bool,
    },
}

/// Parsed standalone image expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageSyntax {
    pub alt: String,
    pub target: ImageTarget,
    pub width_percent: u8,
    /// Whether the author explicitly declared `{width=N%}` in Markdown source.
    /// Images without an explicit width render at `min(intrinsic_width, column_width)`
    /// rather than stretching small icons to fill the entire content column.
    pub has_explicit_width: bool,
}

/// Image target form before reference resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageTarget {
    /// Direct image target from `![alt](src "title")`.
    Direct { src: String, title: Option<String> },
    /// Reference image target from `![alt][label]`.
    Reference { label: String },
}

/// Global reference definition for a reference-style image label.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageReferenceDefinition {
    pub src: String,
    pub title: Option<String>,
}

pub type ImageReferenceDefinitions = HashMap<String, ImageReferenceDefinition>;

/// Resolved image target ready for path or URL loading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedImageTarget {
    pub src: String,
    pub title: Option<String>,
}

/// Concrete image source after local-path or remote-URL classification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageResolvedSource {
    /// Filesystem path resolved relative to the current document, when possible.
    Local(PathBuf),
    /// HTTP(S) image URL handled by GPUI's HTTP client.
    Remote(SharedUri),
}

impl ImageSyntax {
    pub fn resolve_target(
        &self,
        reference_definitions: &ImageReferenceDefinitions,
    ) -> Option<ResolvedImageTarget> {
        match &self.target {
            ImageTarget::Direct { src, title } => Some(ResolvedImageTarget {
                src: src.clone(),
                title: title.clone(),
            }),
            ImageTarget::Reference { label } => {
                let definition = reference_definitions.get(label)?;
                Some(ResolvedImageTarget {
                    src: definition.src.clone(),
                    title: definition.title.clone(),
                })
            }
        }
    }
}

pub fn resolve_image_source(source: &str, base_dir: Option<&Path>) -> ImageResolvedSource {
    if is_remote_image_source(source) {
        return ImageResolvedSource::Remote(SharedUri::from(source.to_string()));
    }

    let path = Path::new(source);
    if path.is_absolute() {
        return ImageResolvedSource::Local(path.to_path_buf());
    }

    let resolved = base_dir
        .map(|dir| dir.join(path))
        .unwrap_or_else(|| path.to_path_buf());
    ImageResolvedSource::Local(resolved)
}

pub fn parse_standalone_image(markdown: &str) -> Option<ImageSyntax> {
    if markdown.contains('\n') || markdown.contains('\r') {
        return None;
    }
    let markdown = markdown.trim();
    let (markdown, width_percent, has_explicit_width) = split_standalone_image_width(markdown)?;
    if markdown.is_empty() {
        return None;
    }
    if !markdown.starts_with("![") {
        return None;
    }

    let bytes = markdown.as_bytes();
    let alt_end = bytes.iter().enumerate().skip(2).find_map(|(index, byte)| {
        (*byte == b']' && !is_escaped(markdown, index)).then_some(index)
    })?;

    let alt = unescape_ascii_punctuation(&markdown[2..alt_end]);
    match bytes.get(alt_end + 1) {
        Some(b'(') if markdown.ends_with(')') => {
            let inner = &markdown[alt_end + 2..markdown.len() - 1];
            let (src, title) = parse_image_target(inner)?;
            Some(ImageSyntax {
                alt,
                target: ImageTarget::Direct { src, title },
                width_percent,
                has_explicit_width,
            })
        }
        Some(b'[') if markdown.ends_with(']') => {
            let raw_label = &markdown[alt_end + 2..markdown.len() - 1];
            let label_source = if raw_label.is_empty() {
                alt.as_str()
            } else {
                raw_label
            };
            let label = normalize_reference_label(label_source)?;
            Some(ImageSyntax {
                alt,
                target: ImageTarget::Reference { label },
                width_percent,
                has_explicit_width,
            })
        }
        None => {
            let label = normalize_reference_label(&alt)?;
            Some(ImageSyntax {
                alt,
                target: ImageTarget::Reference { label },
                width_percent,
                has_explicit_width,
            })
        }
        _ => None,
    }
}

fn split_standalone_image_width(markdown: &str) -> Option<(&str, u8, bool)> {
    if !markdown.ends_with('}') {
        return Some((markdown, 100, false));
    }
    let open = markdown.rfind('{')?;
    let base = markdown[..open].trim_end();
    let attribute = markdown[open + 1..markdown.len() - 1].trim();
    let value = attribute.strip_prefix("width=")?.strip_suffix('%')?;
    let width = value.parse::<u8>().ok()?;
    (10..=100).contains(&width).then_some((base, width, true))
}

/// Updates only Gmark's trailing image-width attribute and preserves the image expression bytes.
pub fn rewrite_standalone_image_width(markdown: &str, width_percent: u8) -> Option<String> {
    let width_percent = width_percent.clamp(10, 100);
    parse_standalone_image(markdown)?;
    let leading_len = markdown.len() - markdown.trim_start().len();
    let trailing_start = markdown.trim_end().len();
    let leading = &markdown[..leading_len];
    let trailing = &markdown[trailing_start..];
    let core = &markdown[leading_len..trailing_start];
    let (base, _, _) = split_standalone_image_width(core)?;
    if width_percent == 100 {
        return Some(format!("{leading}{base}{trailing}"));
    }
    Some(format!(
        "{leading}{base}{{width={width_percent}%}}{trailing}"
    ))
}

mod references;
use references::is_escaped;
pub use references::{normalize_reference_label, parse_image_reference_definitions};
pub(crate) use references::{parse_image_target, unescape_ascii_punctuation};
