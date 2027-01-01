// @author kongweiguang

//! Bounded PNG streaming band tiling and generic image tile encoding.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, bail};
use gpui::RenderImage;
use image::{DynamicImage, Frame, ImageDecoder as _, ImageReader, metadata::Orientation};
use smallvec::smallvec;

use super::{
    IMAGE_PREVIEW_MAX_DECODE_BYTES, IMAGE_PREVIEW_TILE_EDGE, ImagePreviewTile, ImagePreviewTileRow,
    ImagePreviewTileSource, bounded_tile_band_height, validate_image_preview_dimensions,
};

const IMAGE_PREVIEW_MAX_TILED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Default)]
pub(super) struct TileBudget {
    encoded_bytes: usize,
}

impl TileBudget {
    fn reserve(&mut self, bytes: usize) -> Result<()> {
        let next = self
            .encoded_bytes
            .checked_add(bytes)
            .context("image preview tile budget overflowed")?;
        if next > IMAGE_PREVIEW_MAX_TILED_BYTES {
            bail!(
                "image preview tiles exceed the bounded budget of {} bytes",
                IMAGE_PREVIEW_MAX_TILED_BYTES
            );
        }
        self.encoded_bytes = next;
        Ok(())
    }
}

pub(super) fn load_png_tiles(
    path: &Path,
    expected_width: u32,
    expected_height: u32,
    tile_budget: &mut TileBudget,
) -> Result<(Vec<ImagePreviewTileRow>, bool, u32, u32)> {
    let file =
        File::open(path).with_context(|| format!("failed to open PNG '{}'", path.display()))?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .with_context(|| format!("failed to read PNG '{}'", path.display()))?;
    if reader.info().interlaced {
        validate_image_preview_dimensions(expected_width, expected_height)?;
        return load_generic_tiles(path, expected_width, expected_height, 0, tile_budget);
    }
    let width = reader.info().width;
    let height = reader.info().height;
    if (width, height) != (expected_width, expected_height) {
        bail!(
            "image dimensions changed while opening '{}'",
            path.display()
        );
    }
    let (color_type, bit_depth) = reader.output_color_type();
    if bit_depth != png::BitDepth::Eight {
        bail!("PNG normalization did not produce 8-bit pixels");
    }

    let column_widths = tile_column_widths(width);
    let mut rows = Vec::new();
    let mut has_transparency = false;
    let mut band_height = 0u32;
    let band_capacity_height = bounded_tile_band_height(width, height);
    let mut buffers = tile_band_buffers(&column_widths, band_capacity_height)?;
    while let Some(row) = reader
        .next_row()
        .with_context(|| format!("failed to decode PNG '{}'", path.display()))?
    {
        append_png_row(
            row.data(),
            color_type,
            &column_widths,
            &mut buffers,
            &mut has_transparency,
        )?;
        band_height += 1;
        if band_height == band_capacity_height {
            rows.push(finish_tile_row(
                &column_widths,
                band_height,
                band_capacity_height,
                &mut buffers,
                tile_budget,
            )?);
            band_height = 0;
        }
    }
    if band_height > 0 {
        rows.push(finish_tile_row(
            &column_widths,
            band_height,
            band_capacity_height,
            &mut buffers,
            tile_budget,
        )?);
    }
    let decoded_height: u32 = rows.iter().map(|row| row.height).sum();
    if decoded_height != height {
        bail!(
            "decoded PNG height changed while opening '{}'",
            path.display()
        );
    }
    Ok((rows, has_transparency, width, height))
}

/// Decodes a normal (`<= 32MP`) raster image straight into a BGRA GPUI [`RenderImage`].
///
/// Applies EXIF orientation and requested 90-degree rotation, detects transparency, and swaps
/// RGBA to BGRA in a single pass with zero PNG re-encode/decode overhead.
pub(super) fn load_direct_bgra_image(
    path: &Path,
    expected_width: u32,
    expected_height: u32,
    rotation_quarters: u8,
) -> Result<(Arc<RenderImage>, bool, u32, u32)> {
    let mut reader = ImageReader::open(path)
        .with_context(|| format!("failed to open image '{}'", path.display()))?
        .with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(IMAGE_PREVIEW_MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .with_context(|| format!("failed to decode image '{}'", path.display()))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut dynamic = DynamicImage::from_decoder(decoder)
        .with_context(|| format!("failed to decode image '{}'", path.display()))?;
    if (dynamic.width(), dynamic.height()) != (expected_width, expected_height) {
        bail!(
            "image dimensions changed while opening '{}'",
            path.display()
        );
    }
    dynamic.apply_orientation(orientation);
    let dynamic = match rotation_quarters % 4 {
        1 => dynamic.rotate90(),
        2 => dynamic.rotate180(),
        3 => dynamic.rotate270(),
        _ => dynamic,
    };
    let mut image = dynamic.into_rgba8();
    let (final_width, final_height) = image.dimensions();
    let mut has_transparency = false;
    for pixel in image.as_flat_samples_mut().samples.as_chunks_mut::<4>().0 {
        if pixel[3] < 255 {
            has_transparency = true;
        }
        pixel.swap(0, 2);
    }
    Ok((
        Arc::new(RenderImage::new(smallvec![Frame::new(image)])),
        has_transparency,
        final_width,
        final_height,
    ))
}

pub(super) fn load_generic_tiles(
    path: &Path,
    expected_width: u32,
    expected_height: u32,
    rotation_quarters: u8,
    tile_budget: &mut TileBudget,
) -> Result<(Vec<ImagePreviewTileRow>, bool, u32, u32)> {
    let mut reader = ImageReader::open(path)
        .with_context(|| format!("failed to open image '{}'", path.display()))?
        .with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(IMAGE_PREVIEW_MAX_DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .with_context(|| format!("failed to decode image '{}'", path.display()))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut dynamic = DynamicImage::from_decoder(decoder)
        .with_context(|| format!("failed to decode image '{}'", path.display()))?;
    if (dynamic.width(), dynamic.height()) != (expected_width, expected_height) {
        bail!(
            "image dimensions changed while opening '{}'",
            path.display()
        );
    }
    dynamic.apply_orientation(orientation);
    let dynamic = match rotation_quarters % 4 {
        1 => dynamic.rotate90(),
        2 => dynamic.rotate180(),
        3 => dynamic.rotate270(),
        _ => dynamic,
    };
    let image = dynamic.into_rgba8();
    let (final_width, final_height) = image.dimensions();
    let has_transparency = image
        .as_raw()
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] < 255);
    let mut rows = Vec::new();
    for top in (0..final_height).step_by(IMAGE_PREVIEW_TILE_EDGE as usize) {
        let tile_height = (final_height - top).min(IMAGE_PREVIEW_TILE_EDGE);
        let mut tiles = Vec::new();
        for left in (0..final_width).step_by(IMAGE_PREVIEW_TILE_EDGE as usize) {
            let tile_width = (final_width - left).min(IMAGE_PREVIEW_TILE_EDGE);
            let capacity = u64::from(tile_width)
                .checked_mul(u64::from(tile_height))
                .and_then(|bytes| bytes.checked_mul(4))
                .and_then(|bytes| usize::try_from(bytes).ok())
                .context("image tile buffer size overflowed")?;
            let mut pixels = Vec::new();
            pixels
                .try_reserve_exact(capacity)
                .context("image tile buffer allocation failed")?;
            for y in top..top + tile_height {
                let start = ((y * final_width + left) * 4) as usize;
                let end = start + (tile_width * 4) as usize;
                pixels.extend_from_slice(&image.as_raw()[start..end]);
            }
            tiles.push(render_tile(tile_width, tile_height, pixels, tile_budget)?);
        }
        rows.push(ImagePreviewTileRow {
            height: tile_height,
            tiles: tiles.into(),
        });
    }
    Ok((rows, has_transparency, final_width, final_height))
}

fn tile_column_widths(width: u32) -> Vec<u32> {
    (0..width)
        .step_by(IMAGE_PREVIEW_TILE_EDGE as usize)
        .map(|left| (width - left).min(IMAGE_PREVIEW_TILE_EDGE))
        .collect()
}

fn tile_band_buffers(column_widths: &[u32], height: u32) -> Result<Vec<Vec<u8>>> {
    let mut buffers = Vec::new();
    buffers
        .try_reserve_exact(column_widths.len())
        .context("image tile column allocation failed")?;
    for width in column_widths {
        let capacity = u64::from(*width)
            .checked_mul(u64::from(height))
            .and_then(|bytes| bytes.checked_mul(4))
            .and_then(|bytes| usize::try_from(bytes).ok())
            .context("image tile buffer size overflowed")?;
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(capacity)
            .context("image tile buffer allocation failed")?;
        buffers.push(buffer);
    }
    Ok(buffers)
}

fn append_png_row(
    row: &[u8],
    color_type: png::ColorType,
    column_widths: &[u32],
    buffers: &mut [Vec<u8>],
    has_transparency: &mut bool,
) -> Result<()> {
    let channels = match color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::Rgb => 3,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => bail!("normalized PNG retained indexed pixels"),
    };
    let expected = column_widths.iter().sum::<u32>() as usize * channels;
    if row.len() != expected {
        bail!("decoded PNG row length did not match its width");
    }

    let mut source_x = 0usize;
    for (width, output) in column_widths.iter().zip(buffers) {
        let end_x = source_x + *width as usize;
        for pixel in row[source_x * channels..end_x * channels].chunks_exact(channels) {
            let (red, green, blue, alpha) = match color_type {
                png::ColorType::Grayscale => (pixel[0], pixel[0], pixel[0], 255),
                png::ColorType::Rgb => (pixel[0], pixel[1], pixel[2], 255),
                png::ColorType::GrayscaleAlpha => (pixel[0], pixel[0], pixel[0], pixel[1]),
                png::ColorType::Rgba => (pixel[0], pixel[1], pixel[2], pixel[3]),
                png::ColorType::Indexed => bail!("normalized PNG retained indexed pixels"),
            };
            if alpha < 255 {
                *has_transparency = true;
            }
            output.extend_from_slice(&[red, green, blue, alpha]);
        }
        source_x = end_x;
    }
    Ok(())
}

fn finish_tile_row(
    column_widths: &[u32],
    height: u32,
    band_capacity_height: u32,
    buffers: &mut Vec<Vec<u8>>,
    tile_budget: &mut TileBudget,
) -> Result<ImagePreviewTileRow> {
    let replacement = tile_band_buffers(column_widths, band_capacity_height)?;
    let finished = std::mem::replace(buffers, replacement);
    let tiles = column_widths
        .iter()
        .copied()
        .zip(finished)
        .map(|(width, pixels)| render_tile(width, height, pixels, tile_budget))
        .collect::<Result<Vec<_>>>()?;
    Ok(ImagePreviewTileRow {
        height,
        tiles: tiles.into(),
    })
}

fn render_tile(
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    tile_budget: &mut TileBudget,
) -> Result<ImagePreviewTile> {
    static NEXT_TILE_ID: AtomicU64 = AtomicU64::new(1);

    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .context("failed to create image preview tile encoder")?;
        writer
            .write_image_data(&pixels)
            .context("failed to encode image preview tile")?;
    }
    tile_budget.reserve(encoded.len())?;
    Ok(ImagePreviewTile {
        width,
        source: ImagePreviewTileSource {
            id: NEXT_TILE_ID.fetch_add(1, Ordering::Relaxed),
            png: encoded.into(),
        },
    })
}
