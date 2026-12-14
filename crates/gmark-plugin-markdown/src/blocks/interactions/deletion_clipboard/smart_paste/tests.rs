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

#[test]
/// TSV/existing Markdown and non-Live surfaces outrank a simultaneous bitmap,
/// so a code/formula/table block is never rewritten into an image.
fn structured_text_and_surface_outrank_bitmap() {
    let tsv = PasteSnapshot {
        plain_text: Some("Name\tAge\nAlice\t30"),
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: Some(16),
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(tsv, live_context()),
        PasteKind::TsvTable,
        "| Name | Age |\n| --- | --- |\n| Alice | 30 |",
    );

    let markdown = PasteSnapshot {
        plain_text: Some("# Title\n\n- item"),
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: Some(16),
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(markdown, live_context()),
        PasteKind::AlreadyMarkdown,
        "# Title\n\n- item",
    );

    for surface in [
        PasteSurface::Source,
        PasteSurface::Code,
        PasteSurface::Formula,
        PasteSurface::TableCell,
    ] {
        let context = PasteContext {
            surface,
            ..live_context()
        };
        assert_insert(
            decide(tsv, context),
            PasteKind::PlainText,
            "Name\tAge\nAlice\t30",
        );
    }
    let image_only = PasteSnapshot {
        plain_text: None,
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: Some(16),
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    let context = PasteContext {
        surface: PasteSurface::Code,
        ..live_context()
    };
    assert_blocked(decide(image_only, context), PasteBlockReason::NoContent);
}

#[test]
/// Excel snapshots carrying HTML and TSV prefer the real TSV table matrix.
fn excel_snapshot_prefers_tsv_over_html() {
    let html = build_cf_html(
        "<table><tr><th>Name</th><th>Age</th></tr><tr><td>Alice</td><td>30</td></tr></table>",
        "\r\n",
    );
    let snapshot = PasteSnapshot {
        plain_text: Some("Name\tAge\nAlice\t30"),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(snapshot, live_context()),
        PasteKind::TsvTable,
        "| Name | Age |\n| --- | --- |\n| Alice | 30 |",
    );
}

#[test]
/// Browser rich HTML converts safely when no higher-priority format applies.
fn browser_snapshot_converts_html_safely() {
    let html = build_cf_html(
        "<p>Hello <strong>world</strong> <a href=\"https://example.com/a?b=1&amp;c=2\">Example &amp; Co</a></p>",
        "\r\n",
    );
    let snapshot = PasteSnapshot {
        plain_text: Some("Hello world Example & Co"),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(snapshot, live_context()),
        PasteKind::HtmlMarkdown,
        "Hello **world** [Example & Co](https://example.com/a?b=1&c=2)",
    );
}

#[test]
/// Unclosed active HTML must fail conversion and fall back to the plain text
/// captured in the same clipboard snapshot, never to a newer read.
fn html_conversion_unclosed_active_content_uses_same_snapshot_plain_text() {
    let html = build_cf_html("<p>a</p><script>unclosed", "\r\n");
    let snapshot = PasteSnapshot {
        plain_text: Some("Fallback text"),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(snapshot, live_context()),
        PasteKind::PlainText,
        "Fallback text",
    );
}

#[test]
/// Ordinary blocked containers keep their textual children while active
/// content is still dropped by the shared streaming converter.
fn html_conversion_preserves_text_inside_ordinary_blocked_containers() {
    let html = build_cf_html("<p>a</p><form><p>b", "\r\n");
    let snapshot = PasteSnapshot {
        plain_text: Some("fallback"),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(snapshot, live_context()),
        PasteKind::HtmlMarkdown,
        "a\n\nb",
    );
}

#[test]
/// Malformed CF_HTML falls back to the plain text from the same snapshot.
fn malformed_cf_html_falls_back_to_same_snapshot_plain_text() {
    let header_len = fixed_header("\r\n", 0, 0, 0, 0).len();
    let body = "<html><body>broken</body></html>";
    let header = fixed_header(
        "\r\n",
        header_len,
        header_len.saturating_add(body.len()),
        header_len,
        header_len.saturating_add(500),
    );
    let html = cf_html_with_raw_header(&header, body);
    let snapshot = PasteSnapshot {
        plain_text: Some("Fallback text"),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(snapshot, live_context()),
        PasteKind::PlainText,
        "Fallback text",
    );
}

#[test]
/// Existing Markdown structure survives even when a rendered HTML sibling exists.
fn existing_markdown_is_preserved_over_html() {
    let html = build_cf_html("<p>rendered</p>", "\r\n");
    let markdown = "# Title\n\n- item";
    let snapshot = PasteSnapshot {
        plain_text: Some(markdown),
        cf_html: Some(&html),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(snapshot, live_context()),
        PasteKind::AlreadyMarkdown,
        markdown,
    );

    let table = "| A | B |\n| --- | --- |\n| 1 | 2 |";
    assert_insert(
        decide(PasteSnapshot::text_only(table), live_context()),
        PasteKind::AlreadyMarkdown,
        table,
    );
}

#[test]
/// Active markup, scripts, and unsafe links or images never reach the output.
fn html_conversion_drops_active_content_and_unsafe_urls() {
    let input = "<script>evil()</script><p>Hello <a href=\"javascript:alert(1)\">bad</a> <a href=\"https://safe.test/x\">safe</a> <a href=\"file:///C:/secret\">file</a></p><img src=\"data:image/png;base64,AAAA\" alt=\"x\">";
    match convert_html_fragment(input) {
        Ok(markdown) => {
            assert_eq!(markdown, "Hello bad [safe](https://safe.test/x) file");
            assert!(!markdown.contains("javascript:"));
            assert!(!markdown.contains("data:"));
            assert!(!markdown.contains("script"));
            assert!(!markdown.contains("evil"));
        }
        Err(error) => panic!("safe fragment should convert: {error:?}"),
    }
}

#[test]
/// Entity-obfuscated schemes are decoded and rejected before link creation.
fn html_conversion_rejects_entity_obfuscated_urls() {
    let input = "<p><a href=\"java&#x09;script:alert(1)\">x</a><a href=\"java&colon;script:alert(1)\">y</a><a href=\"https://ok.test/p\">z</a></p>";
    match convert_html_fragment(input) {
        Ok(markdown) => {
            assert_eq!(markdown, "xy[z](https://ok.test/p)");
            assert!(!markdown.contains("script"));
        }
        Err(error) => panic!("fragment should sanitize to text: {error:?}"),
    }
}

#[test]
/// Common rich-text blocks map to readable Markdown constructs.
fn html_conversion_formats_common_blocks() {
    let input = "<h2>Title</h2><p>Hello <em>there</em><br>line</p><ul><li>One</li><li>Two</li></ul><blockquote><p>Quote</p></blockquote><pre><code class=\"language-rust\">fn main() {}</code></pre><table><tr><th>A</th><th>B</th></tr><tr><td>1</td><td>2</td></tr></table>";
    let expected = "## Title\n\nHello *there*\nline\n\n- One\n- Two\n\n> Quote\n\n```rust\nfn main() {}\n```\n\n| A | B |\n| --- | --- |\n| 1 | 2 |";
    match convert_html_fragment(input) {
        Ok(markdown) => assert_eq!(markdown, expected),
        Err(error) => panic!("expected valid conversion: {error:?}"),
    }
}

#[test]
/// Safe http(s) images and relative/mailto links stay allowed after sanitizing.
fn html_conversion_keeps_safe_image_and_relative_links() {
    let input = "<p><img src=\"https://cdn.test/a.png\" alt=\"A <b>\"> <a href=\"./doc.md\">doc</a> <a href=\"mailto:user@example.com\">mail</a></p>";
    match convert_html_fragment(input) {
        Ok(markdown) => {
            assert_eq!(
                markdown,
                "![A \\<b\\>](https://cdn.test/a.png) [doc](./doc.md) [mail](mailto:user@example.com)"
            );
        }
        Err(error) => panic!("safe image/link fragment should convert: {error:?}"),
    }
}

#[test]
/// Fenced Markdown containing tabs is preserved rather than TSV-converted.
fn existing_fenced_markdown_with_tabs_is_preserved() {
    let input = "```\na\tb\nc\td\n```";
    assert_insert(decide_text(input), PasteKind::AlreadyMarkdown, input);
}

#[test]
/// Existing Markdown with real tabs stays Markdown while Excel TSV still becomes a table.
fn existing_markdown_with_tabs_is_preserved_but_excel_tsv_converts() {
    let markdown = "- A\tB\n- C\tD";
    assert_insert(decide_text(markdown), PasteKind::AlreadyMarkdown, markdown);
    let excel = "Name\tAge\nAlice\t30";
    assert_insert(
        decide_text(excel),
        PasteKind::TsvTable,
        "| Name | Age |\n| --- | --- |\n| Alice | 30 |",
    );
}

#[test]
/// Unknown tags become transparent while literal `<`/`>` text is escaped.
fn html_conversion_escapes_text_and_strips_unknown_tags() {
    let input = "<p><custom>Hello</custom> 1 &lt; 2 &amp; 3 &gt; 2</p><p># not heading</p><p>- not list</p>";
    match convert_html_fragment(input) {
        Ok(markdown) => {
            assert_eq!(
                markdown,
                "Hello 1 \\< 2 & 3 \\> 2\n\n\\# not heading\n\n\\- not list"
            );
            assert!(!markdown.contains("<custom>"));
        }
        Err(error) => panic!("expected text conversion: {error:?}"),
    }
}

#[test]
/// Depth and output budgets fail conversion cleanly so callers can fall back.
fn html_conversion_enforces_depth_and_output_limits() {
    let nested = "<b><b><b><b>x</b></b></b></b>";
    let depth_limits = HtmlConvertLimits {
        max_depth: 3,
        ..HtmlConvertLimits::default()
    };
    assert_eq!(
        convert_with_limits(nested, depth_limits),
        Err(HtmlConvertError::ResourceLimit)
    );

    let output_limits = HtmlConvertLimits {
        max_output_bytes: 4,
        ..HtmlConvertLimits::default()
    };
    assert_eq!(
        convert_with_limits("<p>Hello</p>", output_limits),
        Err(HtmlConvertError::ResourceLimit)
    );
}

#[test]
/// Selected text becomes the safe Markdown link label for a bare URL.
fn url_with_selection_becomes_escaped_markdown_link() {
    let context = PasteContext {
        selected_text: Some("a]b\\c"),
        ..live_context()
    };
    let snapshot = PasteSnapshot::text_only("https://example.com/wiki/A_(b)");
    assert_insert(
        decide(snapshot, context),
        PasteKind::UrlLink,
        "[a\\]b\\\\c](<https://example.com/wiki/A_(b)>)",
    );
}

#[test]
/// Image URLs without a selection create image references, including query
/// strings and uppercase extensions.
fn image_url_without_selection_becomes_image_reference() {
    assert_insert(
        decide_text("https://example.com/pic.PNG?raw=1"),
        PasteKind::ImageUrl,
        "![image](https://example.com/pic.PNG?raw=1)",
    );

    let context = PasteContext {
        selected_text: Some("caption"),
        ..live_context()
    };
    let snapshot = PasteSnapshot::text_only("https://example.com/pic.png");
    assert_insert(
        decide(snapshot, context),
        PasteKind::UrlLink,
        "[caption](https://example.com/pic.png)",
    );

    assert_insert(
        decide_text("https://example.com/notes.txt"),
        PasteKind::PlainText,
        "https://example.com/notes.txt",
    );
}

#[test]
/// Unsafe schemes, embedded whitespace, and multiline URLs stay plain text.
fn unsafe_or_malformed_urls_stay_plain_text() {
    let cases = [
        "javascript:alert(1)",
        "data:image/png;base64,AAAA",
        "file:///C:/secret.png",
        "vbscript:msgbox(1)",
        "blob:https://example.com/id",
        "https://example.com/a b.png",
        "https://example.com/a.png\nextra",
        "ftp://example.com/a.png",
    ];
    for input in cases {
        assert_insert(decide_text(input), PasteKind::PlainText, input);
    }
}

#[test]
/// The 64 MiB input ceiling applies to text, HTML bytes, and image metadata.
fn input_limit_is_enforced_for_all_snapshot_formats() {
    let small_limit = 8usize;
    let text_too_large = PasteSnapshot::text_only("123456789");
    assert_blocked(
        super::decide_with_limit(text_too_large, live_context(), small_limit),
        PasteBlockReason::InputTooLarge,
    );

    let html_bytes = [b'x'; 9];
    let html_too_large = PasteSnapshot {
        plain_text: None,
        cf_html: Some(&html_bytes),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_blocked(
        super::decide_with_limit(html_too_large, live_context(), small_limit),
        PasteBlockReason::InputTooLarge,
    );

    let image_too_large = PasteSnapshot {
        plain_text: None,
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: Some(small_limit.saturating_add(1)),
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_blocked(
        super::decide_with_limit(image_too_large, live_context(), small_limit),
        PasteBlockReason::InputTooLarge,
    );

    let huge_html = vec![b'\n'; MAX_PASTE_INPUT_BYTES.saturating_add(1)];
    let actual_boundary = PasteSnapshot {
        plain_text: None,
        cf_html: Some(&huge_html),
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_blocked(
        decide(actual_boundary, live_context()),
        PasteBlockReason::InputTooLarge,
    );
}

#[test]
/// Windows pre-extracted CF_HTML fragments convert through the same model and
/// keep priority rules before URL/plain-text fallbacks.
fn windows_html_fragment_snapshot_converts_safely() {
    let snapshot = PasteSnapshot {
        plain_text: Some("fallback plain"),
        cf_html: None,
        html_fragment: Some(
            "<p>Hello <strong>web</strong> <a href=\"https://example.com/x\">link</a></p>",
        ),
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_insert(
        decide(snapshot, live_context()),
        PasteKind::HtmlMarkdown,
        "Hello **web** [link](https://example.com/x)",
    );

    let oversized = "x".repeat(MAX_PASTE_INPUT_BYTES.saturating_add(1));
    let snapshot = PasteSnapshot {
        plain_text: None,
        cf_html: None,
        html_fragment: Some(&oversized),
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_blocked(
        decide(snapshot, live_context()),
        PasteBlockReason::InputTooLarge,
    );
}

#[test]
/// Empty clipboard snapshots return no content instead of an empty insertion.
fn empty_snapshot_is_blocked_as_no_content() {
    let empty = PasteSnapshot {
        plain_text: None,
        cf_html: None,
        html_fragment: None,
        clipboard_image_bytes: None,
        plain_text_oversized: false,
        html_oversized: false,
        image_oversized: false,
    };
    assert_blocked(decide(empty, live_context()), PasteBlockReason::NoContent);
}
