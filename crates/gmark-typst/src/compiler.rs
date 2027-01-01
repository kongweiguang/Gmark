// @author kongweiguang

//! Incremental Typst compilation, page rasterization, outline extraction, and click-to-source jump.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use typst::World as _;
use typst::WorldExt as _;
use typst::diag::{Severity, SourceDiagnostic};
use typst::foundations::{NativeElement, StyleChain};
use typst::introspection::{Introspector as _, PagedPosition};
use typst::model::HeadingElem;
use typst::utils::Scalar;
use typst_layout::PagedDocument;
use typst_render::RenderOptions;

pub use crate::pixel::{
    RenderedPageBgra, RenderedPageRgba, TypstPreviewTone, premultiplied_rgba_to_straight_bgra,
    premultiplied_rgba_to_straight_bgra_with_tone, premultiplied_rgba_to_straight_rgba,
};
pub use crate::sync::{jump_from_click, jump_from_cursor};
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
    pub(crate) sync_index: std::sync::OnceLock<Arc<crate::sync::SyncIndex>>,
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

/// It indicates that the project itself can provide a clear set of recovery actions for diagnosing problems.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypstPackageRecovery {
    DownloadsDisabled,
    IsolatedDocument,
}

impl TypstDiagnostic {
    /// Strictly validate the complete message and package identifier defined in the project, to avoid misidentifying ordinary compilation errors as package errors.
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
        } else {
            let spec = self.message
                .strip_prefix("failed to load package (Save the document and use Workspace sandbox to load ")?
                .strip_suffix(')')?;
            (spec, TypstPackageRecovery::IsolatedDocument)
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

/// Minimum compiles within a single editing session before considering cache eviction.
const COMEMO_SESSION_EVICT_INTERVAL: u64 = 32;
/// Minimum cooldown between global `comemo::evict` sweeps so active tabs never thrash each other.
const COMEMO_GLOBAL_EVICT_COOLDOWN: Duration = Duration::from_secs(30);
/// Generous max age passed to `comemo::evict` so recently used sibling tabs stay warm.
const COMEMO_EVICT_MAX_AGE: usize = 30;

/// Global cooldown tracker paired with per-session compile counts to keep Typst's
/// process-wide memoization cache bounded without cross-session thrashing.
#[derive(Default)]
struct ComemoEvictionState {
    last_evicted_at: Option<Instant>,
}

impl ComemoEvictionState {
    /// Returns `true` (and records `now`) only when the calling session hits its interval
    /// and the global cooldown has elapsed.
    fn should_evict(
        &mut self,
        session_compile_count: u64,
        interval: u64,
        cooldown: Duration,
        now: Instant,
    ) -> bool {
        if interval == 0
            || session_compile_count == 0
            || !session_compile_count.is_multiple_of(interval)
        {
            return false;
        }
        if let Some(last) = self.last_evicted_at
            && now.saturating_duration_since(last) < cooldown
        {
            return false;
        }
        self.last_evicted_at = Some(now);
        true
    }
}

fn maybe_evict_comemo(session_compile_count: u64) {
    if session_compile_count == 0
        || !session_compile_count.is_multiple_of(COMEMO_SESSION_EVICT_INTERVAL)
    {
        return;
    }
    static STATE: OnceLock<Mutex<ComemoEvictionState>> = OnceLock::new();
    let mut guard = STATE
        .get_or_init(|| Mutex::new(ComemoEvictionState::default()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.should_evict(
        session_compile_count,
        COMEMO_SESSION_EVICT_INTERVAL,
        COMEMO_GLOBAL_EVICT_COOLDOWN,
        Instant::now(),
    ) {
        drop(guard);
        typst::comemo::evict(COMEMO_EVICT_MAX_AGE);
    }
}

/// Reusable compilation session that preserves Typst's incremental `Source` tree across edits.
pub struct TypstCompilerSession {
    world: Arc<GmarkTypstWorld>,
    compile_count: AtomicU64,
}

impl std::fmt::Debug for TypstCompilerSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("TypstCompilerSession").finish()
    }
}

impl TypstCompilerSession {
    /// The old call entry points are disabled by default, ensuring that the existing offline semantics of the calling party remain intact.
    #[must_use]
    pub fn new(initial_source: &str, mode: TypstWorldMode) -> Self {
        Self::new_with_package_downloads(initial_source, mode, false)
    }

    /// The download is authorized explicitly by the caller. This ensures that the old entry point remains offline, while also allowing both previewing and exporting to use the same policies.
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

    /// Using shared tokens allows undoing authorizations for sessions that are currently queued or being downloaded.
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
            compile_count: AtomicU64::new(0),
        }
    }

    /// The export has been authorized to access the network, but if the permission is canceled, downloading and publishing new packages cannot be started or continued.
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
            compile_count: AtomicU64::new(0),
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
        let result = compile_with_world(Arc::clone(&self.world));
        let count = self.compile_count.fetch_add(1, Ordering::Relaxed) + 1;
        maybe_evict_comemo(count);
        result
    }

    /// Incrementally replaces the main source text and recompiles.
    #[must_use]
    pub fn update_and_compile(&self, new_source: &str) -> TypstCompileResult {
        self.world.update_main_source(new_source);
        let result = compile_with_world(Arc::clone(&self.world));
        let count = self.compile_count.fetch_add(1, Ordering::Relaxed) + 1;
        maybe_evict_comemo(count);
        result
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
                document: Some(CompiledTypstDoc {
                    document,
                    snapshot,
                    sync_index: std::sync::OnceLock::new(),
                }),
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

    // One-shot compiles (`compile_document`) intentionally do not evict the global comemo
    // cache so exports and thumbnails never thrash warm interactive editor sessions.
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

/// Calculate the maximum safe render ratio that does not exceed the upper limits of the preview
/// rasterization single side ([`MAX_PREVIEW_RENDER_EDGE`]) and the total pixels
/// ([`MAX_PREVIEW_RENDER_PIXELS`]). This prevents blank page rendering due to excessive scaling or
/// long pages in `height: auto`.
#[must_use]
pub fn clamp_preview_render_scale(width_pt: f32, height_pt: f32, requested_scale: f32) -> f32 {
    if !requested_scale.is_finite() || requested_scale <= 0.0 {
        return 1.0;
    }
    let w = width_pt.max(1.0) as f64;
    let h = height_pt.max(1.0) as f64;
    // Leave a margin of 0.5px for rounding purposes, ensuring that `(scale * dim).round()` is strictly less than or equal to MAX_PREVIEW_RENDER_EDGE.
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

/// Fast, deterministic, endian-independent 64-bit hasher for Typst page-frame fingerprinting.
///
/// Replaces SHA-256 (which is cryptographically overkill and clones its full compression state
/// per page) with 8-byte word mixing + FNV-1a prime + Murmur3 `fmix64` avalanche finalization.
struct FrameContentHasher {
    state: u64,
    bytes_written: u64,
}

impl FrameContentHasher {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    const fn new() -> Self {
        Self {
            state: Self::OFFSET_BASIS,
            bytes_written: 0,
        }
    }

    #[inline]
    fn mix_word(&mut self, word: u64) {
        self.state = (self.state ^ word)
            .rotate_left(17)
            .wrapping_mul(Self::PRIME);
    }

    /// MurmurHash3 64-bit finalizer (`fmix64`) for uniform bit distribution.
    #[inline]
    fn fmix64(mut value: u64) -> u64 {
        value ^= value >> 33;
        value = value.wrapping_mul(0xff51_afd7_ed55_8ccd);
        value ^= value >> 33;
        value = value.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
        value ^= value >> 33;
        value
    }
}

impl Hasher for FrameContentHasher {
    #[inline]
    fn finish(&self) -> u64 {
        Self::fmix64(self.state ^ self.bytes_written)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        self.bytes_written = self.bytes_written.wrapping_add(bytes.len() as u64);
        let (chunks, remainder) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.mix_word(u64::from_le_bytes(*chunk));
        }
        if !remainder.is_empty() {
            let mut tail = [0u8; 8];
            tail[..remainder.len()].copy_from_slice(remainder);
            self.mix_word(u64::from_le_bytes(tail));
            // Fold remainder length so trailing zero bytes still produce distinct hashes.
            self.mix_word(remainder.len() as u64);
        }
    }
}

fn extract_page_meta(document: &PagedDocument) -> Vec<TypstPageMeta> {
    document
        .pages()
        .iter()
        .enumerate()
        .map(|(index, page)| {
            let size = page.frame.size();
            let mut hasher = FrameContentHasher::new();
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

#[cfg(test)]
#[path = "../tests/unit/compiler.rs"]
mod tests;
