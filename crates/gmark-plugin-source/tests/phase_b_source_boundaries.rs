// @author kongweiguang

//! Regression tests for multi-byte UTF-8 chunked selection reads (>256 KiB Resident) and
//! atomic `cut_selection` protection when copying exceeds clipboard limits (>64 MiB Paged).

mod common;

use std::io::Write as _;

use gmark_document_core::FormatId;
use gmark_plugin_source::{SourceSurfaceConfig, SourceSurfaceView};
use gpui::{ClipboardItem, TestAppContext};
use tempfile::TempDir;

#[gpui::test]
async fn resident_large_multibyte_utf8_copy_snapshot_and_cut_across_256k_chunks(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    // 100_000 * 3 = 300_000 bytes (> 262_144 chunk boundary where 262_144 % 3 == 1).
    let expected = "中".repeat(100_000);
    assert_eq!(expected.len(), 300_000);

    let initial = expected.clone();
    let (view, vcx) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::PLAIN_TEXT,
            &initial,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create >256 KiB Chinese resident view")
    });
    vcx.run_until_parked();

    view.update(vcx, |v, cx| {
        assert!(!v.is_paged());
        v.select_all_document(cx);
        v.copy_selection(cx);
        assert_eq!(v.error_message(), None);
        assert_eq!(v.selected_text_snapshot(cx).as_deref(), Some(expected.as_str()));
    });
    let copied = vcx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("clipboard must contain full >256 KiB Chinese text");
    assert_eq!(copied.len(), expected.len());
    assert_eq!(copied, expected);

    // Cut must also copy cleanly, clear document, and restore completely on single Undo.
    view.update(vcx, |v, cx| {
        v.cut_selection(cx);
        assert_eq!(v.document().len(), 0);
        assert!(v.perform_undo(cx));
        assert_eq!(v.document().len(), expected.len() as u64);
    });
}

#[gpui::test]
async fn oversized_selection_cut_preserves_document_and_retains_error_message(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("oversized_65mib.log");
    // 64 KiB block * 1_040 = 68_157_440 bytes (65 MiB > 64 MiB MAX_SYSTEM_CLIPBOARD_BYTES).
    let line = "oversized_clipboard_guard_line_0123456789abcdef0123456789abcdef\n";
    let block = line.repeat(1_024);
    assert_eq!(block.len(), 64 * 1024);
    {
        let mut file = std::fs::File::create(&path).expect("create 65 MiB file");
        for _ in 0..1_040 {
            file.write_all(block.as_bytes()).expect("write 64 KiB block");
        }
        file.flush().expect("flush");
    }
    let expected_len = std::fs::metadata(&path).expect("metadata").len();
    assert!(expected_len > 64 * 1024 * 1024);

    let (view, vcx) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::open_file(
            path.clone(),
            FormatId::PLAIN_TEXT,
            Default::default(),
            None,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("open 65 MiB paged file")
    });
    vcx.run_until_parked();

    let sentinel = "KEEP_EXISTING_CLIPBOARD";
    view.update(vcx, |v, cx| {
        assert!(v.is_paged());
        cx.write_to_clipboard(ClipboardItem::new_string(sentinel.to_owned()));
        v.select_all_document(cx);
        v.cut_selection(cx);

        assert_eq!(
            v.document().len(),
            expected_len,
            "failed oversized cut must never delete document content"
        );
        assert!(!v.is_dirty(), "failed oversized cut must not mark document dirty");
        assert!(
            v.error_message().is_some(),
            "failed oversized cut must preserve clipboard-limit error banner"
        );
        assert_eq!(
            v.ensure_row_window(0).expect("row 0 intact").text.as_ref(),
            line.trim_end()
        );
    });
    assert_eq!(
        vcx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(sentinel),
        "clipboard must remain untouched when cut copy is rejected"
    );
}
