// @author kongweiguang

//! Pure smart-paste recognition and conversion model.
//!
//! Callers hand in one immutable clipboard snapshot (plain text, CF_HTML bytes,
//! image metadata) and a paste context; this module never reads the clipboard,
//! touches the filesystem, or mutates a document. Integration with the shared
//! document transaction is deliberately separate so recognition can be tested
//! and reused from keyboard, menu, context-menu, and cross-block entry points.

mod cf_html;
mod html_markdown;
mod tsv;

#[cfg(test)]
#[path = "../../../../../tests/unit/blocks/interactions/deletion_clipboard/smart_paste.rs"]
mod tests;

use cf_html::CfHtmlError;
use html_markdown::{escape_destination, escape_link_label};
use tsv::TsvOutcome;

/// Shared input ceiling for one clipboard paste, matching the existing text and
/// image paste safety boundary.
pub(crate) const MAX_PASTE_INPUT_BYTES: usize = 64 * 1024 * 1024;
/// Maximum cells accepted for one TSV paste before rejecting with a notice.
pub(crate) const MAX_TSV_CELLS: usize = 10_000;

/// Converts the CRLF characters in the clipboard text, along with any isolated CR characters, into the standard LF format required for documents.
///
/// In resident documents, LF is considered the true value of the text. Only when saving, the line
/// endings are restored to the original format. If paste only merges CRLF while retaining isolated
/// CR, it will cause inconsistencies between line indexes and reopening parsing, and disrupt the
/// intelligent recognition of physical lines. Text that has ownership will not be allocated any
/// additional space when entered in LF format.
pub(crate) fn normalize_pasted_line_endings(text: String) -> String {
    if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text
    }
}

/// One immutable clipboard snapshot; all fallbacks must stay inside this value
/// so a malformed HTML payload cannot accidentally read a newer clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PasteSnapshot<'a> {
    pub plain_text: Option<&'a str>,
    pub cf_html: Option<&'a [u8]>,
    pub html_fragment: Option<&'a str>,
    pub clipboard_image_bytes: Option<usize>,
    pub plain_text_oversized: bool,
    pub html_oversized: bool,
    pub image_oversized: bool,
}

impl<'a> PasteSnapshot<'a> {
    /// Builds a text-only snapshot for the existing text paste entry points
    /// where the clipboard API has no HTML or image payload attached.
    #[cfg(test)]
    pub(crate) fn text_only(plain_text: &'a str) -> Self {
        Self {
            plain_text: Some(plain_text),
            cf_html: None,
            html_fragment: None,
            clipboard_image_bytes: None,
            plain_text_oversized: false,
            html_oversized: false,
            image_oversized: false,
        }
    }
}

/// Editing surface controlling whether smart conversion applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PasteSurface {
    Live,
    Source,
    Code,
    Formula,
    TableCell,
}

/// Explicit paste intent; plain-text paste always bypasses smart conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PasteIntent {
    Smart,
    PlainText,
}

/// Caller-owned focus/selection state needed for recognition without I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PasteContext<'a> {
    pub surface: PasteSurface,
    pub intent: PasteIntent,
    pub read_only: bool,
    pub ime_composing: bool,
    pub selected_text: Option<&'a str>,
}

/// Reasons a paste must not produce text or an image mutation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PasteBlockReason {
    ReadOnly,
    ImeComposing,
    InputTooLarge,
    TooManyCells,
    NoContent,
}

/// Recognition result kind, kept as a public decision field so the second-batch
/// dispatcher can choose distinct transaction/notice paths per conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PasteKind {
    PlainText,
    AlreadyMarkdown,
    HtmlMarkdown,
    TsvTable,
    UrlLink,
    ImageUrl,
}

/// Final pure decision for one snapshot/context pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PasteDecision {
    Blocked { reason: PasteBlockReason },
    ImageClipboard,
    Insert { kind: PasteKind, text: String },
}

/// Runs recognition with the production input ceiling.
pub(crate) fn decide(snapshot: PasteSnapshot<'_>, context: PasteContext<'_>) -> PasteDecision {
    decide_with_limit(snapshot, context, MAX_PASTE_INPUT_BYTES)
}

/// Core decision function with an injectable byte ceiling for cheap boundary
/// tests; production always passes `MAX_PASTE_INPUT_BYTES`.
///
/// Priority is deliberately explicit: safety gates first, explicit plain text
/// bypasses every conversion, non-Live surfaces preserve raw semantics, TSV and
/// existing Markdown outrank a simultaneous bitmap, clipboard images precede
/// rich HTML, and URLs/plain text close the fallback chain.
pub(super) fn decide_with_limit(
    snapshot: PasteSnapshot<'_>,
    context: PasteContext<'_>,
    max_input_bytes: usize,
) -> PasteDecision {
    if context.read_only {
        return PasteDecision::Blocked {
            reason: PasteBlockReason::ReadOnly,
        };
    }
    if context.ime_composing {
        return PasteDecision::Blocked {
            reason: PasteBlockReason::ImeComposing,
        };
    }

    if context.intent == PasteIntent::PlainText {
        if snapshot.plain_text_oversized {
            return PasteDecision::Blocked {
                reason: PasteBlockReason::InputTooLarge,
            };
        }
        let Some(text) = snapshot.plain_text else {
            return PasteDecision::Blocked {
                reason: PasteBlockReason::NoContent,
            };
        };
        if text.len() > max_input_bytes {
            return PasteDecision::Blocked {
                reason: PasteBlockReason::InputTooLarge,
            };
        }
        return PasteDecision::Insert {
            kind: PasteKind::PlainText,
            text: text.to_owned(),
        };
    }

    if snapshot.plain_text_oversized {
        return PasteDecision::Blocked {
            reason: PasteBlockReason::InputTooLarge,
        };
    }
    if let Some(plain) = snapshot.plain_text
        && plain.len() > max_input_bytes
    {
        return PasteDecision::Blocked {
            reason: PasteBlockReason::InputTooLarge,
        };
    }

    if context.surface != PasteSurface::Live {
        return match snapshot.plain_text {
            Some(plain) => PasteDecision::Insert {
                kind: PasteKind::PlainText,
                text: plain.to_owned(),
            },
            None => PasteDecision::Blocked {
                reason: PasteBlockReason::NoContent,
            },
        };
    }

    if let Some(plain) = snapshot.plain_text {
        if !plain.is_empty() && looks_like_existing_markdown(plain) {
            return PasteDecision::Insert {
                kind: PasteKind::AlreadyMarkdown,
                text: plain.to_owned(),
            };
        }
        if plain.contains('\t') {
            match tsv::convert_tsv(plain) {
                TsvOutcome::Table(table) => {
                    return PasteDecision::Insert {
                        kind: PasteKind::TsvTable,
                        text: table,
                    };
                }
                TsvOutcome::TooManyCells => {
                    return PasteDecision::Blocked {
                        reason: PasteBlockReason::TooManyCells,
                    };
                }
                TsvOutcome::Ambiguous | TsvOutcome::NotTsv => {}
            }
        }
    }

    if snapshot.image_oversized {
        return PasteDecision::Blocked {
            reason: PasteBlockReason::InputTooLarge,
        };
    }
    if let Some(image_bytes) = snapshot.clipboard_image_bytes {
        if image_bytes > max_input_bytes {
            return PasteDecision::Blocked {
                reason: PasteBlockReason::InputTooLarge,
            };
        }
        return PasteDecision::ImageClipboard;
    }

    if snapshot.html_oversized {
        return PasteDecision::Blocked {
            reason: PasteBlockReason::InputTooLarge,
        };
    }
    if let Some(html_bytes) = snapshot.cf_html
        && html_bytes.len() > max_input_bytes
    {
        return PasteDecision::Blocked {
            reason: PasteBlockReason::InputTooLarge,
        };
    }
    if let Some(fragment) = snapshot.html_fragment
        && fragment.len() > max_input_bytes
    {
        return PasteDecision::Blocked {
            reason: PasteBlockReason::InputTooLarge,
        };
    }

    if let Some(html_bytes) = snapshot.cf_html {
        match cf_html::extract_fragment(html_bytes, max_input_bytes) {
            Ok(fragment) => {
                if let Ok(markdown) = html_markdown::convert_html_fragment(fragment)
                    && !markdown.trim().is_empty()
                {
                    return PasteDecision::Insert {
                        kind: PasteKind::HtmlMarkdown,
                        text: markdown,
                    };
                }
            }
            Err(CfHtmlError::TooLarge) => {
                return PasteDecision::Blocked {
                    reason: PasteBlockReason::InputTooLarge,
                };
            }
            Err(_) => {}
        }
    }
    if let Some(fragment) = snapshot.html_fragment
        && let Ok(markdown) = html_markdown::convert_html_fragment(fragment)
        && !markdown.trim().is_empty()
    {
        return PasteDecision::Insert {
            kind: PasteKind::HtmlMarkdown,
            text: markdown,
        };
    }

    if let Some(plain) = snapshot.plain_text {
        if let Some(url) = single_line_http_url(plain) {
            if let Some(label) = context.selected_text.filter(|text| !text.trim().is_empty()) {
                return PasteDecision::Insert {
                    kind: PasteKind::UrlLink,
                    text: format!(
                        "[{}]({})",
                        escape_link_label(label),
                        escape_destination(url)
                    ),
                };
            }
            if is_image_url(url) {
                return PasteDecision::Insert {
                    kind: PasteKind::ImageUrl,
                    text: format!("![image]({})", escape_destination(url)),
                };
            }
        }
        return PasteDecision::Insert {
            kind: PasteKind::PlainText,
            text: plain.to_owned(),
        };
    }

    PasteDecision::Blocked {
        reason: PasteBlockReason::NoContent,
    }
}

/// Maximum prefix inspected for existing-Markdown/URL recognition so giant
/// clipboard payloads never force multiple full-buffer scans on the UI path.
const MARKDOWN_PROBE_BYTES: usize = 64 * 1024;
/// Bare URLs are short clipboard tokens; longer input is left as plain text.
const URL_PROBE_BYTES: usize = 16 * 1024;

/// Returns a UTF-8-safe prefix bounded by `max_bytes` for linear-cost probes.
fn bounded_prefix(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    text.get(..end).unwrap_or("")
}

/// Detects already-authored Markdown conservatively so pasted source keeps its
/// block and inline structure instead of being reinterpreted as HTML/plain text.
fn looks_like_existing_markdown(text: &str) -> bool {
    let probe = bounded_prefix(text, MARKDOWN_PROBE_BYTES);
    let trimmed = probe.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
        return true;
    }
    if has_inline_markdown_marker(trimmed) {
        return true;
    }

    let mut previous_had_pipe = false;
    for (index, line) in trimmed.lines().take(4096).enumerate() {
        let line = line.trim_start();
        if line.starts_with("```") || line.starts_with("~~~") {
            return true;
        }
        if is_atx_heading_line(line) || is_markdown_block_prefix(line) {
            return true;
        }
        if index > 0 && previous_had_pipe && is_table_delimiter_line(line) {
            return true;
        }
        if line.starts_with('[') && line.contains("]:") {
            return true;
        }
        previous_had_pipe = line.contains('|');
    }
    false
}

/// Recognizes distinctive inline Markdown that should not be discarded when a
/// rendered HTML sibling is also present in the clipboard snapshot.
fn has_inline_markdown_marker(text: &str) -> bool {
    (text.contains("](") && text.contains(')'))
        || text.contains("![")
        || text.contains("**")
        || text.contains("~~")
        || text.contains("==")
        || text.contains("<http://")
        || text.contains("<https://")
}

/// Matches an ATX heading prefix with a required following space or tab.
fn is_atx_heading_line(line: &str) -> bool {
    let hashes = line.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return false;
    }
    line.as_bytes()
        .get(hashes)
        .is_some_and(|byte| byte.is_ascii_whitespace())
}

/// Matches common block Markdown prefixes (quotes, list markers, lazy checks).
fn is_markdown_block_prefix(line: &str) -> bool {
    if line.starts_with("> ") || line == ">" {
        return true;
    }
    let bytes = line.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'-' | b'*' | b'+') && bytes[1].is_ascii_whitespace()
    {
        return true;
    }
    let marker_end = line.find(['.', ')']);
    let Some(marker_end) = marker_end else {
        return false;
    };
    marker_end > 0
        && marker_end <= 9
        && line
            .get(..marker_end)
            .is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_digit()))
        && line
            .as_bytes()
            .get(marker_end.saturating_add(1))
            .is_some_and(|byte| byte.is_ascii_whitespace())
}

/// Checks whether a line is a GFM table delimiter row such as `| --- | :--- |`.
fn is_table_delimiter_line(line: &str) -> bool {
    let trimmed = line.trim().trim_matches('|').trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut saw_cell = false;
    for cell in trimmed.split('|') {
        let cell = cell.trim();
        if cell.is_empty()
            || !cell.contains('-')
            || !cell.bytes().all(|byte| byte == b'-' || byte == b':')
        {
            return false;
        }
        saw_cell = true;
    }
    saw_cell
}

/// Recognizes a single-line HTTP(S) URL with a non-empty host and no control
/// characters or interior whitespace; other schemes stay plain text.
fn single_line_http_url(text: &str) -> Option<&str> {
    if text.len() > URL_PROBE_BYTES {
        return None;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains(['\n', '\r']) {
        return None;
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return None;
    }
    let scheme_end = trimmed.find("://")?;
    let scheme = trimmed.get(..scheme_end)?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let after = trimmed.get(scheme_end.saturating_add(3)..)?;
    if after.is_empty() || after.starts_with(['/', '?', '#']) {
        return None;
    }
    Some(trimmed)
}

/// Detects image-file URLs so a no-selection paste can become an image reference.
fn is_image_url(url: &str) -> bool {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let Some((_, after_scheme)) = without_query.split_once("://") else {
        return false;
    };
    let path = after_scheme
        .find('/')
        .and_then(|index| after_scheme.get(index..))
        .unwrap_or("");
    let segment = path.rsplit('/').next().unwrap_or("");
    let Some((stem, extension)) = segment.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() {
        return false;
    }
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "avif" | "bmp" | "gif" | "ico" | "jpeg" | "jpg" | "png" | "svg" | "tif" | "tiff" | "webp"
    )
}
