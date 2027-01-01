// @author kongweiguang

use super::*;

/// Inline single-line rendering: line-number gutter + `+/-` marker + text; line number, marker, and body share
/// the same monospace font, size, and line height, while soft wrapping grows naturally in the text column
/// without truncating content.
// Reason: the call boundary needs state and context passed separately; remove once the parameters converge into a stable context object.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_diff_line(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    marker: Option<char>,
    line_number: Option<usize>,
    number_width: Pixels,
    text: &str,
    tone: Option<DiffLineTone>,
    active: bool,
    small_size: f32,
    font_spec: &gmark_ui::text::ResolvedGpuiFont,
) -> AnyElement {
    let (tone_color, row_background) = match tone {
        Some(DiffLineTone::Danger) => (
            wb.danger,
            wb.danger.opacity(if active { 0.14 } else { 0.08 }),
        ),
        Some(DiffLineTone::Success) => (
            wb.success,
            wb.success.opacity(if active { 0.14 } else { 0.08 }),
        ),
        None => (wb.text_tertiary, wb.editor_surface.opacity(0.0)),
    };
    let display_text = if text.is_empty() { " " } else { text };
    let row_height = diff_row_height(small_size);
    let font_size = small_size.max(11.0);
    let marker_width = source_line_number_gap(px(font_size));
    div()
        .flex()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(row_height))
        .items_start()
        .rounded(px(3.0))
        .when_some(font_spec.family.clone(), |el, f| el.font_family(f))
        .when_some(font_spec.fallbacks.clone(), |el, fb| el.font_fallbacks(fb))
        .when(tone.is_some(), |this| this.bg(row_background))
        .child(
            div()
                .w(number_width)
                .flex_shrink_0()
                .text_right()
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(wb.text_tertiary)
                .child(line_number.map_or_else(String::new, |number| number.to_string())),
        )
        .child(
            div()
                .w(marker_width)
                .flex_shrink_0()
                .text_center()
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(tone_color)
                .child(marker.map_or_else(String::new, |marker| marker.to_string())),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .pr(px(8.0))
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(wb.text_primary)
                .child(display_text.to_owned()),
        )
        .into_any_element()
}

/// Lines added in the draft reserve height from the corresponding disk block's last row, keeping following
/// shared paragraphs aligned. When the cache mismatches current text, width, font size, or font stack, no
/// filling happens, avoiding stale measurements corrupting the left-side layout.
pub(super) fn disk_row_min_heights(
    model: &ConflictDiffModel,
    cache: &DiffBackdropCache,
    editor_width: f32,
    small_size: f32,
    font_spec: &gmark_ui::text::ResolvedGpuiFont,
) -> std::collections::HashMap<usize, f32> {
    let mut heights = std::collections::HashMap::new();
    let draft = model.draft_text();
    let Some(key) = cache.key.as_ref() else {
        return heights;
    };
    let row_height = diff_row_height(small_size);
    if key.text != draft
        || key.width_bits != editor_width.to_bits()
        || key.font_size_bits != small_size.max(11.0).to_bits()
        || key.line_height_bits != row_height.to_bits()
        || key.font_spec != *font_spec
    {
        return heights;
    }
    let starts = display_line_starts(draft);
    for block in model.blocks() {
        let Some(range) = block.draft_range.as_ref() else {
            continue;
        };
        let Ok(start) = starts.binary_search(&range.start) else {
            continue;
        };
        if range.end <= range.start
            || range.end > draft.len()
            || (range.end != draft.len() && starts.binary_search(&range.end).is_err())
        {
            continue;
        }
        let end = starts.partition_point(|&offset| offset < range.end);
        let count = end.saturating_sub(start);
        if count < block.new_lines.len() {
            continue;
        }
        for (offset, disk_line) in block.new_lines.clone().enumerate() {
            if disk_line >= MAX_DISK_RENDER_LINES {
                break;
            }
            let first = start + offset;
            let limit = if disk_line + 1 == block.new_lines.end {
                end
            } else {
                first + 1
            };
            if let Some(lines) = cache.lines.get(first..limit) {
                let height = lines
                    .iter()
                    .map(|line| f32::from(line.size(px(row_height)).height))
                    .sum();
                heights.insert(disk_line, height);
            }
        }
    }
    heights
}

/// Wide-window left column: read-only full disk version; a diff line's minimum height takes the corresponding
/// right-side soft-wrapped height, while taller original disk lines expand naturally — the displayed truncation
/// range stays unchanged.
pub(super) fn render_disk_column(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    zh: bool,
    model: &ConflictDiffModel,
    small_size: f32,
    scroll: ScrollHandle,
    min_heights: &std::collections::HashMap<usize, f32>,
    font_spec: &gmark_ui::text::ResolvedGpuiFont,
) -> AnyElement {
    let disk_text = model
        .comparison()
        .map(|comparison| comparison.disk_text())
        .unwrap_or("");
    let active = model.active_block_index();
    let blocks = model.blocks();
    let line_blocks = disk_line_block_map(blocks);
    let (bounded, truncated_bytes) = truncate_preview(disk_text, MAX_DISK_RENDER_BYTES);
    let all_lines = display_source_lines(bounded);
    let line_count = all_lines.len().max(1);
    let mut lines = all_lines.into_iter();
    let mut rows: Vec<AnyElement> = Vec::new();
    let mut truncated_lines = false;
    for line_index in 0..MAX_DISK_RENDER_LINES {
        let Some(line) = lines.next() else {
            break;
        };
        let block_index = line_blocks.get(&line_index).copied();
        let is_active = block_index == active;
        let changed = block_index.is_some();
        rows.push(render_disk_line(
            wb,
            (Some(line_index + 1), line_count),
            line,
            DiskLineStyle {
                tone: changed.then_some(DiffLineTone::Danger),
                active: is_active,
                small_size,
                min_height: min_heights.get(&line_index).copied(),
                font_spec,
            },
        ));
        if line_index + 1 == MAX_DISK_RENDER_LINES && lines.next().is_some() {
            truncated_lines = true;
            break;
        }
    }
    if rows.is_empty() {
        rows.push(render_disk_line(
            wb,
            (Some(1), 1),
            " ",
            DiskLineStyle {
                tone: None,
                active: false,
                small_size,
                min_height: None,
                font_spec,
            },
        ));
    }
    if truncated_bytes || truncated_lines {
        rows.push(render_truncated_note(wb, small_size));
    }
    div()
        .debug_selector(|| "conflict-diff-disk-pane".to_owned())
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .px(px(DIFF_COLUMN_PAD_X))
                .pt(px(6.0))
                .pb(px(4.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(px(small_size))
                .text_color(wb.text_tertiary)
                .child(
                    div()
                        .when_some(font_spec.family.clone(), |el, f| el.font_family(f))
                        .when_some(font_spec.fallbacks.clone(), |el, fb| el.font_fallbacks(fb))
                        .text_color(wb.danger)
                        .child("-"),
                )
                .child(pick(zh, "磁盘版本", "Disk version")),
        )
        .child(
            div()
                .id("conflict-diff-disk-scroll")
                .debug_selector(|| "conflict-diff-disk-scroll".to_owned())
                .track_scroll(&scroll)
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .flex_col()
                .overflow_y_scroll()
                .px(px(DIFF_COLUMN_PAD_X))
                .pt(px(DIFF_CONTENT_PAD_TOP))
                .pb(px(DIFF_CONTENT_PAD_BOTTOM))
                .children(rows),
        )
        .into_any_element()
}

/// Appearance and font configuration of a disk comparison row, gathering parameters to avoid `render_disk_line` parameter bloat.
pub(super) struct DiskLineStyle<'a> {
    pub(super) tone: Option<DiffLineTone>,
    pub(super) active: bool,
    pub(super) small_size: f32,
    pub(super) min_height: Option<f32>,
    pub(super) font_spec: &'a gmark_ui::text::ResolvedGpuiFont,
}

/// Wide-window disk lines only pad out right-side wrapping via minimum height; real disk text and line numbers
/// stay untouched; the line-number gutter follows SourceLine's width and spacing so content start stays stable.
/// Line number and total line count jointly determine the number gutter; passing them as a pair prevents mistaking them for independent layout configuration.
pub(super) fn render_disk_line(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    line_info: (Option<usize>, usize),
    text: &str,
    style: DiskLineStyle<'_>,
) -> AnyElement {
    let DiskLineStyle {
        tone,
        active,
        small_size,
        min_height,
        font_spec,
    } = style;
    let (line_number, line_count) = line_info;
    let row_height = diff_row_height(small_size);
    let font_size = small_size.max(11.0);
    let font_px = px(font_size);
    let gap_width = source_line_number_gap(font_px);
    let gutter_width = source_line_number_gutter_width(line_count.max(1), font_px);
    let (row_background, text_color) = match tone {
        Some(DiffLineTone::Danger) => (
            Some(wb.danger.opacity(if active { 0.14 } else { 0.08 })),
            wb.text_primary,
        ),
        Some(DiffLineTone::Success) => (
            Some(wb.success.opacity(if active { 0.14 } else { 0.08 })),
            wb.text_primary,
        ),
        None => (None, wb.text_primary),
    };
    let display_text = if text.is_empty() { " " } else { text };
    div()
        .when_some(line_number, |this, number| {
            this.debug_selector(move || format!("conflict-diff-disk-line-{number}"))
        })
        .flex()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(row_height.max(min_height.unwrap_or(0.0))))
        .items_start()
        .rounded(px(3.0))
        .when_some(font_spec.family.clone(), |el, f| el.font_family(f))
        .when_some(font_spec.fallbacks.clone(), |el, fb| el.font_fallbacks(fb))
        .when_some(row_background, |this, background| this.bg(background))
        .child(
            div()
                .w(gutter_width)
                .flex_shrink_0()
                .pr(gap_width)
                .text_right()
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(wb.text_tertiary)
                .child(line_number.map_or_else(String::new, |number| number.to_string())),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(font_size))
                .line_height(px(row_height))
                .text_color(text_color)
                .child(display_text.to_owned()),
        )
        .into_any_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DiffLineTone {
    Danger,
    Success,
}

/// Builds a "disk line number -> block index" map from block line ranges; only block lines are kept, avoiding repeatedly scanning the block list for every line.
pub(super) fn disk_line_block_map(
    blocks: &[ConflictDiffBlockState],
) -> std::collections::HashMap<usize, usize> {
    let mut map = std::collections::HashMap::new();
    for block in blocks {
        for line in block.new_lines.clone() {
            map.insert(line, block.index);
        }
    }
    map
}

/// Renders the truncation notice line as a restrained small-text hint rather than a large card.
pub(super) fn render_truncated_note(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    small_size: f32,
) -> AnyElement {
    div()
        .px(px(14.0))
        .py(px(2.0))
        .text_size(px(small_size))
        .text_color(wb.text_tertiary)
        .child("…")
        .into_any_element()
}

/// Result editor host: binds the width probe, optional diff backdrop layer, and `SourceLine` in one
/// relatively-positioned stack, where the backdrop only does low-saturation tinting while text, selection,
/// caret, and IME remain entirely drawn by the native editor.
pub(super) fn render_editor_host(
    _theme: &Theme,
    small_size: f32,
    editor: Entity<SourceLine>,
    editor_width_slot: Rc<Cell<f32>>,
    backdrop: Option<AnyElement>,
    font_spec: &gmark_ui::text::ResolvedGpuiFont,
) -> AnyElement {
    let probe = canvas(
        move |bounds, _window, _cx| {
            editor_width_slot.set(f32::from(bounds.size.width));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let mut host = div()
        .debug_selector(|| "conflict-diff-editor-host".to_owned())
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .when_some(font_spec.family.clone(), |el, f| el.font_family(f))
        .when_some(font_spec.fallbacks.clone(), |el, fb| el.font_fallbacks(fb))
        .text_size(px(small_size.max(11.0)))
        .line_height(px(diff_row_height(small_size)))
        .child(probe);
    if let Some(backdrop) = backdrop {
        host = host.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(backdrop),
        );
    }
    host.child(editor).into_any_element()
}

/// The draft backdrop and the left column's padding share the same soft-wrap cache; when layout inputs change a
/// next frame is requested, without injecting placeholder lines into the native editor or altering its input geometry.
pub(super) fn render_editor_backdrop(
    theme: &Theme,
    model: &ConflictDiffModel,
    small_size: f32,
    cache: Rc<RefCell<DiffBackdropCache>>,
    view: WeakEntity<ConflictDiffTabView>,
    font_spec: gmark_ui::text::ResolvedGpuiFont,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let text = model.draft_text().to_owned();
    let active_index = model.active_block_index();
    let block_ranges: Vec<(Range<usize>, bool)> = model
        .blocks()
        .iter()
        .filter_map(|block| {
            let range = block
                .draft_range
                .as_ref()
                .filter(|range| !range.is_empty())?;
            Some((range.clone(), active_index == Some(block.index)))
        })
        .collect();
    let active_color = wb.success.opacity(0.14);
    let normal_color = wb.success.opacity(0.08);
    let base_color = wb.text_primary;
    let row_height_px = px(diff_row_height(small_size));
    let font_size_px = px(small_size.max(11.0));
    let line_starts = display_line_starts(&text);
    canvas(
        move |bounds, window, cx| -> Vec<(Bounds<Pixels>, Hsla)> {
            let width = f32::from(bounds.size.width);
            if width <= 0.0 || text.is_empty() || block_ranges.is_empty() {
                return Vec::new();
            }
            let gutter_width =
                source_line_number_gutter_width(line_starts.len().max(1), font_size_px);
            let wrap_width = (width - f32::from(gutter_width)).max(1.0);
            let key = DiffBackdropCacheKey {
                text: text.clone(),
                width_bits: width.to_bits(),
                font_size_bits: f32::from(font_size_px).to_bits(),
                line_height_bits: f32::from(row_height_px).to_bits(),
                gutter_width_bits: f32::from(gutter_width).to_bits(),
                font_spec: font_spec.clone(),
            };
            let mut reshaped = false;
            {
                let mut guard = cache.borrow_mut();
                if guard.key.as_ref() != Some(&key) {
                    let default_font = window.text_style().font();
                    let run_font = Font {
                        family: font_spec.family.clone().unwrap_or(default_font.family),
                        fallbacks: font_spec.fallbacks.clone().or(default_font.fallbacks),
                        ..default_font
                    };
                    let run = TextRun {
                        len: text.len(),
                        font: run_font,
                        color: base_color,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let lines = window
                        .text_system()
                        .shape_text(
                            SharedString::from(text.clone()),
                            font_size_px,
                            &[run],
                            Some(px(wrap_width)),
                            None,
                        )
                        .map(|lines| lines.into_vec())
                        .unwrap_or_default();
                    guard.lines = lines;
                    guard.key = Some(key);
                    reshaped = true;
                }
            }
            if reshaped {
                let view = view.clone();
                window.defer(cx, move |_window, cx| {
                    let _ = view.update(cx, |_view, cx| cx.notify());
                });
            }
            let guard = cache.borrow();
            let lines = &guard.lines;
            if lines.is_empty() {
                return Vec::new();
            }
            let mut tops = Vec::with_capacity(lines.len());
            let mut y = 0.0_f32;
            for line in lines {
                tops.push(y);
                y += f32::from(line.size(row_height_px).height);
            }
            let mut quads = Vec::new();
            let last_line = lines.len().saturating_sub(1);
            for (range, is_active) in &block_ranges {
                let start = range.start.min(text.len());
                let end = range.end.min(text.len());
                if start >= end {
                    continue;
                }
                let start_line = line_starts
                    .partition_point(|&line_start| line_start <= start)
                    .saturating_sub(1)
                    .min(last_line);
                let end_line = line_starts
                    .partition_point(|&line_start| line_start < end)
                    .saturating_sub(1)
                    .min(last_line)
                    .max(start_line);
                for (line_index, line) in
                    lines.iter().enumerate().take(end_line + 1).skip(start_line)
                {
                    let Some(&top) = tops.get(line_index) else {
                        continue;
                    };
                    let height =
                        f32::from(line.size(row_height_px).height).max(f32::from(row_height_px));
                    let quad = Bounds::new(
                        point(bounds.left(), bounds.top() + px(top)),
                        gpui::size(px(width), px(height)),
                    );
                    quads.push((
                        quad,
                        if *is_active {
                            active_color
                        } else {
                            normal_color
                        },
                    ));
                }
            }
            quads
        },
        |_bounds, quads, window, _cx| {
            for (quad, color) in quads {
                window.paint_quad(fill(quad, color));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}
