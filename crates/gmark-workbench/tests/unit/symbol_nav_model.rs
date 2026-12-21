// @author kongweiguang

use super::trim_preview_preserving_range;

#[test]
fn trimming_preserves_utf8_match_range() {
    let (preview, range) = trim_preview_preserving_range("  let target = 1;  ", 6..12);
    assert_eq!(preview, "let target = 1;");
    assert_eq!(&preview[range], "target");
}
