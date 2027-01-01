// @author kongweiguang

//! GPUI `Render` implementation for [`ImagePreviewView`].

use std::sync::Arc;

use gpui::{prelude::FluentBuilder as _, *};

use super::canvas::{render_image_message, render_tiled_image_canvas};
use super::{ImagePreviewView, current_theme};
use crate::i18n::current_strings;
use crate::image_decode::{
    ImagePreviewAssetLoader, ImagePreviewContent, register_image_asset_tiles,
};
use crate::image_toolbar::{ZoomToolbarProps, render_viewport_bounds_probe, render_zoom_toolbar};
use crate::zoom::{
    MEDIA_PREVIEW_PADDING, MEDIA_TOOLBAR_SAFE_HEIGHT, MediaZoomAction, compute_fit_stage_layout,
    should_fit_image_height,
};

impl Render for ImagePreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = current_theme(cx);
        let strings = current_strings(cx);
        if let Some(offset) = self.pending_scroll_restore.take() {
            self.scroll_handle.set_offset(offset);
        }

        let asset = if let Some(override_asset) = self.rotated_direct_override.clone() {
            override_asset
        } else {
            let loaded = window.use_asset::<ImagePreviewAssetLoader>(&self.asset_key, cx);
            let Some(loaded) = loaded else {
                return render_image_message(
                    "image-preview-loading",
                    strings.image_loading_without_alt.clone(),
                    &theme,
                    &self.focus_handle,
                );
            };
            match loaded {
                Ok(asset) => {
                    if matches!(asset.content, ImagePreviewContent::Direct(_)) {
                        self.direct_asset = Some(Arc::clone(&asset));
                    } else {
                        self.direct_asset = None;
                    }
                    asset
                }
                Err(error) => {
                    self.last_error = Some(error.to_string());
                    return render_image_message(
                        "image-preview-error",
                        format!("{}: {error}", strings.file_open_failed_title),
                        &theme,
                        &self.focus_handle,
                    );
                }
            }
        };

        self.last_error = None;
        self.last_dimensions = Some((asset.width, asset.height));
        self.last_has_transparency = Some(asset.has_transparency);
        if asset.format_label.is_some() {
            self.last_format_label = asset.format_label;
        }
        let tile_ids = asset.tile_source_ids();
        register_image_asset_tiles(&self.asset_key, &tile_ids);

        let probed_viewport = self
            .observed_viewport
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .filter(|(w, h)| *w > 1.0 && *h > 1.0);
        let viewport = self.scroll_handle.bounds().size;
        let fallback_viewport = window.viewport_size();
        let (viewport_width, viewport_height) = if let Some((w, h)) = probed_viewport {
            (w, h)
        } else {
            let w = if viewport.width > px(1.0) {
                f32::from(viewport.width)
            } else {
                f32::from(fallback_viewport.width)
            };
            let h = if viewport.height > px(1.0) {
                f32::from(viewport.height)
            } else {
                (f32::from(fallback_viewport.height) - MEDIA_TOOLBAR_SAFE_HEIGHT).max(1.0)
            };
            (w, h)
        };
        let fit_height = should_fit_image_height(asset.width, asset.height);
        let layout = compute_fit_stage_layout(
            viewport_width,
            viewport_height,
            asset.width,
            asset.height,
            0.0,
            fit_height,
            self.zoom,
        );
        self.last_fit_scale = layout.fit_scale;
        self.last_actual_scale = layout.actual_scale;
        self.notify_status_if_changed(layout.actual_scale, window, cx);

        let scroll_y = (-f32::from(self.scroll_handle.offset().y)).max(0.0);
        let canvas = render_tiled_image_canvas(
            &asset,
            layout.canvas_width,
            layout.actual_scale,
            scroll_y,
            viewport_height,
            self.backdrop_mode,
            &theme,
        );

        let weak = cx.entity().downgrade();
        let fit_scale = layout.fit_scale;
        let on_zoom = Arc::new(
            move |action: MediaZoomAction, _window: &mut Window, cx: &mut App| {
                let _ = weak.update(cx, |view, cx| {
                    view.apply_zoom_action(action, fit_scale, cx);
                });
            },
        );
        let toolbar = render_zoom_toolbar(
            ZoomToolbarProps {
                toolbar_id: "image-preview-zoom-toolbar",
                zoom_out_id: "image-preview-zoom-out",
                actual_size_id: "image-preview-actual-size",
                zoom_in_id: "image-preview-zoom-in",
                fit_width_id: "image-preview-fit-width",
                focus_handles: &self.toolbar_focus_handles,
                actual_scale: layout.actual_scale,
                theme: &theme,
                strings: &strings,
                on_zoom,
                extra_actions: self.build_extra_toolbar_actions(cx),
            },
            cx,
        );

        let bounds_probe =
            render_viewport_bounds_probe(Arc::clone(&self.observed_viewport), cx.weak_entity());
        let is_dragging = self.drag_pan.is_dragging();

        div()
            .id("image-preview")
            .debug_selector(|| "image-preview".to_owned())
            .size_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(theme.colors.editor_background)
            .tab_index(0)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus_handle, cx);
                }),
            )
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .child(bounds_probe)
                    .child(
                        div()
                            .id("image-preview-scroll")
                            .debug_selector(|| "image-preview-scroll".to_owned())
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll_handle)
                            .scrollbar_width(px(theme.dimensions.scrollbar_width))
                            .when(is_dragging, |this| this.cursor_grabbing())
                            .when(!is_dragging, |this| this.cursor_grab())
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                    window.focus(&this.focus_handle, cx);
                                    this.drag_pan.begin(event, &this.scroll_handle);
                                    cx.notify();
                                }),
                            )
                            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _w, cx| {
                                if this.drag_pan.update_drag(event, &this.scroll_handle) {
                                    cx.notify();
                                }
                            }))
                            .on_mouse_up(
                                MouseButton::Left,
                                cx.listener(|this, _event: &MouseUpEvent, _w, cx| {
                                    if this.drag_pan.end() {
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_mouse_up_out(
                                MouseButton::Left,
                                cx.listener(|this, _event: &MouseUpEvent, _w, cx| {
                                    if this.drag_pan.end() {
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_pinch(cx.listener(Self::on_pinch))
                            .child(
                                // `on_scroll` must be attached to the inner viewport child: GPUI's bubbling phase walks listeners in reverse order,
                                // so attaching it inside lets it intercept `Ctrl/Cmd`+wheel before the outer `overflow_scroll` and prevent unintended scrolling.
                                div()
                                    .id("image-preview-viewport")
                                    .debug_selector(|| "image-preview-viewport".to_owned())
                                    .min_w_full()
                                    .w(px(layout.canvas_width + MEDIA_PREVIEW_PADDING * 2.0))
                                    .min_h(px(viewport_height.max(1.0)))
                                    .p(px(MEDIA_PREVIEW_PADDING))
                                    .flex()
                                    .when(layout.center_canvas_vertically, |this| {
                                        this.items_center()
                                    })
                                    .when(!layout.center_canvas_vertically, |this| {
                                        this.items_start()
                                    })
                                    .when(layout.center_canvas, |this| this.justify_center())
                                    .on_scroll(cx.listener(Self::on_scroll_wheel))
                                    .child(canvas),
                            ),
                    ),
            )
            .into_any_element()
    }
}
