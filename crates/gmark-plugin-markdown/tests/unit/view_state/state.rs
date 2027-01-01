// @author kongweiguang

use super::*;

/// Pins the normalization grouping and single-level key helpers to exactly match the public
/// `heading_view_key` format, preventing case/whitespace heading key collisions from reappearing
/// when call sites count on their own.
#[test]
fn normalized_heading_helpers_match_public_key_format() {
    assert_eq!(
        normalized_heading_title("  Same   Title "),
        normalized_heading_title("same title")
    );
    let normalized = normalized_heading_title("Same Title");
    assert_eq!(
        heading_key_from_normalized(2, &normalized, 1),
        heading_view_key(&["h2"], "same   title", 1)
    );
    assert_eq!(
        heading_key_from_normalized(2, &normalized, 0),
        "heading/h2/same title#0"
    );
}
