// @author kongweiguang

//! Default pure-Rust Typst export backend wired into `gmark-export`.
//!
//! Bridges `ExportRequest` / `ExportTheme` / `ExportCancellation` into `gmark-typst`,
//! injecting `ratex-svg` math, Mermaid SVG diagrams, sandboxed local images, and
//! localized resource cards via `PreRenderedAssetProvider` with zero circular dependencies.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::AtomicBool};

use anyhow::{anyhow, bail};
use gmark_markdown::{ResourceLocation, StandardMediaKind};
use gmark_typst::{
    NoopAssetProvider, PngExportOptions, PreRenderedAssetProvider, PreRenderedImage,
    PreRenderedMathSvg, ResourceCardInfo, TypstCancellation, TypstColor, TypstCompileResult,
    TypstCompilerSession, TypstDiagnosticSeverity, TypstMarkdownColors, TypstMarkdownTheme,
    TypstPageMode, TypstPaperSize, TypstWorldMode, compile_document, export_long_png,
    export_pdf_cancellable, export_svg_pages_cancellable, markdown_to_typst_cancellable,
    typst_to_markdown,
};

use crate::images::{read_bounded_regular_image, resolve_local_image_path_with_root};
use crate::resources::{is_file_uri_destination, is_safe_export_url, standalone_media_line};
use crate::templates::{ResolvedExportTemplate, parse_hex_color};
use crate::{
    ExportBackend, ExportCancellation, ExportColor, ExportColorScheme, ExportMediaMode,
    ExportOptions, ExportRequest, ExportTheme,
};

/// Default pure-Rust Typst [`ExportBackend`] used when [`crate::ExportEngine::Typst`] is selected.
#[derive(Clone, Copy, Debug, Default)]
pub struct TypstExportBackend;

impl ExportBackend for TypstExportBackend {
    fn render_pdf(
        &self,
        request: &ExportRequest<'_>,
        cancelled: &dyn ExportCancellation,
    ) -> anyhow::Result<Vec<u8>> {
        let cancel_bridge = CancellationBridge(cancelled);
        check_cancelled(cancelled)?;
        let resolved_theme =
            resolve_typst_export_theme(request.theme, request.options.template.as_ref());
        let (paper_size, typst_theme) = export_theme_to_typst(
            &resolved_theme,
            request.options.paper_size,
            false,
            request.options.template.as_ref(),
        );
        let provider = ExportAssetProvider::new(request, &resolved_theme);
        let generated = markdown_to_typst_cancellable(
            request.markdown,
            &typst_theme,
            TypstPageMode::Paged(paper_size),
            &provider,
            &cancel_bridge,
        )
        .map_err(|err| anyhow!("failed to convert Markdown to Typst: {err}"))?;
        check_cancelled(cancelled)?;
        let compiled = compile_document(
            &generated.typst_source,
            TypstWorldMode::OfflineExport {
                virtual_assets: generated.virtual_assets,
            },
        );
        let doc = unwrap_compiled_doc(compiled)?;
        check_cancelled(cancelled)?;
        export_pdf_cancellable(&doc, &cancel_bridge)
            .map_err(|err| anyhow!("failed to export Typst PDF: {err}"))
    }

    fn render_png(
        &self,
        request: &ExportRequest<'_>,
        cancelled: &dyn ExportCancellation,
    ) -> anyhow::Result<Vec<u8>> {
        let cancel_bridge = CancellationBridge(cancelled);
        check_cancelled(cancelled)?;
        let resolved_theme =
            resolve_typst_export_theme(request.theme, request.options.template.as_ref());
        let (_, typst_theme) = export_theme_to_typst(
            &resolved_theme,
            request.options.paper_size,
            false,
            request.options.template.as_ref(),
        );
        let provider = ExportAssetProvider::new(request, &resolved_theme);
        let generated = markdown_to_typst_cancellable(
            request.markdown,
            &typst_theme,
            TypstPageMode::long_image_default(),
            &provider,
            &cancel_bridge,
        )
        .map_err(|err| anyhow!("failed to convert Markdown to Typst: {err}"))?;
        check_cancelled(cancelled)?;
        let compiled = compile_document(
            &generated.typst_source,
            TypstWorldMode::OfflineExport {
                virtual_assets: generated.virtual_assets,
            },
        );
        let doc = unwrap_compiled_doc(compiled)?;
        check_cancelled(cancelled)?;
        let png = export_long_png(&doc, &PngExportOptions::default(), &cancel_bridge)
            .map_err(|err| anyhow!("failed to export Typst PNG: {err}"))?;
        Ok(png.png_bytes)
    }
}

/// Converts a Markdown [`ExportRequest`] into a standalone, portable `.typ` source document.
///
/// Uses `portable_fonts = true` and `NoopAssetProvider` so the exported `.typ` file contains
/// no dangling in-memory virtual asset paths and compiles cleanly on other machines.
pub fn render_typst_source(
    request: &ExportRequest<'_>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<String> {
    check_cancelled(cancelled)?;
    let cancel_bridge = CancellationBridge(cancelled);
    let resolved_theme =
        resolve_typst_export_theme(request.theme, request.options.template.as_ref());
    let (paper_size, typst_theme) = export_theme_to_typst(
        &resolved_theme,
        request.options.paper_size,
        true,
        request.options.template.as_ref(),
    );
    let generated = markdown_to_typst_cancellable(
        request.markdown,
        &typst_theme,
        TypstPageMode::Paged(paper_size),
        &NoopAssetProvider,
        &cancel_bridge,
    )
    .map_err(|err| anyhow!("failed to convert Markdown to Typst source: {err}"))?;
    Ok(generated.typst_source)
}

/// Converts native Typst document source into clean, editable GitHub-Flavored Markdown.
#[must_use]
pub fn render_typst_doc_markdown(source: &str) -> String {
    typst_to_markdown(source)
}

/// Compiles native Typst document source directly to PDF bytes inside the workspace sandbox.
pub fn render_typst_doc_pdf(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    render_typst_doc_pdf_with_shadows(source, root_dir, main_path, &HashMap::new(), cancelled)
}

/// Compiles native Typst document source to PDF bytes, overlaying unsaved sibling `.typ` shadow
/// buffers strictly when `root_dir` is `Some` (never in `CurrentFileOnly` or untitled sandboxes).
pub fn render_typst_doc_pdf_with_shadows(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    shadows: &HashMap<PathBuf, String>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    render_typst_doc_pdf_with_package_policy(source, root_dir, main_path, shadows, None, cancelled)
}

/// Explicitly pass package-download permission at export time, never bypassing desktop settings or changing legacy callers' offline default.
pub fn render_typst_doc_pdf_with_package_policy(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    shadows: &HashMap<PathBuf, String>,
    download_cancellation: Option<Arc<AtomicBool>>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    check_cancelled(cancelled)?;
    let cancel_bridge = CancellationBridge(cancelled);
    let doc =
        compile_typst_doc_for_export(source, root_dir, main_path, shadows, download_cancellation)?;
    check_cancelled(cancelled)?;
    export_pdf_cancellable(&doc, &cancel_bridge)
        .map_err(|err| anyhow!("failed to export Typst PDF: {err}"))
}

/// Compiles native Typst document source directly to PNG bytes inside the workspace sandbox.
pub fn render_typst_doc_png(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    render_typst_doc_png_with_shadows(source, root_dir, main_path, &HashMap::new(), cancelled)
}

/// Compiles native Typst document source to PNG bytes, overlaying unsaved sibling `.typ` shadow
/// buffers strictly when `root_dir` is `Some`.
pub fn render_typst_doc_png_with_shadows(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    shadows: &HashMap<PathBuf, String>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    render_typst_doc_png_with_package_policy(source, root_dir, main_path, shadows, None, cancelled)
}

/// All native image exports share the preview's package permission and sandbox boundaries.
pub fn render_typst_doc_png_with_package_policy(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    shadows: &HashMap<PathBuf, String>,
    download_cancellation: Option<Arc<AtomicBool>>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<u8>> {
    check_cancelled(cancelled)?;
    let cancel_bridge = CancellationBridge(cancelled);
    let doc =
        compile_typst_doc_for_export(source, root_dir, main_path, shadows, download_cancellation)?;
    check_cancelled(cancelled)?;
    let png = export_long_png(&doc, &PngExportOptions::default(), &cancel_bridge)
        .map_err(|err| anyhow!("failed to export Typst PNG: {err}"))?;
    Ok(png.png_bytes)
}

/// Compiles native Typst document source directly to per-page SVG strings inside the workspace sandbox.
pub fn render_typst_doc_svg(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<String>> {
    render_typst_doc_svg_with_shadows(source, root_dir, main_path, &HashMap::new(), cancelled)
}

/// Compiles native Typst document source to per-page SVG strings, overlaying unsaved sibling `.typ`
/// shadow buffers strictly when `root_dir` is `Some`.
pub fn render_typst_doc_svg_with_shadows(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    shadows: &HashMap<PathBuf, String>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<String>> {
    render_typst_doc_svg_with_package_policy(source, root_dir, main_path, shadows, None, cancelled)
}

/// SVG export uses the same compile strategy, staying consistent with PDF, PNG, and preview.
pub fn render_typst_doc_svg_with_package_policy(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    shadows: &HashMap<PathBuf, String>,
    download_cancellation: Option<Arc<AtomicBool>>,
    cancelled: &dyn ExportCancellation,
) -> anyhow::Result<Vec<String>> {
    check_cancelled(cancelled)?;
    let cancel_bridge = CancellationBridge(cancelled);
    let doc =
        compile_typst_doc_for_export(source, root_dir, main_path, shadows, download_cancellation)?;
    check_cancelled(cancelled)?;
    export_svg_pages_cancellable(&doc, &cancel_bridge)
        .map_err(|err| anyhow!("failed to export Typst SVG: {err}"))
}

/// Keep a single compile entry point so all export formats share path, shadow-file, and networking policies.
fn compile_typst_doc_for_export(
    source: &str,
    root_dir: Option<&Path>,
    main_path: Option<&Path>,
    shadows: &HashMap<PathBuf, String>,
    download_cancellation: Option<Arc<AtomicBool>>,
) -> anyhow::Result<gmark_typst::CompiledTypstDoc> {
    let mode = TypstWorldMode::WorkspaceFile {
        root_dir: root_dir.map(Path::to_path_buf),
        main_path: main_path.map(Path::to_path_buf),
    };
    let session = match download_cancellation {
        Some(cancelled) => {
            TypstCompilerSession::new_with_package_cancellation(source, mode, cancelled)
        }
        None => TypstCompilerSession::new(source, mode),
    };
    if root_dir.is_some() && !shadows.is_empty() {
        session.set_shadow_files(shadows);
    }
    let compiled = session.compile();
    unwrap_compiled_doc(compiled)
}

struct CancellationBridge<'a>(&'a dyn ExportCancellation);

impl TypstCancellation for CancellationBridge<'_> {
    fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

fn check_cancelled(cancelled: &dyn ExportCancellation) -> anyhow::Result<()> {
    if cancelled.is_cancelled() {
        bail!("export cancelled");
    }
    Ok(())
}

fn unwrap_compiled_doc(
    compiled: TypstCompileResult,
) -> anyhow::Result<gmark_typst::CompiledTypstDoc> {
    if let Some(doc) = compiled.document {
        return Ok(doc);
    }
    let summary = compiled
        .diagnostics
        .iter()
        .filter(|diag| diag.severity == TypstDiagnosticSeverity::Error)
        .map(|diag| match (diag.line, diag.col) {
            (Some(line), Some(col)) => format!("line {line}:{col}: {}", diag.message),
            _ => diag.message.clone(),
        })
        .collect::<Vec<_>>()
        .join("; ");
    if summary.is_empty() {
        bail!("Typst compilation produced no document")
    } else {
        bail!("Typst compilation failed: {summary}")
    }
}

/// Applies Typst template color overrides onto a resolved [`ExportTheme`] so
/// Typst layout, LaTeX math SVGs, and Mermaid diagrams share one color palette.
fn resolve_typst_export_theme(
    theme: &ExportTheme,
    template: Option<&ResolvedExportTemplate>,
) -> ExportTheme {
    let mut resolved = theme.clone();
    let Some(cfg) = template
        .filter(|entry| entry.target().supports_typst())
        .map(ResolvedExportTemplate::typst)
    else {
        return resolved;
    };
    if let Some(accent) = cfg.accent_color.as_deref().and_then(parse_hex_color) {
        resolved.colors.link = accent;
    }
    if let Some(bg) = cfg.background_color.as_deref().and_then(parse_hex_color) {
        resolved.colors.background = bg;
        resolved.colors.table_cell_background = bg;
        resolved.color_scheme = if to_typst_color(bg).is_dark() {
            ExportColorScheme::Dark
        } else {
            ExportColorScheme::Light
        };
    }
    if let Some(fg) = cfg.text_color.as_deref().and_then(parse_hex_color) {
        resolved.colors.text = fg;
        resolved.colors.heading = [fg; 6];
    }
    resolved
}

/// Maps UI-neutral [`ExportTheme`] tokens and optional structured template overrides into
/// resolved `(TypstPaperSize, TypstMarkdownTheme)` parameters.
fn export_theme_to_typst(
    theme: &ExportTheme,
    paper_size: TypstPaperSize,
    portable_fonts: bool,
    template: Option<&ResolvedExportTemplate>,
) -> (TypstPaperSize, TypstMarkdownTheme) {
    let tpl = template
        .filter(|entry| entry.target().supports_typst())
        .map(ResolvedExportTemplate::typst);
    let effective_paper = tpl
        .and_then(|cfg| cfg.paper_size)
        .map(crate::templates::export_paper_size_to_typst)
        .unwrap_or(paper_size);
    let c = &theme.colors;
    let t = &theme.typography;
    let d = &theme.dimensions;
    let px_to_pt = |px: f32, min: f32, max: f32| (px * 0.75).clamp(min, max);
    let mm_to_pt = |mm: f32| mm * 72.0 / 25.4;

    let colors = TypstMarkdownColors {
        background: to_typst_color(c.background),
        text: to_typst_color(c.text),
        muted: to_typst_color(c.muted),
        link: to_typst_color(c.link),
        border: to_typst_color(c.border),
        code_background: to_typst_color(c.code_background),
        code_text: to_typst_color(c.code_text),
        highlight_background: to_typst_color(c.highlight_background),
        table_header_background: to_typst_color(c.table_header_background),
        table_cell_background: to_typst_color(c.table_cell_background),
        quote_border: to_typst_color(c.quote_border),
        quote_text: to_typst_color(c.quote_text),
        callout_note_background: to_typst_color(c.callout_note_background),
        callout_note_border: to_typst_color(c.callout_note_border),
        callout_tip_background: to_typst_color(c.callout_tip_background),
        callout_tip_border: to_typst_color(c.callout_tip_border),
        callout_important_background: to_typst_color(c.callout_important_background),
        callout_important_border: to_typst_color(c.callout_important_border),
        callout_warning_background: to_typst_color(c.callout_warning_background),
        callout_warning_border: to_typst_color(c.callout_warning_border),
        callout_caution_background: to_typst_color(c.callout_caution_background),
        callout_caution_border: to_typst_color(c.callout_caution_border),
        heading: [
            to_typst_color(c.heading[0]),
            to_typst_color(c.heading[1]),
            to_typst_color(c.heading[2]),
            to_typst_color(c.heading[3]),
            to_typst_color(c.heading[4]),
            to_typst_color(c.heading[5]),
        ],
    };

    let dark_mode = theme.color_scheme == ExportColorScheme::Dark;

    let typst_theme = TypstMarkdownTheme {
        colors,
        font_family: tpl
            .and_then(|cfg| cfg.body_font_family.clone())
            .or_else(|| t.font_family.clone()),
        mono_font_family: tpl
            .and_then(|cfg| cfg.mono_font_family.clone())
            .or_else(|| t.mono_font_family.clone()),
        text_size_pt: tpl
            .and_then(|cfg| cfg.body_font_size_pt)
            .unwrap_or_else(|| px_to_pt(t.text_size, 8.0, 24.0)),
        line_height: tpl
            .and_then(|cfg| cfg.line_height_em)
            .unwrap_or_else(|| t.text_line_height.clamp(1.1, 2.5)),
        heading_sizes_pt: [
            px_to_pt(t.heading_sizes[0], 12.0, 42.0),
            px_to_pt(t.heading_sizes[1], 11.0, 36.0),
            px_to_pt(t.heading_sizes[2], 10.5, 30.0),
            px_to_pt(t.heading_sizes[3], 10.0, 26.0),
            px_to_pt(t.heading_sizes[4], 9.5, 22.0),
            px_to_pt(t.heading_sizes[5], 9.0, 20.0),
        ],
        code_size_pt: px_to_pt(t.code_size, 7.5, 20.0),
        callout_radius_pt: px_to_pt(d.callout_radius, 0.0, 16.0),
        code_radius_pt: px_to_pt(d.code_background_radius, 0.0, 16.0),
        portable_fonts,
        paper_size: effective_paper,
        dark_mode,
        margin_x_pt: tpl.and_then(|cfg| cfg.margin_x_mm).map(mm_to_pt),
        margin_y_pt: tpl.and_then(|cfg| cfg.margin_y_mm).map(mm_to_pt),
        justify: tpl.and_then(|cfg| cfg.justify),
        heading_numbering: tpl.and_then(|cfg| cfg.heading_numbering.clone()),
        header_text: tpl.and_then(|cfg| cfg.header_text.clone()),
        footer_text: tpl.and_then(|cfg| cfg.footer_text.clone()),
        show_page_numbers: tpl.and_then(|cfg| cfg.show_page_numbers),
    };
    (effective_paper, typst_theme)
}

fn to_typst_color(color: ExportColor) -> TypstColor {
    TypstColor::rgba(color.red, color.green, color.blue, color.alpha)
}

/// Asset provider injecting `gmark-export` math, Mermaid, local images, and resource cards
/// into `gmark-typst`'s Markdown converter without circular crate dependencies.
struct ExportAssetProvider<'a> {
    theme: &'a ExportTheme,
    base_dir: Option<&'a Path>,
    allowed_root: Option<&'a Path>,
    options: &'a ExportOptions,
}

impl<'a> ExportAssetProvider<'a> {
    fn new(request: &'a ExportRequest<'a>, theme: &'a ExportTheme) -> Self {
        Self {
            theme,
            base_dir: request.normalized_base_dir(),
            allowed_root: request.effective_allowed_root(),
            options: &request.options,
        }
    }
}

impl PreRenderedAssetProvider for ExportAssetProvider<'_> {
    fn render_math_svg(&self, latex: &str, display_mode: bool) -> Option<PreRenderedMathSvg> {
        let font_size = if display_mode {
            (self.theme.typography.text_size * 1.15).clamp(12.0, 32.0)
        } else {
            self.theme.typography.text_size.clamp(10.0, 28.0)
        };
        let rendered =
            crate::math::render_latex_svg_hex(latex, self.theme.colors.text, font_size).ok()?;
        let inline_height_em =
            ((rendered.total_height_em as f32) * crate::math::INLINE_MATH_SCALE).clamp(1.1, 4.5);
        let depth_ratio = if rendered.total_height_em > f64::EPSILON {
            (rendered.baseline_em / rendered.total_height_em).clamp(0.0, 0.75) as f32
        } else {
            rendered.depth_ratio
        };
        Some(PreRenderedMathSvg {
            svg: rendered.svg,
            depth_ratio,
            height_em: (!display_mode).then_some(inline_height_em),
        })
    }

    fn render_mermaid_svg(&self, source: &str) -> Option<String> {
        let palette = crate::mermaid::MermaidPalette::from_export_theme(self.theme);
        crate::mermaid::render_mermaid_svg(source, palette).ok()
    }

    fn load_local_image(&self, destination: &str) -> Option<PreRenderedImage> {
        if self.options.media_display.image != ExportMediaMode::Inline {
            return None;
        }
        let resolved =
            resolve_local_image_path_with_root(destination, self.base_dir, self.allowed_root)?;
        let ext = resolved.extension()?.to_string_lossy().to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg"
        ) {
            return None;
        }
        let bytes = read_bounded_regular_image(&resolved)?;
        Some(PreRenderedImage {
            extension: ext,
            bytes,
        })
    }

    fn resolve_resource_card(&self, line: &str) -> Option<ResourceCardInfo> {
        let (prefix, link) = standalone_media_line(line, self.base_dir)?;
        if !prefix.trim().is_empty() {
            return None;
        }
        let mode = self.options.media_display.effective_mode(&link);
        // Inline images are handled by `load_local_image` so they embed directly as figures.
        if link.is_image_syntax
            && link.kind == StandardMediaKind::Image
            && mode == ExportMediaMode::Inline
        {
            return None;
        }
        if mode == ExportMediaMode::Link {
            return None;
        }
        let locale = self.options.locale;
        let (subtitle, status, href) = match &link.location {
            ResourceLocation::Local(path) => {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("resource")
                    .to_owned();
                let status = if is_file_uri_destination(&link.destination) {
                    locale.status_unsupported_protocol()
                } else if resolve_local_image_path_with_root(
                    &link.destination,
                    self.base_dir,
                    self.allowed_root,
                )
                .is_some()
                {
                    locale.status_ready()
                } else {
                    locale.status_missing()
                };
                (name, status.to_owned(), None)
            }
            ResourceLocation::Url(url) => {
                let raw = url.as_str();
                let safe_href = is_safe_export_url(raw, true).then(|| raw.to_owned());
                let status = if safe_href.is_some() {
                    locale.status_online()
                } else {
                    locale.status_unsupported_protocol()
                };
                let subtitle = url.host_str().unwrap_or(raw).to_owned();
                (subtitle, status.to_owned(), safe_href)
            }
        };
        Some(ResourceCardInfo {
            kind_label: link.kind.badge_label().to_owned(),
            title: link.label,
            subtitle,
            status,
            href,
        })
    }
}
