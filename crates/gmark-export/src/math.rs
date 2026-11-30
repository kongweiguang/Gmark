// @author kongweiguang

//! LaTeX and Mermaid source projections for browser-based document export.

use anyhow::anyhow;
use gmark_markdown::escape_html;

use crate::ExportTheme;
use crate::markup::{data_uri_for_bytes, is_closing_fence, opening_fence};

const INLINE_MATH_SCALE: f32 = 1.12;

pub(crate) fn rewrite_display_math_blocks(markdown: &str, theme: &ExportTheme) -> String {
    let lines = markdown.split('\n').collect::<Vec<_>>();
    let mut rewritten = Vec::with_capacity(lines.len());
    let mut index = 0;
    let mut active_fence = None;
    while index < lines.len() {
        let line = lines[index];
        if let Some((marker, length)) = active_fence {
            rewritten.push(line.to_owned());
            if is_closing_fence(line, marker, length) {
                active_fence = None;
            }
            index += 1;
            continue;
        }
        if let Some(fence) = opening_fence(line) {
            active_fence = Some(fence);
            rewritten.push(line.to_owned());
            index += 1;
            continue;
        }
        if !is_root_display_math_start(line) {
            rewritten.push(line.to_owned());
            index += 1;
            continue;
        }
        let end = collect_display_math_region(&lines, index);
        let raw = lines[index..end].join("\n");
        match parse_display_math_source(&raw)
            .and_then(|source| render_latex_to_svg(&source, theme, theme.typography.text_size).ok())
        {
            Some(svg) => rewritten.push(format!("<div class=\"vlt-math\">{svg}</div>")),
            None if parse_display_math_source(&raw).is_some() => rewritten.push(format!(
                "<pre class=\"vlt-math-error\">{}</pre>",
                escape_html(&raw)
            )),
            None => rewritten.push(raw),
        }
        index = end;
    }
    rewritten.join("\n")
}

pub(crate) fn rewrite_mermaid_blocks(markdown: &str, theme: &ExportTheme) -> String {
    let lines = markdown.split('\n').collect::<Vec<_>>();
    let mut rewritten = Vec::with_capacity(lines.len());
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let Some(fence) = parse_mermaid_fence_start(line) else {
            rewritten.push(line.to_owned());
            index += 1;
            continue;
        };
        let mut end = index + 1;
        while end < lines.len() && !is_mermaid_closing_fence(lines[end], fence) {
            end += 1;
        }
        if end >= lines.len() {
            rewritten.push(line.to_owned());
            index += 1;
            continue;
        }
        let raw = lines[index..=end].join("\n");
        match parse_mermaid_fence_source(&raw)
            .and_then(|source| render_mermaid_to_svg(&source, theme).ok())
        {
            Some(svg) => {
                let source = data_uri_for_bytes("image/svg+xml", svg.as_bytes());
                rewritten.push(format!(
                    "<div class=\"vlt-mermaid\"><img alt=\"Mermaid diagram\" src=\"{source}\"></div>"
                ));
            }
            None if parse_mermaid_fence_source(&raw).is_some() => rewritten.push(format!(
                "<pre class=\"vlt-mermaid-error\">{}</pre>",
                escape_html(&raw)
            )),
            None => rewritten.push(raw),
        }
        index = end + 1;
    }
    rewritten.join("\n")
}

pub(crate) fn rewrite_inline_math(markdown: &str, theme: &ExportTheme) -> String {
    let mut rewritten = Vec::with_capacity(markdown.lines().count());
    let mut active_fence = None;
    for line in markdown.split('\n') {
        if let Some((marker, length)) = active_fence {
            rewritten.push(line.to_owned());
            if is_closing_fence(line, marker, length) {
                active_fence = None;
            }
            continue;
        }
        if let Some(fence) = opening_fence(line) {
            active_fence = Some(fence);
            rewritten.push(line.to_owned());
            continue;
        }
        rewritten.push(rewrite_inline_math_line(line, theme));
    }
    rewritten.join("\n")
}

fn rewrite_inline_math_line(line: &str, theme: &ExportTheme) -> String {
    let mut output = String::with_capacity(line.len());
    let mut index = 0;
    while index < line.len() {
        if line[index..].starts_with('`') {
            let length = line[index..]
                .bytes()
                .take_while(|byte| *byte == b'`')
                .count();
            if let Some(close) = find_backtick_run(line, index + length, length) {
                output.push_str(&line[index..close + length]);
                index = close + length;
                continue;
            }
        }
        if let Some((end, body)) =
            locate_inline_dollar_math(line, index).or_else(|| locate_inline_paren_math(line, index))
        {
            match render_latex_to_svg(&body, theme, theme.typography.text_size * INLINE_MATH_SCALE)
            {
                Ok(svg) => {
                    output.push_str(&format!("<span class=\"vlt-inline-math\">{svg}</span>"))
                }
                Err(_) => output.push_str(&escape_html(&line[index..end])),
            }
            index = end;
            continue;
        }
        if let Some((end, body, tag)) = locate_inline_script(line, index) {
            output.push_str(&format!("<{tag}>{}</{tag}>", escape_html(&body)));
            index = end;
            continue;
        }
        let Some(character) = line[index..].chars().next() else {
            break;
        };
        output.push(character);
        index += character.len_utf8();
    }
    output
}

fn render_latex_to_svg(
    source: &str,
    theme: &ExportTheme,
    font_size: f32,
) -> anyhow::Result<String> {
    let parsed = ratex_parser::parse(source).map_err(|error| anyhow!("{error}"))?;
    let layout = ratex_layout::layout(&parsed, &ratex_layout::LayoutOptions::default());
    let display_list = ratex_layout::to_display_list(&layout);
    let mut svg = ratex_svg::render_to_svg(
        &display_list,
        &ratex_svg::SvgOptions {
            font_size: f64::from(font_size.max(1.0)),
            padding: f64::from((font_size * 0.35).max(4.0)),
            embed_glyphs: true,
            ..ratex_svg::SvgOptions::default()
        },
    );
    let color = theme.colors.text.css();
    svg = svg
        .replace("rgba(0,0,0,1)", &color)
        .replace("rgba(0, 0, 0, 1)", &color);
    Ok(svg)
}

fn is_root_display_math_start(line: &str) -> bool {
    let trimmed = line.trim_start();
    trimmed.starts_with("$$") && line.len() - trimmed.len() <= 3
}

fn collect_display_math_region(lines: &[&str], start: usize) -> usize {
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
struct MermaidFence {
    marker: char,
    length: usize,
}

fn parse_mermaid_fence_start(line: &str) -> Option<MermaidFence> {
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

fn is_mermaid_closing_fence(line: &str, fence: MermaidFence) -> bool {
    let Some(trimmed) = strip_indent(line).map(str::trim_end) else {
        return false;
    };
    let length = trimmed
        .chars()
        .take_while(|character| *character == fence.marker)
        .count();
    length >= fence.length
        && trimmed[fence.marker.len_utf8() * length..]
            .trim()
            .is_empty()
}

fn parse_mermaid_fence_source(raw: &str) -> Option<String> {
    let raw = raw.trim_matches('\n');
    let lines = raw.split('\n').collect::<Vec<_>>();
    let fence = parse_mermaid_fence_start(lines.first()?)?;
    is_mermaid_closing_fence(lines.last()?, fence).then(|| lines[1..lines.len() - 1].join("\n"))
}

/// 从导出主题派生 Mermaid 调色板，使导出的 HTML/PDF 图表与编辑器内视觉保持一致。
fn build_export_mermaid_theme(theme: &ExportTheme) -> mermaid_rs_renderer::Theme {
    let is_dark = theme.color_scheme == crate::ExportColorScheme::Dark;
    let c = &theme.colors;
    let mut out = if is_dark {
        mermaid_rs_renderer::Theme::dark()
    } else {
        mermaid_rs_renderer::Theme::modern()
    };

    let to_rgb = |col: crate::ExportColor| -> u32 {
        (u32::from(col.red) << 16) | (u32::from(col.green) << 8) | u32::from(col.blue)
    };
    let blend = |fg: u32, bg: u32, alpha: f32| -> u32 {
        let a = alpha.clamp(0.0, 1.0);
        let mix = |fc: u32, bc: u32| -> u32 {
            (fc as f32 * a + bc as f32 * (1.0 - a))
                .round()
                .clamp(0.0, 255.0) as u32
        };
        (mix((fg >> 16) & 0xff, (bg >> 16) & 0xff) << 16)
            | (mix((fg >> 8) & 0xff, (bg >> 8) & 0xff) << 8)
            | mix(fg & 0xff, bg & 0xff)
    };
    let hex = |rgb: u32| format!("#{:06x}", rgb & 0x00ff_ffff);

    let bg = to_rgb(c.background);
    let surface = to_rgb(c.code_background);
    let node_fill = if is_dark {
        blend(0xffffff, bg, 0.06)
    } else {
        blend(0xffffff, surface, 0.72)
    };
    let text = to_rgb(c.text);
    let muted = to_rgb(c.quote_text);
    let border = to_rgb(c.border);
    let accent = to_rgb(c.link);
    let note = to_rgb(c.callout_note_border);
    let tip = to_rgb(c.callout_tip_border);
    let important = to_rgb(c.callout_important_border);
    let warning = to_rgb(c.callout_warning_border);
    let caution = to_rgb(c.callout_caution_border);

    let node_border = blend(accent, border, if is_dark { 0.45 } else { 0.38 });
    let line = blend(muted, border, 0.35);
    let secondary = blend(note, node_fill, if is_dark { 0.16 } else { 0.08 });
    let tertiary = blend(important, node_fill, if is_dark { 0.16 } else { 0.08 });
    let cluster_bg = blend(surface, bg, 0.55);
    let note_fill = blend(warning, bg, if is_dark { 0.18 } else { 0.12 });
    let note_border = blend(warning, border, 0.65);

    out.font_family = "Inter, ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", \"PingFang SC\", \"Microsoft YaHei\", \"DejaVu Sans\", sans-serif".to_string();
    out.font_size = 14.0;
    out.background = hex(bg);
    out.primary_color = hex(node_fill);
    out.primary_text_color = hex(text);
    out.primary_border_color = hex(node_border);
    out.line_color = hex(line);
    out.secondary_color = hex(secondary);
    out.tertiary_color = hex(tertiary);
    out.edge_label_background = hex(bg);
    out.cluster_background = hex(cluster_bg);
    out.cluster_border = hex(border);
    out.text_color = hex(text);
    out.sequence_actor_fill = hex(node_fill);
    out.sequence_actor_border = hex(node_border);
    out.sequence_actor_line = hex(line);
    out.sequence_note_fill = hex(note_fill);
    out.sequence_note_border = hex(note_border);
    out.sequence_activation_fill = hex(secondary);
    out.sequence_activation_border = hex(node_border);

    let series = [note, tip, important, warning, caution, accent];
    let p_mix = if is_dark { 0.86 } else { 0.78 };
    let s_mix = if is_dark { 0.68 } else { 0.58 };
    out.pie_colors = [
        blend(series[0], bg, p_mix),
        blend(series[1], bg, p_mix),
        blend(series[2], bg, p_mix),
        blend(series[3], bg, p_mix),
        blend(series[4], bg, p_mix),
        blend(series[5], bg, p_mix),
        blend(series[0], bg, s_mix),
        blend(series[1], bg, s_mix),
        blend(series[2], bg, s_mix),
        blend(series[3], bg, s_mix),
        blend(series[4], bg, s_mix),
        blend(series[5], bg, s_mix),
    ]
    .map(hex);
    out.pie_title_text_color = hex(text);
    out.pie_legend_text_color = hex(text);
    out.pie_section_text_color = if is_dark {
        "#14171a".to_string()
    } else {
        hex(text)
    };
    out.pie_stroke_color = hex(bg);
    out.pie_stroke_width = 1.6;
    out.pie_outer_stroke_color = hex(border);
    out.pie_outer_stroke_width = 1.4;
    out.pie_opacity = 0.88;
    out
}

fn render_mermaid_to_svg(source: &str, theme: &ExportTheme) -> anyhow::Result<String> {
    if !looks_like_mermaid(source) {
        return Err(anyhow!("unsupported Mermaid diagram"));
    }
    let mut options = mermaid_rs_renderer::RenderOptions::modern();
    options.theme = build_export_mermaid_theme(theme);
    let parsed =
        mermaid_rs_renderer::parse_mermaid_strict(source).map_err(|error| anyhow!("{error}"))?;
    let layout =
        mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
    let svg = mermaid_rs_renderer::render_svg(&layout, &options.theme, &options.layout);
    (!svg.contains("class=\"error-text\"") && !svg.contains("Syntax error in text"))
        .then_some(svg)
        .ok_or_else(|| anyhow!("Mermaid syntax error"))
}

/// 与编辑器侧对齐：跳过前置 YAML frontmatter 与注释行，识别全部受支持的 Mermaid 图表类型。
fn looks_like_mermaid(source: &str) -> bool {
    let mut in_frontmatter = false;
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed == "---" {
            in_frontmatter = !in_frontmatter;
            continue;
        }
        if in_frontmatter || trimmed.starts_with("%%") {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        return [
            "sequencediagram",
            "classdiagram",
            "statediagram",
            "erdiagram",
            "pie",
            "mindmap",
            "journey",
            "timeline",
            "gantt",
            "requirementdiagram",
            "gitgraph",
            "c4",
            "sankey",
            "quadrantchart",
            "zenuml",
            "block",
            "packet",
            "kanban",
            "architecture",
            "radar",
            "treemap",
            "xychart",
            "flowchart",
            "graph",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix));
    }
    false
}

fn strip_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    (indent <= 3).then_some(&line[indent..])
}

fn find_backtick_run(line: &str, mut index: usize, length: usize) -> Option<usize> {
    while index < line.len() {
        if line[index..].starts_with(&"`".repeat(length)) {
            return Some(index);
        }
        index += line[index..].chars().next()?.len_utf8();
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

fn locate_inline_script(line: &str, index: usize) -> Option<(usize, String, &'static str)> {
    if is_escaped(line, index) {
        return None;
    }
    if line[index..].starts_with('^') {
        locate_script_close(line, index, '^').map(|(end, body)| (end, body, "sup"))
    } else if is_single_tilde(line, index) {
        locate_script_close(line, index, '~').map(|(end, body)| (end, body, "sub"))
    } else {
        None
    }
}

fn locate_script_close(line: &str, index: usize, marker: char) -> Option<(usize, String)> {
    if !line
        .get(..index)?
        .chars()
        .next_back()?
        .is_ascii_alphanumeric()
    {
        return None;
    }
    let start = index + marker.len_utf8();
    if !line[start..].chars().next()?.is_ascii_alphanumeric() {
        return None;
    }
    let mut cursor = start;
    while cursor < line.len() {
        if line[cursor..].starts_with(marker)
            && !is_escaped(line, cursor)
            && (marker != '~' || is_single_tilde(line, cursor))
        {
            let body = &line[start..cursor];
            return body
                .chars()
                .all(char::is_alphanumeric)
                .then(|| (cursor + marker.len_utf8(), body.to_owned()));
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

fn is_single_tilde(line: &str, index: usize) -> bool {
    line[index..].starts_with('~')
        && line
            .get(..index)
            .and_then(|value| value.chars().next_back())
            != Some('~')
        && !line[index + 1..].starts_with('~')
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
mod tests {
    use super::*;

    #[test]
    fn export_mermaid_accepts_frontmatter_and_injects_theme_colors() {
        let mut theme = ExportTheme::default();
        theme.color_scheme = crate::ExportColorScheme::Dark;
        theme.colors.background = crate::ExportColor {
            red: 0x1e,
            green: 0x20,
            blue: 0x26,
            alpha: 1.0,
        };
        theme.colors.text = crate::ExportColor {
            red: 0xdc,
            green: 0xe1,
            blue: 0xea,
            alpha: 1.0,
        };

        let source = "---\ntitle: Pipeline\n---\nflowchart LR\nA[Edit] --> B[Export]";
        assert!(looks_like_mermaid(source));

        let svg = render_mermaid_to_svg(source, &theme).expect("themed export mermaid svg");
        assert!(svg.contains("#1e2026"));
        assert!(svg.contains("#dce1ea"));
        assert!(!svg.contains("#333333"));
    }
}
