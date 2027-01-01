// @author kongweiguang

//! Implementation of bounded decoding for local raster images and restricted SVG formats.

use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::Arc;

use super::{AssetError, AssetValue, MAX_IMAGE_BYTES, MAX_IMAGE_SIDE};

/// IO error mapping that retains the system permission boundary: Permission denial should be exposed independently, and cannot be disguised as a decoding failure that can be retried indefinitely.
fn io_decode_error(error: std::io::Error) -> AssetError {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        AssetError::PermissionDenied(error.to_string())
    } else {
        AssetError::Decode(error.to_string())
    }
}

/// Decode a local image under strict dimensions/allocation limits and scale it
/// to the requested pixel bucket. The returned PNG bytes and decoded
/// RenderImage are adapter-owned last-good payloads; all expensive/corrupt
/// input is rejected before the GPUI upload boundary.
pub fn decode_local_image(
    path: &Path,
    target_pixels: (u32, u32),
) -> Result<AssetValue, AssetError> {
    let metadata = std::fs::metadata(path).map_err(io_decode_error)?;
    if metadata.len() > MAX_IMAGE_BYTES as u64 {
        return Err(AssetError::TooLarge {
            bytes: usize::try_from(metadata.len()).unwrap_or(usize::MAX),
            limit: MAX_IMAGE_BYTES,
        });
    }
    let file = std::fs::File::open(path).map_err(io_decode_error)?;
    let mut bytes = Vec::with_capacity(
        usize::try_from(metadata.len())
            .unwrap_or(MAX_IMAGE_BYTES)
            .min(MAX_IMAGE_BYTES),
    );
    file.take((MAX_IMAGE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(io_decode_error)?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(AssetError::TooLarge {
            bytes: bytes.len(),
            limit: MAX_IMAGE_BYTES,
        });
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| AssetError::Decode(error.to_string()))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_IMAGE_BYTES as u64);
    reader.limits(limits);
    let decoded = reader
        .decode()
        .map_err(|error| AssetError::Decode(error.to_string()))?;
    let pixel_bytes = usize::try_from(decoded.width())
        .ok()
        .and_then(|width| {
            usize::try_from(decoded.height())
                .ok()
                .map(|height| width.saturating_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| AssetError::Decode("image dimensions overflow".to_owned()))?;
    if pixel_bytes > MAX_IMAGE_BYTES {
        return Err(AssetError::TooLarge {
            bytes: pixel_bytes,
            limit: MAX_IMAGE_BYTES,
        });
    }
    let original_size = (decoded.width(), decoded.height());
    let target_width = target_pixels.0.clamp(1, MAX_IMAGE_SIDE);
    let target_height = target_pixels.1.clamp(1, MAX_IMAGE_SIDE);
    let resized = if decoded.width() > target_width || decoded.height() > target_height {
        decoded.resize(
            target_width,
            target_height,
            image::imageops::FilterType::Triangle,
        )
    } else {
        decoded
    };
    let mut encoded = Cursor::new(Vec::new());
    resized
        .write_to(&mut encoded, image::ImageFormat::Png)
        .map_err(|error| AssetError::Decode(error.to_string()))?;
    let mut value = AssetValue::from_png(Arc::<[u8]>::from(encoded.into_inner()))?;
    value.intrinsic_logical_size = Some(original_size);
    Ok(value)
}

/// Decode a local SVG by rasterizing it with `resvg` into a bounded PNG
/// payload the render cache presents like any other local image. The `image`
/// crate used by [`decode_local_image`] ships no SVG decoder, so without this
/// path markdown-embedded `![](…svg)` images would always fail to render.
pub fn decode_local_svg(path: &Path, target_pixels: (u32, u32)) -> Result<AssetValue, AssetError> {
    let metadata = std::fs::metadata(path).map_err(io_decode_error)?;
    if metadata.len() > super::svg_raster::MAX_SVG_SOURCE_BYTES as u64 {
        return Err(AssetError::TooLarge {
            bytes: usize::try_from(metadata.len()).unwrap_or(usize::MAX),
            limit: super::svg_raster::MAX_SVG_SOURCE_BYTES,
        });
    }
    let file = std::fs::File::open(path).map_err(io_decode_error)?;
    let mut bytes = Vec::with_capacity(
        usize::try_from(metadata.len())
            .unwrap_or(super::svg_raster::MAX_SVG_SOURCE_BYTES)
            .min(super::svg_raster::MAX_SVG_SOURCE_BYTES),
    );
    file.take((super::svg_raster::MAX_SVG_SOURCE_BYTES as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(io_decode_error)?;
    if bytes.len() > super::svg_raster::MAX_SVG_SOURCE_BYTES {
        return Err(AssetError::TooLarge {
            bytes: bytes.len(),
            limit: super::svg_raster::MAX_SVG_SOURCE_BYTES,
        });
    }

    let tree = super::svg_raster::parse_restricted_svg(&bytes)
        .map_err(|error| AssetError::Decode(error.to_string()))?;
    let size = tree.size();
    let svg_width = size.width();
    let svg_height = size.height();
    let raster_size = super::svg_raster::fit_svg_raster_size(
        svg_width,
        svg_height,
        target_pixels,
        MAX_IMAGE_SIDE,
        (MAX_IMAGE_BYTES / 4) as u64,
    )
    .map_err(|error| AssetError::Decode(error.to_string()))?;

    let mut pixmap = resvg::tiny_skia::Pixmap::new(raster_size.width, raster_size.height)
        .ok_or_else(|| {
            AssetError::Decode("SVG raster dimensions exceed the renderer limit".to_owned())
        })?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(raster_size.scale, raster_size.scale),
        &mut pixmap.as_mut(),
    );
    let mut raster =
        image::RgbaImage::from_raw(raster_size.width, raster_size.height, pixmap.take())
            .ok_or_else(|| {
                AssetError::Decode("SVG renderer returned an invalid pixel buffer".to_owned())
            })?;
    // tiny-skia writes premultiplied RGBA; PNG and the `image` crate expect
    // straight alpha, so un-premultiply before encoding.
    for pixel in raster.as_flat_samples_mut().samples.as_chunks_mut::<4>().0 {
        if pixel[3] > 0 {
            let alpha = f32::from(pixel[3]) / 255.0;
            for channel in &mut pixel[..3] {
                *channel = (f32::from(*channel) / alpha).min(255.0) as u8;
            }
        }
    }
    let mut encoded = Cursor::new(Vec::new());
    raster
        .write_to(&mut encoded, image::ImageFormat::Png)
        .map_err(|error| AssetError::Decode(error.to_string()))?;
    let mut value = AssetValue::from_png(Arc::<[u8]>::from(encoded.into_inner()))?;
    // Under HiDPI settings, SVG elements may be rasterized at 1.5x or 2x resolutions. However, the logical dimensions of the elements remain determined by the viewBox coordinates, rather than the actual pixel sizes on the screen.
    value.intrinsic_logical_size = Some((
        svg_width.round().max(1.0) as u32,
        svg_height.round().max(1.0) as u32,
    ));
    Ok(value)
}
