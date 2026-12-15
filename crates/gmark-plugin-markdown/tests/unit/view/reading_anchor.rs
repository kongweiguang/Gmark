// @author kongweiguang

use super::*;

#[test]
fn char_boundaries_and_context_keep_utf8_valid() {
    let text = "甲😀组合e\u{301}乙丙丁";
    for offset in 0..=text.len() {
        let (context, anchor) = capture_context(text, offset);
        assert!(context.len() <= MAX_CONTEXT_BYTES);
        assert!(context.is_char_boundary(anchor as usize));
    }
    let (context, anchor) = capture_context("前缀😀目标内容🙂后缀", "前缀".len() + 2);
    assert!(context.is_char_boundary(anchor as usize));
    assert_eq!(floor_char_boundary("😀", 2), 0);
    assert_eq!(ceil_char_boundary("😀", 2), 4);
}

#[test]
fn relocation_finds_context_after_insert_and_delete_above() {
    let original = format!(
        "{}目标段落内容anchor-target{}",
        "前".repeat(40),
        "后".repeat(40)
    );
    let offset = original.find("目标").expect("target") as u64;
    let (context, anchor) = capture_context(&original, offset as usize);

    let inserted = format!("新增前导段😀\n\n{original}");
    let shifted_reference = offset + inserted.len() as u64 - original.len() as u64;
    let window = inserted.as_str();
    let outcome = relocate_reading_offset(
        shifted_reference,
        &context,
        anchor,
        window,
        0,
        inserted.len() as u64,
    );
    assert!(outcome.matched_context);
    assert_eq!(
        outcome.offset,
        inserted.find("目标").expect("target") as u64
    );

    let deleted = original.replacen("前前", "", 1);
    let outcome = relocate_reading_offset(
        offset - 6,
        &context,
        anchor,
        &deleted,
        0,
        deleted.len() as u64,
    );
    assert!(outcome.matched_context);
    assert_eq!(outcome.offset, deleted.find("目标").expect("target") as u64);
}

#[test]
fn relocation_chooses_nearest_duplicate_and_clamps_when_missing() {
    let context = "重复锚点";
    let window = "重复锚点........重复锚点";
    let near_first = relocate_reading_offset(8, context, 0, window, 0, 64);
    assert!(near_first.matched_context);
    assert_eq!(near_first.offset, 0);
    let near_second = relocate_reading_offset(24, context, 0, window, 0, 64);
    assert!(near_second.matched_context);
    assert_eq!(near_second.offset, 20);

    let missing = relocate_reading_offset(1_000, "完全不存在", 0, window, 0, 18);
    assert!(!missing.matched_context);
    assert_eq!(missing.offset, 18);

    let short = relocate_reading_offset(5, "a", 0, window, 0, 90);
    assert!(!short.matched_context);
    assert_eq!(short.offset, 3);

    let unicode_window = "甲😀乙";
    let clamped = relocate_reading_offset(4, "不存在上下文", 0, unicode_window, 0, 10);
    assert!(!clamped.matched_context);
    assert!(unicode_window.is_char_boundary(clamped.offset as usize));
}

#[test]
fn viewport_math_is_finite_and_clamped() {
    let progress = capture_block_progress(150.0, 100.0, 200.0);
    assert!((progress - 0.25).abs() < f32::EPSILON);
    assert_eq!(capture_block_progress(1.0, 0.0, 0.0), 0.0);
    assert_eq!(capture_block_progress(f32::NAN, 0.0, 10.0), 0.0);

    let y = anchor_y_in_block(100.0, 200.0, progress);
    assert!((y - 150.0).abs() < f32::EPSILON);
    let offset = capture_viewport_offset(y, 120.0);
    assert!((offset - 30.0).abs() < f32::EPSILON);

    let placed = adjusted_scroll_offset(-100.0, 500.0, 150.0, 120.0);
    assert!((placed - (-130.0)).abs() < f32::EPSILON);
    assert_eq!(adjusted_scroll_offset(-100.0, 500.0, 0.0, 100_000.0), 0.0);
    assert_eq!(
        adjusted_scroll_offset(-100.0, 500.0, 0.0, -100_000.0),
        -500.0
    );
    assert_eq!(adjusted_scroll_offset(f32::NAN, 500.0, 0.0, 1.0), 0.0);
}
