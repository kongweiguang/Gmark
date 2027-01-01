// @author kongweiguang

use super::should_paint_inline_transparency_backdrop;

#[test]
fn inline_transparency_backdrop_applies_only_to_larger_table_cell_images() {
    // Icons and badges inside the body flow (paragraphs/headings/lists/quotes) never get the checkerboard backing regardless of size.
    assert!(!should_paint_inline_transparency_backdrop(
        false,
        Some((24.0, 24.0)),
        24.0
    ));
    assert!(!should_paint_inline_transparency_backdrop(
        false,
        Some((40.0, 40.0)),
        40.0
    ));
    // Small icons <= 28px inside table cells get no checkerboard backing; transparent images > 28px keep the checkerboard backing.
    assert!(!should_paint_inline_transparency_backdrop(
        true,
        Some((24.0, 24.0)),
        120.0
    ));
    assert!(!should_paint_inline_transparency_backdrop(
        true,
        Some((28.0, 28.0)),
        120.0
    ));
    assert!(should_paint_inline_transparency_backdrop(
        true,
        Some((64.0, 64.0)),
        120.0
    ));
    assert!(should_paint_inline_transparency_backdrop(true, None, 120.0));
}
