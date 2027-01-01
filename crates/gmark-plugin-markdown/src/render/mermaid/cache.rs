// @author kongweiguang

//! Mermaid: Render cache keys, directory parsing, width quantization, and unified reading ratio scaling calculations.

use std::fs;
use std::hash::Hash;
use std::path::{Path, PathBuf};

use anyhow::Context as _;

use super::super::{StableHasher, bounded_temp_cache_dir};
use super::MermaidSvgSize;
use super::svg::{
    make_mermaid_display_background_transparent, mermaid_svg_display_size, rewrite_svg_root_tag,
    svg_root_size, svg_root_tag_range,
};

/// Maintain consistent visual font sizes for different types of charts: Small charts will no longer
/// be forced to become large 1.75x versions of the same chart. Only minor adjustments will be made
/// when there is ample space available (up to a maximum of 1.08x). Large charts will be smoothly
/// scaled to the available column width.
const MERMAID_MAX_NATURAL_UPSCALE: f32 = 1.08;
const MERMAID_FIT_MARGIN_RATIO: f32 = 0.96;
const MERMAID_WIDTH_QUANTIZE_STEP: f32 = 16.0;

pub(super) const MERMAID_RENDER_CACHE_VERSION: u8 = 13;
pub(super) const MERMAID_DISK_MAX_FILES: usize = 256;
pub(super) const MERMAID_DISK_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Deterministic content-addressed cache key for Mermaid source.
pub fn mermaid_cache_key(source: &str) -> String {
    let mut hasher = StableHasher::new();
    source.hash(&mut hasher);
    hasher.finish_hex()
}

pub(super) fn mermaid_themed_cache_key<T: Hash>(source: &str, theme_identity: T) -> String {
    let mut hasher = StableHasher::new();
    MERMAID_RENDER_CACHE_VERSION.hash(&mut hasher);
    mermaid_cache_key(source).hash(&mut hasher);
    theme_identity.hash(&mut hasher);
    hasher.finish_hex()
}

/// Deterministic cache key for editor display SVG content, theme, and scale.
pub fn mermaid_display_cache_key<T: Hash>(source: &str, scale: f32, theme_identity: T) -> String {
    let mut hasher = StableHasher::new();
    mermaid_themed_cache_key(source, theme_identity).hash(&mut hasher);
    // The scaling ratio is quantized to an accuracy of 0.01, to avoid repeated generation of display cache files due to floating-point errors.
    ((scale.max(0.01) * 100.0).round() as u32).hash(&mut hasher);
    hasher.finish_hex()
}

/// Quantify the available width in fixed steps to avoid recalculating each pixel when the window is dragged smoothly and filling the temporary display cache with new data.
pub fn quantize_mermaid_display_width(width: f32) -> f32 {
    let clamped = width.max(MERMAID_WIDTH_QUANTIZE_STEP);
    (clamped / MERMAID_WIDTH_QUANTIZE_STEP).floor() * MERMAID_WIDTH_QUANTIZE_STEP
}

/// Counts diagram lines that materially contribute to rendered complexity.
pub fn semantic_mermaid_line_count(source: &str) -> usize {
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

/// The calculation editor supports displaying Mermaid with appropriate zoom levels.
///
/// Design considerations: All charts use a common font size of 13.5px. The embedded display adheres
/// to the principle of "preferring close approximation to 1:1 natural proportions rather than
/// forced enlargement." This ensures that flowcharts, timeline diagrams, Gantt charts, pie charts,
/// and mind maps all have consistent visual font sizes within the same document. When the chart
/// width exceeds the column width, it will be smoothly shrunk to `available_width * 0.96` without
/// sacrificing any whitespace or causing any truncation.
pub fn mermaid_display_scale(
    _source: &str,
    intrinsic_width: f32,
    _intrinsic_height: f32,
    available_width: f32,
    _viewport_width: f32,
) -> f32 {
    let intrinsic_width = intrinsic_width.max(1.0);
    let usable_width = (available_width.max(1.0) * MERMAID_FIT_MARGIN_RATIO).max(1.0);
    let fit_scale = usable_width / intrinsic_width;
    if fit_scale < 1.0 {
        return fit_scale.max(0.01);
    }
    // The smaller charts are enlarged only to a very small extent, purely for clarity purposes. The magnification never exceeds 1.08x, ensuring consistency in font size across all charts.
    let gentle_scale = (1.0 + (fit_scale - 1.0) * 0.15).clamp(1.0, MERMAID_MAX_NATURAL_UPSCALE);
    gentle_scale.min(fit_scale).max(0.01)
}

pub(super) fn strip_fence_indent(line: &str) -> Option<&str> {
    let indent = line.bytes().take_while(|byte| *byte == b' ').count();
    (indent <= 3).then_some(&line[indent..])
}

/// Rewrites the root SVG element so GPUI sees the intended intrinsic size.
pub fn scale_mermaid_svg_for_display(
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

pub(super) fn mermaid_cache_dir() -> anyhow::Result<PathBuf> {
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

pub(super) fn process_mermaid_cache_dir() -> anyhow::Result<PathBuf> {
    bounded_temp_cache_dir("mermaid")
}

pub(super) fn mermaid_cache_file_path_in(
    cache_dir: &Path,
    kind: &str,
    key: &str,
) -> anyhow::Result<PathBuf> {
    let dir = cache_dir.join(kind);
    fs::create_dir_all(&dir).with_context(|| {
        format!(
            "failed to create Mermaid {kind} SVG cache '{}'",
            dir.display()
        )
    })?;
    Ok(dir.join(format!("{key}.svg")))
}
