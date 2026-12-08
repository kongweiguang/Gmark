// @author kongweiguang

use super::should_paint_inline_transparency_backdrop;

#[test]
fn inline_transparency_backdrop_applies_only_to_larger_table_cell_images() {
    // 正文流（段落/标题/列表/引用）内图标与徽章无论尺寸都不铺重棋盘底纹。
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
    // 表格单元格内 <= 28px 小图标不铺重棋盘；> 28px 透明图保留棋盘底纹。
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
