// @author kongweiguang

//! Pixel-format conversion helpers between `tiny-skia` premultiplied RGBA8 and straight RGBA8/BGRA8,
//! plus optional preview-only eye-comfort tone mapping (never applied to PDF/PNG exports).

use serde::{Deserialize, Serialize};

/// Preview-only visual tone applied during interactive GPUI page rasterization.
///
/// Export pipelines (`export_pdf`, `export_png_pages`, `export_long_png`, `export_svg_pages`)
/// always render faithful document colors and never apply preview tone transforms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TypstPreviewTone {
    /// Original crisp document colors (white paper as authored).
    #[default]
    Paper,
    /// Warm, reduced-glare paper tint comfortable for long reading in light or dark themes.
    SoftPaper,
    /// Hue-preserving luminance inversion tailored for dark themes (dark charcoal paper, soft light ink).
    DarkInvert,
}

impl TypstPreviewTone {
    /// Cycles to the next preview tone (`Paper -> SoftPaper -> DarkInvert -> Paper`).
    #[must_use]
    pub const fn next_cycle(self) -> Self {
        match self {
            Self::Paper => Self::SoftPaper,
            Self::SoftPaper => Self::DarkInvert,
            Self::DarkInvert => Self::Paper,
        }
    }

    /// Stable lowercase identifier suitable for cache keys and serialization.
    #[must_use]
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Paper => 0,
            Self::SoftPaper => 1,
            Self::DarkInvert => 2,
        }
    }
}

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
    premultiplied_rgba_to_straight_bgra_with_tone(premul_rgba, TypstPreviewTone::Paper)
}

/// Converts premultiplied RGBA8 pixels to straight BGRA8 while applying a preview-only [`TypstPreviewTone`].
#[must_use]
pub fn premultiplied_rgba_to_straight_bgra_with_tone(
    premul_rgba: &[u8],
    tone: TypstPreviewTone,
) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(premul_rgba.len());
    for &[r, g, b, a] in premul_rgba.as_chunks::<4>().0 {
        let (ur, ug, ub, ua) = unpremultiply_pixel(r, g, b, a);
        let (tr, tg, tb) = match tone {
            TypstPreviewTone::Paper => (ur, ug, ub),
            TypstPreviewTone::SoftPaper => apply_soft_paper(ur, ug, ub),
            TypstPreviewTone::DarkInvert => apply_dark_invert(ur, ug, ub),
        };
        bgra.extend_from_slice(&[tb, tg, tr, ua]);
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

/// Gently softens harsh pure white (`#FFFFFF` -> ~`#F3EFE6`) while preserving crisp dark ink and hues.
#[inline]
fn apply_soft_paper(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let nr = ((u32::from(r) * 243 + 127) / 255) as u8;
    let ng = ((u32::from(g) * 239 + 127) / 255) as u8;
    let nb = ((u32::from(b) * 230 + 127) / 255) as u8;
    (nr, ng, nb)
}

/// Hue-preserving luminance inversion (`L' = 1 - L` mapped into comfortable dark charcoal `#1E2025`
/// through soft light ink `#E8EAEF`), keeping colored diagrams/links natural instead of complementary-flipped.
#[inline]
fn apply_dark_invert(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let lum = 0.5 * (max + min);

    // Map inverted lightness smoothly from [0, 1] into [0.125, 0.915] so white paper becomes
    // calm dark charcoal (~#1E2025) and black text becomes crisp soft light ink (~#E8EAEF).
    let inv_lum = 0.125 + (1.0 - lum) * (0.915 - 0.125);

    if delta < 1e-5 {
        // Neutral grayscale pixel: add a tiny cool charcoal tint matching dark IDE surfaces.
        let base = inv_lum * 255.0;
        let cool = (1.0 - (inv_lum - 0.125) / (0.915 - 0.125)).clamp(0.0, 1.0);
        let nr = (base - 2.0 * cool).clamp(0.0, 255.0).round() as u8;
        let ng = base.clamp(0.0, 255.0).round() as u8;
        let nb = (base + 5.0 * cool).clamp(0.0, 255.0).round() as u8;
        return (nr, ng, nb);
    }

    let sat = if lum < 0.5 {
        delta / (max + min)
    } else {
        delta / (2.0 - max - min)
    };
    let hue = if (max - rf).abs() < 1e-6 {
        ((gf - bf) / delta).rem_euclid(6.0)
    } else if (max - gf).abs() < 1e-6 {
        (bf - rf) / delta + 2.0
    } else {
        (rf - gf) / delta + 4.0
    };

    // Slightly temper extreme saturation so bright highlights stay comfortable on dark charcoal.
    let target_sat = (sat * 0.88).clamp(0.0, 1.0);
    let (nr, ng, nb) = hsl_to_rgb(hue, target_sat, inv_lum);
    (
        (nr * 255.0).clamp(0.0, 255.0).round() as u8,
        (ng * 255.0).clamp(0.0, 255.0).round() as u8,
        (nb * 255.0).clamp(0.0, 255.0).round() as u8,
    )
}

#[inline]
fn hsl_to_rgb(hue_six: f32, sat: f32, lum: f32) -> (f32, f32, f32) {
    let chroma = (1.0 - (2.0 * lum - 1.0).abs()) * sat;
    let x = chroma * (1.0 - (hue_six.rem_euclid(2.0) - 1.0).abs());
    let (r1, g1, b1) = if hue_six < 1.0 {
        (chroma, x, 0.0)
    } else if hue_six < 2.0 {
        (x, chroma, 0.0)
    } else if hue_six < 3.0 {
        (0.0, chroma, x)
    } else if hue_six < 4.0 {
        (0.0, x, chroma)
    } else if hue_six < 5.0 {
        (x, 0.0, chroma)
    } else {
        (chroma, 0.0, x)
    };
    let m = lum - 0.5 * chroma;
    (r1 + m, g1 + m, b1 + m)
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
