// @author kongweiguang

use super::cf_html::{CfHtmlError, extract_fragment};
use super::html_markdown::{
    HtmlConvertError, HtmlConvertLimits, convert_html_fragment, convert_with_limits,
};
use super::tsv::{TsvOutcome, convert_tsv};
use super::*;

/// Builds the default Live smart-paste context used by most tests.
fn live_context() -> PasteContext<'static> {
    PasteContext {
        surface: PasteSurface::Live,
        intent: PasteIntent::Smart,
        read_only: false,
        ime_composing: false,
        selected_text: None,
    }
}

/// Runs the public decision entry with a plain-text-only snapshot.
fn decide_text(text: &str) -> PasteDecision {
    decide(PasteSnapshot::text_only(text), live_context())
}

/// Asserts that a decision is an insertion with the expected kind and payload.
fn assert_insert(decision: PasteDecision, expected_kind: PasteKind, expected_text: &str) {
    match decision {
        PasteDecision::Insert { kind, text } => {
            assert_eq!(kind, expected_kind);
            assert_eq!(text, expected_text);
        }
        other => panic!("expected insert decision, got {other:?}"),
    }
}

/// Asserts that a decision was blocked for the expected reason.
fn assert_blocked(decision: PasteDecision, expected_reason: PasteBlockReason) {
    match decision {
        PasteDecision::Blocked { reason } => assert_eq!(reason, expected_reason),
        other => panic!("expected blocked decision, got {other:?}"),
    }
}

/// Asserts a CF_HTML extraction error with a focused message.
fn assert_cf_error(result: Result<&str, CfHtmlError>, expected: CfHtmlError, label: &str) {
    match result {
        Err(error) => assert_eq!(error, expected, "{label}"),
        Ok(value) => panic!("{label}: expected error, got {value:?}"),
    }
}

/// Formats one CF_HTML header with fixed-width offsets so its byte length is
/// stable regardless of the computed offset values.
fn fixed_header(
    line_ending: &str,
    start_html: usize,
    end_html: usize,
    start_fragment: usize,
    end_fragment: usize,
) -> String {
    format!(
        "Version:0.9{e}StartHTML:{start_html:010}{e}EndHTML:{end_html:010}{e}StartFragment:{start_fragment:010}{e}EndFragment:{end_fragment:010}{e}{e}",
        e = line_ending,
        start_html = start_html,
        end_html = end_html,
        start_fragment = start_fragment,
        end_fragment = end_fragment,
    )
}

/// Builds a valid CF_HTML payload without the optional blank line between the
/// header and HTML body, matching the common Windows clipboard layout.
fn build_cf_html_without_blank_line(fragment: &str, line_ending: &str) -> Vec<u8> {
    let prefix = "<html><body><!--StartFragment-->";
    let suffix = "<!--EndFragment--></body></html>";
    let body = format!("{prefix}{fragment}{suffix}");
    let provisional = format!(
        "Version:0.9{e}StartHTML:{zero:010}{e}EndHTML:{zero:010}{e}StartFragment:{zero:010}{e}EndFragment:{zero:010}{e}",
        e = line_ending,
        zero = 0,
    );
    let start_html = provisional.len();
    let start_fragment = start_html.saturating_add(prefix.len());
    let end_fragment = start_fragment.saturating_add(fragment.len());
    let end_html = start_html.saturating_add(body.len());
    let header = format!(
        "Version:0.9{e}StartHTML:{start_html:010}{e}EndHTML:{end_html:010}{e}StartFragment:{start_fragment:010}{e}EndFragment:{end_fragment:010}{e}",
        e = line_ending,
        start_html = start_html,
        end_html = end_html,
        start_fragment = start_fragment,
        end_fragment = end_fragment,
    );
    let mut bytes = header.into_bytes();
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

/// Builds a valid Windows-style CF_HTML payload around one fragment.
fn build_cf_html(fragment: &str, line_ending: &str) -> Vec<u8> {
    let prefix = "<html><body><!--StartFragment-->";
    let suffix = "<!--EndFragment--></body></html>";
    let body = format!("{prefix}{fragment}{suffix}");
    let header_len = fixed_header(line_ending, 0, 0, 0, 0).len();
    let start_html = header_len;
    let start_fragment = start_html.saturating_add(prefix.len());
    let end_fragment = start_fragment.saturating_add(fragment.len());
    let end_html = start_html.saturating_add(body.len());
    let header = fixed_header(
        line_ending,
        start_html,
        end_html,
        start_fragment,
        end_fragment,
    );
    let mut bytes = header.into_bytes();
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

/// Builds a payload from an arbitrary header so range errors can be isolated.
fn cf_html_with_raw_header(header: &str, body: &str) -> Vec<u8> {
    let mut bytes = header.as_bytes().to_vec();
    bytes.extend_from_slice(body.as_bytes());
    bytes
}

/// Constructs a matrix TSV string for boundary tests without weak assumptions.
fn rectangular_tsv(rows: usize, columns: usize) -> String {
    let mut output = String::new();
    for row in 0..rows {
        if row > 0 {
            output.push('\n');
        }
        for column in 0..columns {
            if column > 0 {
                output.push('\t');
            }
            output.push_str(&format!("r{row}c{column}"));
        }
    }
    output
}

#[test]
/// Validates normal CRLF and LF CF_HTML payloads and exact byte offsets.
fn cf_html_extracts_fragment_with_crlf_and_lf() {
    for ending in ["\r\n", "\n"] {
        let fragment = "<p>Hello <strong>world</strong></p>";
        let bytes = build_cf_html(fragment, ending);
        let extracted = extract_fragment(&bytes, MAX_PASTE_INPUT_BYTES);
        match extracted {
            Ok(value) => assert_eq!(value, fragment),
            Err(error) => panic!("expected valid fragment for {ending:?}: {error:?}"),
        }

        let no_blank_line = build_cf_html_without_blank_line(fragment, ending);
        let extracted = extract_fragment(&no_blank_line, MAX_PASTE_INPUT_BYTES);
        match extracted {
            Ok(value) => assert_eq!(value, fragment),
            Err(error) => panic!("expected valid no-blank-line fragment for {ending:?}: {error:?}"),
        }
    }
}

#[test]
/// Rejects every out-of-bounds, reversed, and overlapping declared range.
fn cf_html_rejects_invalid_ranges() {
    let ending = "\r\n";
    let body = "<html><body><p>Hello</p></body></html>";
    let header_len = fixed_header(ending, 0, 0, 0, 0).len();
    let end_html = header_len.saturating_add(body.len());

    let cases = [
        (
            "end fragment past end html",
            header_len,
            end_html,
            header_len,
            end_html.saturating_add(1),
        ),
        (
            "start fragment before start html",
            header_len.saturating_add(4),
            end_html,
            header_len.saturating_add(2),
            end_html.saturating_sub(1),
        ),
        (
            "start html inside header",
            header_len.saturating_sub(1),
            end_html,
            header_len,
            end_html.saturating_sub(1),
        ),
        (
            "end html past bytes",
            header_len,
            end_html.saturating_add(1),
            header_len,
            end_html.saturating_sub(1),
        ),
        (
            "empty fragment",
            header_len,
            end_html,
            header_len,
            header_len,
        ),
    ];

    for (label, start_html, end_html_value, start_fragment, end_fragment) in cases {
        let header = fixed_header(
            ending,
            start_html,
            end_html_value,
            start_fragment,
            end_fragment,
        );
        let bytes = cf_html_with_raw_header(&header, body);
        let result = extract_fragment(&bytes, MAX_PASTE_INPUT_BYTES);
        assert_cf_error(result, CfHtmlError::InvalidRange, label);
    }
}

#[test]
/// Rejects malformed numbers and slices that cross UTF-8 character boundaries.
fn cf_html_rejects_non_utf8_fragment_and_bad_numbers() {
    let ending = "\r\n";
    let header_len = fixed_header(ending, 0, 0, 0, 0).len();
    let body = "<html><body>中文</body></html>";
    let prefix = "<html><body>";
    let fragment_start = header_len.saturating_add(prefix.len());

    let crossing_header = fixed_header(
        ending,
        header_len,
        header_len.saturating_add(body.len()),
        fragment_start.saturating_add(1),
        fragment_start.saturating_add(4),
    );
    let bytes = cf_html_with_raw_header(&crossing_header, body);
    let result = extract_fragment(&bytes, MAX_PASTE_INPUT_BYTES);
    assert_cf_error(result, CfHtmlError::NotUtf8, "utf8 boundary");

    let negative = cf_html_with_raw_header(
        "Version:0.9\r\nStartHTML:-1\r\nEndHTML:10\r\nStartFragment:1\r\nEndFragment:2\r\n\r\n",
        "",
    );
    let result = extract_fragment(&negative, MAX_PASTE_INPUT_BYTES);
    assert_cf_error(result, CfHtmlError::InvalidNumber, "negative offset");

    let huge = cf_html_with_raw_header(
        "Version:0.9\r\nStartHTML:99999999999999999999\r\nEndHTML:10\r\nStartFragment:1\r\nEndFragment:2\r\n\r\n",
        "",
    );
    let result = extract_fragment(&huge, MAX_PASTE_INPUT_BYTES);
    assert_cf_error(result, CfHtmlError::InvalidNumber, "overflow offset");
}

#[test]
/// Enforces the header scan bound, required keys, and overall input ceiling.
fn cf_html_rejects_oversized_header_input_and_missing_keys() {
    let small_limit = extract_fragment(b"0123456789", 4);
    assert_cf_error(small_limit, CfHtmlError::TooLarge, "input ceiling");

    let mut huge_header = String::from("Version:0.9\r\n");
    huge_header.push_str("X:");
    huge_header.push_str(&"a".repeat(17 * 1024));
    huge_header.push_str("\r\n");
    let bytes = huge_header.into_bytes();
    let result = extract_fragment(&bytes, MAX_PASTE_INPUT_BYTES);
    assert_cf_error(result, CfHtmlError::HeaderTooLarge, "header ceiling");

    let missing = cf_html_with_raw_header(
        "Version:0.9\r\nStartHTML:00000000090\r\nEndHTML:00000000100\r\nStartFragment:00000000095\r\n\r\n",
        "",
    );
    let result = extract_fragment(&missing, MAX_PASTE_INPUT_BYTES);
    assert_cf_error(result, CfHtmlError::MissingKey, "missing end fragment");

    let duplicate = cf_html_with_raw_header(
        "Version:0.9\r\nStartHTML:00000000090\r\nStartHTML:00000000091\r\nEndHTML:00000000100\r\nStartFragment:00000000095\r\nEndFragment:00000000099\r\n\r\n",
        "",
    );
    let result = extract_fragment(&duplicate, MAX_PASTE_INPUT_BYTES);
    assert_cf_error(result, CfHtmlError::InvalidHeader, "duplicate key");
}

#[test]
/// Converts a rectangular TSV matrix with the first row as table header.
fn tsv_converts_rectangular_matrix_with_header() {
    let input = "Name\tAge\r\nAlice\t30\r\nBob\t41\r\n";
    assert_eq!(
        convert_tsv(input),
        TsvOutcome::Table("| Name | Age |\n| --- | --- |\n| Alice | 30 |\n| Bob | 41 |".to_owned())
    );
    assert_insert(
        decide_text(input),
        PasteKind::TsvTable,
        "| Name | Age |\n| --- | --- |\n| Alice | 30 |\n| Bob | 41 |",
    );
}

#[test]
/// Falls back on non-tab text, single rows, ragged matrices, and blank headers.
fn tsv_rejects_ambiguous_or_non_tab_shapes() {
    assert_eq!(convert_tsv("a b\nc d"), TsvOutcome::NotTsv);
    assert_eq!(convert_tsv("a\tb"), TsvOutcome::Ambiguous);
    assert_eq!(convert_tsv("a\tb\n1\t2\t3"), TsvOutcome::Ambiguous);
    assert_eq!(convert_tsv("a\tb\n\n1\t2"), TsvOutcome::Ambiguous);
    assert_eq!(convert_tsv("\t\n1\t2"), TsvOutcome::Ambiguous);
    assert_eq!(convert_tsv("a\0b\tc\n1\t2"), TsvOutcome::Ambiguous);
    assert_insert(decide_text("a\tb"), PasteKind::PlainText, "a\tb");
}

#[test]
/// Escapes literal pipes and backslashes inside converted TSV cells.
fn tsv_escapes_pipes_and_backslashes() {
    let input = "a\\b\tc|d\n1\t2";
    let expected = "| a\\\\b | c\\|d |\n| --- | --- |\n| 1 | 2 |";
    assert_eq!(convert_tsv(input), TsvOutcome::Table(expected.to_owned()));
}

#[test]
/// Checks the exact 10,000-cell boundary and over-limit rejection.
fn tsv_enforces_cell_limit_before_allocating_rows() {
    let exact = rectangular_tsv(100, 100);
    let table = convert_tsv(&exact);
    match table {
        TsvOutcome::Table(text) => {
            assert_eq!(text.lines().count(), 101);
            assert!(text.starts_with("| r0c0 | r0c1 |"));
        }
        other => panic!("expected exact-limit table, got {other:?}"),
    }

    let over = rectangular_tsv(101, 100);
    assert_eq!(convert_tsv(&over), TsvOutcome::TooManyCells);
    assert_blocked(decide_text(&over), PasteBlockReason::TooManyCells);
}

#[test]
/// Explicit plain-text intent bypasses every smart format and image payload.
fn explicit_plain_text_bypasses_everything() {
    let html = build_cf_html("<p>HTML</p>", "\r\n");
    let snapshot = PasteSnapshot {
        plain_text: Some("Name\tAge\nAlice\t30"),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: Some(16),
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    let context = PasteContext {
        surface: PasteSurface::Live,
        intent: PasteIntent::PlainText,
        read_only: false,
        ime_composing: false,
        selected_text: Some("label"),
    };
    assert_insert(
        decide(snapshot, context),
        PasteKind::PlainText,
        "Name\tAge\nAlice\t30",
    );
}

#[test]
/// Source, code, formula, and table-cell surfaces preserve raw text semantics.
fn non_live_surfaces_bypass_smart_conversion() {
    let html = build_cf_html("<p>HTML</p>", "\r\n");
    let raw = "Name\tAge\nAlice\t30";
    let snapshot = PasteSnapshot {
        plain_text: Some(raw),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    for surface in [
        PasteSurface::Source,
        PasteSurface::Code,
        PasteSurface::Formula,
        PasteSurface::TableCell,
    ] {
        let context = PasteContext {
            surface,
            intent: PasteIntent::Smart,
            read_only: false,
            ime_composing: false,
            selected_text: None,
        };
        assert_insert(decide(snapshot, context), PasteKind::PlainText, raw);
    }
}

#[test]
/// Safety gates block before any smart recognition or conversion work.
fn read_only_and_ime_block_paste_decisions() {
    let raw = "https://example.com/a.png";
    let snapshot = PasteSnapshot::text_only(raw);
    let read_only = PasteContext {
        read_only: true,
        ..live_context()
    };
    assert_blocked(decide(snapshot, read_only), PasteBlockReason::ReadOnly);

    let composing = PasteContext {
        ime_composing: true,
        ..live_context()
    };
    assert_blocked(decide(snapshot, composing), PasteBlockReason::ImeComposing);
}

#[test]
/// Clipboard images and explicit image metadata follow the resource path first.
fn image_clipboard_priority_and_limit() {
    let html = build_cf_html("<p>HTML</p>", "\r\n");
    let snapshot = PasteSnapshot {
        plain_text: Some("https://example.com/pic.png"),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: Some(1024),
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_eq!(
        decide(snapshot, live_context()),
        PasteDecision::ImageClipboard
    );

    let oversized = PasteSnapshot {
        plain_text: Some("plain"),
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: Some(MAX_PASTE_INPUT_BYTES.saturating_add(1)),
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_blocked(
        decide(oversized, live_context()),
        PasteBlockReason::InputTooLarge,
    );
}

#[test]
/// Pre-allocation oversize flags keep explicit plain-text fallback while smart
/// pastes reject the oversized format before any conversion.
fn oversized_format_flags_preserve_priority_and_plain_fallback() {
    let html_oversized = PasteSnapshot {
        plain_text: Some("fallback"),
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: true,
        image_oversized: false,
    };
    assert_blocked(
        decide(html_oversized, live_context()),
        PasteBlockReason::InputTooLarge,
    );
    let plain_context = PasteContext {
        intent: PasteIntent::PlainText,
        ..live_context()
    };
    assert_insert(
        decide(html_oversized, plain_context),
        PasteKind::PlainText,
        "fallback",
    );

    let image_oversized = PasteSnapshot {
        plain_text: Some("fallback"),
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: true,
    };
    assert_blocked(
        decide(image_oversized, live_context()),
        PasteBlockReason::InputTooLarge,
    );
    assert_insert(
        decide(image_oversized, plain_context),
        PasteKind::PlainText,
        "fallback",
    );

    let plain_oversized = PasteSnapshot {
        plain_text: None,
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: true,
        html_oversized: false,
        image_oversized: false,
    };
    assert_blocked(
        decide(plain_oversized, live_context()),
        PasteBlockReason::InputTooLarge,
    );
    assert_blocked(
        decide(plain_oversized, plain_context),
        PasteBlockReason::InputTooLarge,
    );
}

#[path = "smart_paste/clipboard.rs"]
mod clipboard;
