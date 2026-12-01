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

/// Display font size used for rendered inline math.
pub fn inline_math_font_size(base_font_size: f32) -> f32 {
    base_font_size * INLINE_MATH_SCALE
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
