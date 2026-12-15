// @author kongweiguang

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
            assert_eq!(
                kind,
                crate::blocks::interactions::deletion_clipboard::smart_paste::PasteKind::PlainText
            );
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
