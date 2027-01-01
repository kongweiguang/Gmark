// @author kongweiguang

//! PDF page region rasterization, BGRA pixel slicing, and box-filter downsampling.
//!
//! Outputs tightly packed BGRA8 buffers directly to match GPUI `RenderImage`'s native channel order,
//! so there is zero channel reordering and zero extra copying between the render thread and the view thread.

use pdfium_render::prelude::{
    PdfBitmap as PdfiumBitmap, PdfBitmapFormat, PdfPage, PdfRenderConfig, Pixels,
};

use super::PdfBitmap;

/// Rasterization request for a partial or whole page (in pixel coordinates, origin at the page's top-left corner).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RenderRegion {
    pub page_width: u32,
    pub page_height: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Render the target pixel region of the given `PdfPage` directly into a BGRA8 buffer pre-filled with a solid white background.
///
/// By using `clear_before_rendering(false)` and `set_reverse_byte_order(false)`,
/// PDFium is prevented from repeatedly filling negative-origin regions or performing redundant BGRA/RGBA byte flipping.
pub(crate) fn render_region(
    page: &PdfPage<'_>,
    region: RenderRegion,
    lcd_text: bool,
) -> Option<PdfBitmap> {
    if region.width == 0 || region.height == 0 || region.page_width == 0 || region.page_height == 0
    {
        return None;
    }

    let width_i32 = Pixels::try_from(region.width).ok()?;
    let height_i32 = Pixels::try_from(region.height).ok()?;
    let page_w_i32 = Pixels::try_from(region.page_width).ok()?;
    let page_h_i32 = Pixels::try_from(region.page_height).ok()?;
    let origin_x = Pixels::try_from(region.x).ok()?.checked_neg()?;
    let origin_y = Pixels::try_from(region.y).ok()?.checked_neg()?;

    let byte_len = usize::try_from(region.width)
        .ok()?
        .checked_mul(usize::try_from(region.height).ok()?)?
        .checked_mul(4)?;

    let mut bgra = vec![0xff_u8; byte_len];
    let config = PdfRenderConfig::new()
        .set_fixed_size(page_w_i32, page_h_i32)
        .set_origin(origin_x, origin_y)
        .clear_before_rendering(false)
        .set_reverse_byte_order(false)
        .use_lcd_text_rendering(lcd_text)
        .render_annotations(true);

    let rendered = {
        let Ok(mut bitmap) =
            PdfiumBitmap::from_bytes(width_i32, height_i32, PdfBitmapFormat::BGRA, &mut bgra)
        else {
            return None;
        };
        page.render_into_bitmap_with_config(&mut bitmap, &config)
            .is_ok()
    };

    if !rendered {
        return None;
    }

    Some(PdfBitmap {
        width: region.width,
        height: region.height,
        bgra,
    })
}

/// Crop a sub-rectangle tile from the full-page BGRA bitmap via per-row `copy_from_slice`.
///
/// If the requested region crosses the source image boundary it is automatically clamped to the valid range, never producing an out-of-bounds panic.
#[must_use]
pub fn slice_bitmap(src: &PdfBitmap, x: u32, y: u32, width: u32, height: u32) -> PdfBitmap {
    if src.width == 0 || src.height == 0 || width == 0 || height == 0 {
        return PdfBitmap {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        };
    }

    let copy_w = width.min(src.width.saturating_sub(x));
    let copy_h = height.min(src.height.saturating_sub(y));
    if copy_w == 0 || copy_h == 0 {
        return PdfBitmap {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        };
    }

    let src_stride = (src.width as usize).saturating_mul(4);
    let dst_stride = (copy_w as usize).saturating_mul(4);
    let Some(expected_src) = src_stride.checked_mul(src.height as usize) else {
        return PdfBitmap {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        };
    };
    if src.bgra.len() < expected_src {
        return PdfBitmap {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        };
    }

    let mut dst = vec![0xff_u8; dst_stride.saturating_mul(copy_h as usize)];
    let x_bytes = (x as usize).saturating_mul(4);

    for row in 0..(copy_h as usize) {
        let src_start = (y as usize + row) * src_stride + x_bytes;
        let dst_start = row * dst_stride;
        if let (Some(src_slice), Some(dst_slice)) = (
            src.bgra.get(src_start..src_start + dst_stride),
            dst.get_mut(dst_start..dst_start + dst_stride),
        ) {
            dst_slice.copy_from_slice(src_slice);
        }
    }

    PdfBitmap {
        width: copy_w,
        height: copy_h,
        bgra: dst,
    }
}

/// Downsample a BGRA bitmap to the target size using area-averaging box filtering (used for incidental thumbnail generation).
///
/// Compared with nearest-neighbor sampling, this effectively suppresses moire and flickering of text and thin lines in thumbnails.
#[must_use]
pub fn downsample_bitmap(src: &PdfBitmap, dst_w: u32, dst_h: u32) -> PdfBitmap {
    if src.width == 0 || src.height == 0 || dst_w == 0 || dst_h == 0 {
        return PdfBitmap {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        };
    }

    let src_stride = (src.width as usize).saturating_mul(4);
    let Some(expected_src) = src_stride.checked_mul(src.height as usize) else {
        return PdfBitmap {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        };
    };
    if src.bgra.len() < expected_src {
        return PdfBitmap {
            width: 0,
            height: 0,
            bgra: Vec::new(),
        };
    }

    if src.width == dst_w && src.height == dst_h {
        return src.clone();
    }

    let dst_w_usize = dst_w as usize;
    let dst_h_usize = dst_h as usize;
    let mut out = vec![0xff_u8; dst_w_usize * dst_h_usize * 4];
    let src_w_u64 = u64::from(src.width);
    let src_h_u64 = u64::from(src.height);
    let dst_w_u64 = u64::from(dst_w);
    let dst_h_u64 = u64::from(dst_h);

    // Precompute horizontal source spans once instead of repeating 64-bit divisions per pixel.
    let mut x_ranges = Vec::with_capacity(dst_w_usize);
    for dx in 0..dst_w {
        let sx0 = ((u64::from(dx) * src_w_u64) / dst_w_u64) as usize;
        let sx1 = (((u64::from(dx) + 1) * src_w_u64) / dst_w_u64)
            .max(sx0 as u64 + 1)
            .min(src_w_u64) as usize;
        x_ranges.push((sx0 * 4, sx1 * 4));
    }

    // Row-major accumulation scans each source row sequentially (cache-friendly) with slice chunks.
    let mut row_sums = vec![[0_u64; 4]; dst_w_usize];
    for dy in 0..dst_h {
        let sy0 = ((u64::from(dy) * src_h_u64) / dst_h_u64) as usize;
        let sy1 = (((u64::from(dy) + 1) * src_h_u64) / dst_h_u64)
            .max(sy0 as u64 + 1)
            .min(src_h_u64) as usize;
        let row_count = (sy1 - sy0) as u64;
        row_sums.fill([0_u64; 4]);

        for sy in sy0..sy1 {
            let row_start = sy * src_stride;
            let row = &src.bgra[row_start..row_start + src_stride];
            for (sum, &(xb0, xb1)) in row_sums.iter_mut().zip(x_ranges.iter()) {
                let mut acc0 = sum[0];
                let mut acc1 = sum[1];
                let mut acc2 = sum[2];
                let mut acc3 = sum[3];
                for px in row[xb0..xb1].as_chunks::<4>().0 {
                    acc0 += u64::from(px[0]);
                    acc1 += u64::from(px[1]);
                    acc2 += u64::from(px[2]);
                    acc3 += u64::from(px[3]);
                }
                *sum = [acc0, acc1, acc2, acc3];
            }
        }

        let dst_row_start = (dy as usize) * dst_w_usize * 4;
        let dst_row = &mut out[dst_row_start..dst_row_start + dst_w_usize * 4];
        for ((dst_px, sum), &(xb0, xb1)) in dst_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(row_sums.iter())
            .zip(x_ranges.iter())
        {
            let count = row_count * (((xb1 - xb0) / 4) as u64);
            let half = count / 2;
            dst_px[0] = ((sum[0] + half) / count) as u8;
            dst_px[1] = ((sum[1] + half) / count) as u8;
            dst_px[2] = ((sum[2] + half) / count) as u8;
            dst_px[3] = ((sum[3] + half) / count) as u8;
        }
    }

    PdfBitmap {
        width: dst_w,
        height: dst_h,
        bgra: out,
    }
}
