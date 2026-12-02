// @author kongweiguang

//! Mermaid 渲染缓存键、目录解析、语法识别与显示缩放计算。

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context as _, bail};

use super::MermaidSvgSize;

const SIMPLE_MERMAID_LINE_LIMIT: usize = 8;
const MERMAID_SIMPLE_TARGET_WIDTH_RATIO: f32 = 0.65;
const MERMAID_SIMPLE_MAX_SCALE: f32 = 1.5;
const MERMAID_COMPLEX_TARGET_WIDTH_RATIO: f32 = 0.9;
const MERMAID_SCALE_PER_EXTRA_LINE: f32 = 0.035;
const MERMAID_MAX_SCALE: f32 = 1.75;

pub(super) const MERMAID_RENDER_CACHE_VERSION: u8 = 7;

static PROCESS_MERMAID_CACHE: OnceLock<Result<tempfile::TempDir, String>> = OnceLock::new();
/// Stable cache key for Mermaid content.
pub fn mermaid_cache_key(source: &str) -> String {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

pub(super) fn mermaid_themed_cache_key<T: Hash>(source: &str, theme_identity: T) -> String {
    let mut hasher = DefaultHasher::new();
    MERMAID_RENDER_CACHE_VERSION.hash(&mut hasher);
    mermaid_cache_key(source).hash(&mut hasher);
    theme_identity.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Stable cache key for editor display SVG content and scale.
pub fn mermaid_display_cache_key<T: Hash>(source: &str, scale: f32, theme_identity: T) -> String {
    let mut hasher = DefaultHasher::new();
    mermaid_themed_cache_key(source, theme_identity).hash(&mut hasher);
    scale.max(0.01).to_bits().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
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

/// Display scale used by the editor for rendered Mermaid diagrams.
pub fn mermaid_display_scale(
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
            .clamp(1.0, MERMAID_SIMPLE_MAX_SCALE);
        return target_scale.min(fit_scale).max(0.01);
    }

    let _intrinsic_height = intrinsic_height.max(1.0);
    let extra_lines = line_count.saturating_sub(SIMPLE_MERMAID_LINE_LIMIT) as f32;

    let complexity_scale =
        (1.0 + extra_lines * MERMAID_SCALE_PER_EXTRA_LINE).clamp(1.0, MERMAID_MAX_SCALE);
    let target_column_width = available_width * MERMAID_COMPLEX_TARGET_WIDTH_RATIO;
    let column_fit_scale = if intrinsic_width < target_column_width {
        target_column_width / intrinsic_width
    } else {
        1.0
    };
    // 编辑器优先完整呈现图表；复杂度只能决定列内放大程度，不能把 SVG 推出内容列。
    complexity_scale
        .max(column_fit_scale)
        .clamp(0.01, fit_scale.clamp(0.01, MERMAID_MAX_SCALE))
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

use super::svg::{
    make_mermaid_display_background_transparent, mermaid_svg_display_size, rewrite_svg_root_tag,
    svg_root_size, svg_root_tag_range,
};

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

pub(super) fn looks_like_supported_mermaid_source(source: &str) -> bool {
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
