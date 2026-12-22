// @author kongweiguang

//! 紧凑单子目录链的分段渲染与中间省略（`java / ... / kongweiguang / ja / solon`）布局规划。
//!
//! 设计约束：
//! - 全部颜色严格消费 `WorkbenchThemeTokens`，零裸色；
//! - 每一段独立承载左键（一键展开/折叠整条链并高亮所选段）、右键（以该中间目录为目标打开菜单）
//!   以及外部文件拖放（落入该中间目录），避免用户必须先拆开目录才能操作中间层；
//! - 空间不足时优先保留首段与尾部若干段，中间折叠为带完整路径 Tooltip 的 `...`。

use std::ops::Range;

use gmark_ui::{controls::ui_tooltip, theme::Theme};
use gpui::{prelude::FluentBuilder, *};

use super::super::paths::{path_identity_eq, relative_display, stable_node_hash};
use super::super::tree::{CompactFolderSegment, VisibleTreeRow};
use super::super::view::WorkspaceSidebarView;

const SEGMENT_PILL_H_PAD_PX: f32 = 3.0;
const SEPARATOR_GAP_PX: f32 = 2.0;
const MIN_TAIL_READABLE_WIDTH_PX: f32 = 48.0;

/// 紧凑文件夹链在当前可用宽度下的可见段规划结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompactDisplayPlan {
    /// 保留的首段索引（通常为 `Some(0)`）；极端窄栏无法同时容纳首尾时为 `None`。
    pub head_index: Option<usize>,
    /// 被 `...` 替代的中间段索引范围。
    pub elided_range: Option<Range<usize>>,
    /// 尾部完整展示的目录段索引范围（始终至少保留最深层尾段）。
    pub tail_range: Range<usize>,
}

/// 估算单个目录段胶囊在给定字号下的近似像素宽度（CJK 按全角、ASCII 按比例）。
#[cfg(test)]
fn estimate_segment_width_px(label: &str, font_size_px: f32) -> f32 {
    let text_w: f32 = label
        .chars()
        .map(|ch| {
            if ch.is_ascii() {
                font_size_px * 0.56
            } else {
                font_size_px * 1.0
            }
        })
        .sum();
    text_w + SEGMENT_PILL_H_PAD_PX * 2.0
}

/// 使用 GPUI `text_system().shape_line(...)` 测量单段文本在当前字体与字号下的真实像素宽度。
fn measure_text_width_px(text: &str, font: &Font, font_size_px: f32, window: &Window) -> f32 {
    let width = window
        .text_system()
        .shape_line(
            text.to_owned().into(),
            px(font_size_px),
            &[TextRun {
                len: text.len(),
                font: font.clone(),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }],
            None,
        )
        .width;
    f32::from(width).max(0.0)
}

/// 根据各段、分隔符 `/` 与省略号 `...` 的像素宽度计算紧凑文件夹段的显示与省略区间。
///
/// 策略：
/// 1. 仅 0~1 段时原样展示；
/// 2. 2 段放不下且尾段会被挤到 `widths[1].min(48.0)` 以下时，省略首段为 `... / 尾段`，保证可点击尾段清晰可读；
/// 3. 3 段及以上放不下且 `首段 / ... / 尾段` 能放下时，保留首段并从尾段向前贪心补齐；
/// 4. 极端窄侧栏连 `首段 / ... / 尾段` 都放不下时，仅保留 `... / 尽可能多的尾段`（至少尾段）。
#[must_use]
pub(crate) fn plan_compact_segment_display_with_widths(
    widths: &[f32],
    sep_w: f32,
    ellipsis_w: f32,
    available_width_px: f32,
) -> CompactDisplayPlan {
    let n = widths.len();
    if n <= 1 {
        return CompactDisplayPlan {
            head_index: None,
            elided_range: None,
            tail_range: 0..n,
        };
    }

    if n == 2 {
        let full_w = widths[0] + sep_w + widths[1];
        let min_tail_w = widths[1].min(MIN_TAIL_READABLE_WIDTH_PX);
        let remaining_for_tail = available_width_px - (widths[0] + sep_w);
        if full_w > available_width_px && remaining_for_tail < min_tail_w {
            return CompactDisplayPlan {
                head_index: None,
                elided_range: Some(0..1),
                tail_range: 1..2,
            };
        }
        return CompactDisplayPlan {
            head_index: None,
            elided_range: None,
            tail_range: 0..2,
        };
    }

    let full_w: f32 = widths.iter().sum::<f32>() + sep_w * (n.saturating_sub(1) as f32);
    if full_w <= available_width_px {
        return CompactDisplayPlan {
            head_index: None,
            elided_range: None,
            tail_range: 0..n,
        };
    }

    let tail_idx = n - 1;
    let head_ellipsis_tail_w = widths[0] + sep_w + ellipsis_w + sep_w + widths[tail_idx];
    if head_ellipsis_tail_w <= available_width_px {
        let mut used = head_ellipsis_tail_w;
        let mut tail_start = tail_idx;
        // 从倒数第二段向前贪心纳入，直到再加一段就会超出可用宽度。
        while tail_start > 2 {
            let candidate = tail_start - 1;
            let extra = widths[candidate] + sep_w;
            if used + extra <= available_width_px {
                used += extra;
                tail_start = candidate;
            } else {
                break;
            }
        }
        return CompactDisplayPlan {
            head_index: Some(0),
            elided_range: Some(1..tail_start),
            tail_range: tail_start..n,
        };
    }

    // 极端窄栏：优先确保尾段与省略号可见。
    let mut used = ellipsis_w + sep_w + widths[tail_idx];
    let mut tail_start = tail_idx;
    while tail_start > 1 {
        let candidate = tail_start - 1;
        let extra = widths[candidate] + sep_w;
        if used + extra <= available_width_px {
            used += extra;
            tail_start = candidate;
        } else {
            break;
        }
    }
    CompactDisplayPlan {
        head_index: None,
        elided_range: Some(0..tail_start),
        tail_range: tail_start..n,
    }
}

/// 按可用像素宽度计算紧凑文件夹段的显示与省略区间（无窗口上下文时使用估算字宽）。
#[cfg(test)]
#[must_use]
pub(crate) fn plan_compact_segment_display(
    segments: &[CompactFolderSegment],
    available_width_px: f32,
    font_size_px: f32,
) -> CompactDisplayPlan {
    let safe_font = font_size_px.max(10.0);
    let widths: Vec<f32> = segments
        .iter()
        .map(|seg| estimate_segment_width_px(&seg.label, safe_font))
        .collect();
    let sep_w = safe_font * 0.55 + SEPARATOR_GAP_PX * 2.0;
    let ellipsis_w = safe_font * 1.35 + SEGMENT_PILL_H_PAD_PX * 2.0;
    plan_compact_segment_display_with_widths(&widths, sep_w, ellipsis_w, available_width_px)
}

/// 紧凑分段标签渲染所需上下文参数。
pub(super) struct CompactLabelSpec<'a> {
    pub(super) row: &'a VisibleTreeRow,
    pub(super) row_hash: u64,
    pub(super) available_width_px: f32,
    pub(super) font_size_px: f32,
    pub(super) text_color: Hsla,
    pub(super) is_tail_selected: bool,
    pub(super) full_tooltip: SharedString,
}

/// 渲染紧凑单子目录链的交互式分段路径标签（基于当前窗口字体真实排版测宽）。
pub(super) fn render_compact_label(
    view: &WorkspaceSidebarView,
    spec: CompactLabelSpec<'_>,
    theme: &Theme,
    window: &Window,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let segments = &spec.row.compact_segments;
    let font = window.text_style().font();
    let safe_font = spec.font_size_px.max(10.0);
    let widths: Vec<f32> = segments
        .iter()
        .map(|seg| {
            measure_text_width_px(&seg.label, &font, safe_font, window)
                + SEGMENT_PILL_H_PAD_PX * 2.0
        })
        .collect();
    let sep_w = measure_text_width_px("/", &font, safe_font, window) + SEPARATOR_GAP_PX * 2.0;
    let ellipsis_w =
        measure_text_width_px("...", &font, safe_font, window) + SEGMENT_PILL_H_PAD_PX * 2.0;
    let plan = plan_compact_segment_display_with_widths(
        &widths,
        sep_w,
        ellipsis_w,
        spec.available_width_px,
    );

    let mut children: Vec<AnyElement> = Vec::new();
    let push_sep = |out: &mut Vec<AnyElement>| {
        out.push(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .px(px(SEPARATOR_GAP_PX))
                .text_size(px(spec.font_size_px))
                .text_color(wb.text_tertiary)
                .child("/")
                .into_any_element(),
        );
    };

    let render_seg = |seg: &CompactFolderSegment, is_last: bool| -> AnyElement {
        let seg_hash = stable_node_hash(&seg.id);
        let is_seg_selected = view
            .selected_path()
            .is_some_and(|sel| path_identity_eq(sel, &seg.path));
        let highlight_pill = is_seg_selected && !spec.is_tail_selected;
        let seg_tooltip: SharedString = view
            .workspace_root()
            .as_deref()
            .map(|root| relative_display(root, &seg.path))
            .unwrap_or_else(|| seg.path.to_string_lossy().replace('\\', "/"))
            .into();

        let click_row = spec.row.clone();
        let click_path = seg.path.clone();
        let ctx_path = seg.path.clone();
        let drop_path = seg.path.clone();

        div()
            .id(("wb-tree-compact-seg", seg_hash))
            .debug_selector(|| format!("wb-tree-compact-seg-{seg_hash}"))
            .whitespace_nowrap()
            .px(px(SEGMENT_PILL_H_PAD_PX))
            .py(px(1.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .text_size(px(spec.font_size_px))
            .map(|el| {
                if is_last {
                    el.min_w(px(0.0)).truncate()
                } else {
                    el.flex_shrink_0()
                }
            })
            .map(|el| {
                if highlight_pill {
                    el.bg(wb.selection).text_color(wb.text_primary)
                } else {
                    el.text_color(spec.text_color)
                        .hover(|h| h.bg(wb.accent_soft).text_color(wb.text_primary))
                }
            })
            .tooltip(move |_window, cx| ui_tooltip(seg_tooltip.clone(), cx))
            .on_click(cx.listener(move |this, _, _window, cx| {
                this.activate_compact_segment(&click_row, click_path.clone(), cx);
                cx.stop_propagation();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    this.open_node_context_menu(ctx_path.clone(), true, event.position, cx);
                    cx.stop_propagation();
                }),
            )
            .drag_over::<ExternalPaths>(|s, _, _, cx| {
                let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
                let wb = &theme.colors.workbench;
                // 使用比整行 `wb.accent_soft` 更明确的选中色区分具体的中间目录段拖放目标。
                s.bg(wb.selection).text_color(wb.text_primary)
            })
            .on_drop::<ExternalPaths>(cx.listener(
                move |this, paths: &ExternalPaths, _window, cx| {
                    this.handle_external_drop_on_row(
                        paths.paths().to_vec(),
                        Some(&drop_path),
                        true,
                        cx,
                    );
                    cx.stop_propagation();
                },
            ))
            .child(seg.label.clone())
            .into_any_element()
    };

    if let Some(head_idx) = plan.head_index {
        children.push(render_seg(&segments[head_idx], false));
        push_sep(&mut children);
    }

    if let Some(elided_range) = plan.elided_range {
        let tooltip = spec.full_tooltip.clone();
        let row_hash = spec.row_hash;
        let is_elided_selected = !spec.is_tail_selected
            && view.selected_path().is_some_and(|sel| {
                segments[elided_range.clone()]
                    .iter()
                    .any(|seg| path_identity_eq(sel, &seg.path))
            });
        // 省略号不拦截左键冒泡，点击 `...` 直接触发展开/折叠整条紧凑目录行；
        // 当选中路径落入被省略段时同步高亮 `...` 以保持可见选中反馈。
        children.push(
            div()
                .id(("wb-tree-compact-ellipsis", row_hash))
                .debug_selector(|| format!("wb-tree-compact-ellipsis-{row_hash}"))
                .flex_shrink_0()
                .whitespace_nowrap()
                .px(px(SEGMENT_PILL_H_PAD_PX))
                .py(px(1.0))
                .rounded(px(4.0))
                .text_size(px(spec.font_size_px))
                .map(|el| {
                    if is_elided_selected {
                        el.bg(wb.selection).text_color(wb.text_primary)
                    } else {
                        el.text_color(wb.text_tertiary)
                            .hover(|h| h.bg(wb.accent_soft).text_color(wb.text_primary))
                    }
                })
                .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
                .child("...")
                .into_any_element(),
        );
        push_sep(&mut children);
    }

    let tail_end = plan.tail_range.end;
    for idx in plan.tail_range {
        let is_last = idx + 1 == tail_end;
        children.push(render_seg(&segments[idx], is_last));
        if !is_last {
            push_sep(&mut children);
        }
    }

    div()
        .id(("wb-tree-label", spec.row_hash))
        .flex_1()
        .min_w(px(36.0))
        .overflow_hidden()
        .flex()
        .items_center()
        .children(children)
        .into_any_element()
}

#[cfg(test)]
#[path = "../../../tests/unit/workspace_compact_label.rs"]
mod tests;
