// @author kongweiguang

//! PDF 页面区域光栅化、BGRA 像素切片与盒式滤波降采样。
//!
//! 直接输出紧密排列的 BGRA8 缓冲以匹配 GPUI `RenderImage` 原生通道顺序，
//! 渲染线程与视图线程之间零通道重排、零额外拷贝。

use pdfium_render::prelude::{
    PdfBitmap as PdfiumBitmap, PdfBitmapFormat, PdfPage, PdfRenderConfig, Pixels,
};

use super::PdfBitmap;

/// 页面局部或整页光栅化请求（像素坐标系，原点位于页面左上角）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RenderRegion {
    pub page_width: u32,
    pub page_height: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// 将指定 `PdfPage` 的目标像素区域直接渲染为预填充纯白底色的 BGRA8 缓冲。
///
/// 通过 `clear_before_rendering(false)` 与 `set_reverse_byte_order(false)`，
/// 避免 PDFium 对负原点区域重复填底或做多余的 BGRA/RGBA 字节翻转。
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

/// 按行 `copy_from_slice` 从整页 BGRA 位图中裁切子矩形瓦片。
///
/// 若请求区域越过源图边界会自动钳制到有效范围，绝不产生越界 panic。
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

/// 使用面积平均盒式滤波将 BGRA 位图降采样到目标尺寸（用于缩略图顺带生成）。
///
/// 相比最近邻采样能有效抑制文字与细线在缩略图上的摩尔纹与闪烁。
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

    let mut out = vec![0xff_u8; (dst_w as usize) * (dst_h as usize) * 4];
    let src_w_u64 = u64::from(src.width);
    let src_h_u64 = u64::from(src.height);
    let dst_w_u64 = u64::from(dst_w);
    let dst_h_u64 = u64::from(dst_h);

    for dy in 0..dst_h {
        let sy0 = ((u64::from(dy) * src_h_u64) / dst_h_u64) as usize;
        let sy1 = (((u64::from(dy) + 1) * src_h_u64) / dst_h_u64)
            .max(sy0 as u64 + 1)
            .min(src_h_u64) as usize;

        for dx in 0..dst_w {
            let sx0 = ((u64::from(dx) * src_w_u64) / dst_w_u64) as usize;
            let sx1 = (((u64::from(dx) + 1) * src_w_u64) / dst_w_u64)
                .max(sx0 as u64 + 1)
                .min(src_w_u64) as usize;

            let mut sum = [0_u64; 4];
            let mut count = 0_u64;

            for sy in sy0..sy1 {
                let row_offset = sy * src_stride;
                for sx in sx0..sx1 {
                    let pixel_offset = row_offset + sx * 4;
                    if let Some(px) = src.bgra.get(pixel_offset..pixel_offset + 4) {
                        sum[0] += u64::from(px[0]);
                        sum[1] += u64::from(px[1]);
                        sum[2] += u64::from(px[2]);
                        sum[3] += u64::from(px[3]);
                        count += 1;
                    }
                }
            }

            let dst_offset = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
            if count > 0
                && let Some(dst_px) = out.get_mut(dst_offset..dst_offset + 4)
            {
                let half = count / 2;
                dst_px[0] = ((sum[0] + half) / count) as u8;
                dst_px[1] = ((sum[1] + half) / count) as u8;
                dst_px[2] = ((sum[2] + half) / count) as u8;
                dst_px[3] = ((sum[3] + half) / count) as u8;
            }
        }
    }

    PdfBitmap {
        width: dst_w,
        height: dst_h,
        bgra: out,
    }
}
