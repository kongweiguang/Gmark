// @author kongweiguang

//! 混合行内视觉元素段落的查找高亮切片与主题色解析。
//!
//! 当块失焦且包含上标、下标、行内公式等混合视觉元素时，渲染走 `render_mixed_inline_visual_runs`
//! 而绕过 `BlockTextElement`；本模块负责将每个文本片段按其原始 UTF-8 字节偏移与
//! `Block::find_match_ranges` 求交集，确保普通命中与当前激活命中都能消费主题语义色绘制。

use std::ops::Range;

/// 混合行内片段上的查找高亮等级。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MixedInlineFindHighlight {
    /// 未命中任何查找区间。
    #[default]
    None,
    /// 普通查找命中（对应 `ThemeColors::find_match_bg`）。
    Match,
    /// 当前激活查找命中（对应 `ThemeColors::find_match_active_bg`）。
    ActiveMatch,
}

impl MixedInlineFindHighlight {
    #[must_use]
    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::ActiveMatch, _) | (_, Self::ActiveMatch) => Self::ActiveMatch,
            (Self::Match, _) | (_, Self::Match) => Self::Match,
            (Self::None, Self::None) => Self::None,
        }
    }
}

/// 按查找命中切分后的单个混合行内文本片段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixedInlineTextPiece<'a> {
    pub text: &'a str,
    pub range: Range<usize>,
    pub highlight: MixedInlineFindHighlight,
}

/// 计算指定 UTF-8 字节区间与 `find_matches` 的最高优先级命中等级（供行内公式等原子视觉段使用）。
#[must_use]
pub fn inline_range_find_highlight(
    range: &Range<usize>,
    find_matches: &[(Range<usize>, bool)],
) -> MixedInlineFindHighlight {
    if range.is_empty() || find_matches.is_empty() {
        return MixedInlineFindHighlight::None;
    }
    let mut highlight = MixedInlineFindHighlight::None;
    for (match_range, is_active) in find_matches {
        if match_range.is_empty() {
            continue;
        }
        if match_range.start < range.end && match_range.end > range.start {
            let level = if *is_active {
                MixedInlineFindHighlight::ActiveMatch
            } else {
                MixedInlineFindHighlight::Match
            };
            highlight = highlight.merge(level);
            if highlight == MixedInlineFindHighlight::ActiveMatch {
                break;
            }
        }
    }
    highlight
}

/// 按 `base_offset` 对 `text` 与 `find_matches` 求交集并切分为无重叠 UTF-8 安全片段。
///
/// 即使调用方传入的匹配边界落在多字节字符中间，也会安全对齐到字符边界而不 panic。
#[must_use]
pub fn split_inline_text_for_find_matches<'a>(
    text: &'a str,
    base_offset: usize,
    find_matches: &[(Range<usize>, bool)],
) -> Vec<MixedInlineTextPiece<'a>> {
    if text.is_empty() {
        return Vec::new();
    }
    let seg_end = base_offset.saturating_add(text.len());
    if find_matches.is_empty() {
        return vec![MixedInlineTextPiece {
            text,
            range: base_offset..seg_end,
            highlight: MixedInlineFindHighlight::None,
        }];
    }

    let mut overlaps: Vec<(Range<usize>, MixedInlineFindHighlight)> = Vec::new();
    let mut boundaries: Vec<usize> = vec![0, text.len()];

    for (match_range, is_active) in find_matches {
        if match_range.is_empty() {
            continue;
        }
        let overlap_start = match_range.start.max(base_offset);
        let overlap_end = match_range.end.min(seg_end);
        if overlap_start >= overlap_end {
            continue;
        }
        let rel_start = snap_char_boundary_floor(text, overlap_start - base_offset);
        let rel_end = snap_char_boundary_ceil(text, overlap_end - base_offset);
        if rel_start >= rel_end {
            continue;
        }
        let level = if *is_active {
            MixedInlineFindHighlight::ActiveMatch
        } else {
            MixedInlineFindHighlight::Match
        };
        overlaps.push((rel_start..rel_end, level));
        boundaries.push(rel_start);
        boundaries.push(rel_end);
    }

    if overlaps.is_empty() {
        return vec![MixedInlineTextPiece {
            text,
            range: base_offset..seg_end,
            highlight: MixedInlineFindHighlight::None,
        }];
    }

    boundaries.sort_unstable();
    boundaries.dedup();

    let mut pieces: Vec<MixedInlineTextPiece<'a>> = Vec::with_capacity(boundaries.len());
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        let mut highlight = MixedInlineFindHighlight::None;
        for (range, level) in &overlaps {
            if range.start <= start && range.end >= end {
                highlight = highlight.merge(*level);
            }
        }
        let abs_start = base_offset + start;
        let abs_end = base_offset + end;
        if let Some(last) = pieces.last_mut()
            && last.highlight == highlight
            && last.range.end == abs_start
        {
            let combined_start = last.range.start - base_offset;
            last.text = &text[combined_start..end];
            last.range.end = abs_end;
        } else {
            pieces.push(MixedInlineTextPiece {
                text: &text[start..end],
                range: abs_start..abs_end,
                highlight,
            });
        }
    }
    pieces
}

fn snap_char_boundary_floor(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn snap_char_boundary_ceil(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}
