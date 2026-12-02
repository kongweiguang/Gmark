// @author kongweiguang

//! GPUI `Render` implementation for [`SvgPreviewView`].

use std::sync::Arc;

use gmark_ui::transparency_backdrop_canvas;
use gmark_plugin_sdk::PaneItemEvent;
use gpui::{prelude::FluentBuilder as _, *};

use super::SvgPreviewView;
use crate::i18n::current_strings;
use crate::image_toolbar::{
    ZoomToolbarExtraAction, ZoomToolbarProps, render_viewport_bounds_probe, render_zoom_toolbar,
};
use crate::image_view::current_theme;
use crate::zoom::{
    AnchoredZoomParams, MEDIA_PREVIEW_PADDING, MEDIA_TOOLBAR_SAFE_HEIGHT, MediaZoomAction,
    compute_fit_stage_layout, media_offset_after_anchored_zoom, media_zoom_after_wheel,
    media_zoom_for_key,
};

impl SvgPreviewView {
    /// Handles keyboard zoom shortcuts (`+`/`=`, `-`, `0`, with or without `Ctrl`/`Cmd`).
    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.alt {
            return;
        }
        let key = event.keystroke.key.as_str();
        if let Some(next_zoom) = media_zoom_for_key(self.zoom, key) {
            self.zoom = next_zoom;
            self.last_actual_scale = self.last_fit_scale * self.zoom;
            if key == "0" {
                self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
            }
            cx.notify();
            cx.stop_propagation();
        }
    }

    /// Handles `Ctrl`/`Cmd` + mouse-wheel anchored zoom around the pointer position.
    pub(super) fn on_scroll_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !(event.modifiers.control || event.modifiers.platform) {
            return;
        }
        let delta = event.delta.pixel_delta(px(28.0));
        let next_zoom = media_zoom_after_wheel(self.zoom, delta.y);
        if (next_zoom - self.zoom).abs() > f32::EPSILON {
            let viewport = self.scroll_handle.bounds();
            if viewport.size.width > px(1.0)
                && let Some((width, height)) = self.last_dimensions
            {
                let old_layout = compute_fit_stage_layout(
                    f32::from(viewport.size.width),
                    f32::from(viewport.size.height),
                    width,
                    height,
                    0.0,
                    true,
                    self.zoom,
                );
                let new_layout = compute_fit_stage_layout(
                    f32::from(viewport.size.width),
                    f32::from(viewport.size.height),
                    width,
                    height,
                    0.0,
                    true,
                    next_zoom,
                );
                let offset = media_offset_after_anchored_zoom(AnchoredZoomParams {
                    current_offset: self.scroll_handle.offset(),
                    pointer: event.position,
                    viewport,
                    image_size: size(width as f32, height as f32),
                    old_canvas_width: old_layout.canvas_width,
                    old_scale: old_layout.actual_scale,
                    new_canvas_width: new_layout.canvas_width,
                    new_scale: new_layout.actual_scale,
                });
                self.scroll_handle.set_offset(offset);
            }
            self.zoom = next_zoom;
            self.last_actual_scale = self.last_fit_scale * self.zoom;
            cx.notify();
        }
        cx.stop_propagation();
    }
}

impl Render for SvgPreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = current_theme(cx);
        let strings = current_strings(cx);
        if let Some(offset) = self.pending_scroll_restore.take() {
            self.scroll_handle.set_offset(offset);
        }

        let asset = match self.resolve_cached_asset() {
            Ok(asset) => {
                self.last_error = None;
                self.last_dimensions = Some((asset.logical_width, asset.logical_height));
                self.last_has_transparency = Some(asset.has_transparency);
                asset
            }
            Err(error) => {
                self.last_error = Some(error.clone());
                self.last_dimensions = None;
                self.last_has_transparency = None;
                return div()
                    .id("svg-preview-error")
                    .debug_selector(|| "svg-preview-error".to_owned())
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
                    .track_focus(&self.focus_handle)
                    .child(
                        svg()
                            .path("icon/ui/image.svg")
                            .size(px(28.0))
                            .text_color(theme.colors.workbench.text_secondary),
                    )
                    .child(format!("{}: {error}", strings.file_open_failed_title))
                    .into_any_element();
            }
        };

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
        let layout = compute_fit_stage_layout(
            viewport_width,
            viewport_height,
            asset.logical_width,
            asset.logical_height,
            0.0,
            true,
            self.zoom,
        );
        self.last_fit_scale = layout.fit_scale;
        self.last_actual_scale = layout.actual_scale;
        let status_key = (
            self.last_dimensions,
            (layout.actual_scale * 100.0).round() as i32,
        );
        if self.last_notified_status != Some(status_key) {
            self.last_notified_status = Some(status_key);
            if let Some(sink) = self.hooks().event_sink {
                let item_id = self.item_id();
                window.defer(cx, move |window, cx| {
                    sink(PaneItemEvent::AccessibilityChanged { item_id }, window, cx);
                });
            }
        }
        let canvas_height = (asset.logical_height as f32 * layout.actual_scale).max(1.0);

        let c = &theme.colors;
        let stage = div()
            .id("svg-preview-content")
            .debug_selector(|| "svg-preview-content".to_owned())
            .relative()
            .w(px(layout.canvas_width))
            .h(px(canvas_height))
            .min_w(px(1.0))
            .flex_shrink_0()
            .when(asset.has_transparency, |this| {
                this.child(transparency_backdrop_canvas(
                    c.media_backdrop_light,
                    c.media_backdrop_dark,
                    c.media_backdrop_border,
                    Some((asset.logical_width, asset.logical_height)),
                ))
            })
            .child(
                img(Arc::clone(&asset.image))
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            );

        let weak_zoom = cx.entity().downgrade();
        let fit_scale = layout.fit_scale;
        let on_zoom = Arc::new(
            move |action: MediaZoomAction, _window: &mut Window, cx: &mut App| {
                let _ = weak_zoom.update(cx, |view, cx| {
                    view.apply_zoom_action(action, fit_scale, cx);
                });
            },
        );
        let weak_source = cx.entity().downgrade();
        let extra_action = Some(ZoomToolbarExtraAction {
            id: "svg-preview-switch-source",
            icon: "icon/ui/source.svg",
            tooltip: strings.view_mode_switch_to_source.clone().into(),
            focus_handle: self.source_switch_focus_handle.clone(),
            on_activate: Arc::new(move |window: &mut Window, cx: &mut App| {
                let _ = weak_source.update(cx, |view, cx| {
                    view.request_switch_to_source(window, cx);
                });
            }),
        });
        let toolbar = render_zoom_toolbar(
            ZoomToolbarProps {
                toolbar_id: "svg-preview-zoom-toolbar",
                zoom_out_id: "svg-preview-zoom-out",
                actual_size_id: "svg-preview-actual-size",
                zoom_in_id: "svg-preview-zoom-in",
                fit_width_id: "svg-preview-fit-width",
                focus_handles: &self.toolbar_focus_handles,
                actual_scale: layout.actual_scale,
                theme: &theme,
                strings: &strings,
                on_zoom,
                extra_action,
            },
            cx,
        );

        let bounds_probe =
            render_viewport_bounds_probe(Arc::clone(&self.observed_viewport), cx.weak_entity());

        div()
            .id("svg-preview-pane")
            .debug_selector(|| "svg-preview-pane".to_owned())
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
                            .id("svg-preview-scroll")
                            .debug_selector(|| "svg-preview-scroll".to_owned())
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll_handle)
                            .scrollbar_width(px(theme.dimensions.scrollbar_width))
                            .on_scroll(cx.listener(Self::on_scroll_wheel))
                            .child(
                                div()
                                    .id("svg-preview-viewport")
                                    .debug_selector(|| "svg-preview-viewport".to_owned())
                                    .w_full()
                                    .min_h_full()
                                    .p(px(MEDIA_PREVIEW_PADDING))
                                    .flex()
                                    .items_start()
                                    .when(layout.center_canvas, |this| this.justify_center())
                                    .child(stage),
                            ),
                    ),
            )
            .into_any_element()
    }
}
