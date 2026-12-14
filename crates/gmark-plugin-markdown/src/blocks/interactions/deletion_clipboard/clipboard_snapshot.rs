// @author kongweiguang

//! Clipboard snapshot reading for smart paste. On Windows production reads
//! plain text, raw CF_HTML, and image formats under one RAII clipboard open,
//! with every global-memory length checked before allocation. Test contexts
//! stay on the isolated GPUI clipboard so no test touches the OS clipboard.

use gpui::{App, ClipboardEntry, ClipboardItem, Image};

use super::smart_paste;
use super::smart_paste::MAX_PASTE_INPUT_BYTES;

/// Owned immutable clipboard snapshot consumed by one paste decision.
///
/// All formats must come from the same user paste action: either one native
/// Windows clipboard open or one isolated GPUI test clipboard read. The
/// oversized flags carry pre-allocation rejections without fabricating a large
/// buffer, so the decision model can still block instead of silently dropping
/// an unsupported clipboard.
#[derive(Clone, Debug, Default)]
pub(crate) struct OwnedPasteSnapshot {
    pub plain_text: Option<String>,
    pub cf_html: Option<Vec<u8>>,
    pub html_fragment: Option<String>,
    pub clipboard_item: Option<ClipboardItem>,
    pub native_image: Option<Image>,
    pub plain_text_oversized: bool,
    pub html_oversized: bool,
    pub image_oversized: bool,
}

impl OwnedPasteSnapshot {
    /// Returns the first image entry from the same clipboard snapshot.
    pub(crate) fn image(&self) -> Option<&Image> {
        if let Some(image) = self.native_image.as_ref() {
            return Some(image);
        }
        self.clipboard_item
            .as_ref()?
            .entries()
            .iter()
            .find_map(|entry| match entry {
                ClipboardEntry::Image(image) => Some(image),
                ClipboardEntry::String(_) | ClipboardEntry::ExternalPaths(_) => None,
            })
    }

    /// Borrows this snapshot into the pure recognition model.
    pub(crate) fn smart_snapshot(&self) -> smart_paste::PasteSnapshot<'_> {
        smart_paste::PasteSnapshot {
            plain_text: self.plain_text.as_deref(),
            cf_html: self.cf_html.as_deref(),
            html_fragment: self.html_fragment.as_deref(),
            clipboard_image_bytes: self.image().map(|image| image.bytes().len()),
            plain_text_oversized: self.plain_text_oversized,
            html_oversized: self.html_oversized,
            image_oversized: self.image_oversized,
        }
    }
}

/// Bounded plain-text clipboard result shared by subfield editors.
///
/// Oversized is distinct from Empty so callers can report the 64 MiB safety
/// limit without treating a rejected payload as a silent no-op.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BoundedPlainTextClipboard {
    Empty,
    Text(String),
    Oversized,
}

/// Reads only bounded plain text from the same native/test clipboard snapshot
/// path used by smart paste, so code-language and math source inputs cannot
/// trigger an unbounded allocation or a second clipboard read.
pub(crate) fn read_bounded_plain_text_clipboard(cx: &App) -> BoundedPlainTextClipboard {
    let Some(snapshot) = read_paste_clipboard(cx, false, false) else {
        return BoundedPlainTextClipboard::Empty;
    };
    if snapshot.plain_text_oversized {
        return BoundedPlainTextClipboard::Oversized;
    }
    match snapshot.plain_text {
        Some(text) if text.len() > MAX_PASTE_INPUT_BYTES => BoundedPlainTextClipboard::Oversized,
        Some(text) if !text.is_empty() => BoundedPlainTextClipboard::Text(text),
        _ => BoundedPlainTextClipboard::Empty,
    }
}

/// Reads one paste snapshot.
///
/// Test schedulers use the isolated GPUI clipboard only; production Windows
/// uses one native open so all formats and fallback text share a snapshot.
pub(crate) fn read_paste_clipboard(
    cx: &App,
    _allow_html: bool,
    _allow_image: bool,
) -> Option<OwnedPasteSnapshot> {
    #[cfg(target_os = "windows")]
    {
        if !cx.is_test() {
            return windows_clipboard::read_snapshot(_allow_html, _allow_image);
        }
        build_snapshot(cx.read_from_clipboard(), None)
    }
    #[cfg(not(target_os = "windows"))]
    {
        build_snapshot(cx.read_from_clipboard(), None)
    }
}

/// Converts a GPUI clipboard item plus optional HTML fragment into one owned
/// snapshot; empty snapshots return `None` so callers do not mutate the body.
fn build_snapshot(
    item: Option<ClipboardItem>,
    html_fragment: Option<String>,
) -> Option<OwnedPasteSnapshot> {
    let has_image = item.as_ref().is_some_and(|item| {
        item.entries()
            .iter()
            .any(|entry| matches!(entry, ClipboardEntry::Image(_)))
    });
    let plain_text = item
        .as_ref()
        .and_then(ClipboardItem::text)
        .map(smart_paste::normalize_pasted_line_endings);
    let has_text = plain_text.as_deref().is_some_and(|text| !text.is_empty());
    if !has_text && html_fragment.is_none() && !has_image {
        return None;
    }
    Some(OwnedPasteSnapshot {
        plain_text,
        html_fragment,
        clipboard_item: item,
        ..OwnedPasteSnapshot::default()
    })
}

/// Pre-allocation bound check shared by every native clipboard format.
///
/// `None` means the format is unavailable; `Err(())` means the declared global
/// memory exceeds the configured ceiling and must be rejected before allocating
/// a copy.
#[cfg(any(target_os = "windows", test))]
fn bounded_format_length(raw_size: Option<usize>, max_bytes: usize) -> Result<Option<usize>, ()> {
    match raw_size {
        None => Ok(None),
        Some(size) if size > max_bytes => Err(()),
        Some(size) => Ok(Some(size)),
    }
}

/// Decodes bounded UTF-16LE clipboard text without trusting an embedded NUL or
/// oversized output; invalid UTF-16 is replaced losslessly like GPUI does.
#[cfg(any(target_os = "windows", test))]
fn decode_utf16_text(bytes: &[u8], max_bytes: usize) -> Result<Option<String>, ()> {
    let mut text = String::new();
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|chunk| u16::from_le_bytes(*chunk))
        .take_while(|unit| *unit != 0);
    for decoded in char::decode_utf16(units) {
        let character = decoded.unwrap_or(char::REPLACEMENT_CHARACTER);
        if text.len().saturating_add(character.len_utf8()) > max_bytes {
            return Err(());
        }
        text.push(character);
    }
    if text.is_empty() {
        return Ok(None);
    }
    let text = smart_paste::normalize_pasted_line_endings(text);
    if text.len() > max_bytes {
        return Err(());
    }
    Ok(Some(text))
}

/// Prepends the 14-byte BITMAPFILEHEADER to CF_DIB bytes with checked field
/// reads so malformed global memory can only fail the image candidate.
#[cfg(any(target_os = "windows", test))]
fn dib_to_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib.get(0..4)?.try_into().ok()?) as usize;
    if header_size < 40 || header_size > dib.len() {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let compression = u32::from_le_bytes(dib.get(16..20)?.try_into().ok()?);
    let colors_used = u32::from_le_bytes(dib.get(32..36)?.try_into().ok()?);
    let color_table_size = if bit_count <= 8 {
        let colors = if colors_used == 0 {
            1u32.checked_shl(u32::from(bit_count))?
        } else {
            colors_used
        };
        usize::try_from(colors).ok()?.checked_mul(4)?
    } else if compression == 3 {
        12
    } else {
        0
    };
    let pixel_offset = 14usize
        .checked_add(header_size)?
        .checked_add(color_table_size)?;
    let file_size = 14usize.checked_add(dib.len())?;
    if pixel_offset > file_size {
        return None;
    }
    let file_size_u32 = u32::try_from(file_size).ok()?;
    let pixel_offset_u32 = u32::try_from(pixel_offset).ok()?;
    let mut bmp = Vec::new();
    bmp.try_reserve(file_size).ok()?;
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size_u32.to_le_bytes());
    bmp.extend_from_slice(&[0u8; 4]);
    bmp.extend_from_slice(&pixel_offset_u32.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

/// Tracks the shared semantic budget for plain text plus raw HTML/image
/// payloads, preventing independent 64 MiB formats from multiplying memory.
#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Debug)]
struct ClipboardBudget {
    remaining: usize,
}

#[cfg(any(target_os = "windows", test))]
impl ClipboardBudget {
    /// Total semantic budget shared by plain text, HTML, and image payloads.
    fn new() -> Self {
        Self {
            remaining: MAX_PASTE_INPUT_BYTES,
        }
    }

    fn remaining(&self) -> usize {
        self.remaining
    }

    /// UTF-16 may occupy two raw bytes per output byte; precheck the raw
    /// allocation at 2x while the decoded output is still charged exactly.
    fn text_raw_limit(&self) -> usize {
        self.remaining.saturating_mul(2).saturating_add(2)
    }

    fn try_charge(&mut self, bytes: usize) -> bool {
        let Some(remaining) = self.remaining.checked_sub(bytes) else {
            return false;
        };
        self.remaining = remaining;
        true
    }
}

#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Copy, Default)]
struct OversizedFormats {
    plain: bool,
    html: bool,
    image: bool,
}

#[cfg(any(target_os = "windows", test))]
/// Assembles one native snapshot without losing same-open fallback text and
/// reject signals; only an entirely empty clipboard returns `None`.
fn native_snapshot_from_parts(
    plain_text: Option<String>,
    cf_html: Option<Vec<u8>>,
    native_image: Option<Image>,
    oversized: OversizedFormats,
) -> Option<OwnedPasteSnapshot> {
    if !oversized.plain
        && !oversized.html
        && !oversized.image
        && plain_text.as_deref().is_none_or(str::is_empty)
        && cf_html.as_ref().is_none_or(Vec::is_empty)
        && native_image.is_none()
    {
        return None;
    }
    Some(OwnedPasteSnapshot {
        plain_text,
        cf_html,
        native_image,
        plain_text_oversized: oversized.plain,
        html_oversized: oversized.html,
        image_oversized: oversized.image,
        ..OwnedPasteSnapshot::default()
    })
}

#[cfg(target_os = "windows")]
mod windows_clipboard {
    use std::sync::OnceLock;

    use clipboard_win::{Clipboard, formats, raw};
    use gpui::ImageFormat;

    use super::{
        ClipboardBudget, MAX_PASTE_INPUT_BYTES, OversizedFormats, OwnedPasteSnapshot,
        bounded_format_length, decode_utf16_text, dib_to_bmp, native_snapshot_from_parts,
    };

    const CF_UNICODETEXT: u32 = 13;
    const CF_DIB: u32 = 8;
    const NAMED_IMAGE_FORMATS: [(&str, ImageFormat); 4] = [
        ("PNG", ImageFormat::Png),
        ("GIF", ImageFormat::Gif),
        ("JFIF", ImageFormat::Jpeg),
        ("image/svg+xml", ImageFormat::Svg),
    ];

    /// Reads all supported formats while one RAII clipboard handle keeps the
    /// OS clipboard open; malformed formats are skipped and only individually
    /// bounded allocations are attempted.
    pub(super) fn read_snapshot(
        include_html: bool,
        include_image: bool,
    ) -> Option<OwnedPasteSnapshot> {
        let _clipboard = Clipboard::new_attempts(3).ok()?;
        let mut oversized = OversizedFormats::default();
        let mut budget = ClipboardBudget::new();
        let plain_text = read_plain_text(&mut oversized, &mut budget);
        let native_image = if include_image {
            read_image(&mut oversized, &mut budget)
        } else {
            None
        };
        let cf_html = if include_html {
            read_cf_html(&mut oversized, &mut budget)
        } else {
            None
        };
        native_snapshot_from_parts(plain_text, cf_html, native_image, oversized)
    }

    fn html_format_code() -> Option<u32> {
        static CODE: OnceLock<Option<u32>> = OnceLock::new();
        *CODE.get_or_init(|| formats::Html::new().map(|format| format.code()))
    }

    fn image_format_codes() -> &'static [Option<u32>; 4] {
        static CODES: OnceLock<[Option<u32>; 4]> = OnceLock::new();
        CODES.get_or_init(|| {
            std::array::from_fn(|index| {
                raw::register_format(NAMED_IMAGE_FORMATS[index].0).map(|code| code.get())
            })
        })
    }

    fn format_size(format: u32, max_bytes: usize, oversized: &mut bool) -> Option<usize> {
        let raw_size = raw::size(format).map(|size| size.get());
        match bounded_format_length(raw_size, max_bytes) {
            Ok(size) => size,
            Err(()) => {
                *oversized = true;
                None
            }
        }
    }

    fn read_bytes(format: u32, size: usize) -> Option<Vec<u8>> {
        if size == 0 {
            return None;
        }
        let mut bytes = vec![0u8; size];
        let copied = raw::get(format, &mut bytes).ok()?;
        if copied != size {
            // A short read while the clipboard is open is treated as an
            // invalid/racy format, never as silently truncated content.
            return None;
        }
        Some(bytes)
    }

    fn read_plain_text(
        oversized: &mut OversizedFormats,
        budget: &mut ClipboardBudget,
    ) -> Option<String> {
        if oversized.plain {
            return None;
        }
        let max_raw = budget.text_raw_limit();
        let size = format_size(CF_UNICODETEXT, max_raw, &mut oversized.plain)?;
        let bytes = read_bytes(CF_UNICODETEXT, size)?;
        match decode_utf16_text(&bytes, budget.remaining()) {
            Ok(Some(text)) => {
                if !budget.try_charge(text.len()) {
                    oversized.plain = true;
                    return None;
                }
                Some(text)
            }
            Ok(None) => None,
            Err(()) => {
                oversized.plain = true;
                None
            }
        }
    }

    fn read_cf_html(
        oversized: &mut OversizedFormats,
        budget: &mut ClipboardBudget,
    ) -> Option<Vec<u8>> {
        let code = html_format_code()?;
        if oversized.html || !raw::is_format_avail(code) {
            return None;
        }
        let max_raw = MAX_PASTE_INPUT_BYTES.saturating_add(1);
        let size = format_size(code, max_raw, &mut oversized.html)?;
        if size > budget.remaining().saturating_add(1) {
            return None;
        }
        let mut bytes = read_bytes(code, size)?;
        while bytes.last() == Some(&0) {
            bytes.pop();
        }
        if bytes.is_empty() {
            return None;
        }
        if bytes.len() > MAX_PASTE_INPUT_BYTES {
            oversized.html = true;
            return None;
        }
        if !budget.try_charge(bytes.len()) {
            return None;
        }
        Some(bytes)
    }

    fn read_image(
        oversized: &mut OversizedFormats,
        budget: &mut ClipboardBudget,
    ) -> Option<gpui::Image> {
        for (index, code) in image_format_codes().iter().enumerate() {
            let Some(code) = code else {
                continue;
            };
            if oversized.image {
                return None;
            }
            if !raw::is_format_avail(*code) {
                continue;
            }
            let Some(size) = format_size(*code, MAX_PASTE_INPUT_BYTES, &mut oversized.image) else {
                if oversized.image {
                    return None;
                }
                continue;
            };
            if size > budget.remaining() {
                continue;
            }
            let Some(bytes) = read_bytes(*code, size) else {
                continue;
            };
            if !bytes.is_empty() {
                if !budget.try_charge(bytes.len()) {
                    continue;
                }
                return Some(gpui::Image::from_bytes(NAMED_IMAGE_FORMATS[index].1, bytes));
            }
        }
        if oversized.image || !raw::is_format_avail(CF_DIB) {
            return None;
        }
        let max_dib = MAX_PASTE_INPUT_BYTES.saturating_sub(14);
        let size = format_size(CF_DIB, max_dib, &mut oversized.image)?;
        if size.saturating_add(14) > budget.remaining() {
            return None;
        }
        let dib = read_bytes(CF_DIB, size)?;
        let bmp = dib_to_bmp(&dib)?;
        if bmp.len() > MAX_PASTE_INPUT_BYTES {
            oversized.image = true;
            return None;
        }
        if !budget.try_charge(bmp.len()) {
            return None;
        }
        Some(gpui::Image::from_bytes(ImageFormat::Bmp, bmp))
    }
}

#[cfg(test)]
mod tests {
    use super::smart_paste::{PasteContext, PasteDecision, PasteIntent, PasteSurface, decide};
    use super::*;

    #[test]
    fn snapshot_preserves_text_and_html_together() {
        let item = ClipboardItem::new_string("plain".to_owned());
        let snapshot = match build_snapshot(Some(item), Some("<p>html</p>".to_owned())) {
            Some(snapshot) => snapshot,
            None => panic!("snapshot should exist"),
        };
        assert_eq!(snapshot.plain_text.as_deref(), Some("plain"));
        assert_eq!(snapshot.html_fragment.as_deref(), Some("<p>html</p>"));
        assert!(snapshot.image().is_none());
        let model_snapshot = snapshot.smart_snapshot();
        assert_eq!(model_snapshot.plain_text, Some("plain"));
        assert_eq!(model_snapshot.html_fragment, Some("<p>html</p>"));
        assert!(build_snapshot(None, None).is_none());
    }

    #[test]
    fn bounded_length_checks_before_any_allocation() {
        assert_eq!(bounded_format_length(None, 8), Ok(None));
        assert_eq!(bounded_format_length(Some(8), 8), Ok(Some(8)));
        assert_eq!(bounded_format_length(Some(9), 8), Err(()));
    }

    #[test]
    fn utf16_decoding_stops_at_nul_and_rejects_output_over_limit() {
        let bytes = [b'H', 0, b'i', 0, 0, 0];
        assert_eq!(decode_utf16_text(&bytes, 4), Ok(Some("Hi".to_owned())));
        assert_eq!(decode_utf16_text(&bytes, 1), Err(()));
        assert_eq!(decode_utf16_text(&[0, 0], 8), Ok(None));
        let cr_bytes = [b'A', 0, b'\r', 0, b'B', 0, b'\r', 0, b'\n', 0, b'C', 0];
        assert_eq!(
            decode_utf16_text(&cr_bytes, 16),
            Ok(Some("A\nB\nC".to_owned()))
        );
    }

    #[test]
    fn test_snapshot_build_normalizes_isolated_cr_to_lf() {
        let item = ClipboardItem::new_string("A\rB\r\nC".to_owned());
        let snapshot = build_snapshot(Some(item), None).expect("snapshot");
        assert_eq!(snapshot.plain_text.as_deref(), Some("A\nB\nC"));
    }

    #[test]
    fn native_snapshot_keeps_same_open_fallback_and_oversize_flags() {
        let snapshot = native_snapshot_from_parts(
            Some("plain".to_owned()),
            Some(vec![b'x'; 4]),
            None,
            OversizedFormats::default(),
        );
        let snapshot = match snapshot {
            Some(snapshot) => snapshot,
            None => panic!("snapshot should exist"),
        };
        assert_eq!(snapshot.plain_text.as_deref(), Some("plain"));
        assert_eq!(snapshot.cf_html.as_deref(), Some(&b"xxxx"[..]));
        let oversized = native_snapshot_from_parts(
            Some("plain".to_owned()),
            None,
            None,
            OversizedFormats {
                plain: false,
                html: true,
                image: false,
            },
        );
        let model = match oversized {
            Some(snapshot) => snapshot,
            None => panic!("oversized snapshot should exist"),
        };
        assert!(model.smart_snapshot().html_oversized);
        assert_eq!(model.smart_snapshot().plain_text, Some("plain"));
    }

    #[test]
    fn clipboard_budget_is_shared_and_allows_utf16_two_byte_precheck() {
        let mut budget = ClipboardBudget::new();
        assert_eq!(
            budget.text_raw_limit(),
            MAX_PASTE_INPUT_BYTES.saturating_mul(2).saturating_add(2)
        );
        assert!(budget.try_charge(MAX_PASTE_INPUT_BYTES / 2));
        assert_eq!(budget.remaining(), MAX_PASTE_INPUT_BYTES / 2);
        assert!(!budget.try_charge(MAX_PASTE_INPUT_BYTES / 2 + 1));
        assert_eq!(budget.remaining(), MAX_PASTE_INPUT_BYTES / 2);
    }

    #[test]
    fn native_snapshot_keeps_one_snapshot_priority_and_fallback() {
        let image = Image::from_bytes(gpui::ImageFormat::Png, vec![0x89, b'P', b'N', b'G']);
        let snapshot = match native_snapshot_from_parts(
            Some("plain".to_owned()),
            Some(b"Version:0.9\r\nStartHTML:1".to_vec()),
            Some(image),
            OversizedFormats::default(),
        ) {
            Some(snapshot) => snapshot,
            None => panic!("snapshot should exist"),
        };
        let context = PasteContext {
            surface: PasteSurface::Live,
            intent: PasteIntent::Smart,
            read_only: false,
            ime_composing: false,
            selected_text: None,
        };
        assert_eq!(
            decide(snapshot.smart_snapshot(), context),
            PasteDecision::ImageClipboard
        );

        let fallback = match native_snapshot_from_parts(
            Some("plain fallback".to_owned()),
            Some(b"Version:0.9\r\nStartFragment:99".to_vec()),
            None,
            OversizedFormats::default(),
        ) {
            Some(snapshot) => snapshot,
            None => panic!("fallback snapshot should exist"),
        };
        match decide(fallback.smart_snapshot(), context) {
            PasteDecision::Insert { kind, text } => {
                assert_eq!(kind, crate::blocks::interactions::deletion_clipboard::smart_paste::PasteKind::PlainText);
                assert_eq!(text, "plain fallback");
            }
            other => panic!("expected plain fallback, got {other:?}"),
        }
    }

    #[test]
    fn dib_to_bmp_rejects_truncated_headers() {
        assert!(dib_to_bmp(&[0u8; 39]).is_none());
        assert!(dib_to_bmp(&[0u8; 40]).is_none());
    }
}
