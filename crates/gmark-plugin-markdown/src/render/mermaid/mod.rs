// @author kongweiguang

//! Mermaid fenced-block parsing and SVG rendering helpers.
//!
//! The actual chart rendering, theme derivation, and layout optimization are delegated to
//! `gmark_infrastructure::export::mermaid`. This ensures that the editor's in-built preview, large
//! image viewer, and HTML/PDF/PNG export functions operate on the same origin. This module is only
//! responsible for fence parsing, disk caching, and scaling of the editor's display size.

use std::fs;
use std::hash::Hash;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, anyhow};

use gmark_ui::theme::Theme;

mod cache;
mod svg;
mod theme;

pub use cache::{
    mermaid_cache_key, mermaid_display_cache_key, mermaid_display_scale,
    quantize_mermaid_display_width, scale_mermaid_svg_for_display, semantic_mermaid_line_count,
};
pub use gmark_infrastructure::export::mermaid::detect_mermaid_diagram_label;
pub use theme::MermaidThemePalette;

use super::write_cache_file_atomic;
use cache::{
    MERMAID_DISK_MAX_BYTES, MERMAID_DISK_MAX_FILES, mermaid_cache_dir, mermaid_cache_file_path_in,
    mermaid_themed_cache_key, process_mermaid_cache_dir, strip_fence_indent,
};
use svg::{mermaid_svg_display_size, mermaid_svg_intrinsic_size};

/// The color mode of Mermaid must be cached to avoid reusing the old SVG when switching between application themes.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum MermaidThemeMode {
    Light,
    Dark,
}

impl MermaidThemeMode {
    /// The editor and the export process must share the same lighting settings to avoid generating two sets of SVG files with different color schemes for the same theme.
    pub fn from_theme(theme: &Theme) -> Self {
        if theme.colors.editor_background.l < 0.5 {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// Opening fence metadata for a Mermaid fenced code block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MermaidFence {
    /// Fence marker, either backtick or tilde.
    pub marker: char,
    /// Opening fence run length.
    pub len: usize,
}

/// Parsed Mermaid source preserved from Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MermaidSource {
    /// Full Markdown source, including the opening and closing fences.
    pub raw: String,
    /// Mermaid diagram source between the fences.
    pub body: String,
    /// The full info string after the opening fence.
    pub info: String,
}

/// Result of rendering a Mermaid diagram into an SVG cache file.
#[derive(Clone, Debug, PartialEq)]
pub struct MermaidSvgRender {
    /// Path to the display SVG file consumed by GPUI's inline image element (transparent backdrop).
    pub path: PathBuf,
    /// Canonical 1:1 standalone SVG with theme background, used by export and overlay paths.
    pub svg: String,
    /// Concrete display width encoded into the cached inline display SVG.
    pub display_width: f32,
    /// Concrete display height encoded into the cached inline display SVG.
    pub display_height: f32,
    /// Scale applied to the renderer's intrinsic SVG size for editor display.
    pub display_scale: f32,
}

/// Concrete dimensions encoded into a display SVG.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MermaidSvgSize {
    pub width: f32,
    pub height: f32,
}

/// Returns true when a fenced code info string declares Mermaid content.
pub fn is_mermaid_info_string(info: Option<&str>) -> bool {
    info.and_then(|info| info.split_whitespace().next())
        .is_some_and(|first| {
            first.eq_ignore_ascii_case("mermaid") || first.eq_ignore_ascii_case("mmd")
        })
}

/// Parse a line as a Mermaid opening fence.
pub fn parse_mermaid_fence_start(line: &str) -> Option<MermaidFence> {
    let trimmed = strip_fence_indent(line)?.trim_end();
    let marker = trimmed.chars().next()?;
    if marker != '`' && marker != '~' {
        return None;
    }

    let len = trimmed.chars().take_while(|ch| *ch == marker).count();
    if len < 3 {
        return None;
    }

    let info = trimmed[marker.len_utf8() * len..].trim();
    if marker == '`' && info.contains('`') {
        return None;
    }

    is_mermaid_info_string((!info.is_empty()).then_some(info))
        .then_some(MermaidFence { marker, len })
}

/// Returns true when `line` closes the given Mermaid fence.
pub fn is_mermaid_closing_fence(line: &str, fence: MermaidFence) -> bool {
    let Some(trimmed) = strip_fence_indent(line).map(str::trim_end) else {
        return false;
    };
    if !trimmed.starts_with(fence.marker) {
        return false;
    }

    let len = trimmed.chars().take_while(|ch| *ch == fence.marker).count();
    len >= fence.len && trimmed[fence.marker.len_utf8() * len..].trim().is_empty()
}

/// Parse raw fenced Markdown into the Mermaid diagram source it contains.
pub fn parse_mermaid_fence_source(raw: &str) -> Option<MermaidSource> {
    let raw = raw.trim_matches('\n').to_string();
    let lines = raw.split('\n').collect::<Vec<_>>();
    if lines.len() < 2 {
        return None;
    }

    let opening = strip_fence_indent(lines[0])?.trim_end();
    let fence = parse_mermaid_fence_start(opening)?;
    let info = opening[fence.marker.len_utf8() * fence.len..]
        .trim()
        .to_string();
    if !is_mermaid_closing_fence(lines.last()?, fence) {
        return None;
    }

    let body = lines[1..lines.len() - 1].join("\n");
    Some(MermaidSource { raw, body, info })
}

/// Render Mermaid source into a cached SVG sized for editor display using a
/// concrete theme palette snapshot.
pub fn render_mermaid_svg_for_display_with_palette(
    source: &MermaidSource,
    available_width: f32,
    viewport_width: f32,
    palette: MermaidThemePalette,
) -> anyhow::Result<MermaidSvgRender> {
    render_mermaid_svg_for_display_with(source, available_width, viewport_width, palette, |body| {
        render_mermaid_raw_with_palette(body, palette)
    })
}

/// Render Mermaid source into a cached SVG sized for editor display.
pub fn render_mermaid_svg_for_display(
    source: &MermaidSource,
    available_width: f32,
    viewport_width: f32,
    theme_mode: MermaidThemeMode,
) -> anyhow::Result<MermaidSvgRender> {
    render_mermaid_svg_for_display_with_palette(
        source,
        available_width,
        viewport_width,
        MermaidThemePalette::from_mode(theme_mode),
    )
}

fn render_mermaid_svg_for_display_with<F, T>(
    source: &MermaidSource,
    available_width: f32,
    viewport_width: f32,
    theme_identity: T,
    renderer: F,
) -> anyhow::Result<MermaidSvgRender>
where
    F: Fn(&str) -> anyhow::Result<String>,
    T: Copy + Hash,
{
    let persistent_or_process = mermaid_cache_dir()?;
    match render_mermaid_svg_for_display_in_cache(
        source,
        available_width,
        viewport_width,
        theme_identity,
        &renderer,
        &persistent_or_process,
    ) {
        Ok(render) => Ok(render),
        Err(error) => {
            // The persistent cache may become unwritable after resolution;
            // retry once in the process-owned cache before failing rendering.
            let fallback = process_mermaid_cache_dir()?;
            if fallback == persistent_or_process {
                return Err(error);
            }
            render_mermaid_svg_for_display_in_cache(
                source,
                available_width,
                viewport_width,
                theme_identity,
                &renderer,
                &fallback,
            )
            .with_context(|| {
                format!(
                    "failed to write process Mermaid SVG cache after persistent cache error ({error})"
                )
            })
        }
    }
}

fn render_mermaid_svg_for_display_in_cache<F, T>(
    source: &MermaidSource,
    available_width: f32,
    viewport_width: f32,
    theme_identity: T,
    renderer: F,
    cache_dir: &Path,
) -> anyhow::Result<MermaidSvgRender>
where
    F: Fn(&str) -> anyhow::Result<String>,
    T: Copy + Hash,
{
    let base_key = mermaid_themed_cache_key(&source.body, theme_identity);
    let base_path = mermaid_cache_file_path_in(cache_dir, "base", &base_key)?;
    let base_svg = render_mermaid_to_svg_cached_with(&source.body, &base_path, renderer)?;
    let intrinsic = mermaid_svg_intrinsic_size(&base_svg)?;
    let scale = mermaid_display_scale(
        &source.body,
        intrinsic.width,
        intrinsic.height,
        available_width,
        viewport_width,
    );

    let display_key = mermaid_display_cache_key(&source.body, scale, theme_identity);
    let display_path = mermaid_cache_file_path_in(cache_dir, "display", &display_key)?;
    if display_path.exists() {
        let display_svg = fs::read_to_string(&display_path).with_context(|| {
            format!(
                "failed to read Mermaid display SVG cache '{}'",
                display_path.display()
            )
        })?;
        // The display cache retains the original viewBox, but the actual layout dimensions of GPUI
        // are determined by the root width/height. The `svg` returned to the exporter and large
        // image viewer always uses a 1:1 scale with the theme background of `base_svg`.
        let size = mermaid_svg_display_size(&display_svg)?;
        return Ok(MermaidSvgRender {
            path: display_path,
            svg: base_svg,
            display_width: size.width,
            display_height: size.height,
            display_scale: scale,
        });
    }

    let (display_svg, size) = scale_mermaid_svg_for_display(&base_svg, scale)?;
    write_cache_file_atomic(
        &display_path,
        &display_svg,
        MERMAID_DISK_MAX_FILES,
        MERMAID_DISK_MAX_BYTES,
    )
    .with_context(|| {
        format!(
            "failed to write Mermaid display SVG cache '{}'",
            display_path.display()
        )
    })?;
    Ok(MermaidSvgRender {
        path: display_path,
        svg: base_svg,
        display_width: size.width,
        display_height: size.height,
        display_scale: scale,
    })
}

fn render_mermaid_to_svg_cached_with<F>(
    source: &str,
    path: &Path,
    renderer: F,
) -> anyhow::Result<String>
where
    F: Fn(&str) -> anyhow::Result<String>,
{
    if path.exists() {
        return fs::read_to_string(path).with_context(|| {
            format!("failed to read Mermaid base SVG cache '{}'", path.display())
        });
    }

    let svg = renderer(source)?;
    write_cache_file_atomic(path, &svg, MERMAID_DISK_MAX_FILES, MERMAID_DISK_MAX_BYTES)
        .with_context(|| {
            format!(
                "failed to write Mermaid base SVG cache '{}'",
                path.display()
            )
        })?;
    Ok(svg)
}

pub fn render_mermaid_raw(source: &str) -> anyhow::Result<String> {
    render_mermaid_raw_with_theme(source, MermaidThemeMode::Light)
}

pub fn render_mermaid_raw_with_theme(
    source: &str,
    theme_mode: MermaidThemeMode,
) -> anyhow::Result<String> {
    render_mermaid_raw_with_palette(source, MermaidThemePalette::from_mode(theme_mode))
}

pub fn render_mermaid_raw_with_palette(
    source: &str,
    palette: MermaidThemePalette,
) -> anyhow::Result<String> {
    gmark_infrastructure::export::mermaid::render_mermaid_svg(source, palette.to_core_palette())
}
