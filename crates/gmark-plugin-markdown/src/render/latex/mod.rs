// @author kongweiguang

//! LaTeX display-math parsing and RaTeX SVG rendering helpers.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::OnceLock;

use anyhow::{Context as _, anyhow, bail};
use gpui::{Hsla, Rgba};

const DISPLAY_MATH_SCALE: f32 = 1.25;
const INLINE_MATH_SCALE: f32 = 1.12;

// The fallback is process-owned and randomly isolated. It is used only when
// the persistent cache root cannot be validated; no shared/persistent temp
// directory is introduced as a substitute.
static PROCESS_LATEX_CACHE: OnceLock<Result<tempfile::TempDir, String>> = OnceLock::new();

/// Parsed display-math source preserved from Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayMathSource {
    /// Full Markdown source, including `$$` delimiters.
    pub raw: String,
    /// LaTeX body between the display delimiters.
    pub body: String,
}

/// Result of rendering display math into an SVG cache file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatexSvgRender {
    /// Path to the SVG file consumed by GPUI's image element.
    pub path: PathBuf,
    /// SVG document content, used by export paths.
    pub svg: String,
}

/// Parse a raw `$$...$$` Markdown block into the LaTeX body it contains.
pub fn parse_display_math_source(raw: &str) -> Option<DisplayMathSource> {
    let raw = raw.trim_matches('\n').to_string();
    let lines = raw.split('\n').collect::<Vec<_>>();
    if lines.is_empty() {
        return None;
    }

    if lines.len() == 1 {
        let line = strip_display_indent(lines[0])?.trim_end();
        let body_and_close = line.strip_prefix("$$")?;
        let close = body_and_close.find("$$")?;
        let body = body_and_close[..close].trim().to_string();
        return Some(DisplayMathSource { raw, body });
    }

    let opener = strip_display_indent(lines[0])?.trim_end();
    let closer = lines.last()?.trim();
    if opener != "$$" || closer != "$$" {
        return None;
    }

    let body = lines[1..lines.len() - 1].join("\n");
    Some(DisplayMathSource { raw, body })
}

/// Display font size used for rendered display-math blocks.
pub fn display_math_font_size(base_font_size: f32) -> f32 {
    base_font_size * DISPLAY_MATH_SCALE
}

/// `MarkdownBlockTokens::default().math_font_scale` 的基准缩放值。
const DEFAULT_TOKEN_MATH_FONT_SCALE: f32 = 1.05;

/// 按 `Theme.markdown_style.blocks.math_font_scale` 相对基准值缩放的块级公式字号。
#[must_use]
pub fn display_math_font_size_scaled(base_font_size: f32, math_font_scale: f32) -> f32 {
    let relative_scale = (math_font_scale / DEFAULT_TOKEN_MATH_FONT_SCALE).clamp(0.6, 2.0);
    display_math_font_size(base_font_size) * relative_scale
}

/// Display font size used for rendered inline math.
pub fn inline_math_font_size(base_font_size: f32) -> f32 {
    base_font_size * INLINE_MATH_SCALE
}

/// 按 `Theme.markdown_style.blocks.math_font_scale` 相对基准值缩放的行内公式字号。
#[must_use]
pub fn inline_math_font_size_scaled(base_font_size: f32, math_font_scale: f32) -> f32 {
    let relative_scale = (math_font_scale / DEFAULT_TOKEN_MATH_FONT_SCALE).clamp(0.6, 2.0);
    inline_math_font_size(base_font_size) * relative_scale
}

/// 解析 RaTeX SVG 根节点声明的逻辑像素尺寸（按 CSS 96 DPI 将 `pt` 换算为 `4/3 px`）。
///
/// 原因：Taffy 0.15.1（`gpui-pre 0.3.14`）下若仅对 `img` 设置 `max_h` 而省略确定宽高，
/// `img` 会把 `style.size.width` 固定为未按 `max_h` 缩放的自然宽，导致 `ObjectFit::Contain`
/// 在公式右侧留下与宽度成正比的空白；显式给出等比逻辑宽高即可在 1.0x/1.5x/2.0x 下严格贴合。
#[must_use]
pub fn parse_svg_logical_size(svg: &str) -> Option<(f32, f32)> {
    let open_end = svg.find('>')?;
    let tag = &svg[..open_end];
    if let (Some(w), Some(h)) = (
        parse_svg_length_attr(tag, "width"),
        parse_svg_length_attr(tag, "height"),
    ) && w.is_finite()
        && h.is_finite()
        && w > 0.0
        && h > 0.0
    {
        return Some((w, h));
    }
    let view_box = extract_svg_attr(tag, "viewBox")?;
    let mut parts = view_box
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty());
    let _min_x: f32 = parts.next()?.parse().ok()?;
    let _min_y: f32 = parts.next()?.parse().ok()?;
    let w: f32 = parts.next()?.parse().ok()?;
    let h: f32 = parts.next()?.parse().ok()?;
    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
}

/// 按最大高度与可选最大宽度等比缩放行内公式 SVG，保持原始宽高比。
#[must_use]
pub fn fit_inline_math_display_size_within(
    svg: &str,
    max_width: Option<f32>,
    max_height: f32,
) -> Option<(f32, f32)> {
    if !max_height.is_finite() || max_height <= 0.0 {
        return None;
    }
    let (natural_w, natural_h) = parse_svg_logical_size(svg)?;
    let height_scale = max_height / natural_h;
    let width_scale = max_width
        .filter(|width| width.is_finite() && *width > 0.0)
        .map_or(1.0, |width| width / natural_w);
    let scale = height_scale.min(width_scale).min(1.0);
    Some((natural_w * scale, natural_h * scale))
}

/// 按最大高度等比缩放行内公式，保留原有调用的尺寸语义。
#[must_use]
pub fn fit_inline_math_display_size(svg: &str, max_height: f32) -> Option<(f32, f32)> {
    fit_inline_math_display_size_within(svg, None, max_height)
}

fn extract_svg_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(start) = tag.find(&needle) {
            let value_start = start + needle.len();
            let rest = &tag[value_start..];
            if let Some(end) = rest.find(quote) {
                return Some(&rest[..end]);
            }
        }
    }
    None
}

fn parse_svg_length_attr(tag: &str, name: &str) -> Option<f32> {
    let raw = extract_svg_attr(tag, name)?.trim();
    if let Some(num) = raw.strip_suffix("pt") {
        return num.trim().parse::<f32>().ok().map(|v| v * (96.0 / 72.0));
    }
    if let Some(num) = raw.strip_suffix("px") {
        return num.trim().parse::<f32>().ok();
    }
    raw.parse::<f32>().ok()
}

/// Render a display-math source into a cached SVG file.
pub fn render_display_math_svg(
    source: &DisplayMathSource,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<LatexSvgRender> {
    render_latex_svg_to_cache(&source.body, text_color, font_size)
}

/// Render an inline LaTeX body into a cached SVG file.
pub fn render_inline_math_svg(
    latex: &str,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<LatexSvgRender> {
    render_latex_svg_to_cache(latex, text_color, font_size)
}

fn render_latex_svg_to_cache(
    latex: &str,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<LatexSvgRender> {
    let svg = render_latex_to_svg(latex, text_color, font_size)?;
    let key = latex_cache_key(latex, text_color, font_size);
    let path = latex_cache_dir()?.join(format!("{key}.svg"));
    if !path.exists()
        && let Err(error) = fs::write(&path, &svg)
    {
        // A cache root can become unwritable after resolution (for
        // example, permissions changing between frames). Retry once in
        // the process-owned cache before surfacing a rendering error.
        let fallback = process_latex_cache_dir()?;
        let fallback_path = fallback.join(format!("{key}.svg"));
        if fallback_path != path {
            fs::write(&fallback_path, &svg).with_context(|| {
                    format!(
                        "failed to write process LaTeX SVG cache '{}' after persistent cache error ({error})",
                        fallback_path.display()
                    )
                })?;
            return Ok(LatexSvgRender {
                path: fallback_path,
                svg,
            });
        }
        return Err(error)
            .with_context(|| format!("failed to write LaTeX SVG cache '{}'", path.display()));
    }
    Ok(LatexSvgRender { path, svg })
}

/// Render a LaTeX expression into self-contained SVG text.
pub fn render_latex_to_svg(
    latex: &str,
    text_color: Hsla,
    font_size: f32,
) -> anyhow::Result<String> {
    let parsed = ratex_parser::parse(latex).map_err(|err| anyhow!("{err}"))?;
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
    svg = recolor_default_black(&svg, &svg_color(text_color));
    Ok(svg)
}

/// Stable cache key for formula content and visual parameters.
pub fn latex_cache_key(latex: &str, text_color: Hsla, font_size: f32) -> String {
    let mut hasher = DefaultHasher::new();
    latex.hash(&mut hasher);
    svg_color(text_color).hash(&mut hasher);
    font_size.to_bits().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn strip_display_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    (indent <= 3).then_some(&line[indent..])
}

fn latex_cache_dir() -> anyhow::Result<PathBuf> {
    if let Ok(dirs) = gmark_config::AppDirs::from_system() {
        let dir = dirs.latex_svg_dir();
        if dirs
            .ensure_cache_parent(&dir.join(".gmark-latex-cache-root"))
            .is_ok()
        {
            return Ok(dir);
        }
    }

    process_latex_cache_dir()
}

fn process_latex_cache_dir() -> anyhow::Result<PathBuf> {
    let cache = PROCESS_LATEX_CACHE.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("gmark-latex-")
            .tempdir()
            .map_err(|error| error.to_string())
    });
    match cache {
        Ok(directory) => Ok(directory.path().to_path_buf()),
        Err(error) => bail!("failed to create process LaTeX SVG cache: {error}"),
    }
}

fn svg_color(color: Hsla) -> String {
    let color = Rgba::from(color);
    format!(
        "rgba({},{},{},{})",
        color_channel(color.r),
        color_channel(color.g),
        color_channel(color.b),
        trim_float(f64::from(color.a.clamp(0.0, 1.0)))
    )
}

fn color_channel(channel: f32) -> u8 {
    (channel.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn trim_float(value: f64) -> String {
    let formatted = format!("{value:.3}");
    formatted
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

fn recolor_default_black(svg: &str, color: &str) -> String {
    svg.replace("rgba(0,0,0,1)", color)
        .replace("rgba(0, 0, 0, 1)", color)
}
