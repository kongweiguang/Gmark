// @author kongweiguang

use super::*;

/// 输入法候选范围与布局共用虚拟文本坐标，避免样式边界错位。
///
/// 行内代码与语义高亮在渲染态由 `BlockTextElement` 统一绘制圆角胶囊背景，
/// 此处不再给 `TextRun.background_color` 叠加尖角矩形，避免半透明色双重加深或露边；
/// Obsidian 风格局部展开的定界符（`**` / `*` / `~~` / `==` / `` ` `` / `[...](...)` / `$`）
/// 使用柔和的 `workbench.text_tertiary` 弱化显示，避免喧宾夺主。
pub(crate) fn build_text_runs(
    input: &Block,
    display_text: &SharedString,
    base_run: &TextRun,
    underline_thickness: Pixels,
    colors: &ThemeColors,
    code_font_family: Option<&str>,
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

    let resolved_code_font: SharedString = code_font_family
        .map(str::trim)
        .filter(|family| !family.is_empty())
        .map(|family| SharedString::from(family.to_owned()))
        .unwrap_or_else(|| {
            SharedString::from(gmark_ui::text::source_layout::source_monospace_font_family())
        });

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

        let mut font = base_run.font.clone();
        if !is_delimiter && inline_style.bold && font.weight < FontWeight::BOLD {
            font.weight = FontWeight::BOLD;
        }
        if !is_delimiter && inline_style.italic {
            font.style = FontStyle::Italic;
        }
        if show_inline_code_backgrounds && inline_style.code {
            font.family = resolved_code_font.clone();
        }

        let mut run_color = if is_delimiter {
            colors.workbench.text_tertiary
        } else if is_link || is_footnote {
            colors.text_link
        } else if show_inline_code_backgrounds && inline_style.code {
            colors.inline_code_text
        } else {
            base_run.color
        };
        if !is_delimiter
            && let Some(style) = html_style
            && let Some(color) = style.color
        {
            run_color = html_css_color_to_hsla(color, run_color);
        }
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
        // 已完成任务项在 Live/Preview 渲染态除使用 `task_checked_text` 柔化字色外，
        // 同步绘制柔和删除线并略微弱化链接/行内代码前景色，与飞书任务列表视觉一致。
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

/// 保留 currentColor 的继承语义，避免 HTML 样式脱离基础文字颜色。
fn html_css_color_to_hsla(color: HtmlCssColor, current_color: Hsla) -> Hsla {
    match color {
        HtmlCssColor::CurrentColor => current_color,
        HtmlCssColor::Rgba(color) => Hsla::from(Rgba {
            r: color.red as f32 / 255.0,
            g: color.green as f32 / 255.0,
            b: color.blue as f32 / 255.0,
            a: color.alpha.clamp(0.0, 1.0),
        }),
    }
}

/// 语法颜色与输入法预编辑下划线共用虚拟源码坐标。
pub(crate) fn build_code_text_runs(
    input: &Block,
    display_text: &SharedString,
    base_run: &TextRun,
    underline_thickness: Pixels,
    colors: &ThemeColors,
) -> Vec<TextRun> {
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
    for (range, _) in &highlight_spans {
        boundaries.push(range.start);
        boundaries.push(range.end);
    }
    let ime_marked_range = input.ime_marked_range(&BlockImeCompositionOwner::BlockText);
    let marked_range = ime_marked_range.as_ref().or(input.marked_range.as_ref());
    if let Some(marked_range) = marked_range {
        boundaries.push(marked_range.start);
        boundaries.push(marked_range.end);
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

        let is_marked = marked_range
            .map(|range| start < range.end && range.start < end)
            .unwrap_or(false);
        while span_idx < highlight_spans.len() && highlight_spans[span_idx].0.end <= start {
            span_idx += 1;
        }
        let run_color = highlight_spans
            .get(span_idx)
            .filter(|(range, _)| range.start <= start && start < range.end)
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
mod tests {
    use std::ops::Range;

    use super::build_text_runs;
    use crate::blocks::{Block, BlockKind, BlockRecord};
    use crate::markdown::inline::InlineTextTree;
    use gmark_application::SpellingDiagnostic;
    use gmark_ui::theme::Theme;
    use gpui::{AppContext, TestAppContext, TextRun, px};

    fn run_wavy_ranges(runs: &[TextRun]) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        let mut cursor = 0usize;
        for run in runs {
            let next = cursor + run.len;
            if run.underline.is_some_and(|style| style.wavy) {
                ranges.push(cursor..next);
            }
            cursor = next;
        }
        ranges
    }

    #[gpui::test]
    async fn build_text_runs_suppresses_spellcheck_wavy_underlines_on_syntax_spans(
        cx: &mut TestAppContext,
    ) {
        let block = cx.update(|cx| {
            cx.new(|cx| {
                let mut block = Block::with_record(
                    cx,
                    BlockRecord::new(
                        BlockKind::Paragraph,
                        InlineTextTree::from_markdown(
                            "Plain `codeword` ![img](./bad_path.svg) $mathword$ https://example.com/badslug [^badfn] endword",
                        ),
                    ),
                );
                let display = block.display_text().to_owned();
                let mut diagnostics = Vec::new();
                for needle in [
                    "codeword",
                    "bad_path",
                    "mathword",
                    "badslug",
                    "badfn",
                    "endword",
                ] {
                    let start = display.find(needle).expect("needle present in display text");
                    diagnostics.push(SpellingDiagnostic {
                        range: start..start + needle.len(),
                        original: needle.to_owned(),
                        message: "misspelled".to_owned(),
                        replacements: vec!["fixed".to_owned()],
                    });
                }
                block.spelling_diagnostics = diagnostics.into();
                block
            })
        });

        cx.read(|cx| {
            let block = block.read(cx);
            let display = block.display_text_with_ime();
            let theme = Theme::default_theme();
            let base_run = TextRun {
                len: display.len(),
                font: gpui::font("Inter"),
                color: theme.colors.workbench.text_primary,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = build_text_runs(
                block,
                &display,
                &base_run,
                px(1.0),
                &theme.colors,
                None,
                true,
            );
            let wavy = run_wavy_ranges(&runs);
            let end_start = display.find("endword").expect("endword present");
            assert_eq!(
                wavy,
                vec![end_start..end_start + "endword".len()],
                "only plain text word should receive wavy spellcheck underline, got: {:?}",
                wavy.iter()
                    .map(|r| &display[r.clone()])
                    .collect::<Vec<_>>()
            );
        });
    }
}
