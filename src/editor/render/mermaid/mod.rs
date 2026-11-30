// @author kongweiguang

//! Mermaid fenced-block parsing and SVG rendering helpers.

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, anyhow, bail};

use crate::theme::Theme;

const SIMPLE_MERMAID_LINE_LIMIT: usize = 8;
const MERMAID_SIMPLE_TARGET_WIDTH_RATIO: f32 = 0.65;
const MERMAID_SIMPLE_MAX_SCALE: f32 = 1.5;
const MERMAID_COMPLEX_TARGET_WIDTH_RATIO: f32 = 0.9;
const MERMAID_SCALE_PER_EXTRA_LINE: f32 = 0.035;
const MERMAID_MAX_SCALE: f32 = 1.75;
// 任何会改变基础 SVG 几何或样式的渲染策略都必须升级此版本，避免沿用旧缓存。
const MERMAID_RENDER_CACHE_VERSION: u8 = 7;

// Process-owned fallback cache used only when the persistent cache root is
// unavailable. TempDir gives each process a unique location and owns its
// lifecycle instead of sharing a durable temp path between launches.
static PROCESS_MERMAID_CACHE: OnceLock<Result<tempfile::TempDir, String>> = OnceLock::new();
static CACHE_TMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

mod flowchart;
use flowchart::*;
mod theme;
pub(crate) use theme::MermaidThemePalette;

/// Mermaid 的颜色模式必须进入缓存身份，避免切换应用主题后复用旧主题 SVG。
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum MermaidThemeMode {
    Light,
    Dark,
}

impl MermaidThemeMode {
    /// 编辑器与导出必须共享同一明暗判定，避免同一主题生成两套不同配色的 SVG。
    pub(crate) fn from_theme(theme: &Theme) -> Self {
        if theme.colors.editor_background.l < 0.5 {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// Opening fence metadata for a Mermaid fenced code block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MermaidFence {
    /// Fence marker, either backtick or tilde.
    pub(crate) marker: char,
    /// Opening fence run length.
    pub(crate) len: usize,
}

/// Parsed Mermaid source preserved from Markdown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MermaidSource {
    /// Full Markdown source, including the opening and closing fences.
    pub(crate) raw: String,
    /// Mermaid diagram source between the fences.
    pub(crate) body: String,
    /// The full info string after the opening fence.
    pub(crate) info: String,
}

/// Result of rendering a Mermaid diagram into an SVG cache file.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MermaidSvgRender {
    /// Path to the SVG file consumed by GPUI's image element.
    pub(crate) path: PathBuf,
    /// SVG document content, used by export paths.
    pub(crate) svg: String,
    /// Concrete display width encoded into the cached SVG.
    pub(crate) display_width: f32,
    /// Concrete display height encoded into the cached SVG.
    pub(crate) display_height: f32,
    /// Scale applied to the renderer's intrinsic SVG size for editor display.
    pub(crate) display_scale: f32,
}

/// Concrete dimensions encoded into a display SVG.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MermaidSvgSize {
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// Returns true when a fenced code info string declares Mermaid content.
pub(crate) fn is_mermaid_info_string(info: Option<&str>) -> bool {
    info.and_then(|info| info.split_whitespace().next())
        .is_some_and(|first| {
            first.eq_ignore_ascii_case("mermaid") || first.eq_ignore_ascii_case("mmd")
        })
}

/// Parse a line as a Mermaid opening fence.
pub(crate) fn parse_mermaid_fence_start(line: &str) -> Option<MermaidFence> {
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
pub(crate) fn is_mermaid_closing_fence(line: &str, fence: MermaidFence) -> bool {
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
pub(crate) fn parse_mermaid_fence_source(raw: &str) -> Option<MermaidSource> {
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
pub(crate) fn render_mermaid_svg_for_display_with_palette(
    source: &MermaidSource,
    available_width: f32,
    viewport_width: f32,
    palette: MermaidThemePalette,
) -> anyhow::Result<MermaidSvgRender> {
    render_mermaid_svg_for_display_with(
        source,
        available_width,
        viewport_width,
        palette,
        |body| render_mermaid_raw_with_palette(body, palette),
    )
}

/// Render Mermaid source into a cached SVG sized for editor display.
#[cfg(test)]
pub(crate) fn render_mermaid_svg_for_display(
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
        let svg = fs::read_to_string(&display_path).with_context(|| {
            format!(
                "failed to read Mermaid display SVG cache '{}'",
                display_path.display()
            )
        })?;
        // display 缓存保留原始 viewBox，但根 width/height 才是 GPUI 实际布局尺寸。
        let size = mermaid_svg_display_size(&svg)?;
        return Ok(MermaidSvgRender {
            path: display_path,
            svg,
            display_width: size.width,
            display_height: size.height,
            display_scale: scale,
        });
    }

    let (svg, size) = scale_mermaid_svg_for_display(&base_svg, scale)?;
    write_cache_file_atomic(&display_path, &svg).with_context(|| {
        format!(
            "failed to write Mermaid display SVG cache '{}'",
            display_path.display()
        )
    })?;
    Ok(MermaidSvgRender {
        path: display_path,
        svg,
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
    write_cache_file_atomic(path, &svg).with_context(|| {
        format!(
            "failed to write Mermaid base SVG cache '{}'",
            path.display()
        )
    })?;
    Ok(svg)
}

/// 通过同目录临时文件 + 原子重命名落盘缓存，避免多窗格并发渲染同一图表时产生半写或文件锁冲突。
fn write_cache_file_atomic(path: &Path, content: &str) -> anyhow::Result<()> {
    let Some(parent) = path.parent() else {
        fs::write(path, content)?;
        return Ok(());
    };
    let seq = CACHE_TMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".tmp-{}-{seq}.svg", std::process::id()));
    fs::write(&tmp_path, content)?;
    match fs::rename(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp_path);
            if path.exists() {
                Ok(())
            } else {
                Err(error.into())
            }
        }
    }
}

#[cfg(test)]
fn render_mermaid_raw(source: &str) -> anyhow::Result<String> {
    render_mermaid_raw_with_theme(source, MermaidThemeMode::Light)
}

#[cfg(test)]
fn render_mermaid_raw_with_theme(
    source: &str,
    theme_mode: MermaidThemeMode,
) -> anyhow::Result<String> {
    render_mermaid_raw_with_palette(source, MermaidThemePalette::from_mode(theme_mode))
}

pub(crate) fn render_mermaid_raw_with_palette(
    source: &str,
    palette: MermaidThemePalette,
) -> anyhow::Result<String> {
    if !looks_like_supported_mermaid_source(source) {
        return Err(anyhow::anyhow!("unsupported Mermaid diagram"));
    }
    let mut options = mermaid_render_options(source);
    options.theme = palette.to_renderer_theme();
    let parsed = mermaid_rs_renderer::parse_mermaid_strict(source)
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    let mut layout =
        mermaid_rs_renderer::compute_layout(&parsed.graph, &options.theme, &options.layout);
    if let Some(direction) = flowchart_direction(source) {
        normalize_flowchart_decision_branches(&mut layout, direction);
    }
    let svg = mermaid_rs_renderer::render_svg(&layout, &options.theme, &options.layout);
    if svg.contains("class=\"error-text\"") || svg.contains("Syntax error in text") {
        return Err(anyhow::anyhow!("Mermaid syntax error"));
    }
    Ok(smooth_forward_flowchart_edges(source, &svg))
}

/// Stable cache key for Mermaid content.
pub(crate) fn mermaid_cache_key(source: &str) -> String {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn mermaid_themed_cache_key<T: Hash>(source: &str, theme_identity: T) -> String {
    let mut hasher = DefaultHasher::new();
    MERMAID_RENDER_CACHE_VERSION.hash(&mut hasher);
    mermaid_cache_key(source).hash(&mut hasher);
    theme_identity.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Stable cache key for editor display SVG content and scale.
pub(crate) fn mermaid_display_cache_key<T: Hash>(
    source: &str,
    scale: f32,
    theme_identity: T,
) -> String {
    let mut hasher = DefaultHasher::new();
    mermaid_themed_cache_key(source, theme_identity).hash(&mut hasher);
    scale.max(0.01).to_bits().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Counts diagram lines that materially contribute to rendered complexity.
pub(crate) fn semantic_mermaid_line_count(source: &str) -> usize {
    let mut in_frontmatter = false;
    source
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return false;
            }
            if trimmed == "---" {
                in_frontmatter = !in_frontmatter;
                return false;
            }
            !(in_frontmatter || trimmed.starts_with("%%"))
        })
        .count()
}

/// Display scale used by the editor for rendered Mermaid diagrams.
pub(crate) fn mermaid_display_scale(
    source: &str,
    intrinsic_width: f32,
    intrinsic_height: f32,
    available_width: f32,
    _viewport_width: f32,
) -> f32 {
    let line_count = semantic_mermaid_line_count(source);
    let intrinsic_width = intrinsic_width.max(1.0);
    let available_width = available_width.max(1.0);
    let fit_scale = available_width / intrinsic_width;
    if line_count <= SIMPLE_MERMAID_LINE_LIMIT {
        let target_scale = (available_width * MERMAID_SIMPLE_TARGET_WIDTH_RATIO / intrinsic_width)
            .max(1.0)
            .min(MERMAID_SIMPLE_MAX_SCALE);
        return target_scale.min(fit_scale).max(0.01);
    }

    let _intrinsic_height = intrinsic_height.max(1.0);
    let extra_lines = line_count.saturating_sub(SIMPLE_MERMAID_LINE_LIMIT) as f32;

    let complexity_scale = (1.0 + extra_lines * MERMAID_SCALE_PER_EXTRA_LINE)
        .max(1.0)
        .min(MERMAID_MAX_SCALE);
    let target_column_width = available_width * MERMAID_COMPLEX_TARGET_WIDTH_RATIO;
    let column_fit_scale = if intrinsic_width < target_column_width {
        target_column_width / intrinsic_width
    } else {
        1.0
    };
    // 编辑器优先完整呈现图表；复杂度只能决定列内放大程度，不能把 SVG 推出内容列。
    complexity_scale
        .max(column_fit_scale)
        .min(fit_scale)
        .min(MERMAID_MAX_SCALE)
        .max(0.01)
}

fn strip_fence_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    (indent <= 3).then_some(&line[indent..])
}

/// Rewrites the root SVG element so GPUI sees the intended intrinsic size.
pub(crate) fn scale_mermaid_svg_for_display(
    svg: &str,
    scale: f32,
) -> anyhow::Result<(String, MermaidSvgSize)> {
    let scale = scale.max(0.01);
    let (start, end) = svg_root_tag_range(svg)?;
    let root_tag = &svg[start..end];
    let base_size = svg_root_size(root_tag)?;
    let intended_size = MermaidSvgSize {
        width: (base_size.width * scale).max(1.0),
        height: (base_size.height * scale).max(1.0),
    };
    let rewritten_root = rewrite_svg_root_tag(root_tag, intended_size)?;
    let mut rewritten = String::with_capacity(svg.len() + 48);
    rewritten.push_str(&svg[..start]);
    rewritten.push_str(&rewritten_root);
    rewritten.push_str(&svg[end..]);
    let rewritten = make_mermaid_display_background_transparent(&rewritten)?;
    let size = mermaid_svg_display_size(&rewritten)?;
    Ok((rewritten, size))
}

#[path = "svg.rs"]
mod svg;
use svg::{
    make_mermaid_display_background_transparent, mermaid_svg_display_size,
    mermaid_svg_intrinsic_size, rewrite_svg_root_tag, svg_root_size, svg_root_tag_range,
};

fn mermaid_cache_dir() -> anyhow::Result<PathBuf> {
    if let Ok(dirs) = gmark_config::AppDirs::from_system() {
        let dir = dirs.mermaid_svg_dir();
        if dirs
            .ensure_cache_parent(&dir.join(".gmark-mermaid-cache-root"))
            .is_ok()
        {
            return Ok(dir);
        }
    }

    process_mermaid_cache_dir()
}

fn process_mermaid_cache_dir() -> anyhow::Result<PathBuf> {
    let cache = PROCESS_MERMAID_CACHE.get_or_init(|| {
        tempfile::Builder::new()
            .prefix("gmark-mermaid-")
            .tempdir()
            .map_err(|error| error.to_string())
    });
    match cache {
        Ok(directory) => Ok(directory.path().to_path_buf()),
        Err(error) => bail!("failed to create process Mermaid SVG cache: {error}"),
    }
}

fn mermaid_cache_file_path_in(cache_dir: &Path, kind: &str, key: &str) -> anyhow::Result<PathBuf> {
    let dir = cache_dir.join(kind);
    fs::create_dir_all(&dir).with_context(|| {
        format!(
            "failed to create Mermaid {kind} SVG cache '{}'",
            dir.display()
        )
    })?;
    Ok(dir.join(format!("{key}.svg")))
}

fn looks_like_supported_mermaid_source(source: &str) -> bool {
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

#[cfg(test)]
#[path = "../../../../tests/unit/components/mermaid/tests.rs"]
mod tests;
