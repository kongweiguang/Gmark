// @author kongweiguang

//! Local image inlining and standalone Markdown image projections.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use base64::{Engine as _, engine::general_purpose};
use gmark_markdown::escape_html;
use pulldown_cmark::{CowStr, Event, Tag};

use crate::resources::is_safe_export_url;

/// Hard ceiling (32 MiB) for inlining a single local raster/vector image as a base64 data URI.
const MAX_INLINE_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) fn data_uri_for_bytes(mime: &str, bytes: &[u8]) -> String {
    format!(
        "data:{mime};base64,{}",
        general_purpose::STANDARD.encode(bytes)
    )
}

pub(crate) fn local_image_data_uri_with_root(
    source: &str,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
) -> Option<String> {
    let resolved = resolve_local_image_path_with_root(source, base_dir, allowed_root)?;
    let mime = match resolved
        .extension()?
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        _ => return None,
    };
    let bytes = read_bounded_regular_image(&resolved)?;
    Some(data_uri_for_bytes(mime, &bytes))
}

/// Safely resolves a local image reference relative to `base_dir` with optional root containment.
///
/// - Rejects URLs (`http:`, `https:`, `data:`), fragment links (`#`), control bytes, encoded path
///   separators (`%2f`/`%5c`), absolute paths, and any symlink or Windows reparse-point component.
/// - When `allowed_root` is `None`, preserves strict containment within `base_dir` and rejects all
///   `..` parent directory components.
/// - When `allowed_root` is `Some(root)`, resolves `..` ONLY when every traversed component is a
///   non-symlink directory/file and the canonical target remains strictly inside canonical `root`.
#[must_use]
pub fn resolve_local_image_path_with_root(
    source: &str,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
) -> Option<PathBuf> {
    if source.is_empty()
        || source.starts_with('#')
        || source.starts_with("data:")
        || source.starts_with("http://")
        || source.starts_with("https://")
    {
        return None;
    }
    let decoded = percent_decode_utf8(source)?;
    resolve_local_image_path_raw(decoded.as_ref(), base_dir, allowed_root).or_else(|| {
        (decoded.as_ref() != source)
            .then(|| resolve_local_image_path_raw(source, base_dir, allowed_root))
            .flatten()
    })
}

fn resolve_local_image_path_raw(
    source: &str,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
) -> Option<PathBuf> {
    let base_dir = base_dir?;
    if source.is_empty() || source.bytes().any(is_control_byte) {
        return None;
    }
    match allowed_root {
        None => resolve_within_base_dir_strict(source, base_dir),
        Some(root) => {
            if base_dir_is_within_allowed_root(base_dir, root) {
                resolve_within_allowed_root(source, base_dir, root)
            } else {
                // When the external file is outside the current workspace root, fall back to a strict document-directory sandbox (no `..`, no symlinks),
                // so external documents' same-directory local images do not all break just because the sidebar opened another workspace.
                resolve_within_base_dir_strict(source, base_dir)
            }
        }
    }
}

/// Return whether `base_dir` lies inside the legitimate regular directory `allowed_root` (with no symlinks/reparse points in between).
fn base_dir_is_within_allowed_root(base_dir: &Path, allowed_root: &Path) -> bool {
    let Ok(root_meta) = fs::symlink_metadata(allowed_root) else {
        return false;
    };
    if !is_regular_directory(&root_meta) {
        return false;
    }
    let Ok(base_meta) = fs::symlink_metadata(base_dir) else {
        return false;
    };
    if !is_regular_directory(&base_meta) {
        return false;
    }
    let (Ok(canonical_root), Ok(canonical_base)) =
        (fs::canonicalize(allowed_root), fs::canonicalize(base_dir))
    else {
        return false;
    };
    canonical_base.starts_with(&canonical_root)
}

fn resolve_within_base_dir_strict(source: &str, base_dir: &Path) -> Option<PathBuf> {
    let mut parts = Vec::new();
    for component in Path::new(source).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    let canonical_base = fs::canonicalize(base_dir).ok()?;
    let mut current = base_dir.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let metadata = fs::symlink_metadata(&current).ok()?;
        let is_last = index + 1 == parts.len();
        if is_last {
            if !is_regular_image_file(&metadata) {
                return None;
            }
        } else if !is_regular_directory(&metadata) {
            return None;
        }
    }
    let canonical_target = fs::canonicalize(&current).ok()?;
    canonical_target
        .starts_with(&canonical_base)
        .then_some(canonical_target)
}

fn resolve_within_allowed_root(
    source: &str,
    base_dir: &Path,
    allowed_root: &Path,
) -> Option<PathBuf> {
    let root_meta = fs::symlink_metadata(allowed_root).ok()?;
    if !is_regular_directory(&root_meta) {
        return None;
    }
    let canonical_root = fs::canonicalize(allowed_root).ok()?;
    let base_meta = fs::symlink_metadata(base_dir).ok()?;
    if !is_regular_directory(&base_meta) {
        return None;
    }
    let canonical_base = fs::canonicalize(base_dir).ok()?;
    let rel_base_path = canonical_base.strip_prefix(&canonical_root).ok()?;

    // Ensure every directory component from `allowed_root` down to `base_dir` is a regular directory.
    if let Ok(unnormalized_rel) = base_dir.strip_prefix(allowed_root) {
        let mut cursor = allowed_root.to_path_buf();
        for component in unnormalized_rel.components() {
            match component {
                Component::CurDir => {}
                Component::Normal(part) => {
                    cursor.push(part);
                    let meta = fs::symlink_metadata(&cursor).ok()?;
                    if !is_regular_directory(&meta) {
                        return None;
                    }
                }
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
    }

    let mut stack: Vec<OsString> = Vec::new();
    for component in rel_base_path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                stack.push(part.to_os_string());
                let step_path = join_parts(&canonical_root, &stack);
                let meta = fs::symlink_metadata(&step_path).ok()?;
                if !is_regular_directory(&meta) {
                    return None;
                }
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }

    let components: Vec<Component<'_>> = Path::new(source).components().collect();
    if components.is_empty() {
        return None;
    }

    for (index, component) in components.iter().enumerate() {
        let has_more = index + 1 < components.len();
        match component {
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return None,
            Component::ParentDir => {
                // Never allow escaping above canonical_root at any intermediate step.
                stack.pop()?;
                let step_path = join_parts(&canonical_root, &stack);
                let meta = fs::symlink_metadata(&step_path).ok()?;
                if !is_regular_directory(&meta) {
                    return None;
                }
            }
            Component::Normal(part) => {
                stack.push(part.to_os_string());
                let step_path = join_parts(&canonical_root, &stack);
                let meta = fs::symlink_metadata(&step_path).ok()?;
                // Reject symlinks/reparse points immediately, even if followed by `..`.
                if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                    return None;
                }
                if has_more && !is_regular_directory(&meta) {
                    return None;
                }
            }
        }
    }

    if stack.is_empty() {
        return None;
    }

    // Re-verify the final normalized path component-by-component from canonical_root.
    let mut final_path = canonical_root.clone();
    for (index, part) in stack.iter().enumerate() {
        final_path.push(part);
        let meta = fs::symlink_metadata(&final_path).ok()?;
        let is_last = index + 1 == stack.len();
        if is_last {
            if !is_regular_image_file(&meta) {
                return None;
            }
        } else if !is_regular_directory(&meta) {
            return None;
        }
    }

    let canonical_target = fs::canonicalize(&final_path).ok()?;
    (canonical_target.starts_with(&canonical_root) && canonical_target != canonical_root)
        .then_some(canonical_target)
}

fn join_parts(root: &Path, parts: &[OsString]) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in parts {
        path.push(part);
    }
    path
}

pub(crate) fn read_bounded_regular_image(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !is_regular_image_file(&metadata) || metadata.len() > MAX_INLINE_IMAGE_BYTES {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    let limit = MAX_INLINE_IMAGE_BYTES.saturating_add(1);
    file.take(limit).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_INLINE_IMAGE_BYTES).then_some(bytes)
}

fn is_regular_image_file(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_file() && !is_reparse_or_symlink(metadata)
}

fn is_regular_directory(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_dir() && !is_reparse_or_symlink(metadata)
}

/// Return whether the metadata points at a symlink or NTFS junction (name-surrogate reparse point).
///
/// On Windows 11, checking `FILE_ATTRIBUTE_REPARSE_POINT` (`0x0400`) directly would falsely reject
/// OneDrive / iCloud Drive cloud placeholder files (`IO_REPARSE_TAG_CLOUD_*`). The Rust standard library's
/// `FileType::is_symlink()` precisely covers symlinks and junctions while letting cloud files through.
pub(crate) fn is_reparse_or_symlink(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    is_reparse_or_symlink(metadata)
}

fn percent_decode_utf8(input: &str) -> Option<Cow<'_, str>> {
    let bytes = input.as_bytes();
    if bytes.iter().any(|&byte| is_control_byte(byte)) {
        return None;
    }
    if !bytes.contains(&b'%') {
        return Some(Cow::Borrowed(input));
    }
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (
                hex_digit_value(bytes[index + 1]),
                hex_digit_value(bytes[index + 2]),
            )
        {
            let byte = (high << 4) | low;
            if is_control_byte(byte) || byte == b'/' || byte == b'\\' {
                return None;
            }
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok().map(Cow::Owned)
}

fn is_control_byte(byte: u8) -> bool {
    byte < 0x20 || byte == 0x7f
}

fn hex_digit_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn rewrite_local_image_event<'a>(
    event: Event<'a>,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
) -> Event<'a> {
    match event {
        Event::Start(Tag::Image {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            let dest_url =
                local_image_data_uri_with_root(dest_url.as_ref(), base_dir, allowed_root)
                    .map(CowStr::from)
                    .unwrap_or(dest_url);
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            })
        }
        event => event,
    }
}

/// Lazily scan reference-style image definitions only when the text contains `{width=`, so the single-pass pipeline avoids pointless traversals of ordinary documents.
pub(crate) fn maybe_image_reference_definitions(
    markdown: &str,
) -> HashMap<String, (String, Option<String>)> {
    if markdown.contains("{width=") {
        image_reference_definitions(markdown)
    } else {
        HashMap::new()
    }
}

/// Try rewriting a single-line standalone zoomed image into a controlled HTML block; return `None` when it does not match so later branches handle it.
pub(crate) fn rewrite_scaled_standalone_image_line(
    line: &str,
    definitions: &HashMap<String, (String, Option<String>)>,
    base_dir: Option<&Path>,
    allowed_root: Option<&Path>,
) -> Option<String> {
    let indent_length = line.len() - line.trim_start().len();
    let indent = &line[..indent_length];
    let image = parse_scaled_image(line.trim())?;
    let (source, title) = image.resolve(definitions)?;
    let rendered =
        if let Some(inlined) = local_image_data_uri_with_root(&source, base_dir, allowed_root) {
            render_image_html(
                &inlined,
                &image.alt,
                title.as_deref(),
                1.0,
                Some(image.width),
            )
        } else if is_safe_export_url(&source, false) {
            render_image_html(
                &source,
                &image.alt,
                title.as_deref(),
                1.0,
                Some(image.width),
            )
        } else {
            render_inert_image_html(&image.alt, title.as_deref(), 1.0, Some(image.width))
        };
    Some(format!(
        "{indent}<div class=\"gmark-scaled-image\">{rendered}</div>"
    ))
}

fn render_inert_image_html(alt: &str, title: Option<&str>, zoom: f32, width: Option<u8>) -> String {
    let mut output = String::from("<img");
    if !alt.is_empty() {
        output.push_str(&format!(" alt=\"{}\"", escape_html(alt)));
    }
    if let Some(title) = title.filter(|value| !value.is_empty()) {
        output.push_str(&format!(" title=\"{}\"", escape_html(title)));
    }
    if (zoom - 1.0).abs() > f32::EPSILON || width.is_some() {
        output.push_str(&format!(" style=\"zoom: {}%;", css_number(zoom * 100.0)));
        if let Some(width) = width {
            output.push_str(&format!(" width: {}%;", width.clamp(10, 100)));
        }
        output.push('"');
    }
    output.push('>');
    output
}

pub(crate) fn render_image_html(
    source: &str,
    alt: &str,
    title: Option<&str>,
    zoom: f32,
    width: Option<u8>,
) -> String {
    let mut output = format!("<img src=\"{}\"", escape_html(source));
    if !alt.is_empty() {
        output.push_str(&format!(" alt=\"{}\"", escape_html(alt)));
    }
    if let Some(title) = title.filter(|value| !value.is_empty()) {
        output.push_str(&format!(" title=\"{}\"", escape_html(title)));
    }
    if (zoom - 1.0).abs() > f32::EPSILON || width.is_some() {
        output.push_str(&format!(" style=\"zoom: {}%;", css_number(zoom * 100.0)));
        if let Some(width) = width {
            output.push_str(&format!(" width: {}%;", width.clamp(10, 100)));
        }
        output.push('"');
    }
    output.push('>');
    output
}

/// Preserves the legacy Markdown image projection's bounded zoom and width
/// controls when a sanitized raw HTML image is emitted by the exporter.
pub(crate) fn sanitize_image_style(style: &str) -> (f32, Option<u8>) {
    let mut zoom = 1.0;
    let mut width = None;
    for declaration in style.split(';') {
        let Some((name, value)) = declaration.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.trim().eq_ignore_ascii_case("zoom") {
            zoom = value
                .strip_suffix('%')
                .and_then(|number| number.trim().parse::<f32>().ok())
                .map(|number| (number / 100.0).clamp(0.1, 3.0))
                .unwrap_or(zoom);
        } else if name.trim().eq_ignore_ascii_case("width") {
            width = value
                .strip_suffix('%')
                .and_then(|number| number.trim().parse::<u8>().ok())
                .filter(|number| (10..=100).contains(number));
        }
    }
    (zoom, width)
}

#[derive(Clone, Debug)]
struct ScaledImage {
    alt: String,
    target: ImageTarget,
    width: u8,
}

#[derive(Clone, Debug)]
enum ImageTarget {
    Direct(String, Option<String>),
    Reference(String),
}

impl ScaledImage {
    fn resolve(
        &self,
        definitions: &HashMap<String, (String, Option<String>)>,
    ) -> Option<(String, Option<String>)> {
        match &self.target {
            ImageTarget::Direct(source, title) => Some((source.clone(), title.clone())),
            ImageTarget::Reference(label) => definitions.get(label).cloned(),
        }
    }
}

fn parse_scaled_image(line: &str) -> Option<ScaledImage> {
    let attribute_start = line.rfind("{width=")?;
    let width = line[attribute_start + 7..]
        .strip_suffix("%}")?
        .parse::<u8>()
        .ok()?;
    if !(10..=100).contains(&width) {
        return None;
    }
    let image = line[..attribute_start].trim_end();
    if !image.starts_with("![") {
        return None;
    }
    let alt_end = image[2..].find(']')? + 2;
    let alt = image[2..alt_end].replace("\\]", "]");
    let tail = &image[alt_end + 1..];
    let target = if tail.starts_with('(') && tail.ends_with(')') {
        let (source, title) = parse_image_destination(&tail[1..tail.len() - 1])?;
        ImageTarget::Direct(source, title)
    } else if tail.starts_with('[') && tail.ends_with(']') {
        let label = tail[1..tail.len() - 1].trim();
        ImageTarget::Reference(normalize_label(if label.is_empty() { &alt } else { label }))
    } else {
        return None;
    };
    Some(ScaledImage { alt, target, width })
}

fn image_reference_definitions(markdown: &str) -> HashMap<String, (String, Option<String>)> {
    markdown
        .lines()
        .filter_map(|line| {
            let remainder = line.trim().strip_prefix('[')?;
            let close = remainder.find("]:")?;
            let label = remainder[..close].trim();
            let (source, title) = parse_image_destination(remainder[close + 2..].trim())?;
            Some((normalize_label(label), (source, title)))
        })
        .collect()
}

fn parse_image_destination(value: &str) -> Option<(String, Option<String>)> {
    let value = value.trim();
    let (source, rest) = if let Some(value) = value.strip_prefix('<') {
        let close = value.find('>')?;
        (value[..close].to_owned(), value[close + 1..].trim())
    } else {
        let split = value.find(char::is_whitespace).unwrap_or(value.len());
        (value[..split].to_owned(), value[split..].trim())
    };
    (!source.is_empty()).then_some((source, parse_title(rest)))
}

fn parse_title(value: &str) -> Option<String> {
    let value = value.trim();
    for quote in ['"', '\''] {
        if value.starts_with(quote) && value.ends_with(quote) && value.len() >= 2 {
            return Some(value[1..value.len() - 1].to_owned());
        }
    }
    None
}

fn normalize_label(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn css_number(value: f32) -> String {
    let formatted = format!("{value:.3}");
    formatted
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
