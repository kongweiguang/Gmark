// @author kongweiguang

//! PDF, SVG, paged PNG, and long-image PNG export with OOM guards and cancellation.

use std::io::Cursor;

use typst::utils::Scalar;
use typst_pdf::PdfOptions;
use typst_render::RenderOptions;
use typst_svg::SvgOptions;

use crate::compiler::{CompiledTypstDoc, premultiplied_rgba_to_straight_rgba};
use crate::{NoopCancellation, TypstCancellation, TypstError, TypstResult};

/// Default long-image PNG page width in Typst points (`1280 CSS px` at 96 dpi = `960 pt`).
pub const LONG_IMAGE_DEFAULT_WIDTH_PT: f32 = 960.0;
/// Default PNG export resolution in pixels per inch (`144 ppi = 2.0 px/pt`).
pub const DEFAULT_PNG_PPI: f32 = 144.0;
/// Maximum total pixel budget per rendered PNG (64M pixels, ~256 MiB RGBA peak).
pub const MAX_PNG_PIXELS: u64 = 64_000_000;
/// Maximum width or height edge allowed for a single PNG output.
pub const MAX_PNG_EDGE: u32 = 32_768;

/// Scale fallback steps attempted when a document exceeds [`MAX_PNG_PIXELS`] or [`MAX_PNG_EDGE`].
const SCALE_FALLBACK_STEPS: &[f32] = &[2.0, 1.5, 1.0];

/// Configuration for PNG page and long-image export.
#[derive(Clone, Debug, PartialEq)]
pub struct PngExportOptions {
    /// Target resolution in pixels per inch (default `144.0` = 2x at 72 pt/in).
    pub ppi: f32,
    /// Vertical gap in Typst points between stitched pages when exporting a multi-page long PNG.
    pub page_gap_pt: f32,
    /// Optional RGBA background fill used for inter-page gaps when stitching multiple pages.
    pub gap_fill_rgba: [u8; 4],
    /// Maximum pixel budget (defaults to [`MAX_PNG_PIXELS`]).
    pub max_pixels: u64,
    /// Maximum edge dimension in pixels (defaults to [`MAX_PNG_EDGE`]).
    pub max_edge: u32,
}

impl Default for PngExportOptions {
    fn default() -> Self {
        Self {
            ppi: DEFAULT_PNG_PPI,
            page_gap_pt: 0.0,
            gap_fill_rgba: [255, 255, 255, 255],
            max_pixels: MAX_PNG_PIXELS,
            max_edge: MAX_PNG_EDGE,
        }
    }
}

/// Output of a PNG export operation, including final dimensions and effective scale.
#[derive(Clone, Debug, PartialEq)]
pub struct PngExportResult {
    /// Encoded PNG bytes starting with the `\x89PNG\r\n\x1a\n` signature.
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// Actual pixels-per-point scale applied after any OOM step-down (`2.0 -> 1.5 -> 1.0`).
    pub applied_scale: f32,
}

/// Exports a compiled Typst document to PDF bytes (preserving heading bookmarks/outline).
pub fn export_pdf(doc: &CompiledTypstDoc) -> TypstResult<Vec<u8>> {
    export_pdf_cancellable(doc, &NoopCancellation)
}

/// Exports a compiled Typst document to PDF bytes while honoring cancellation.
pub fn export_pdf_cancellable(
    doc: &CompiledTypstDoc,
    cancelled: &dyn TypstCancellation,
) -> TypstResult<Vec<u8>> {
    check_cancelled(cancelled)?;
    let options = PdfOptions::default();
    let pdf_bytes = typst_pdf::pdf(doc.paged_document(), &options).map_err(|errors| {
        let message = errors
            .iter()
            .map(|diag| diag.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        TypstError::ExportFailed(format!("PDF export failed: {message}"))
    })?;
    check_cancelled(cancelled)?;
    Ok(pdf_bytes)
}

/// Exports every page of a compiled Typst document as standalone SVG strings.
pub fn export_svg_pages(doc: &CompiledTypstDoc) -> TypstResult<Vec<String>> {
    export_svg_pages_cancellable(doc, &NoopCancellation)
}

/// Exports every page of a compiled Typst document as SVG strings while honoring cancellation.
pub fn export_svg_pages_cancellable(
    doc: &CompiledTypstDoc,
    cancelled: &dyn TypstCancellation,
) -> TypstResult<Vec<String>> {
    let pages = doc.paged_document().pages();
    let options = SvgOptions::default();
    let mut output = Vec::with_capacity(pages.len());
    for page in pages {
        check_cancelled(cancelled)?;
        output.push(typst_svg::svg(page, &options));
    }
    Ok(output)
}

/// Exports each page of a compiled Typst document as its own PNG image.
pub fn export_png_pages(
    doc: &CompiledTypstDoc,
    options: &PngExportOptions,
    cancelled: &dyn TypstCancellation,
) -> TypstResult<Vec<PngExportResult>> {
    let requested_scale = validate_png_options(options)?;
    let pages = doc.paged_document().pages();
    if pages.is_empty() {
        return Ok(Vec::new());
    }

    let mut results = Vec::with_capacity(pages.len());
    for page in pages {
        check_cancelled(cancelled)?;
        let size = page.frame.size();
        let (scale, _width, _height) = select_safe_scale(
            size.x.to_pt() as f32,
            size.y.to_pt() as f32,
            requested_scale,
            options,
        )?;
        let render_opts = RenderOptions {
            pixel_per_pt: Scalar::new(f64::from(scale)),
            render_bleed: false,
        };
        let pixmap = typst_render::render(page, &render_opts);
        check_cancelled(cancelled)?;
        let straight_rgba = premultiplied_rgba_to_straight_rgba(pixmap.data());
        let png_bytes = encode_rgba_png(pixmap.width(), pixmap.height(), &straight_rgba)?;
        results.push(PngExportResult {
            png_bytes,
            width: pixmap.width(),
            height: pixmap.height(),
            applied_scale: scale,
        });
    }
    Ok(results)
}

/// Exports a compiled Typst document as a single continuous vertical PNG image.
///
/// Automatically steps scale down (`requested -> 1.5 -> 1.0`) when needed to stay within
/// `options.max_pixels` and `options.max_edge`, returning [`TypstError::RenderTooLarge`]
/// instead of risking OOM on oversized documents.
pub fn export_long_png(
    doc: &CompiledTypstDoc,
    options: &PngExportOptions,
    cancelled: &dyn TypstCancellation,
) -> TypstResult<PngExportResult> {
    let requested_scale = validate_png_options(options)?;
    check_cancelled(cancelled)?;
    let pages = doc.paged_document().pages();
    if pages.is_empty() {
        return Err(TypstError::ExportFailed(
            "cannot export PNG from an empty document".to_owned(),
        ));
    }

    let gap_pt = options.page_gap_pt.max(0.0);
    let max_width_pt = pages
        .iter()
        .map(|page| page.frame.size().x.to_pt() as f32)
        .fold(0.0_f32, f32::max);
    let total_height_pt = pages
        .iter()
        .map(|page| page.frame.size().y.to_pt() as f32)
        .sum::<f32>()
        + gap_pt * pages.len().saturating_sub(1) as f32;

    let (scale, _, _) = select_safe_scale(max_width_pt, total_height_pt, requested_scale, options)?;

    let render_opts = RenderOptions {
        pixel_per_pt: Scalar::new(f64::from(scale)),
        render_bleed: false,
    };

    if pages.len() == 1 {
        check_cancelled(cancelled)?;
        let pixmap = typst_render::render(&pages[0], &render_opts);
        check_cancelled(cancelled)?;
        let straight_rgba = premultiplied_rgba_to_straight_rgba(pixmap.data());
        let png_bytes = encode_rgba_png(pixmap.width(), pixmap.height(), &straight_rgba)?;
        return Ok(PngExportResult {
            png_bytes,
            width: pixmap.width(),
            height: pixmap.height(),
            applied_scale: scale,
        });
    }

    let gap_px = (scale * gap_pt).round().max(0.0) as u32;
    let mut rendered_pages = Vec::with_capacity(pages.len());
    let mut final_width = 0_u32;
    let mut final_height = 0_u64;

    for (index, page) in pages.iter().enumerate() {
        check_cancelled(cancelled)?;
        let pixmap = typst_render::render(page, &render_opts);
        final_width = final_width.max(pixmap.width());
        final_height = final_height.saturating_add(u64::from(pixmap.height()));
        if index + 1 < pages.len() {
            final_height = final_height.saturating_add(u64::from(gap_px));
        }
        rendered_pages.push(pixmap);
    }

    if final_width == 0
        || final_height == 0
        || final_width > options.max_edge
        || final_height > u64::from(options.max_edge)
        || u64::from(final_width).saturating_mul(final_height) > options.max_pixels
    {
        return Err(TypstError::RenderTooLarge {
            width: final_width,
            height: final_height.min(u64::from(u32::MAX)) as u32,
            max_edge: options.max_edge,
            max_pixels: options.max_pixels,
        });
    }

    let final_height_u32 = final_height as u32;
    let total_bytes = (final_width as usize)
        .checked_mul(final_height_u32 as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(TypstError::RenderTooLarge {
            width: final_width,
            height: final_height_u32,
            max_edge: options.max_edge,
            max_pixels: options.max_pixels,
        })?;

    let mut canvas = vec![0_u8; total_bytes];
    for pixel in canvas.as_chunks_mut::<4>().0 {
        *pixel = options.gap_fill_rgba;
    }

    let row_stride = final_width as usize * 4;
    let mut cursor_y = 0_usize;
    for pixmap in rendered_pages {
        check_cancelled(cancelled)?;
        let page_rgba = premultiplied_rgba_to_straight_rgba(pixmap.data());
        let page_w = pixmap.width() as usize;
        let page_h = pixmap.height() as usize;
        let x_offset = ((final_width as usize).saturating_sub(page_w) / 2) * 4;
        let src_stride = page_w * 4;

        for row in 0..page_h {
            let src_start = row * src_stride;
            let dst_start = (cursor_y + row) * row_stride + x_offset;
            canvas[dst_start..dst_start + src_stride]
                .copy_from_slice(&page_rgba[src_start..src_start + src_stride]);
        }
        cursor_y += page_h + gap_px as usize;
    }

    check_cancelled(cancelled)?;
    let png_bytes = encode_rgba_png(final_width, final_height_u32, &canvas)?;
    Ok(PngExportResult {
        png_bytes,
        width: final_width,
        height: final_height_u32,
        applied_scale: scale,
    })
}

fn validate_png_options(options: &PngExportOptions) -> TypstResult<f32> {
    if !options.ppi.is_finite() || options.ppi <= 0.0 {
        return Err(TypstError::InvalidParameter(format!(
            "PNG ppi must be positive and finite, got {}",
            options.ppi
        )));
    }
    if options.max_edge == 0 || options.max_pixels == 0 {
        return Err(TypstError::InvalidParameter(
            "PNG max_edge and max_pixels must be greater than zero".to_owned(),
        ));
    }
    Ok(options.ppi / 72.0)
}

fn select_safe_scale(
    width_pt: f32,
    height_pt: f32,
    requested_scale: f32,
    options: &PngExportOptions,
) -> TypstResult<(f32, u32, u32)> {
    let mut candidates = Vec::with_capacity(1 + SCALE_FALLBACK_STEPS.len());
    candidates.push(requested_scale);
    for &step in SCALE_FALLBACK_STEPS {
        if step < requested_scale - 0.001
            && !candidates
                .iter()
                .any(|existing| (*existing - step).abs() < 0.001)
        {
            candidates.push(step);
        }
    }

    let mut last_dims = (0_u32, 0_u32);
    for candidate in candidates {
        let pxw = (f64::from(candidate) * f64::from(width_pt))
            .round()
            .max(1.0);
        let pxh = (f64::from(candidate) * f64::from(height_pt))
            .round()
            .max(1.0);
        if !pxw.is_finite() || !pxh.is_finite() {
            continue;
        }
        let pxw_u64 = pxw.min(u64::MAX as f64) as u64;
        let pxh_u64 = pxh.min(u64::MAX as f64) as u64;
        last_dims = (
            pxw_u64.min(u64::from(u32::MAX)) as u32,
            pxh_u64.min(u64::from(u32::MAX)) as u32,
        );
        let pixels = pxw_u64.saturating_mul(pxh_u64);
        if pxw_u64 <= u64::from(options.max_edge)
            && pxh_u64 <= u64::from(options.max_edge)
            && pixels <= options.max_pixels
        {
            return Ok((candidate, pxw_u64 as u32, pxh_u64 as u32));
        }
    }

    Err(TypstError::RenderTooLarge {
        width: last_dims.0,
        height: last_dims.1,
        max_edge: options.max_edge,
        max_pixels: options.max_pixels,
    })
}

fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> TypstResult<Vec<u8>> {
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(Cursor::new(&mut bytes), width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|err| TypstError::ExportFailed(format!("PNG header encode failed: {err}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|err| TypstError::ExportFailed(format!("PNG data encode failed: {err}")))?;
    }
    Ok(bytes)
}

fn check_cancelled(cancelled: &dyn TypstCancellation) -> TypstResult<()> {
    if cancelled.is_cancelled() {
        Err(TypstError::Cancelled)
    } else {
        Ok(())
    }
}
