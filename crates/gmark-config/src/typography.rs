// @author kongweiguang

//! 编辑器排版（字号、行高、正文最大宽度与字体族）唯一边界常量与归一化真值。
//!
//! 由 `gmark-config` 统一导出，`gmark-application`、`gmark-ui` 与 `gmark-plugin-settings`
//! 全部直接复用本模块，消除多处重复硬编码区间导致的漂移。

/// 默认正文字号（px）。
pub const DEFAULT_EDITOR_FONT_SIZE: u8 = 16;
/// 最小正文字号（px）。
pub const MIN_EDITOR_FONT_SIZE: u8 = 10;
/// 最大正文字号（px）。
pub const MAX_EDITOR_FONT_SIZE: u8 = 40;
/// 正文字号微调步进（px）。
pub const EDITOR_FONT_SIZE_STEP: u8 = 1;

/// 默认正文行高百分比（%）。
pub const DEFAULT_EDITOR_LINE_HEIGHT_PERCENT: u16 = 160;
/// 最小正文行高百分比（%）。
pub const MIN_EDITOR_LINE_HEIGHT_PERCENT: u16 = 100;
/// 最大正文行高百分比（%）。
pub const MAX_EDITOR_LINE_HEIGHT_PERCENT: u16 = 300;
/// 正文行高微调步进（%）。
pub const EDITOR_LINE_HEIGHT_STEP: u16 = 5;

/// 默认正文最大列宽（px）。
pub const DEFAULT_EDITOR_CONTENT_WIDTH: u16 = 1200;
/// 最小正文最大列宽（px）。
pub const MIN_EDITOR_CONTENT_WIDTH: u16 = 480;
/// 最大正文最大列宽（px）。
pub const MAX_EDITOR_CONTENT_WIDTH: u16 = 2400;
/// 正文最大列宽微调步进（px）。
pub const EDITOR_CONTENT_WIDTH_STEP: u16 = 40;

/// 字体族名称允许保留的最大字符数。
pub const MAX_EDITOR_FONT_FAMILY_CHARS: usize = 80;

/// 将正文字号钳制在合法可读区间 `[10, 40]` 内。
#[must_use]
pub const fn normalize_editor_font_size(value: u8) -> u8 {
    if value < MIN_EDITOR_FONT_SIZE {
        MIN_EDITOR_FONT_SIZE
    } else if value > MAX_EDITOR_FONT_SIZE {
        MAX_EDITOR_FONT_SIZE
    } else {
        value
    }
}

/// 将行高百分比按 `5%` 步进四舍五入并钳制在 `[100, 300]` 区间内。
#[must_use]
pub fn normalize_editor_line_height_percent(value: u16) -> u16 {
    let clamped = value.clamp(
        MIN_EDITOR_LINE_HEIGHT_PERCENT,
        MAX_EDITOR_LINE_HEIGHT_PERCENT,
    );
    ((clamped + EDITOR_LINE_HEIGHT_STEP / 2) / EDITOR_LINE_HEIGHT_STEP * EDITOR_LINE_HEIGHT_STEP)
        .clamp(
            MIN_EDITOR_LINE_HEIGHT_PERCENT,
            MAX_EDITOR_LINE_HEIGHT_PERCENT,
        )
}

/// 将正文最大列宽按 `40px` 步进对齐并钳制在 `[480, 2400]` 区间内。
#[must_use]
pub fn normalize_editor_content_width(value: u16) -> u16 {
    let clamped = value.clamp(MIN_EDITOR_CONTENT_WIDTH, MAX_EDITOR_CONTENT_WIDTH);
    ((clamped + EDITOR_CONTENT_WIDTH_STEP / 2) / EDITOR_CONTENT_WIDTH_STEP
        * EDITOR_CONTENT_WIDTH_STEP)
        .clamp(MIN_EDITOR_CONTENT_WIDTH, MAX_EDITOR_CONTENT_WIDTH)
}

/// 清理字体族输入中的首尾空白与控制字符并限制最大字符数。
#[must_use]
pub fn normalize_editor_font_family(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_EDITOR_FONT_FAMILY_CHARS)
        .collect()
}
