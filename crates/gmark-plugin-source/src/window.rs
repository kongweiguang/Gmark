// @author kongweiguang

//! Bounded source-line sliding window decoding and scrollbar geometry helpers.
//!
//! Keeps every visible row capped at 64 KiB on UTF-8 character boundaries so both
//! Resident and >16 MiB Paged documents render and scroll in O(1) memory per row.

use std::ops::Range;

use gmark_document_core::TextEncoding;
use gmark_paged_document::PagedDocumentError;
use gpui::{Pixels, SharedString};

/// Maximum UTF-8 bytes decoded per visible line slice.
pub const MAX_RENDERED_LINE_BYTES: u64 = 64 * 1024;
/// Maximum rows exposed to GPUI `uniform_list` inside a single sliding window origin.
pub const SOURCE_LIST_WINDOW_ROWS: usize = 50_000;
/// Overscan rows pre-decoded around the visible viewport.
pub const SOURCE_OVERSCAN_ROWS: usize = 32;
/// Maximum cached decoded line windows held per surface.
pub const MAX_SOURCE_CACHED_ROWS: usize = 512;
/// Fallback row height in logical pixels before typography metrics are measured.
pub const FALLBACK_SOURCE_ROW_HEIGHT: f32 = 22.0;

/// Computes pixel row height from actual editor font size and line-height multiplier.
///
/// Avoids multiplying `text_line_height` by GPUI's fixed 16px `window.rem_size()`, which
/// clipped and overlapped glyphs when users increased `editor_font_size` (e.g. 24px @ 120%).
#[must_use]
pub fn source_row_height_px(text_size: f32, line_height_ratio: f32) -> f32 {
    let safe_size = if text_size.is_finite() {
        text_size.max(1.0)
    } else {
        16.0
    };
    let safe_ratio = if line_height_ratio.is_finite() {
        line_height_ratio.max(1.0)
    } else {
        1.5
    };
    (safe_size * safe_ratio).ceil().max(18.0)
}

/// Single decoded slice of a logical source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedLineWindow {
    /// Byte range inside the underlying document covering `text` (excluding line ending).
    pub content_range: Range<u64>,
    /// Byte range inside the underlying document covering `text` plus trailing line ending.
    pub replace_range: Range<u64>,
    /// UTF-8 content text inside this horizontal window.
    pub text: SharedString,
    /// Original line ending (`"\r\n"`, `"\n"`, `"\r"`, or `""`) when window reaches line end.
    pub ending: SharedString,
    /// True when bytes precede `content_range.start` on this logical line.
    pub leading_truncated: bool,
    /// True when bytes follow `content_range.end` before the line ending.
    pub trailing_truncated: bool,
}

impl BoundedLineWindow {
    /// Constructs a bounded line window snapshot.
    #[must_use]
    pub fn new(
        content_range: Range<u64>,
        replace_range: Range<u64>,
        text: impl Into<SharedString>,
        ending: impl Into<SharedString>,
        leading_truncated: bool,
        trailing_truncated: bool,
    ) -> Self {
        Self {
            content_range,
            replace_range,
            text: text.into(),
            ending: ending.into(),
            leading_truncated,
            trailing_truncated,
        }
    }

    /// Formats the rendered text including optional truncation markers and visible line endings.
    #[must_use]
    pub fn rendered(&self, show_line_endings: bool) -> SharedString {
        let mut out = String::with_capacity(self.text.len().saturating_add(8));
        if self.leading_truncated {
            out.push_str("… ");
        }
        out.push_str(self.text.as_ref());
        if self.trailing_truncated {
            out.push_str(" …");
        } else if show_line_endings {
            out.push_str(rendered_line_ending(self.ending.as_ref()));
        }
        out.into()
    }
}

/// Abstract bounded reader allowing both `SharedSourceDocument` and snapshots to decode rows.
pub trait BoundedSourceReader {
    /// Returns the byte range of logical `line` including its terminator.
    fn line_range(&self, line: u64) -> Option<Range<u64>>;
    /// Reads UTF-8 bytes in `range` from the document store.
    fn read_range(&self, range: Range<u64>) -> Result<Vec<u8>, PagedDocumentError>;
}

/// Splits logical lines with identical CRLF/LF/CR semantics to the document line index.
///
/// A trailing terminator does not create an extra prefix row; an unterminated final row is kept.
pub(crate) fn split_source_lines(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\n' => {
                lines.push(&text[start..index]);
                index = index.saturating_add(1);
                start = index;
            }
            b'\r' => {
                lines.push(&text[start..index]);
                index = index.saturating_add(1);
                if bytes.get(index) == Some(&b'\n') {
                    index = index.saturating_add(1);
                }
                start = index;
            }
            _ => index = index.saturating_add(1),
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

/// Returns the content end, terminator length, and terminator text for one logical line.
///
/// Sharing this probe keeps rendering and navigation on the same CRLF/LF/CR content boundary.
pub(crate) fn source_line_content_boundary(
    reader: &impl BoundedSourceReader,
    line_range: Range<u64>,
) -> Result<(u64, u64, &'static str), PagedDocumentError> {
    let (ending_len, ending_str) = if line_range.end > line_range.start {
        let last_start = line_range.end - 1;
        match reader.read_range(last_start..line_range.end)?.as_slice() {
            b"\n" => {
                if last_start > line_range.start
                    && reader.read_range((last_start - 1)..last_start)? == b"\r"
                {
                    (2_u64, "\r\n")
                } else {
                    (1, "\n")
                }
            }
            b"\r" => (1, "\r"),
            _ => (0, ""),
        }
    } else {
        (0, "")
    };
    Ok((
        line_range.end.saturating_sub(ending_len),
        ending_len,
        ending_str,
    ))
}

/// Decodes a UTF-8 boundary-safe sliding window of logical `line` starting near `requested_start`.
pub fn read_bounded_line_window(
    reader: &impl BoundedSourceReader,
    line: u64,
    requested_start: u64,
) -> Result<Option<BoundedLineWindow>, PagedDocumentError> {
    let Some(line_range) = reader.line_range(line) else {
        return Ok(None);
    };
    let (content_end, ending_len, ending_str) =
        source_line_content_boundary(reader, line_range.clone())?;
    let content_len = content_end.saturating_sub(line_range.start);
    let relative_start = requested_start.min(content_len.saturating_sub(MAX_RENDERED_LINE_BYTES));
    let mut start = line_range.start.saturating_add(relative_start);
    if start > line_range.start && start < content_end {
        // Horizontal window may land inside a multi-byte UTF-8 sequence; skip up to 3 continuation bytes.
        let probe_end = start.saturating_add(4).min(content_end);
        let probe = reader.read_range(start..probe_end)?;
        let skipped = probe
            .iter()
            .take_while(|byte| **byte & 0b1100_0000 == 0b1000_0000)
            .count() as u64;
        start = start.saturating_add(skipped).min(content_end);
    }
    let requested_end = start
        .saturating_add(MAX_RENDERED_LINE_BYTES)
        .min(content_end);
    let mut bytes = reader.read_range(start..requested_end)?;
    let mut end = requested_end;
    if let Err(error) = std::str::from_utf8(&bytes)
        && error.error_len().is_none()
    {
        bytes.truncate(error.valid_up_to());
        end = start.saturating_add(bytes.len() as u64);
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let ending = if end == content_end && ending_len > 0 {
        ending_str.to_owned()
    } else {
        String::new()
    };
    let replace_end = if end == content_end {
        line_range.end
    } else {
        end
    };
    Ok(Some(BoundedLineWindow::new(
        start..end,
        start..replace_end,
        text,
        ending,
        start > line_range.start,
        end < content_end,
    )))
}

/// Returns visible glyphs representing a line terminator when `show_line_endings` is enabled.
#[must_use]
pub fn rendered_line_ending(ending: &str) -> &'static str {
    match ending {
        "\r\n" => "␍␊",
        "\n" => "␊",
        "\r" => "␍",
        _ => "",
    }
}

/// Formats a `TextEncoding` into a concise status-bar label.
#[must_use]
pub fn text_encoding_label(encoding: &TextEncoding) -> String {
    match encoding {
        TextEncoding::Utf8 { bom: false } => "UTF-8".to_owned(),
        TextEncoding::Utf8 { bom: true } => "UTF-8 BOM".to_owned(),
        TextEncoding::Utf16Le => "UTF-16 LE".to_owned(),
        TextEncoding::Utf16Be => "UTF-16 BE".to_owned(),
        TextEncoding::Legacy(label) => label.to_uppercase(),
    }
}

/// Computes a clamped horizontal window start after applying signed byte `delta`.
#[must_use]
pub fn shift_source_window_start(current: u64, delta: i64, maximum: u64) -> u64 {
    if delta >= 0 {
        current.saturating_add(delta as u64).min(maximum)
    } else {
        current.saturating_sub(delta.unsigned_abs())
    }
}

/// Centers the horizontal sliding window around `relative_byte` within a long line.
#[must_use]
pub fn source_window_start_for_anchor(line_len: u64, relative_byte: u64) -> u64 {
    relative_byte
        .min(line_len)
        .saturating_sub(MAX_RENDERED_LINE_BYTES / 4)
        .min(line_len.saturating_sub(MAX_RENDERED_LINE_BYTES))
}

/// Computes horizontal scrollbar thumb width while preserving drag travel in narrow panes.
#[must_use]
pub fn source_horizontal_thumb_width(
    track_width: f32,
    visible_bytes: u64,
    total_bytes: u64,
) -> f32 {
    if !track_width.is_finite() || track_width <= 0.0 {
        return 0.0;
    }
    if total_bytes <= visible_bytes {
        return track_width;
    }
    let minimum = 28.0_f32.min(track_width * 0.5);
    let proportional = track_width * visible_bytes as f32 / total_bytes.max(1) as f32;
    proportional.clamp(minimum, track_width)
}

/// Maps a horizontal scrollbar pointer X coordinate to a byte window start offset.
#[must_use]
pub fn source_window_start_from_pointer(
    pointer_x: Pixels,
    track_left: Pixels,
    track_width: f32,
    thumb_width: f32,
    maximum: u64,
    current: u64,
) -> u64 {
    if maximum == 0 {
        return 0;
    }
    let travel = (track_width - thumb_width).max(0.0);
    if !travel.is_finite() || travel <= 0.0 {
        return current.min(maximum);
    }
    let thumb_left = (f32::from(pointer_x - track_left) - thumb_width * 0.5).clamp(0.0, travel);
    ((thumb_left / travel) as f64 * maximum as f64).round() as u64
}

/// Computes the sliding `uniform_list` origin row for jumping to `target` in very large files.
#[must_use]
pub fn source_list_origin_for_target(total: usize, target: usize) -> usize {
    if total <= SOURCE_LIST_WINDOW_ROWS {
        return 0;
    }
    target
        .saturating_sub(SOURCE_LIST_WINDOW_ROWS / 2)
        .min(total - SOURCE_LIST_WINDOW_ROWS)
}

/// Maps a vertical scrollbar pointer Y coordinate to a visible line index.
#[must_use]
pub fn source_line_from_scrollbar_pointer(
    pointer_y: Pixels,
    track_top: Pixels,
    track_height: f32,
    thumb_height: f32,
    max_top_line: usize,
) -> usize {
    let travel = (track_height - thumb_height).max(0.0);
    let thumb_top = (f32::from(pointer_y - track_top) - thumb_height * 0.5).clamp(0.0, travel);
    let progress = if travel > 0.0 {
        thumb_top / travel
    } else {
        0.0
    };
    (progress as f64 * max_top_line as f64).round() as usize
}

/// Estimates visual monospace column width for a single source line (tabs = 4, wide/CJK chars = 2).
#[must_use]
pub fn estimate_line_visual_columns(text: &str) -> usize {
    let mut cols = 0usize;
    for ch in text.chars() {
        cols = cols.saturating_add(match ch {
            '\t' => 4,
            c if is_wide_terminal_char(c) => 2,
            _ => 1,
        });
    }
    cols
}

fn is_wide_terminal_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    )
}

/// Computes pixel-mode horizontal scrollbar thumb width while preserving a usable grab handle.
#[must_use]
pub fn horizontal_pixel_thumb_width(
    track_width: f32,
    viewport_width: f32,
    content_width: f32,
) -> f32 {
    if !track_width.is_finite() || track_width <= 0.0 {
        return 0.0;
    }
    if content_width <= viewport_width || content_width <= 0.0 {
        return track_width;
    }
    let minimum = 28.0_f32.min(track_width * 0.5);
    let proportional = track_width * (viewport_width / content_width);
    proportional.clamp(minimum, track_width)
}

/// Maps a horizontal scrollbar pointer X coordinate to a pixel scroll offset in `[0.0, max_scroll]`.
#[must_use]
pub fn horizontal_pixel_offset_from_pointer(
    pointer_x: Pixels,
    track_left: Pixels,
    track_width: f32,
    thumb_width: f32,
    max_scroll: f32,
    current: f32,
) -> f32 {
    if !max_scroll.is_finite() || max_scroll <= 0.0 {
        return 0.0;
    }
    let travel = (track_width - thumb_width).max(0.0);
    if !travel.is_finite() || travel <= 0.0 {
        return current.clamp(0.0, max_scroll);
    }
    let thumb_left = (f32::from(pointer_x - track_left) - thumb_width * 0.5).clamp(0.0, travel);
    (thumb_left / travel * max_scroll).clamp(0.0, max_scroll)
}
