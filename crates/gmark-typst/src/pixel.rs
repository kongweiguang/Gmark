// @author kongweiguang

//! Pixel-format conversion helpers between `tiny-skia` premultiplied RGBA8 and straight RGBA8/BGRA8.

/// Rasterized page pixel buffer in straight (unpremultiplied) RGBA8 format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedPageRgba {
    pub width: u32,
    pub height: u32,
    /// Straight RGBA8 pixels (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

/// Rasterized page pixel buffer in straight (unpremultiplied) BGRA8 format for GPUI `RenderImage`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedPageBgra {
    pub width: u32,
    pub height: u32,
    /// Straight BGRA8 pixels (`width * height * 4` bytes).
    pub bgra: Vec<u8>,
}

/// Converts premultiplied RGBA8 pixels (from `tiny-skia`) to straight (unpremultiplied) BGRA8.
#[must_use]
pub fn premultiplied_rgba_to_straight_bgra(premul_rgba: &[u8]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(premul_rgba.len());
    for &[r, g, b, a] in premul_rgba.as_chunks::<4>().0 {
        let (ur, ug, ub, ua) = unpremultiply_pixel(r, g, b, a);
        bgra.extend_from_slice(&[ub, ug, ur, ua]);
    }
    bgra
}

/// Converts premultiplied RGBA8 pixels (from `tiny-skia`) to straight (unpremultiplied) RGBA8.
#[must_use]
pub fn premultiplied_rgba_to_straight_rgba(premul_rgba: &[u8]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(premul_rgba.len());
    for &[r, g, b, a] in premul_rgba.as_chunks::<4>().0 {
        let (ur, ug, ub, ua) = unpremultiply_pixel(r, g, b, a);
        rgba.extend_from_slice(&[ur, ug, ub, ua]);
    }
    rgba
}

#[inline]
fn unpremultiply_pixel(r: u8, g: u8, b: u8, a: u8) -> (u8, u8, u8, u8) {
    match a {
        0 => (0, 0, 0, 0),
        255 => (r, g, b, 255),
        alpha => {
            let alpha_u32 = u32::from(alpha);
            let half = alpha_u32 / 2;
            let ur = ((u32::from(r) * 255 + half) / alpha_u32).min(255) as u8;
            let ug = ((u32::from(g) * 255 + half) / alpha_u32).min(255) as u8;
            let ub = ((u32::from(b) * 255 + half) / alpha_u32).min(255) as u8;
            (ur, ug, ub, alpha)
        }
    }
}
