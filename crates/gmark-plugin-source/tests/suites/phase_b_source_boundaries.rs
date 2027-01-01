// @author kongweiguang

//! Regression tests for multi-byte UTF-8 chunked selection reads (>256 KiB Resident) and
//! atomic `cut_selection` protection when copying exceeds clipboard limits (>64 MiB Paged).

use crate::common;

use std::io::Write as _;

use gmark_document_core::FormatId;
use gmark_plugin_source::{
    HighlightBatchOutput, SourceHighlightState, SourceSurfaceConfig, SourceSurfaceView,
};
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
        assert_eq!(
            v.selected_text_snapshot(cx).as_deref(),
            Some(expected.as_str())
        );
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
            file.write_all(block.as_bytes())
                .expect("write 64 KiB block");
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
        assert!(
            !v.is_dirty(),
            "failed oversized cut must not mark document dirty"
        );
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

#[test]
fn highlight_state_cancels_stale_probe_on_cache_hit_preventing_ping_pong() {
    let mut state = SourceHighlightState::new();
    let revision = 7;

    // Install real scrolled viewport 75..105.
    let (gen_real, _) = state.begin_batch_for(revision, 75..105);
    assert!(state.install_batch(
        gen_real,
        75..105,
        HighlightBatchOutput {
            revision,
            ..HighlightBatchOutput::default()
        },
    ));
    assert!(state.covers(revision, &(75..105)));

    // Simulate a stray 0..1 probe starting a batch while 75..105 is cached.
    let (gen_probe, probe_flag) = state.begin_batch_for(revision, 0..1);
    assert!(state.is_pending_for(revision, &(0..1)));
    assert_eq!(probe_flag.load(std::sync::atomic::Ordering::Relaxed), 0);

    // Next callback for 75..105 hits `covers()` and cancels the stale probe batch.
    assert!(state.covers(revision, &(75..105)));
    state.cancel_in_flight();
    assert_ne!(probe_flag.load(std::sync::atomic::Ordering::Relaxed), 0);

    // Late completion from 0..1 probe must be rejected and never overwrite cached 75..105.
    assert!(!state.install_batch(
        gen_probe,
        0..1,
        HighlightBatchOutput {
            revision,
            ..HighlightBatchOutput::default()
        },
    ));
    assert_eq!(state.cached_window, Some(75..105));
}

#[gpui::test]
async fn scrolled_markdown_source_converges_without_highlight_ping_pong_loop(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let mut markdown = String::new();
    for i in 0..150 {
        markdown.push_str(&format!(
            "## Heading {i}\nParagraph with **bold** and `code_{i}`.\n"
        ));
    }

    let (view, vcx) = cx.add_window_view(move |_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::MARKDOWN,
            &markdown,
            SourceSurfaceConfig::default(),
            cx,
        )
        .expect("create markdown source view")
    });
    vcx.run_until_parked();

    // Jump/scroll far past line 0 (matching Split outline jump to line 90) so uniform_list
    // alternates 0..1 height probes with the real scrolled viewport.
    view.update(vcx, |v, cx| {
        v.navigate_to_line_and_column(90, 0, cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();

    let settled_gen = view.read_with(vcx, |v, _| v.highlight_generation());
    for _ in 0..4 {
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        vcx.run_until_parked();
    }
    let after_draws_gen = view.read_with(vcx, |v, _| v.highlight_generation());
    assert_eq!(
        after_draws_gen, settled_gen,
        "scrolled syntax highlighting must converge with zero ping-pong redraws"
    );
}
