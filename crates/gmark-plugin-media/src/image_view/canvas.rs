// @author kongweiguang

//! Tiled canvas and status message rendering helpers for [`ImagePreviewView`].

use gmark_ui::theme::Theme;
use gpui::*;

use crate::image_decode::{
    ImagePreviewAsset, ImagePreviewContent, ImagePreviewTileLoader, visible_tile_row_window,
};
use crate::media_controls::{MediaBackdropMode, render_media_backdrop};
use crate::zoom::MEDIA_PREVIEW_PADDING;

/// Renders the viewport-windowed tile stack and optional backdrop (checkerboard / light / dark).
///
/// Deliberately does NOT call `cx.remove_asset` during `render`, because two split panes viewing
/// the same image share tile cache entries; eviction happens deterministically through reference
/// counting when views reload or drop.
// reason: canvas rendering takes asset, geometry, scroll viewport, checkerboard mode, and theme; remove when: consolidated into CanvasRenderProps.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_tiled_image_canvas(
    asset: &ImagePreviewAsset,
    canvas_width: f32,
    scale: f32,
    scroll_y: f32,
    viewport_height: f32,
    backdrop_mode: MediaBackdropMode,
    theme: &Theme,
) -> AnyElement {
    let dimensions_id = (u64::from(asset.width) << 32) | u64::from(asset.height);
    let backdrop = render_media_backdrop(backdrop_mode, asset.has_transparency, theme, None);
    let canvas = div()
        .id(("image-preview-canvas", dimensions_id))
        .debug_selector(|| "image-preview-canvas".to_owned())
        .relative()
        .w(px(canvas_width))
        .min_w(px(1.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .children(backdrop);

    let content =
        match &asset.content {
            ImagePreviewContent::Direct(image) => canvas
                .child(
                    img(std::sync::Arc::clone(image))
                        .id(("image-preview-direct", dimensions_id))
                        .debug_selector(|| "image-preview-direct".to_owned())
                        .w(px(canvas_width))
                        .h(px(asset.height as f32 * scale))
                        .flex_shrink_0()
                        .object_fit(ObjectFit::Fill),
                )
                .into_any_element(),
            ImagePreviewContent::Tiled(rows) => {
                let (visible, top_spacer, bottom_spacer) =
                    visible_tile_row_window(rows, scale, scroll_y, viewport_height);
                canvas
                    .children((top_spacer > 0.5).then(|| {
                        div()
                            .w_full()
                            .h(px(top_spacer))
                            .flex_shrink_0()
                            .into_any_element()
                    }))
                    .children(rows[visible.clone()].iter().enumerate().map(
                        |(visible_index, row)| {
                            let row_index = visible.start + visible_index;
                            div()
                                .id(("image-preview-tile-row", row_index))
                                .debug_selector(move || {
                                    format!("image-preview-tile-row-{row_index}")
                                })
                                .w_full()
                                .h(px(row.height as f32 * scale))
                                .flex_shrink_0()
                                .flex()
                                .children(row.tiles.iter().enumerate().map(
                                    |(column_index, tile)| {
                                        let source = tile.source.clone();
                                        img(move |window: &mut Window, cx: &mut App| {
                                            window
                                                .use_asset::<ImagePreviewTileLoader>(&source, cx)
                                                .map(|result| {
                                                    result.map_err(ImageCacheError::Other)
                                                })
                                        })
                                        .id((
                                            "image-preview-tile",
                                            row_index * 65_536 + column_index,
                                        ))
                                        .debug_selector(move || {
                                            format!("image-preview-tile-{row_index}-{column_index}")
                                        })
                                        .w(px(tile.width as f32 * scale))
                                        .h_full()
                                        .flex_shrink_0()
                                        .object_fit(ObjectFit::Fill)
                                    },
                                ))
                        },
                    ))
                    .children((bottom_spacer > 0.5).then(|| {
                        div()
                            .w_full()
                            .h(px(bottom_spacer))
                            .flex_shrink_0()
                            .into_any_element()
                    }))
                    .into_any_element()
            }
        };

    div()
        .id("image-preview-content")
        .debug_selector(|| "image-preview-content".to_owned())
        .child(content)
        .into_any_element()
}

/// Renders centered loading or error feedback inside the image preview surface.
pub(super) fn render_image_message(
    selector: &'static str,
    message: impl Into<SharedString>,
    theme: &Theme,
    focus_handle: &FocusHandle,
) -> AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .size_full()
        .p(px(MEDIA_PREVIEW_PADDING))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .bg(theme.colors.editor_background)
        .text_color(theme.colors.workbench.text_secondary)
        .tab_index(0)
        .track_focus(focus_handle)
        .child(
            svg()
                .path("icon/ui/image.svg")
                .size(px(28.0))
                .text_color(theme.colors.workbench.text_secondary),
        )
        .child(message.into())
        .into_any_element()
}
