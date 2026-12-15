// @author kongweiguang

use super::*;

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
        super::super::decide_with_limit(text_too_large, live_context(), small_limit),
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
        super::super::decide_with_limit(html_too_large, live_context(), small_limit),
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
        super::super::decide_with_limit(image_too_large, live_context(), small_limit),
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
