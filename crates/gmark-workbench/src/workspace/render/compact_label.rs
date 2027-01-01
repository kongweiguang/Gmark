// @author kongweiguang

//! Segmented rendering and intermediate omission of compact list directory chains (`java / ... / kongweiguang / ja / solon`) for layout planning.
//!
//! Design constraints:
//! - All colors must be used strictly. `WorkbenchThemeTokens`; no pure colors allowed.
//! - Each segment can be operated independently by holding down the left mouse button (to
//!   expand/fold the entire chain and highlight the selected segment), right-clicking (to open the
//!   menu with the intermediate directory as the target), or by dragging an external file into the
//!   intermediate directory. This prevents users from having to disassemble the directory before
//!   being able to operate on the intermediate layer.
//! - When there is insufficient space, prioritize retaining the first and last segments. The middle segments are folded into `...`, along with the complete path. Tooltip

use std::ops::Range;

use gmark_ui::{controls::ui_tooltip, theme::Theme};
use gpui::{prelude::FluentBuilder, *};

use super::super::paths::{path_identity_eq, relative_display, stable_node_hash};
use super::super::tree::{CompactFolderSegment, VisibleTreeRow};
use super::super::view::WorkspaceSidebarView;

const SEGMENT_PILL_H_PAD_PX: f32 = 3.0;
const SEPARATOR_GAP_PX: f32 = 2.0;
const MIN_TAIL_READABLE_WIDTH_PX: f32 = 48.0;

/// The result of the visible section planning for the compact folder chain at the current available width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompactDisplayPlan {
    /// The first index retained (usually `Some(0)`); when the extreme narrow column cannot accommodate both the beginning and end, it becomes `None`.
    pub head_index: Option<usize>,
    /// The range of intermediate segment indices replaced by `...`
    pub elided_range: Option<Range<usize>>,
    /// The index range of the fully displayed directory segments at the end (always retains at least the deepest segment).
    pub tail_range: Range<usize>,
}

/// Estimated approximate pixel width of a single character segment in a given font size (CJK characters are represented in full-width ASCII format).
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

/// Use GPUI `text_system().shape_line(...)` to measure the actual pixel width of a single piece of text, considering the current font and font size.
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

/// The display range for compact folder sections, as well as the areas marked with underscores `...`, are determined based on the pixel width of each segment and the separator character `/`.
///
/// Strategy:
/// 1. The original content is displayed only during the 0~1 seconds period.
/// 2. When 2 segments do not fit and the tail would shrink below `widths[1].min(48.0)`, elide the head to `... / <tail>` so the clickable tail stays readable;
/// 3. When 3+ segments do not fit and `<head> / ... / <tail>` fits, keep the head and greedily pack segments backward from the tail;
/// 4. In extremely narrow sidebars where even `<head> / ... / <tail>` does not fit, keep only `... / <as many tail segments as fit>` (at least the final segment).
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
        // By greedily incorporating content from the second last paragraph onwards, it seems that adding another paragraph would exceed the available width.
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

    // Extremely narrow columns: It's important to ensure that the end portion and the ellipsis are visible.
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

/// Determines the display range and omission range for compact folder segments, based on the available pixel width. This value is used when there is no window context available, and an estimated character width is required.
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

/// Context parameters required for rendering compact segmented tags.
pub(super) struct CompactLabelSpec<'a> {
    pub(super) row: &'a VisibleTreeRow,
    pub(super) row_hash: u64,
    pub(super) available_width_px: f32,
    pub(super) font_size_px: f32,
    pub(super) text_color: Hsla,
    pub(super) is_tail_selected: bool,
    pub(super) full_tooltip: SharedString,
}

/// Render the interactive segmented path labels of the compact list directory chain (based on the actual font layout of the current window).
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
                // Use a more distinct selection color than the default color for the entire row, to clearly identify specific intermediate directory segments as targets for dragging and dropping.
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
        // The ellipsis does not prevent the left-click bubble from being triggered. Clicking `...`
        // will directly expand/fold the entire compact directory line. When a selected path falls
        // within the omitted section, `...` will be highlighted simultaneously to ensure that the
        // selected area remains visible.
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
