// @author kongweiguang

//! Mermaid 渲染缓存键、目录解析、宽度量化与统一阅读比例缩放计算。

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context as _, bail};

use super::MermaidSvgSize;
use super::svg::{
    make_mermaid_display_background_transparent, mermaid_svg_display_size, rewrite_svg_root_tag,
    svg_root_size, svg_root_tag_range,
};

/// 保持不同类型图表的视觉字号统一：小图不再被强行拉大成 1.75x 大字报，
/// 仅在宽裕空间内做极克制微调（上限 1.08x），宽图平滑缩放到可用列宽。
const MERMAID_MAX_NATURAL_UPSCALE: f32 = 1.08;
const MERMAID_FIT_MARGIN_RATIO: f32 = 0.96;
const MERMAID_WIDTH_QUANTIZE_STEP: f32 = 16.0;

pub(super) const MERMAID_RENDER_CACHE_VERSION: u8 = 11;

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
    // 缩放比例量化到 0.01 精度，避免浮点尾差导致重复生成 display 缓存文件。
    ((scale.max(0.01) * 100.0).round() as u32).hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// 将可用宽度按固定步长量化，避免窗口平滑拖拽时逐像素重算并写满临时 display 缓存。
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

/// 计算编辑器内嵌 Mermaid 显示缩放比例。
///
/// 设计取舍：所有图表共享 13.5px 基准字号，内嵌显示坚持“宁可贴近 1:1 自然比例、不暴力放大”，
/// 使同一文档中流程图、时序图、甘特图、饼图与思维导图的视觉字号高度统一；
/// 当图表宽于列宽时按 `available_width * 0.96` 平滑收拢，既保留留白又避免截断。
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
    // 较小的图表仅做极轻微放大以增加清晰度，绝不突破 1.08x 破坏跨图表字号一致性。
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
