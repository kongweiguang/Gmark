// @author kongweiguang

//! Incremental Typst compilation, page rasterization, outline extraction, and click-to-source jump.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use typst::World as _;
use typst::WorldExt as _;
use typst::diag::{Severity, SourceDiagnostic};
use typst::foundations::{NativeElement, StyleChain};
use typst::introspection::{Introspector as _, PagedPosition};
use typst::layout::{Abs, Point};
use typst::model::HeadingElem;
use typst::utils::Scalar;
use typst_ide::Jump;
use typst_layout::PagedDocument;
use typst_render::RenderOptions;

pub use crate::pixel::{
    RenderedPageBgra, RenderedPageRgba, TypstPreviewTone, premultiplied_rgba_to_straight_bgra,
    premultiplied_rgba_to_straight_bgra_with_tone, premultiplied_rgba_to_straight_rgba,
};
use crate::world::{CompiledWorldSnapshot, GmarkTypstWorld, TypstWorldMode};
use crate::{TypstError, TypstResult};

/// Maximum single-edge dimension allowed for interactive page rasterization.
pub const MAX_PREVIEW_RENDER_EDGE: u32 = 16_384;
/// Maximum pixel count allowed for interactive page rasterization (64M pixels).
pub const MAX_PREVIEW_RENDER_PIXELS: u64 = 64_000_000;

/// Opaque compiled Typst paged document that never leaks internal `typst::*` types.
///
/// Retains an immutable per-compile source snapshot so click-to-source resolution remains
/// accurate even after a `TypstCompilerSession` mutates its world on a subsequent failing edit.
pub struct CompiledTypstDoc {
    document: PagedDocument,
    snapshot: CompiledWorldSnapshot,
}

impl std::fmt::Debug for CompiledTypstDoc {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CompiledTypstDoc")
            .field("page_count", &self.document.pages().len())
            .field(
                "main_vpath",
                &self.snapshot.main_vpath().get_without_slash(),
            )
            .finish()
    }
}

impl CompiledTypstDoc {
    /// Returns the number of laid-out pages in the compiled document.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.document.pages().len()
    }

    /// Returns `(width_pt, height_pt)` for the requested 0-based page index.
    #[must_use]
    pub fn page_size_pt(&self, page_index: usize) -> Option<(f32, f32)> {
        let page = self.document.pages().get(page_index)?;
        let size = page.frame.size();
        Some((size.x.to_pt() as f32, size.y.to_pt() as f32))
    }

    pub(crate) fn paged_document(&self) -> &PagedDocument {
        &self.document
    }

    pub(crate) fn snapshot(&self) -> &CompiledWorldSnapshot {
        &self.snapshot
    }
}

/// Page geometry and content-change fingerprint for incremental preview caching.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypstPageMeta {
    /// Zero-based page index.
    pub index: usize,
    /// Page width in Typst points (`1pt = 1/72in`).
    pub width_pt: f32,
    /// Page height in Typst points (`1pt = 1/72in`).
    pub height_pt: f32,
    /// Hash of the page frame so preview caches can skip unchanged pages.
    pub content_hash: u64,
}

/// Extracted document heading entry with page location and optional 1-based source line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypstOutlineItem {
    /// Heading nesting level (`1` = top-level `=`).
    pub level: usize,
    /// Plain heading title text.
    pub title: String,
    /// Zero-based target page index.
    pub page_index: usize,
    /// Vertical offset in points from the top of `page_index`.
    pub y_pt: f32,
    /// Optional 1-based line number in the originating Typst source file.
    pub source_line: Option<usize>,
    /// Relative path of the originating Typst source file, when known.
    #[serde(default)]
    pub path: Option<String>,
    /// `true` when this heading originated in the active main Typst source file.
    #[serde(default)]
    pub is_main_file: bool,
}

/// Severity of a Typst compiler diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypstDiagnosticSeverity {
    Error,
    Warning,
}

/// Structured, UI-neutral Typst compiler diagnostic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypstDiagnostic {
    pub severity: TypstDiagnosticSeverity,
    pub message: String,
    pub hints: Vec<String>,
    pub path: Option<String>,
    /// `true` when this diagnostic originated in the active main Typst source file.
    #[serde(default)]
    pub is_main_file: bool,
    /// One-based line number when a source span is available.
    pub line: Option<usize>,
    /// One-based character column when a source span is available.
    pub col: Option<usize>,
    /// UTF-8 byte range in the corresponding source file.
    pub span_range: Option<Range<usize>>,
}

/// 仅表示项目自身可提供明确恢复操作的包诊断。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypstPackageRecovery {
    DownloadsDisabled,
    IsolatedDocument,
}

impl TypstDiagnostic {
    /// 严格校验项目定义的完整消息与包标识，避免将普通编译错误误识别为包错误。
    #[must_use]
    pub fn package_recovery(&self) -> Option<TypstPackageRecovery> {
        if self.severity != TypstDiagnosticSeverity::Error {
            return None;
        }
        let (spec, recovery) = if let Some(spec) = self.message
            .strip_prefix("failed to load package (Enable Settings > Typst > Download missing packages (offline: ")
            .and_then(|message| message.strip_suffix("))"))
        {
            (spec, TypstPackageRecovery::DownloadsDisabled)
        } else if let Some(spec) = self.message
            .strip_prefix("failed to load package (Save the document and use Workspace sandbox to load ")
            .and_then(|message| message.strip_suffix(')'))
        {
            (spec, TypstPackageRecovery::IsolatedDocument)
        } else {
            return None;
        };
        spec.parse::<typst::syntax::package::PackageSpec>()
            .ok()
            .map(|_| recovery)
    }
}

/// Complete output of compiling a Typst document.
#[derive(Debug)]
pub struct TypstCompileResult {
    /// Compiled document when compilation succeeded without fatal errors.
    pub document: Option<CompiledTypstDoc>,
    /// Metadata for each compiled page.
    pub pages: Vec<TypstPageMeta>,
    /// Document outline extracted from headings.
    pub outline: Vec<TypstOutlineItem>,
    /// All errors and warnings produced during compilation.
    pub diagnostics: Vec<TypstDiagnostic>,
}

/// Source code location resolved from a preview click.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypstSourceLocation {
    pub path: Option<String>,
    /// `true` when this location belongs to the active main Typst source file.
    #[serde(default)]
    pub is_main_file: bool,
    pub byte_offset: usize,
    /// One-based line number.
    pub line: usize,
    /// One-based character column.
    pub col: usize,
}

/// Preview page location resolved from a source cursor offset (`jump_from_cursor`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypstPreviewLocation {
    /// Zero-based page index in the compiled document.
    pub page_index: usize,
    /// Horizontal offset in Typst points (`1pt = 1/72in`) from the left edge of the page.
    pub x_pt: f32,
    /// Vertical offset in Typst points (`1pt = 1/72in`) from the top edge of the page.
    pub y_pt: f32,
}

/// Reusable compilation session that preserves Typst's incremental `Source` tree across edits.
pub struct TypstCompilerSession {
    world: Arc<GmarkTypstWorld>,
}

impl std::fmt::Debug for TypstCompilerSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("TypstCompilerSession").finish()
    }
}

impl TypstCompilerSession {
    /// 旧调用入口默认禁止下载，保持调用方既有的离线语义。
    #[must_use]
    pub fn new(initial_source: &str, mode: TypstWorldMode) -> Self {
        Self::new_with_package_downloads(initial_source, mode, false)
    }

    /// 由调用方显式授权下载，既保持旧入口离线，又使预览与导出共用同一策略。
    #[must_use]
    pub fn new_with_package_downloads(
        initial_source: &str,
        mode: TypstWorldMode,
        allow_package_downloads: bool,
    ) -> Self {
        Self::new_with_package_permission(
            initial_source,
            mode,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(allow_package_downloads)),
        )
    }

    /// 使用共享令牌使撤销授权能被正在排队或下载中的编译会话观察。
    #[must_use]
    pub fn new_with_package_permission(
        initial_source: &str,
        mode: TypstWorldMode,
        allowed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            world: Arc::new(GmarkTypstWorld::new_with_package_permission(
                initial_source,
                mode,
                allowed,
            )),
        }
    }

    /// 导出已获得联网授权，但取消后不能开始或继续下载并发布新包。
    #[must_use]
    pub fn new_with_package_cancellation(
        initial_source: &str,
        mode: TypstWorldMode,
        cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            world: Arc::new(GmarkTypstWorld::new_with_package_cancellation(
                initial_source,
                mode,
                cancelled,
            )),
        }
    }
    /// Updates the in-memory shadow overlay for unsaved sibling `.typ` files inside the active
    /// workspace sandbox (no-op for untitled, `CurrentFileOnly`, or offline worlds).
    pub fn set_shadow_files(&self, shadows: &HashMap<PathBuf, String>) {
        self.world.set_shadow_files(shadows);
    }

    /// Explicitly invalidates cached auxiliary workspace sources/files (e.g. on manual Recompile).
    pub fn invalidate_auxiliary_caches(&self) {
        self.world.invalidate_auxiliary_caches();
    }

    /// Returns the cumulative number of auxiliary workspace disk reads performed by this session.
    #[must_use]
    pub fn auxiliary_disk_reads(&self) -> u64 {
        self.world.auxiliary_disk_reads()
    }

    /// Returns the number of project-local font faces overlaid from `<workspace_root>/fonts`.
    #[must_use]
    pub fn local_font_count(&self) -> usize {
        self.world.local_font_count()
    }

    /// Compiles the current main source in this session.
    #[must_use]
    pub fn compile(&self) -> TypstCompileResult {
        compile_with_world(Arc::clone(&self.world))
    }

    /// Incrementally replaces the main source text and recompiles.
    #[must_use]
    pub fn update_and_compile(&self, new_source: &str) -> TypstCompileResult {
        self.world.update_main_source(new_source);
        compile_with_world(Arc::clone(&self.world))
    }
}

/// Compiles a Typst document in one shot with the specified sandbox mode.
#[must_use]
pub fn compile_document(source: &str, mode: TypstWorldMode) -> TypstCompileResult {
    let world = Arc::new(GmarkTypstWorld::new(source, mode));
    compile_with_world(world)
}

fn compile_with_world(world: Arc<GmarkTypstWorld>) -> TypstCompileResult {
    let warned = typst::compile::<PagedDocument>(world.as_ref());
    let mut diagnostics = warned
        .warnings
        .iter()
        .map(|diag| map_diagnostic(world.as_ref(), diag))
        .collect::<Vec<_>>();

    let result = match warned.output {
        Ok(document) => {
            let snapshot = world.snapshot();
            let pages = extract_page_meta(&document);
            let outline = extract_outline(&snapshot, &document);
            TypstCompileResult {
                document: Some(CompiledTypstDoc { document, snapshot }),
                pages,
                outline,
                diagnostics,
            }
        }
        Err(errors) => {
            diagnostics.extend(
                errors
                    .iter()
                    .map(|diag| map_diagnostic(world.as_ref(), diag)),
            );
            TypstCompileResult {
                document: None,
                pages: Vec::new(),
                outline: Vec::new(),
                diagnostics,
            }
        }
    };

    // Periodically evict stale comemo memoization entries so long editing sessions stay bounded.
    typst::comemo::evict(10);
    result
}

/// Rasterizes a single page into straight RGBA8 pixels at `scale` pixels per point.
pub fn render_page_rgba(
    doc: &CompiledTypstDoc,
    page_index: usize,
    scale: f32,
) -> TypstResult<RenderedPageRgba> {
    with_rendered_page_pixmap(doc, page_index, scale, |width, height, premul| {
        RenderedPageRgba {
            width,
            height,
            rgba: premultiplied_rgba_to_straight_rgba(premul),
        }
    })
}

/// Rasterizes a single page directly into straight BGRA8 pixels ready for GPUI `RenderImage`.
///
/// Accurately unpremultiplies `tiny-skia`'s premultiplied RGBA buffer and swizzles R/B
/// channels so transparent anti-aliased edges have neither color-channel swap nor dark fringe.
pub fn render_page_straight_bgra(
    doc: &CompiledTypstDoc,
    page_index: usize,
    scale: f32,
) -> TypstResult<RenderedPageBgra> {
    render_page_straight_bgra_with_tone(doc, page_index, scale, TypstPreviewTone::Paper)
}

/// Rasterizes a single page into straight BGRA8 pixels with a preview-only [`TypstPreviewTone`].
///
/// Only intended for interactive preview rendering; PDF/PNG/SVG exports always keep original colors.
pub fn render_page_straight_bgra_with_tone(
    doc: &CompiledTypstDoc,
    page_index: usize,
    scale: f32,
    tone: TypstPreviewTone,
) -> TypstResult<RenderedPageBgra> {
    with_rendered_page_pixmap(doc, page_index, scale, |width, height, premul| {
        RenderedPageBgra {
            width,
            height,
            bgra: premultiplied_rgba_to_straight_bgra_with_tone(premul, tone),
        }
    })
}

/// Resolves a UTF-8 byte offset in the active main Typst source to a rendered preview page location.
///
/// Safely clamps out-of-range or mid-codepoint offsets onto a valid UTF-8 boundary. When the cursor
/// sits on a main-file `HeadingElem`, resolves its authoritative layout position via Typst's
/// `Introspector` first so front-matter `#outline()` TOC duplicates never hijack forward sync.
/// For all other AST nodes, queries `typst_ide::jump_from_cursor` against the document's immutable
/// main-source snapshot.
#[must_use]
pub fn jump_from_cursor(
    doc: &CompiledTypstDoc,
    byte_offset: usize,
) -> Option<TypstPreviewLocation> {
    let source = doc.snapshot().main_source();
    let text = source.text();
    let mut clamped = byte_offset.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }

    let page_count = doc.document.pages().len();
    let lines = source.lines();
    let cursor_line = lines.byte_to_line(clamped);

    // 1. Authoritative heading disambiguation: if the cursor is on a main-file heading's span or
    //    source line, jump directly to that heading's introspected body position (never its `#outline()` copy).
    let introspector = doc.document.introspector();
    for elem in introspector.query(&HeadingElem::ELEM.select()).iter() {
        let span = elem.span();
        if span.id() != Some(source.id()) {
            continue;
        }
        let Some(range) = doc.snapshot().range(span) else {
            continue;
        };
        let on_span = clamped >= range.start && clamped <= range.end;
        let on_line = cursor_line.is_some() && lines.byte_to_line(range.start) == cursor_line;
        if (on_span || on_line)
            && let Some(loc) = elem.location()
            && let Some(pos) = introspector.position(loc)
        {
            let page_index = pos.page.get().saturating_sub(1);
            if page_index < page_count {
                return Some(TypstPreviewLocation {
                    page_index,
                    x_pt: (pos.point.x.to_pt() as f32).max(0.0),
                    y_pt: (pos.point.y.to_pt() as f32).max(0.0),
                });
            }
        }
    }

    // 2. General AST forward sync via `typst_ide::jump_from_cursor`. When multiple frames carry
    //    the same span (e.g. front-matter summary + body), prefer the last valid body occurrence.
    typst_ide::jump_from_cursor(doc.paged_document(), source, clamped)
        .into_iter()
        .filter_map(|pos| {
            let page_index = pos.page.get().saturating_sub(1);
            (page_index < page_count).then(|| TypstPreviewLocation {
                page_index,
                x_pt: (pos.point.x.to_pt() as f32).max(0.0),
                y_pt: (pos.point.y.to_pt() as f32).max(0.0),
            })
        })
        .next_back()
}

/// Resolves a click at `(x_pt, y_pt)` on `page_index` back to a source location.
#[must_use]
pub fn jump_from_click(
    doc: &CompiledTypstDoc,
    page_index: usize,
    x_pt: f32,
    y_pt: f32,
) -> Option<TypstSourceLocation> {
    if page_index >= doc.document.pages().len() || !x_pt.is_finite() || !y_pt.is_finite() {
        return None;
    }
    let page = NonZeroUsize::new(page_index + 1)?;
    let primary = Point::new(Abs::pt(f64::from(x_pt)), Abs::pt(f64::from(y_pt)));

    // Try exact click first, then small neighborhood offsets for clicks near glyph edges.
    let offsets = [
        (0.0_f64, 0.0_f64),
        (0.0, -3.0),
        (0.0, 3.0),
        (-3.0, 0.0),
        (3.0, 0.0),
    ];
    for (dx, dy) in offsets {
        let position = PagedPosition {
            page,
            point: Point::new(
                Abs::pt((primary.x.to_pt() + dx).max(0.0)),
                Abs::pt((primary.y.to_pt() + dy).max(0.0)),
            ),
        };
        if let Some(Jump::File(file_id, offset)) =
            typst_ide::jump_from_click(doc.snapshot(), doc.paged_document(), &position)
            && let Some(location) = resolve_source_location(doc.snapshot(), file_id, offset)
        {
            return Some(location);
        }
    }
    None
}

/// 计算不突破预览光栅化单边（[`MAX_PREVIEW_RENDER_EDGE`]）与总像素（[`MAX_PREVIEW_RENDER_PIXELS`]）
/// 上限的最大安全渲染比例，避免 `height: auto` 长页或高倍缩放下静默丢弃页面呈现空白。
#[must_use]
pub fn clamp_preview_render_scale(width_pt: f32, height_pt: f32, requested_scale: f32) -> f32 {
    if !requested_scale.is_finite() || requested_scale <= 0.0 {
        return 1.0;
    }
    let w = width_pt.max(1.0) as f64;
    let h = height_pt.max(1.0) as f64;
    // 留出 0.5px 舍入余量，确保 `(scale * dim).round()` 严格 <= MAX_PREVIEW_RENDER_EDGE。
    let max_edge = f64::from(MAX_PREVIEW_RENDER_EDGE) - 0.5;
    let edge_cap = (max_edge / w).min(max_edge / h);
    let pixel_cap = ((MAX_PREVIEW_RENDER_PIXELS as f64 * 0.99) / (w * h)).sqrt();
    let bounded = f64::from(requested_scale).min(edge_cap).min(pixel_cap);
    (bounded as f32).max(0.05)
}

fn with_rendered_page_pixmap<T>(
    doc: &CompiledTypstDoc,
    page_index: usize,
    scale: f32,
    convert: impl FnOnce(u32, u32, &[u8]) -> T,
) -> TypstResult<T> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(TypstError::InvalidParameter(format!(
            "render scale must be positive and finite, got {scale}"
        )));
    }
    let page_count = doc.document.pages().len();
    let page = doc
        .document
        .pages()
        .get(page_index)
        .ok_or(TypstError::PageOutOfBounds {
            index: page_index,
            page_count,
        })?;

    let size = page.frame.size();
    let pxw = (scale * (size.x.to_pt() as f32)).round().max(1.0) as u64;
    let pxh = (scale * (size.y.to_pt() as f32)).round().max(1.0) as u64;
    let pixels = pxw.saturating_mul(pxh);
    if pxw > u64::from(MAX_PREVIEW_RENDER_EDGE)
        || pxh > u64::from(MAX_PREVIEW_RENDER_EDGE)
        || pixels > MAX_PREVIEW_RENDER_PIXELS
    {
        return Err(TypstError::RenderTooLarge {
            width: pxw.min(u64::from(u32::MAX)) as u32,
            height: pxh.min(u64::from(u32::MAX)) as u32,
            max_edge: MAX_PREVIEW_RENDER_EDGE,
            max_pixels: MAX_PREVIEW_RENDER_PIXELS,
        });
    }

    let options = RenderOptions {
        pixel_per_pt: Scalar::new(f64::from(scale)),
        render_bleed: false,
    };
    let pixmap = typst_render::render(page, &options);
    Ok(convert(pixmap.width(), pixmap.height(), pixmap.data()))
}

struct Sha256Hasher(Sha256);

impl Hasher for Sha256Hasher {
    fn finish(&self) -> u64 {
        let digest = self.0.clone().finalize();
        u64::from_le_bytes([
            digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
        ])
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
}

fn extract_page_meta(document: &PagedDocument) -> Vec<TypstPageMeta> {
    document
        .pages()
        .iter()
        .enumerate()
        .map(|(index, page)| {
            let size = page.frame.size();
            let mut hasher = Sha256Hasher(Sha256::new());
            page.hash(&mut hasher);
            TypstPageMeta {
                index,
                width_pt: size.x.to_pt() as f32,
                height_pt: size.y.to_pt() as f32,
                content_hash: hasher.finish(),
            }
        })
        .collect()
}

fn extract_outline(
    snapshot: &CompiledWorldSnapshot,
    document: &PagedDocument,
) -> Vec<TypstOutlineItem> {
    let introspector = document.introspector();
    let headings = introspector.query(&HeadingElem::ELEM.select());
    let mut items = Vec::with_capacity(headings.len());
    for elem in headings.iter() {
        let Some(heading) = elem.to_packed::<HeadingElem>() else {
            continue;
        };
        if !heading.outlined.get(StyleChain::default()) {
            continue;
        }
        let level = heading.resolve_level(StyleChain::default()).get();
        let title = heading.body.plain_text().to_string();
        let pos = elem
            .location()
            .and_then(|loc| introspector.position(loc))
            .unwrap_or(PagedPosition::ORIGIN);
        let page_index = pos.page.get().saturating_sub(1);
        let y_pt = pos.point.y.to_pt() as f32;
        let span = elem.span();
        let span_id = span.id();
        let is_main_file = span_id.is_some_and(|id| snapshot.is_main_file(id));
        let path = span_id.and_then(|id| snapshot.display_path(id));
        let source_line = span_to_one_based_line(snapshot, span);
        items.push(TypstOutlineItem {
            level,
            title,
            page_index,
            y_pt,
            source_line,
            path,
            is_main_file,
        });
    }
    items
}

fn span_to_one_based_line(
    snapshot: &CompiledWorldSnapshot,
    span: typst::syntax::Span,
) -> Option<usize> {
    let id = span.id()?;
    let range = snapshot.range(span)?;
    let source = snapshot.source(id).ok()?;
    let line_zero_based = source.lines().byte_to_line(range.start)?;
    Some(line_zero_based + 1)
}

fn resolve_source_location(
    snapshot: &CompiledWorldSnapshot,
    file_id: typst::syntax::FileId,
    byte_offset: usize,
) -> Option<TypstSourceLocation> {
    let source = snapshot.source(file_id).ok()?;
    let clamped = byte_offset.min(source.text().len());
    let (line_idx, col_idx) = source.lines().byte_to_line_column(clamped)?;
    Some(TypstSourceLocation {
        path: snapshot.display_path(file_id),
        is_main_file: snapshot.is_main_file(file_id),
        byte_offset: clamped,
        line: line_idx + 1,
        col: col_idx + 1,
    })
}

fn map_diagnostic(world: &GmarkTypstWorld, diag: &SourceDiagnostic) -> TypstDiagnostic {
    let severity = match diag.severity {
        Severity::Error => TypstDiagnosticSeverity::Error,
        Severity::Warning => TypstDiagnosticSeverity::Warning,
    };
    let hints = diag
        .hints
        .iter()
        .map(|hint| hint.v.to_string())
        .collect::<Vec<_>>();
    let span_id = diag.span.id();
    let span_range = world.range(diag.span);
    let path = span_id.and_then(|id| world.display_path(id));
    let is_main_file = span_id.is_some_and(|id| world.is_main_file(id));
    let (line, col) = match (span_id, span_range.as_ref()) {
        (Some(id), Some(range)) => world
            .source(id)
            .ok()
            .and_then(|source| source.lines().byte_to_line_column(range.start))
            .map(|(line_idx, col_idx)| (Some(line_idx + 1), Some(col_idx + 1)))
            .unwrap_or((None, None)),
        _ => (None, None),
    };

    TypstDiagnostic {
        severity,
        message: diag.message.to_string(),
        hints,
        path,
        is_main_file,
        line,
        col,
        span_range,
    }
}
