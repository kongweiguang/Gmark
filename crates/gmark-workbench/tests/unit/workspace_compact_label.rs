// @author kongweiguang

//! Unit tests for compact single-child directory chain segment ellipsis planning.

use std::path::PathBuf;

use super::{CompactFolderSegment, plan_compact_segment_display};

/// Build a compact folder segment node for tests.
fn seg(name: &str) -> CompactFolderSegment {
    CompactFolderSegment {
        id: format!("file:/root/{name}"),
        label: name.to_owned(),
        path: PathBuf::from(format!("/root/{name}")),
    }
}

#[test]
fn wide_width_shows_all_segments_without_ellipsis() {
    let segments = vec![
        seg("java"),
        seg("io"),
        seg("github"),
        seg("kongweiguang"),
        seg("ja"),
        seg("solon"),
    ];
    let plan = plan_compact_segment_display(&segments, 600.0, 13.0);
    assert_eq!(plan.head_index, None);
    assert_eq!(plan.elided_range, None);
    assert_eq!(plan.tail_range, 0..6);
}

#[test]
fn medium_width_elides_middle_segments_keeping_head_and_tail() {
    let segments = vec![
        seg("java"),
        seg("io"),
        seg("github"),
        seg("kongweiguang"),
        seg("ja"),
        seg("solon"),
    ];
    let plan = plan_compact_segment_display(&segments, 260.0, 13.0);
    assert_eq!(plan.head_index, Some(0));
    assert!(plan.elided_range.is_some());
    assert_eq!(plan.tail_range.end, 6);
    assert!(plan.tail_range.start >= 2);
    let elided = plan.elided_range.unwrap();
    assert_eq!(elided.start, 1);
    assert_eq!(elided.end, plan.tail_range.start);
}

#[test]
fn narrow_width_falls_back_to_leading_ellipsis_and_tail() {
    let segments = vec![
        seg("java"),
        seg("io"),
        seg("github"),
        seg("kongweiguang"),
        seg("ja"),
        seg("solon"),
    ];
    let plan = plan_compact_segment_display(&segments, 90.0, 13.0);
    assert_eq!(plan.head_index, None);
    assert_eq!(plan.elided_range, Some(0..5));
    assert_eq!(plan.tail_range, 5..6);
}

#[test]
fn two_long_segments_elide_head_so_tail_remains_clickable() {
    let latin = vec![
        seg("very_long_first_directory_segment_name_alpha"),
        seg("clickable_tail_directory_name"),
    ];
    let plan_latin = plan_compact_segment_display(&latin, 140.0, 13.0);
    assert_eq!(plan_latin.head_index, None);
    assert_eq!(plan_latin.elided_range, Some(0..1));
    assert_eq!(plan_latin.tail_range, 1..2);

    let cjk = vec![seg("非常非常长的第一个中文目录名称示例"), seg("尾部目录")];
    let plan_cjk = plan_compact_segment_display(&cjk, 120.0, 13.0);
    assert_eq!(plan_cjk.head_index, None);
    assert_eq!(plan_cjk.elided_range, Some(0..1));
    assert_eq!(plan_cjk.tail_range, 1..2);

    // Two segments with enough room for the tail stay unelided.
    let short_head = vec![seg("src"), seg("components_directory")];
    let plan_roomy = plan_compact_segment_display(&short_head, 120.0, 13.0);
    assert_eq!(plan_roomy.head_index, None);
    assert_eq!(plan_roomy.elided_range, None);
    assert_eq!(plan_roomy.tail_range, 0..2);
}
