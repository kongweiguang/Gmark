// @author kongweiguang

//! LaTeX and Mermaid source projections for browser-based document export.

use anyhow::anyhow;
use gmark_markdown::escape_html;

use crate::inline_events::ExportSlots;
use crate::markup::{data_uri_for_bytes, is_closing_fence};
use crate::{ExportCancellation, ExportColor, ExportTheme};

pub(crate) const INLINE_MATH_SCALE: f32 = 1.12;

/// Self-contained LaTeX SVG output paired with baseline layout metrics for inline alignment.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedMathSvg {
    /// Rendered SVG markup with embedded glyph paths and `#rrggbb` foreground color.
    pub svg: String,
    /// Layout width in em units from `ratex_layout`.
    pub width_em: f64,
    /// Layout ascent above the baseline in em units.
    pub height_em: f64,
    /// Layout descent below the baseline in em units.
    pub depth_em: f64,
    /// Total rendered SVG viewBox height in em units, including top and bottom padding.
    pub total_height_em: f64,
    /// Distance from the bottom of the rendered SVG viewBox to the math baseline in em units (`depth + padding`).
    pub baseline_em: f64,
    /// Fraction of total SVG height (including padding) lying below the math baseline (`0.0..=1.0`).
    pub depth_ratio: f32,
}

/// Renders a LaTeX expression into a self-contained SVG using a `#rrggbb` hex foreground color
/// (compatible with Typst / `usvg` SVG rendering) alongside baseline depth metrics.
pub fn render_latex_svg_hex(
    source: &str,
    color: ExportColor,
    font_size: f32,
) -> anyhow::Result<RenderedMathSvg> {
    render_latex_svg_with_color(source, &color.hex(), font_size)
}

/// Render one display-math fragment into controlled HTML; emit an escaped error block when parsing succeeds but rendering fails.
pub(crate) fn render_display_math_region_html(raw: &str, theme: &ExportTheme) -> Option<String> {
    let source = parse_display_math_source(raw)?;
    match render_latex_to_svg(&source, theme, theme.typography.text_size) {
        Ok(svg) => Some(format!("<div class=\"vlt-math\">{svg}</div>")),
        Err(_) => Some(format!(
            "<pre class=\"vlt-math-error\">{}</pre>",
            escape_html(raw)
        )),
    }
}

/// Render one Mermaid fenced block into an embedded SVG image block; emit an escaped error block when rendering fails.
pub(crate) fn render_mermaid_fence_html(raw: &str, theme: &ExportTheme) -> Option<String> {
    let source = parse_mermaid_fence_source(raw)?;
    match render_mermaid_to_svg(&source, theme) {
        Ok(svg) => {
            let data_uri = data_uri_for_bytes("image/svg+xml", svg.as_bytes());
            Some(format!(
                "<div class=\"vlt-mermaid\"><img alt=\"Mermaid diagram\" src=\"{data_uri}\"></div>"
            ))
        }
        Err(_) => Some(format!(
            "<pre class=\"vlt-mermaid-error\">{}</pre>",
            escape_html(raw)
        )),
    }
}

/// Replace inline math with slot placeholders during the single pre-scan pass, keeping original formula text for heading/TOC extraction.
pub(crate) fn rewrite_inline_math_line_with_slots<'a>(
    line: &'a str,
    theme: &ExportTheme,
    cancelled: &dyn ExportCancellation,
    slots: &mut ExportSlots,
) -> anyhow::Result<std::borrow::Cow<'a, str>> {
    // Fast path: lines without `$` or `\(` cannot contain inline math.
    if !line.contains('$') && !line.contains("\\(") {
        return Ok(std::borrow::Cow::Borrowed(line));
    }
    let mut output: Option<String> = None;
    let mut copied_until = 0usize;
    let mut index = 0usize;
    while index < line.len() {
        if line.as_bytes()[index] == b'`' {
            let length = line[index..]
                .bytes()
                .take_while(|byte| *byte == b'`')
                .count();
            if let Some(close) = find_backtick_run(line, index + length, length) {
                index = close + length;
                continue;
            }
        }
        if let Some((end, body)) =
            locate_inline_dollar_math(line, index).or_else(|| locate_inline_paren_math(line, index))
        {
            if cancelled.is_cancelled() {
                return Err(anyhow!("export cancelled"));
            }
            let buf = output.get_or_insert_with(|| String::with_capacity(line.len() + 32));
            buf.push_str(&line[copied_until..index]);
            match render_latex_to_svg(&body, theme, theme.typography.text_size * INLINE_MATH_SCALE)
            {
                Ok(svg) => {
                    let marker = slots.push_inline(
                        format!("<span class=\"vlt-inline-math\">{svg}</span>"),
                        line[index..end].to_owned(),
                    );
                    buf.push_str(&marker);
                }
                Err(_) => buf.push_str(&escape_html(&line[index..end])),
            }
            copied_until = end;
            index = end;
            continue;
        }
        let Some(character) = line[index..].chars().next() else {
            break;
        };
        index += character.len_utf8();
    }
    Ok(match output {
        Some(mut buf) => {
            buf.push_str(&line[copied_until..]);
            std::borrow::Cow::Owned(buf)
        }
        None => std::borrow::Cow::Borrowed(line),
    })
}

fn render_latex_to_svg(
    source: &str,
    theme: &ExportTheme,
    font_size: f32,
) -> anyhow::Result<String> {
    render_latex_svg_with_color(
        source,
        &crate::theme::color_css(theme.colors.text),
        font_size,
    )
    .map(|rendered| rendered.svg)
}

fn render_latex_svg_with_color(
    source: &str,
    color: &str,
    font_size: f32,
) -> anyhow::Result<RenderedMathSvg> {
    let parsed = ratex_parser::parse(source).map_err(|error| anyhow!("{error}"))?;
    let layout = ratex_layout::layout(&parsed, &ratex_layout::LayoutOptions::default());
    let display_list = ratex_layout::to_display_list(&layout);
    let font_size_f64 = f64::from(font_size.max(1.0));
    let padding = f64::from((font_size * 0.35).max(4.0));
    let mut svg = ratex_svg::render_to_svg(
        &display_list,
        &ratex_svg::SvgOptions {
            font_size: font_size_f64,
            padding,
            embed_glyphs: true,
            ..ratex_svg::SvgOptions::default()
        },
    );
    svg = svg
        .replace("rgba(0,0,0,1)", color)
        .replace("rgba(0, 0, 0, 1)", color)
        .replace("rgb(0,0,0)", color)
        .replace("rgb(0, 0, 0)", color);
    let height_em = layout.height.max(0.0);
    let depth_em = layout.depth.max(0.0);
    let total_height = (height_em + depth_em) * font_size_f64 + 2.0 * padding;
    let depth_px = depth_em * font_size_f64 + padding;
    let total_height_em = total_height / font_size_f64;
    let baseline_em = depth_px / font_size_f64;
    let depth_ratio = if total_height > f64::EPSILON {
        (depth_px / total_height).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    Ok(RenderedMathSvg {
        svg,
        width_em: layout.width.max(0.0),
        height_em,
        depth_em,
        total_height_em,
        baseline_em,
        depth_ratio,
    })
}

pub(crate) fn is_root_display_math_start(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("$$") && line.len() - trimmed.len() <= 3
}

pub(crate) fn collect_display_math_region(lines: &[&str], start: usize) -> usize {
    let opener = lines[start].trim_start().trim_end();
    if opener != "$$" && opener[2..].contains("$$") {
        return start + 1;
    }
    let mut index = start + 1;
    while index < lines.len() {
        if lines[index].trim() == "$$" {
            return index + 1;
        }
        if lines[index].trim().is_empty() {
            return index;
        }
        index += 1;
    }
    lines.len()
}

fn parse_display_math_source(raw: &str) -> Option<String> {
    let raw = raw.trim_matches('\n');
    let lines = raw.split('\n').collect::<Vec<_>>();
    if lines.len() == 1 {
        let line = strip_indent(lines[0])?.trim_end();
        let source = line.strip_prefix("$$")?;
        return source
            .find("$$")
            .map(|close| source[..close].trim().to_owned());
    }
    (lines.len() >= 2 && strip_indent(lines[0])?.trim_end() == "$$" && lines.last()?.trim() == "$$")
        .then(|| lines[1..lines.len() - 1].join("\n"))
}

#[derive(Clone, Copy)]
pub(crate) struct MermaidFence {
    pub(crate) marker: char,
    pub(crate) length: usize,
}

pub(crate) fn parse_mermaid_fence_start(line: &str) -> Option<MermaidFence> {
    let trimmed = strip_indent(line)?.trim_end();
    let marker = trimmed.chars().next()?;
    if !matches!(marker, '`' | '~') {
        return None;
    }
    let length = trimmed
        .chars()
        .take_while(|character| *character == marker)
        .count();
    let info = trimmed[marker.len_utf8() * length..].trim();
    (length >= 3
        && !(marker == '`' && info.contains('`'))
        && info.split_whitespace().next().is_some_and(|kind| {
            kind.eq_ignore_ascii_case("mermaid") || kind.eq_ignore_ascii_case("mmd")
        }))
    .then_some(MermaidFence { marker, length })
}

fn parse_mermaid_fence_source(raw: &str) -> Option<String> {
    let raw = raw.trim_matches('\n');
    let lines = raw.split('\n').collect::<Vec<_>>();
    let fence = parse_mermaid_fence_start(lines.first()?)?;
    is_closing_fence(lines.last()?, fence.marker, fence.length)
        .then(|| lines[1..lines.len() - 1].join("\n"))
}

/// Share the unified Mermaid rendering pipeline with the editor so HTML/PDF/PNG exports match the in-editor visuals exactly.
fn render_mermaid_to_svg(source: &str, theme: &ExportTheme) -> anyhow::Result<String> {
    let palette = crate::mermaid::MermaidPalette::from_export_theme(theme);
    crate::mermaid::render_mermaid_svg(source, palette)
}

/// Reuse the unified Mermaid syntax-recognition entry point, skipping leading YAML frontmatter and comment lines.
#[cfg(test)]
fn looks_like_mermaid(source: &str) -> bool {
    crate::mermaid::looks_like_supported_mermaid(source)
}

fn strip_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    (indent <= 3).then_some(&line[indent..])
}

fn find_backtick_run(line: &str, mut index: usize, length: usize) -> Option<usize> {
    let bytes = line.as_bytes();
    while index + length <= bytes.len() {
        if bytes[index] == b'`' && bytes[index..index + length].iter().all(|&b| b == b'`') {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn locate_inline_dollar_math(line: &str, index: usize) -> Option<(usize, String)> {
    if !line[index..].starts_with('$') || line[index..].starts_with("$$") || is_escaped(line, index)
    {
        return None;
    }
    let mut cursor = index + 1;
    while cursor < line.len() {
        if line[cursor..].starts_with('$')
            && !line[cursor..].starts_with("$$")
            && !is_escaped(line, cursor)
        {
            let body = &line[index + 1..cursor];
            return (valid_math_body(body) && !looks_like_currency(line, index, cursor, body))
                .then(|| (cursor + 1, body.to_owned()));
        }
        cursor += line[cursor..].chars().next()?.len_utf8();
    }
    None
}

fn locate_inline_paren_math(line: &str, index: usize) -> Option<(usize, String)> {
    if !line[index..].starts_with("\\(") {
        return None;
    }
    let mut cursor = index + 2;
    while cursor + 1 < line.len() {
        if line[cursor..].starts_with("\\)") {
            let body = &line[index + 2..cursor];
            return valid_math_body(body).then(|| (cursor + 2, body.to_owned()));
        }
        cursor += line[cursor..].chars().next()?.len_utf8();
    }
    None
}

fn valid_math_body(body: &str) -> bool {
    !body.is_empty() && !body.contains(['\n', '\r']) && body.trim() == body
}

fn looks_like_currency(line: &str, open: usize, close: usize, body: &str) -> bool {
    (open > 0 && line.as_bytes()[open - 1].is_ascii_digit())
        || (close + 1 < line.len() && line.as_bytes()[close + 1].is_ascii_digit())
        || (body
            .chars()
            .all(|character| character.is_ascii_digit() || matches!(character, '.' | ',' | '_'))
            && body.chars().any(|character| character.is_ascii_digit())
            && body.len() > 1)
}

fn is_escaped(line: &str, index: usize) -> bool {
    let mut slash_count = 0;
    let mut cursor = index;
    while cursor > 0 && line.as_bytes()[cursor - 1] == b'\\' {
        slash_count += 1;
        cursor -= 1;
    }
    slash_count % 2 == 1
}

#[cfg(test)]
#[path = "../tests/unit/math.rs"]
mod tests;
