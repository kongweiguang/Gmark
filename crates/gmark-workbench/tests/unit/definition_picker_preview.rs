// @author kongweiguang

use super::build_preview_segments;
use gmark_source_tools::{SourceLanguage, TokenClass};

#[test]
fn syntax_segments_preserve_utf8_and_the_exact_match_range() {
    let text = "pub fn café() { \"🦀\" }";
    let start = text.find("café").unwrap_or(0);
    let match_range = start..start + "café".len();
    let segments = build_preview_segments(text, SourceLanguage::Rust, Some(&match_range));
    assert!(segments.iter().all(|segment| {
        text.is_char_boundary(segment.range.start) && text.is_char_boundary(segment.range.end)
    }));
    let reconstructed = segments
        .iter()
        .filter_map(|segment| text.get(segment.range.clone()))
        .collect::<String>();
    assert_eq!(reconstructed, text);
    let matched = segments
        .iter()
        .filter(|segment| segment.matched)
        .filter_map(|segment| text.get(segment.range.clone()))
        .collect::<String>();
    assert_eq!(matched, "café");
    assert!(
        segments
            .iter()
            .any(|segment| segment.token == Some(TokenClass::Keyword))
    );

    // An invalid byte range is ignored rather than being used for a panic-prone slice.
    let emoji_start = text.find('🦀').unwrap_or(0);
    let invalid_range = emoji_start + 1..emoji_start + 2;
    let safe_segments = build_preview_segments(text, SourceLanguage::Rust, Some(&invalid_range));
    assert!(safe_segments.iter().all(|segment| {
        text.is_char_boundary(segment.range.start) && text.is_char_boundary(segment.range.end)
    }));
    assert!(!safe_segments.iter().any(|segment| segment.matched));
}
