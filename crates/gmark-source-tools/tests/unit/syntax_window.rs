// @author kongweiguang

use super::*;
use crate::{HighlightEngine, TokenClass};

fn span(start: u64, end: u64, class: TokenClass) -> HighlightSpan {
    HighlightSpan {
        range: ByteRange::new(start, end).expect("valid span"),
        class,
    }
}

#[test]
fn merge_protected_spans_drops_overlapping_primary_and_keeps_order() {
    let primary = vec![
        span(0, 3, TokenClass::Keyword),
        span(4, 12, TokenClass::Variable),
        span(14, 16, TokenClass::Number),
        span(18, 22, TokenClass::Function),
        span(25, 30, TokenClass::Operator),
    ];
    let lexical = vec![
        span(5, 10, TokenClass::Comment),
        span(15, 20, TokenClass::String),
        span(21, 24, TokenClass::Keyword), // Unprotected categories should be ignored.
    ];
    let merged = merge_protected_spans(primary, &lexical);
    assert_eq!(
        merged,
        vec![
            span(0, 3, TokenClass::Keyword),
            span(5, 10, TokenClass::Comment),
            span(15, 20, TokenClass::String),
            span(25, 30, TokenClass::Operator),
        ]
    );
}

#[test]
fn slice_highlight_binary_searches_and_clips_boundaries() {
    let highlight = HighlightResult {
        language: SourceLanguage::Rust,
        engine: HighlightEngine::TreeSitter,
        spans: vec![
            span(0, 4, TokenClass::Keyword),
            span(4, 10, TokenClass::Function),
            span(12, 18, TokenClass::String),
            span(20, 25, TokenClass::Comment),
        ],
    };
    let sliced = slice_highlight(&highlight, 6..15);
    assert_eq!(
        sliced.spans,
        vec![
            span(0, 4, TokenClass::Function),
            span(6, 9, TokenClass::String),
        ]
    );
    assert!(slice_highlight(&highlight, 10..12).spans.is_empty());
    assert!(slice_highlight(&highlight, 100..120).spans.is_empty());
}
