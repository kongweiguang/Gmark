// @author kongweiguang

//! Syntax highlighting tests for `typst-syntax` integration.

use gmark_typst::{TypstTokenKind, highlight_typst};

#[test]
fn highlight_typst_produces_sorted_non_overlapping_semantic_spans() {
    let source = r#"// Comment line
= Heading *Bold*
#let answer = 42
#let title = "Hello 世界"
$x + y = z$ <eq-1>
See @eq-1 and `raw`.
"#;
    let spans = highlight_typst(source);
    assert!(!spans.is_empty());

    let mut prev_end = 0;
    for span in &spans {
        assert!(span.range.start < span.range.end);
        assert!(span.range.start >= prev_end, "spans must not overlap");
        assert!(span.range.end <= source.len());
        assert!(source.is_char_boundary(span.range.start));
        assert!(source.is_char_boundary(span.range.end));
        prev_end = span.range.end;
    }

    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::Comment));
    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::Heading));
    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::Strong));
    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::Keyword));
    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::Number));
    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::String));
    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::Label));
    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::Ref));
    assert!(spans.iter().any(|s| s.kind == TypstTokenKind::Raw));
}

#[test]
fn highlight_typst_handles_empty_and_incomplete_syntax() {
    assert!(highlight_typst("").is_empty());
    let partial = "#let x = (1 + ";
    let spans = highlight_typst(partial);
    assert!(!spans.is_empty());
    for span in &spans {
        assert!(span.range.end <= partial.len());
    }
}
