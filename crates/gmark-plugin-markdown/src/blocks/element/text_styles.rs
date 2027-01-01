// @author kongweiguang

use super::*;

/// The input method candidate range and layout share the virtual text coordinates, ensuring that the style boundaries do not get misaligned.
///
/// Inline code and semantic highlights draw rounded pill backgrounds via `BlockTextElement` in rendered mode,
/// so avoid stacking sharp rectangles on `TextRun.background_color` that cause double-darkening or exposed edges;
/// Obsidian-style locally expanded delimiters (`**` / `*` / `~~` / `==` / `` ` `` / `[...](...)` / `$`)
/// use muted `workbench.text_tertiary` so they do not overpower content.
pub(crate) fn build_text_runs(
    input: &Block,
    display_text: &SharedString,
    base_run: &TextRun,
    underline_thickness: Pixels,
    colors: &ThemeColors,
    resolved_code_font: &gmark_ui::text::ResolvedGpuiFont,
    show_inline_code_backgrounds: bool,
) -> Vec<TextRun> {
    let spans = input
        .inline_spans()
        .iter()
        .map(|span| {
            (
                input.ime_visible_range(&BlockImeCompositionOwner::BlockText, span.range.clone()),
                span,
            )
        })
        .collect::<Vec<_>>();
    let mut delimiter_ranges: Vec<std::ops::Range<usize>> = if show_inline_code_backgrounds {
        input
            .projected_delimiter_ranges()
            .into_iter()
            .map(|range| input.ime_visible_range(&BlockImeCompositionOwner::BlockText, range))
            .filter(|range| !range.is_empty())
            .collect()
    } else {
        Vec::new()
    };
    if show_inline_code_backgrounds {
        for (range, span) in &spans {
            if let Some(math) = span.math.as_ref() {
                let delim_len = match math.delimiter {
                    crate::markdown::inline::InlineMathDelimiter::Dollar => 1,
                    crate::markdown::inline::InlineMathDelimiter::Paren => 2,
                };
                if range.len() >= delim_len * 2 {
                    delimiter_ranges.push(range.start..range.start + delim_len);
                    delimiter_ranges.push(range.end - delim_len..range.end);
                }
            }
        }
    }
    let ime_marked_range = input.ime_marked_range(&BlockImeCompositionOwner::BlockText);
    let marked_range = ime_marked_range.as_ref().or(input.marked_range.as_ref());
    let spellcheck_excluded_ranges: Vec<std::ops::Range<usize>> =
        if input.renders_as_standalone_image() {
            Vec::new()
        } else {
            input
                .spellcheck_excluded_ranges()
                .into_iter()
                .map(|range| input.ime_visible_range(&BlockImeCompositionOwner::BlockText, range))
                .filter(|range| !range.is_empty())
                .collect()
        };
    let spelling_ranges: Vec<std::ops::Range<usize>> = if input.renders_as_standalone_image() {
        Vec::new()
    } else {
        input
            .spelling_diagnostics
            .iter()
            .map(|diagnostic| {
                let mapped = input.ime_visible_range(
                    &BlockImeCompositionOwner::BlockText,
                    diagnostic.range.clone(),
                );
                mapped.start.min(display_text.len())..mapped.end.min(display_text.len())
            })
            .filter(|range| {
                range.start < range.end
                    && !spellcheck_excluded_ranges
                        .iter()
                        .any(|excluded| range.start < excluded.end && excluded.start < range.end)
            })
            .collect()
    };
    let mut boundaries = vec![0, display_text.len()];
    for (range, _) in &spans {
        boundaries.push(range.start);
        boundaries.push(range.end);
    }
    for range in &delimiter_ranges {
        boundaries.push(range.start);
        boundaries.push(range.end);
    }
    if let Some(marked_range) = marked_range {
        boundaries.push(marked_range.start);
        boundaries.push(marked_range.end);
    }
    for range in &spelling_ranges {
        boundaries.push(range.start);
        boundaries.push(range.end);
    }
    // IME composition and a sibling split view can briefly expose a stale
    // marked/style range while the shared UTF-8 text has already advanced.
    // GPUI requires every TextRun boundary to be a valid byte boundary; passing
    // a UTF-16-style or out-of-range offset reaches DirectWrite as an invalid
    // string slice and panics the whole window.
    boundaries.retain(|offset| display_text.is_char_boundary(*offset));
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut runs = Vec::new();
    let mut span_idx = 0usize;
    for boundary_pair in boundaries.windows(2) {
        let start = boundary_pair[0];
        let end = boundary_pair[1];
        if start >= end {
            continue;
        }

        // Spans are stored in ascending order and boundaries are sorted, so
        // we can advance a single index instead of re-scanning per boundary.
        while span_idx < spans.len() && spans[span_idx].0.end <= start {
            span_idx += 1;
        }
        let active_span = spans
            .get(span_idx)
            .filter(|(range, _)| range.start <= start && start < range.end)
            .map(|(_, span)| *span);

        let is_delimiter = delimiter_ranges
            .iter()
            .any(|range| start < range.end && range.start < end);
        let inline_style = active_span.map(|s| s.style).unwrap_or_default();
        let html_style = active_span.and_then(|s| s.html_style);
        let is_link = active_span.map(|s| s.link.is_some()).unwrap_or(false);
        let is_footnote = active_span.map(|s| s.footnote.is_some()).unwrap_or(false);
        let is_marked = marked_range
            .map(|range| start < range.end && range.start < end)
            .unwrap_or(false);
        let suppress_spellcheck = input.renders_as_standalone_image()
            || is_delimiter
            || inline_style.code
            || active_span.is_some_and(|s| {
                s.image.is_some()
                    || s.math.is_some()
                    || s.footnote.is_some()
                    || s.link.as_ref().is_some_and(|link| link.is_autolink)
            })
            || spellcheck_excluded_ranges
                .iter()
                .any(|range| start < range.end && range.start < end);
        let is_misspelled = !suppress_spellcheck
            && spelling_ranges
                .iter()
                .any(|range| start < range.end && range.start < end);

        let mut font = resolve_inline_run_font(
            &base_run.font,
            base_run.font.weight,
            inline_style,
            is_delimiter,
            show_inline_code_backgrounds && inline_style.code,
            resolved_code_font,
        );
        // Preserve existing invariant: don't downgrade a bold base run below BOLD.
        if !is_delimiter && inline_style.bold && base_run.font.weight > FontWeight::BOLD {
            font.weight = base_run.font.weight;
        }

        let mut run_color = if is_delimiter {
            colors.workbench.text_tertiary
        } else {
            resolve_inline_run_color(
                base_run.color,
                inline_style,
                html_style,
                is_link,
                is_footnote,
                show_inline_code_backgrounds,
                colors,
            )
        };
        let underline = if is_marked {
            Some(UnderlineStyle {
                color: Some(colors.workbench.accent),
                thickness: px(1.5),
                wavy: false,
            })
        } else if !is_delimiter && (inline_style.underline || is_link || is_footnote) {
            Some(UnderlineStyle {
                color: Some(run_color),
                thickness: underline_thickness,
                wavy: false,
            })
        } else if !is_delimiter && is_misspelled {
            Some(UnderlineStyle {
                color: Some(colors.workbench.danger),
                thickness: underline_thickness,
                wavy: true,
            })
        } else {
            None
        };
        // For completed task items in the Live/Preview render state, in addition to using
        // `task_checked_text` to soften the text color, a soft delete line is also drawn
        // simultaneously. Additionally, the foreground color of the linked/inline code is slightly
        // weakened, maintaining consistency with the visual style of the Feishu task list.
        let is_checked_task = show_inline_code_backgrounds
            && matches!(
                input.kind(),
                crate::blocks::BlockKind::TaskListItem { checked: true }
            );
        if is_checked_task && !is_delimiter && (is_link || is_footnote || inline_style.code) {
            run_color = run_color.opacity(0.72);
        }
        let strikethrough = (!is_delimiter && (inline_style.strikethrough || is_checked_task))
            .then_some(StrikethroughStyle {
                color: Some(if inline_style.strikethrough {
                    run_color
                } else {
                    colors.task_checked_text
                }),
                thickness: underline_thickness,
            });

        let mut background_color = if is_marked {
            Some(colors.workbench.accent.opacity(0.10))
        } else if !show_inline_code_backgrounds && inline_style.highlight {
            Some(colors.highlight_bg)
        } else {
            base_run.background_color
        };
        if let Some(style) = html_style
            && let Some(color) = style.background_color
        {
            background_color = Some(html_css_color_to_hsla(color, run_color));
        }

        runs.push(TextRun {
            len: end - start,
            font,
            color: run_color,
            background_color,
            underline,
            strikethrough,
        });
    }

    if runs.is_empty() {
        vec![base_run.clone()]
    } else {
        runs
    }
}

/// Construct a plain-text fallback `InlineSpan` for inline and read-only mixed layouts to fill gaps between spans.
pub(crate) fn plain_inline_span(
    range: std::ops::Range<usize>,
) -> crate::markdown::inline::InlineSpan {
    crate::markdown::inline::InlineSpan {
        range,
        style: crate::markdown::inline::InlineStyle::default(),
        html_style: None,
        link: None,
        footnote: None,
        math: None,
        image: None,
    }
}

/// Unify the foreground color for inline segments (Link/Footnote > Inline Code > Base Color, then add the HTML inline color).
pub(crate) fn resolve_inline_run_color(
    base_color: Hsla,
    style: crate::markdown::inline::InlineStyle,
    html_style: Option<crate::HtmlInlineStyle>,
    is_link: bool,
    is_footnote: bool,
    apply_code_color: bool,
    colors: &ThemeColors,
) -> Hsla {
    let mut color = if is_link || is_footnote {
        colors.text_link
    } else if apply_code_color && style.code {
        colors.inline_code_text
    } else {
        base_color
    };
    if let Some(html_color) = html_style.and_then(|s| s.color) {
        color = html_css_color_to_hsla(html_color, color);
    }
    color
}

/// Unify the font fallback for bold, italic, and inline code elements, to avoid semantic conflicts between edited and read-only states.
pub(crate) fn resolve_inline_run_font(
    base_font: &Font,
    base_weight: FontWeight,
    style: crate::markdown::inline::InlineStyle,
    is_delimiter: bool,
    apply_code_font: bool,
    code_font: &gmark_ui::text::ResolvedGpuiFont,
) -> Font {
    let mut font = base_font.clone();
    if !is_delimiter && style.bold && base_weight < FontWeight::BOLD {
        font.weight = FontWeight::BOLD;
    } else {
        font.weight = base_weight;
    }
    if !is_delimiter && style.italic {
        font.style = FontStyle::Italic;
    }
    if apply_code_font && style.code {
        if let Some(family) = code_font.family.clone() {
            font.family = family;
        }
        // It will only be overwritten when merging out the fallback chain. In the case of a single font, baseFont already comes from the user's or theme's font specifications.
        if code_font.fallbacks.is_some() {
            font.fallbacks = code_font.fallbacks.clone();
        }
    }
    font
}

/// Calculate the scaled font size for the upper/lower subscript and the vertical offset from the baseline `(display_font_size, script_offset)`.
pub(crate) fn inline_script_metrics(
    script: crate::markdown::inline::InlineScript,
    font_size: f32,
    script_scale: f32,
    script_offset: f32,
) -> (f32, f32) {
    use crate::markdown::inline::InlineScript;
    match script {
        InlineScript::Normal => (font_size, 0.0),
        InlineScript::Superscript => (
            (font_size * script_scale).max(6.0),
            -font_size * script_offset * 0.8,
        ),
        InlineScript::Subscript => (
            (font_size * script_scale).max(6.0),
            font_size * script_offset * 0.65,
        ),
    }
}

/// It retains the inheritance behavior of currentColor, ensuring that HTML styles remain consistent with the underlying text color.
pub(crate) fn html_css_color_to_hsla(
    color: crate::markdown::html::HtmlCssColor,
    current_color: Hsla,
) -> Hsla {
    match color {
        crate::markdown::html::HtmlCssColor::CurrentColor => current_color,
        crate::markdown::html::HtmlCssColor::Rgba(color) => Hsla::from(Rgba {
            r: color.red as f32 / 255.0,
            g: color.green as f32 / 255.0,
            b: color.blue as f32 / 255.0,
            a: color.alpha.clamp(0.0, 1.0),
        }),
    }
}

/// The syntax color shares the virtual source code coordinates with the underline generated by the input method preview editing.
pub(crate) fn build_code_text_runs(
    input: &Block,
    display_text: &SharedString,
    base_run: &TextRun,
    underline_thickness: Pixels,
    colors: &ThemeColors,
) -> Vec<TextRun> {
    build_code_text_runs_window(
        input,
        display_text,
        0,
        display_text.len(),
        base_run,
        underline_thickness,
        colors,
    )
}

/// Generate the run for the window text of the clip; the clip is still clipped according to the full source code coordinates, and then `window_start` is subtracted from it.
///
/// Slicing only affects the current layout range. Syntax highlighting, IME markers, and theme
/// colors remain consistent with the entire code block. The cursor is advanced along an ordered
/// highlighting stream, preventing linear scanning of all highlighted segments for each visible
/// slice.
pub(crate) fn build_code_text_runs_window(
    input: &Block,
    display_text: &SharedString,
    window_start: usize,
    window_end: usize,
    base_run: &TextRun,
    underline_thickness: Pixels,
    colors: &ThemeColors,
) -> Vec<TextRun> {
    let window_end = window_end.min(window_start.saturating_add(display_text.len()));
    let highlight_spans = input
        .code_highlight_result()
        .map(|result| {
            result
                .spans
                .iter()
                .map(|span| {
                    (
                        input.ime_visible_range(
                            &BlockImeCompositionOwner::BlockText,
                            span.range.clone(),
                        ),
                        span,
                    )
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut boundaries = vec![0, display_text.len()];
    let push_clipped = |range: &std::ops::Range<usize>, boundaries: &mut Vec<usize>| {
        if range.end <= window_start || range.start >= window_end {
            return;
        }
        let start = range.start.max(window_start).saturating_sub(window_start);
        let end = range.end.min(window_end).saturating_sub(window_start);
        if start < end {
            boundaries.push(start.min(display_text.len()));
            boundaries.push(end.min(display_text.len()));
        }
    };
    for (range, _) in &highlight_spans {
        push_clipped(range, &mut boundaries);
    }
    let ime_marked_range = input.ime_marked_range(&BlockImeCompositionOwner::BlockText);
    let marked_range = ime_marked_range.as_ref().or(input.marked_range.as_ref());
    if let Some(marked_range) = marked_range {
        push_clipped(marked_range, &mut boundaries);
    }
    boundaries.retain(|offset| display_text.is_char_boundary(*offset));
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut runs = Vec::new();
    let mut span_idx = 0usize;
    for boundary_pair in boundaries.windows(2) {
        let start = boundary_pair[0];
        let end = boundary_pair[1];
        if start >= end {
            continue;
        }
        let absolute_start = window_start.saturating_add(start);
        let absolute_end = window_start.saturating_add(end);
        let is_marked = marked_range
            .map(|range| absolute_start < range.end && range.start < absolute_end)
            .unwrap_or(false);
        while span_idx < highlight_spans.len() && highlight_spans[span_idx].0.end <= absolute_start
        {
            span_idx += 1;
        }
        let run_color = highlight_spans
            .get(span_idx)
            .filter(|(range, _)| range.start <= absolute_start && absolute_start < range.end)
            .map(|(_, span)| *span)
            .map(|span| code_highlight_color(colors, span.class))
            .unwrap_or(base_run.color);

        let _ = underline_thickness;
        runs.push(TextRun {
            len: end - start,
            font: base_run.font.clone(),
            color: run_color,
            background_color: if is_marked {
                Some(colors.workbench.accent.opacity(0.10))
            } else {
                base_run.background_color
            },
            underline: is_marked.then_some(UnderlineStyle {
                color: Some(colors.workbench.accent),
                thickness: px(1.5),
                wavy: false,
            }),
            strikethrough: None,
        });
    }

    if runs.is_empty() {
        vec![base_run.clone()]
    } else {
        runs
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/blocks/element/text_styles.rs"]
mod tests;
