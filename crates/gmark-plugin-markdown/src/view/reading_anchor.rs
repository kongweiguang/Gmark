// @author kongweiguang

//! 2.5 阅读锚点纯逻辑：源码坐标、上下文定位与视口滚动换算。
//!
//! 本模块不依赖 GPUI 或文档后端，便于单独用 `rustc --test` 验证边界条件；
//! 宿主接线负责从真实布局读取几何、消费 `DocumentMutationMap` 并写入滚动句柄。
//! 上下文片段始终有界且在 UTF-8 字符边界裁剪，外部修改后只在宿主提供的有限窗口内定位，
//! 找不到时夹取到有效位置，绝不把旧坐标直接写入新内容。

/// 持久化/内存上下文片段的硬上限，避免滚动锚点持有大段正文。
pub(crate) const MAX_CONTEXT_BYTES: usize = 192;
/// 上下文锚点之前保留的字节数，用于区分相邻相似段落。
pub(crate) const CONTEXT_BEFORE_BYTES: usize = 64;
/// 外部修改后有限上下文搜索的单侧窗口预算（字节）。
pub(crate) const RELOCATE_BUDGET_BYTES: u64 = 256 * 1024;
/// 上下文太短时命中概率过高，不用于外部重定位。
const MIN_RELOCATE_CONTEXT_BYTES: usize = 4;

/// 虚拟切片身份：代码硬行或表格视觉行（0 为表头）；用于跨切片/重开恢复精确位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadingSlice {
    CodeLine(u32),
    TableRow(u32),
}

/// 单视图表面的阅读锚点；所有坐标均以当前规范化 LF 源码和字节偏移表达。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReadingAnchor {
    /// 阅读点所在硬行起点的源码 UTF-8 字节偏移。
    pub(crate) source_offset: u64,
    /// 稳定块身份（`BlockRecord.id`）；重新解析后通常无法匹配，仅依赖上下文与偏移。
    pub(crate) block_id: Option<u128>,
    /// 块内相对源码字节偏移。
    pub(crate) block_offset: u64,
    /// 阅读点在块几何内的纵向比例（0..=1），抵抗图片/公式/宽度重排。
    pub(crate) block_progress: f32,
    /// 阅读点相对视口顶部的像素位移。
    pub(crate) viewport_offset: f32,
    /// 捕获时的文档修订号。
    pub(crate) revision: u64,
    /// 有界上下文片段，用于无变更链的外部重定位。
    pub(crate) context: String,
    /// 锚点在 `context` 内的字节偏移。
    pub(crate) context_anchor_offset: u16,
    /// 源码表面的水平滚动偏移（像素或分页字节窗口起点）。
    pub(crate) horizontal_offset: f32,
    /// 巨型代码/表格切片锚点；`block_progress` 此时表示该行/行内比例。
    pub(crate) slice: Option<ReadingSlice>,
}

impl ReadingAnchor {
    /// 规范化外部输入：清除非有限浮点并夹取块内进度，避免坏数据驱动异常滚动。
    pub(crate) fn sanitize(&mut self) {
        self.block_progress = if self.block_progress.is_finite() {
            self.block_progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.viewport_offset = if self.viewport_offset.is_finite() {
            self.viewport_offset.clamp(-10_000_000.0, 10_000_000.0)
        } else {
            0.0
        };
        self.horizontal_offset = if self.horizontal_offset.is_finite() {
            self.horizontal_offset.max(0.0)
        } else {
            0.0
        };
    }
}

/// 有限上下文定位结果；`matched_context` 区分精确命中与夹取回退。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RelocationOutcome {
    pub(crate) offset: u64,
    pub(crate) matched_context: bool,
}

/// 取得不超过 `offset` 的最近 UTF-8 字符边界。
pub(crate) fn floor_char_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// 取得不小于 `offset` 的最近 UTF-8 字符边界。
pub(crate) fn ceil_char_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset < text.len() && !text.is_char_boundary(offset) {
        offset += 1;
    }
    offset
}

/// 从正文切片中截取锚点附近的有界上下文，并返回锚点在片段内的偏移。
/// 前后扩展都在字符边界截断，防止多字节字符被切断或上下文超过上限。
pub(crate) fn capture_context(text: &str, offset: usize) -> (String, u16) {
    let offset = floor_char_boundary(text, offset);
    let mut before_start = offset.saturating_sub(CONTEXT_BEFORE_BYTES);
    before_start = ceil_char_boundary(text, before_start).min(offset);
    let remaining = MAX_CONTEXT_BYTES.saturating_sub(offset - before_start);
    let mut after_end = offset.saturating_add(remaining).min(text.len());
    after_end = floor_char_boundary(text, after_end).max(offset);
    let mut context = String::with_capacity(after_end.saturating_sub(before_start));
    context.push_str(&text[before_start..offset]);
    context.push_str(&text[offset..after_end]);
    let anchor_in_context = offset.saturating_sub(before_start).min(u16::MAX as usize) as u16;
    (context, anchor_in_context)
}

/// 在宿主读取的有限窗口内搜索上下文并重定位；多处命中取离旧偏移最近者。
/// 上下文缺失、过短或未命中时夹取到窗口内有效字符边界，避免越界或猜测。
pub(crate) fn relocate_reading_offset(
    reference_offset: u64,
    context: &str,
    context_anchor_offset: u16,
    window_text: &str,
    window_base: u64,
    document_len: u64,
) -> RelocationOutcome {
    let clamped_reference = reference_offset.min(document_len);
    let local_reference = clamped_reference
        .saturating_sub(window_base)
        .min(window_text.len() as u64) as usize;
    let local_boundary = floor_char_boundary(window_text, local_reference);
    let fallback_offset = window_base
        .saturating_add(local_boundary as u64)
        .min(document_len);

    if context.len() < MIN_RELOCATE_CONTEXT_BYTES {
        return RelocationOutcome {
            offset: fallback_offset,
            matched_context: false,
        };
    }
    let anchor_in_context = (context_anchor_offset as usize).min(context.len());
    let mut best: Option<u64> = None;
    let mut best_distance = u64::MAX;
    for (match_start, _) in window_text.match_indices(context) {
        let candidate_local = match_start.saturating_add(anchor_in_context);
        let candidate_local = floor_char_boundary(window_text, candidate_local);
        let candidate = window_base.saturating_add(candidate_local as u64);
        if candidate > document_len {
            continue;
        }
        let distance = candidate.abs_diff(clamped_reference);
        if distance < best_distance {
            best_distance = distance;
            best = Some(candidate);
        }
    }
    match best {
        Some(offset) => RelocationOutcome {
            offset,
            matched_context: true,
        },
        None => RelocationOutcome {
            offset: fallback_offset,
            matched_context: false,
        },
    }
}

/// 将锚点纵坐标映射为块内纵向比例；块高非法时退回 0，避免 NaN 进入会话。
pub(crate) fn capture_block_progress(anchor_y: f32, block_top: f32, block_height: f32) -> f32 {
    if !anchor_y.is_finite() || !block_top.is_finite() || !block_height.is_finite() {
        return 0.0;
    }
    if block_height <= 0.0 {
        return 0.0;
    }
    ((anchor_y - block_top) / block_height).clamp(0.0, 1.0)
}

/// 计算阅读点相对视口顶部的位移，保留视口上方留白或块顶间隙。
pub(crate) fn capture_viewport_offset(anchor_y: f32, viewport_top: f32) -> f32 {
    if anchor_y.is_finite() && viewport_top.is_finite() {
        anchor_y - viewport_top
    } else {
        0.0
    }
}

/// 根据锚点当前位置与期望位置调整滚动偏移，并夹取到可滚动范围。
/// 保留当前偏移而不是直接替换为目标值，便于在不改动内容的帧上只修正差值。
pub(crate) fn adjusted_scroll_offset(
    current_offset_y: f32,
    max_scroll_y: f32,
    current_anchor_y: f32,
    desired_anchor_y: f32,
) -> f32 {
    if !current_offset_y.is_finite()
        || !max_scroll_y.is_finite()
        || !current_anchor_y.is_finite()
        || !desired_anchor_y.is_finite()
    {
        return 0.0;
    }
    let max_scroll = max_scroll_y.max(0.0);
    (current_offset_y + desired_anchor_y - current_anchor_y).clamp(-max_scroll, 0.0)
}

/// 由块顶、块高和块内比例计算阅读点纵坐标；用于恢复被宽度或资源加载改变的块布局。
pub(crate) fn anchor_y_in_block(block_top: f32, block_height: f32, progress: f32) -> f32 {
    if !block_top.is_finite() || !block_height.is_finite() {
        return 0.0;
    }
    let progress = if progress.is_finite() {
        progress.clamp(0.0, 1.0)
    } else {
        0.0
    };
    block_top + block_height.max(0.0) * progress
}

#[cfg(test)]
mod tests {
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
}
