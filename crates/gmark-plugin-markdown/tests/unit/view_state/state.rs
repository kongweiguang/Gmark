// @author kongweiguang

use super::*;

/// 固定归一化分组与单层键生成工具同公共 `heading_view_key` 的格式完全一致，
/// 防止调用点各自计数时再次出现大小写/空白标题键碰撞。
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
