// @author kongweiguang

//! Shared transparency checkerboard backdrop for transparent PNG and SVG previews.

use gpui::*;

const CHECKER_CELL_SMALL_PX: f32 = 12.0;
const CHECKER_CELL_MEDIUM_PX: f32 = 16.0;
const CHECKER_CELL_LARGE_PX: f32 = 24.0;
const CHECKER_MEDIUM_AREA_THRESHOLD: f32 = 260_000.0;
const CHECKER_LARGE_AREA_THRESHOLD: f32 = 700_000.0;

/// Choose a stable grid size based on the total area of the image. This ensures that both regular illustrations remain detailed, and at the same time, prevents excessive rendering issues when scaling up very large images.
///
/// The clipping depends only on the rectangular area of the image target `target`, rather than the scrolling clipping area. This ensures that the grid cells do not change during the scrolling process.
pub fn checker_cell_size(target: Bounds<Pixels>) -> f32 {
    let area = f32::from(target.size.width).max(0.0) * f32::from(target.size.height).max(0.0);
    if area > CHECKER_LARGE_AREA_THRESHOLD {
        CHECKER_CELL_LARGE_PX
    } else if area > CHECKER_MEDIUM_AREA_THRESHOLD {
        CHECKER_CELL_MEDIUM_PX
    } else {
        CHECKER_CELL_SMALL_PX
    }
}

/// Calculated the actual rectangular area of the image within the container. This ensures that the background color overlaps slightly with the image, rather than filling the entire space with blank areas.
pub fn contain_bounds(container: Bounds<Pixels>, image_size: (u32, u32)) -> Bounds<Pixels> {
    let container_w = f32::from(container.size.width);
    let container_h = f32::from(container.size.height);
    if container_w <= 0.0 || container_h <= 0.0 || image_size.0 == 0 || image_size.1 == 0 {
        return container;
    }
    let image_w = image_size.0 as f32;
    let image_h = image_size.1 as f32;
    let scale = (container_w / image_w).min(container_h / image_h);
    let fitted_w = (image_w * scale).min(container_w).max(1.0);
    let fitted_h = (image_h * scale).min(container_h).max(1.0);
    let offset_x = (container_w - fitted_w) * 0.5;
    let offset_y = (container_h - fitted_h) * 0.5;
    Bounds::new(
        point(
            container.origin.x + px(offset_x),
            container.origin.y + px(offset_y),
        ),
        size(px(fitted_w), px(fitted_h)),
    )
}

/// Render a seamless chessboard background and fine border below the transparent PNG/SVG.
///
/// Simply use the clipped solid color `PaintQuad` for rendering (light-colored background with
/// visible dark-colored squares). This approach prevents the GPUI sprite atlas from creating 1px
/// seams at the texture boundary during HiDPI scaling, and also eliminates the need for any texture
/// memory usage.
pub fn transparency_backdrop_canvas(
    light: Hsla,
    dark: Hsla,
    border: Hsla,
    aspect_size: Option<(u32, u32)>,
) -> AnyElement {
    div()
        .debug_selector(|| "media-transparency-backdrop".to_owned())
        .absolute()
        .inset_0()
        .child(
            canvas(
                |_bounds, _window, _cx| {},
                move |bounds, (), window, _cx| {
                    let target =
                        aspect_size.map_or(bounds, |image_size| contain_bounds(bounds, image_size));
                    if target.size.width <= px(0.5) || target.size.height <= px(0.5) {
                        return;
                    }
                    let clipped = target.intersect(&window.content_mask().bounds);
                    if clipped.size.width <= px(0.5) || clipped.size.height <= px(0.5) {
                        return;
                    }

                    let cell = checker_cell_size(target);
                    let origin_x = f32::from(target.origin.x);
                    let origin_y = f32::from(target.origin.y);
                    let start_col = ((f32::from(clipped.left()) - origin_x) / cell)
                        .floor()
                        .max(0.0) as i32;
                    let end_col = ((f32::from(clipped.right()) - origin_x) / cell)
                        .ceil()
                        .max(0.0) as i32;
                    let start_row = ((f32::from(clipped.top()) - origin_y) / cell)
                        .floor()
                        .max(0.0) as i32;
                    let end_row = ((f32::from(clipped.bottom()) - origin_y) / cell)
                        .ceil()
                        .max(0.0) as i32;

                    window.with_content_mask(Some(ContentMask { bounds: clipped }), |window| {
                        window.paint_quad(fill(clipped, light));
                        for row in start_row..end_row {
                            let y = origin_y + row as f32 * cell;
                            let first_dark_col = if (row + start_col).rem_euclid(2) == 1 {
                                start_col
                            } else {
                                start_col + 1
                            };
                            let mut col = first_dark_col;
                            while col < end_col {
                                let x = origin_x + col as f32 * cell;
                                window.paint_quad(fill(
                                    Bounds::new(point(px(x), px(y)), size(px(cell), px(cell))),
                                    dark,
                                ));
                                col += 2;
                            }
                        }
                    });

                    window.paint_quad(PaintQuad {
                        bounds: target,
                        corner_radii: Corners::default(),
                        background: gpui::transparent_black().into(),
                        border_widths: Edges::all(px(1.0)),
                        border_color: border,
                        border_style: BorderStyle::Solid,
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}
