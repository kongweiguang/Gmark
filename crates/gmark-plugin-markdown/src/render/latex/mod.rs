// @author kongweiguang

//! LaTeX display-math parsing and RaTeX SVG rendering helpers.

use std::collections::HashMap;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use anyhow::{Context as _, anyhow};
use gpui::{Hsla, Rgba};

use super::{StableHasher, bounded_temp_cache_dir, write_cache_file_atomic};

const DISPLAY_MATH_SCALE: f32 = 1.25;
const INLINE_MATH_SCALE: f32 = 1.12;

// In-memory LRU bounds keep repeated frames completely free of RaTeX layout
// work and filesystem `stat()` calls without risking unbounded heap growth.
const LATEX_MEM_MAX_ENTRIES: usize = 256;
const LATEX_MEM_MAX_BYTES: usize = 16 * 1024 * 1024;
const LATEX_DISK_MAX_FILES: usize = 512;
const LATEX_DISK_MAX_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Default)]
struct LatexMemoryCache {
    entries: HashMap<String, (LatexSvgRender, u64)>,
    total_bytes: usize,
    clock: u64,
}

impl LatexMemoryCache {
    fn get(&mut self, key: &str) -> Option<LatexSvgRender> {
        let next_clock = self.clock.wrapping_add(1).max(1);
        let (render, stamp) = self.entries.get_mut(key)?;
        self.clock = next_clock;
        *stamp = next_clock;
        Some(render.clone())
    }

    fn insert(&mut self, key: String, render: LatexSvgRender) {
        let item_bytes = render.svg.len();
        if item_bytes > LATEX_MEM_MAX_BYTES {
            return;
        }
        let next_clock = self.clock.wrapping_add(1).max(1);
        self.clock = next_clock;
        if let Some((prev, _)) = self.entries.insert(key, (render, next_clock)) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.svg.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(item_bytes);
        while self.entries.len() > LATEX_MEM_MAX_ENTRIES || self.total_bytes > LATEX_MEM_MAX_BYTES {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, stamp))| *stamp)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((removed, _)) = self.entries.remove(&oldest_key) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.svg.len());
            }
        }
    }

    fn reconcile_bytes(&mut self) {
        self.total_bytes = self
            .entries
            .values()
            .map(|(render, _)| render.svg.len())
            .fold(0usize, usize::saturating_add);
    }
}

static LATEX_MEMORY_CACHE: LazyLock<Mutex<LatexMemoryCache>> =
    LazyLock::new(|| Mutex::new(LatexMemoryCache::default()));

fn lock_latex_memory_cache() -> std::sync::MutexGuard<'static, LatexMemoryCache> {
    match LATEX_MEMORY_CACHE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            let mut guard = poisoned.into_inner();
            guard.reconcile_bytes();
            guard
        }
    }
}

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

/// Returns a cached display-math SVG from the in-memory LRU without touching
/// disk or running RaTeX layout.
#[must_use]
pub fn try_cached_display_math_svg(
    source: &DisplayMathSource,
    text_color: Hsla,
    font_size: f32,
) -> Option<LatexSvgRender> {
    let key = latex_cache_key(&source.body, text_color, font_size);
    lock_latex_memory_cache().get(&key)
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
    let key = latex_cache_key(latex, text_color, font_size);
    // Check in-memory LRU before touching the filesystem or running RaTeX so
    // repeated frames avoid both CPU layout work and `stat()` syscalls.
    if let Some(cached) = lock_latex_memory_cache().get(&key) {
        return Ok(cached);
    }

    let primary_dir = latex_cache_dir()?;
    let primary_path = primary_dir.join(format!("{key}.svg"));
    if let Ok(svg) = fs::read_to_string(&primary_path) {
        let render = LatexSvgRender {
            path: primary_path,
            svg,
        };
        lock_latex_memory_cache().insert(key, render.clone());
        return Ok(render);
    }

    let svg = render_latex_to_svg(latex, text_color, font_size)?;
    let path = if let Err(error) = write_cache_file_atomic(
        &primary_path,
        &svg,
        LATEX_DISK_MAX_FILES,
        LATEX_DISK_MAX_BYTES,
    ) {
        // A cache root can become unwritable after resolution (for example,
        // permissions changing between frames). Retry once in the bounded OS
        // temp fallback cache before surfacing a rendering error.
        let fallback_dir = process_latex_cache_dir()?;
        let fallback_path = fallback_dir.join(format!("{key}.svg"));
        if fallback_path != primary_path {
            write_cache_file_atomic(
                &fallback_path,
                &svg,
                LATEX_DISK_MAX_FILES,
                LATEX_DISK_MAX_BYTES,
            )
            .with_context(|| {
                format!(
                    "failed to write fallback LaTeX SVG cache '{}' after persistent cache error ({error})",
                    fallback_path.display()
                )
            })?;
            fallback_path
        } else {
            return Err(error).with_context(|| {
                format!(
                    "failed to write LaTeX SVG cache '{}'",
                    primary_path.display()
                )
            });
        }
    } else {
        primary_path
    };

    let render = LatexSvgRender { path, svg };
    lock_latex_memory_cache().insert(key, render.clone());
    Ok(render)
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

/// Deterministic content-addressed cache key for formula content and visual parameters.
pub fn latex_cache_key(latex: &str, text_color: Hsla, font_size: f32) -> String {
    let rgba = Rgba::from(text_color);
    let mut hasher = StableHasher::new();
    latex.hash(&mut hasher);
    hasher.write_u8(color_channel(rgba.r));
    hasher.write_u8(color_channel(rgba.g));
    hasher.write_u8(color_channel(rgba.b));
    hasher.write_u16((rgba.a.clamp(0.0, 1.0) * 1000.0).round() as u16);
    font_size.to_bits().hash(&mut hasher);
    hasher.finish_hex()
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
    bounded_temp_cache_dir("latex")
}

// Monotonic generation gate shared by the focused Block math preview pipeline
// and the unfocused ResourceScheduler pipeline so rapid focus switches can
// never commit a stale async render over a newer one (BUG-033).
const MATH_GATE_MAX_TARGETS: usize = 2048;

#[derive(Default)]
struct MathRenderGate {
    entries: HashMap<crate::assets::ResourceTargetId, (u64, u64, u64)>,
    next_generation: u64,
    clock: u64,
}

impl MathRenderGate {
    fn issue(&mut self, target: crate::assets::ResourceTargetId, key: u64) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.clock = self.clock.wrapping_add(1).max(1);
        let generation = self.next_generation;
        self.entries.insert(target, (key, generation, self.clock));
        if self.entries.len() > MATH_GATE_MAX_TARGETS
            && let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, (_, _, stamp))| *stamp)
                .map(|(k, _)| *k)
        {
            self.entries.remove(&oldest);
        }
        generation
    }

    fn is_current(
        &self,
        target: crate::assets::ResourceTargetId,
        key: u64,
        generation: u64,
    ) -> bool {
        self.entries
            .get(&target)
            .is_some_and(|&(cur_key, cur_gen, _)| cur_key == key && cur_gen == generation)
    }

    fn invalidate(&mut self, target: crate::assets::ResourceTargetId, key: Option<u64>) -> u64 {
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        self.clock = self.clock.wrapping_add(1).max(1);
        let generation = self.next_generation;
        let next_key = key.unwrap_or_else(|| self.entries.get(&target).map_or(0, |e| e.0));
        self.entries
            .insert(target, (next_key, generation, self.clock));
        generation
    }

    fn release(&mut self, target: crate::assets::ResourceTargetId) {
        self.entries.remove(&target);
    }
}

static MATH_RENDER_GATE: LazyLock<Mutex<MathRenderGate>> =
    LazyLock::new(|| Mutex::new(MathRenderGate::default()));

fn lock_math_render_gate() -> std::sync::MutexGuard<'static, MathRenderGate> {
    match MATH_RENDER_GATE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Issues a new monotonic generation for a math target/key pair, invalidating
/// any older in-flight render (focused or unfocused).
pub(crate) fn issue_math_render_generation(
    target: crate::assets::ResourceTargetId,
    key: u64,
) -> u64 {
    lock_math_render_gate().issue(target, key)
}

/// Returns true only when `(key, generation)` is still the latest issued
/// render for `target`.
pub(crate) fn is_math_render_generation_current(
    target: crate::assets::ResourceTargetId,
    key: u64,
    generation: u64,
) -> bool {
    lock_math_render_gate().is_current(target, key, generation)
}

/// Advances the generation of `target` so any previously spawned async math
/// task is rejected upon completion. Call from `view/asset_sync` when applying
/// scheduled math completions or evictions.
#[allow(dead_code)]
pub(crate) fn invalidate_math_render_target(
    target: crate::assets::ResourceTargetId,
    key: Option<u64>,
) -> u64 {
    lock_math_render_gate().invalidate(target, key)
}

/// Removes tracking state when a math block is destroyed.
#[allow(dead_code)]
pub(crate) fn release_math_render_target(target: crate::assets::ResourceTargetId) {
    lock_math_render_gate().release(target);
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

#[cfg(test)]
mod tests {
    use gpui::hsla;

    use super::*;
    use crate::assets::ResourceTargetId;

    #[test]
    fn latex_cache_key_is_deterministic_and_parameter_sensitive() {
        let black = hsla(0.0, 0.0, 0.0, 1.0);
        let red = hsla(0.0, 1.0, 0.5, 1.0);
        let k1 = latex_cache_key(r"\frac{a}{b}", black, 16.0);
        let k2 = latex_cache_key(r"\frac{a}{b}", black, 16.0);
        assert_eq!(k1.len(), 32);
        assert_eq!(k1, k2);
        assert_ne!(k1, latex_cache_key(r"\frac{a}{c}", black, 16.0));
        assert_ne!(k1, latex_cache_key(r"\frac{a}{b}", red, 16.0));
        assert_ne!(k1, latex_cache_key(r"\frac{a}{b}", black, 18.0));
    }

    #[test]
    fn math_render_gate_rejects_stale_generation_after_key_roundtrip() {
        let target = ResourceTargetId::new([7u8; 16], 0);
        let g1 = issue_math_render_generation(target, 10);
        let g2 = issue_math_render_generation(target, 20);
        let g3 = issue_math_render_generation(target, 10);
        assert!(g1 < g2 && g2 < g3);
        // Even after switching back to key 10, g1 must never pass.
        assert!(!is_math_render_generation_current(target, 10, g1));
        assert!(!is_math_render_generation_current(target, 20, g2));
        assert!(is_math_render_generation_current(target, 10, g3));
        invalidate_math_render_target(target, Some(10));
        assert!(!is_math_render_generation_current(target, 10, g3));
        release_math_render_target(target);
    }
}
