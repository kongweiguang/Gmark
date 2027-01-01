// @author kongweiguang

//! GPUI `Render` implementation for [`SvgPreviewView`].
//!
//! Renders non-blocking async SVG previews with last-valid fallback, non-intrusive syntax-error
//! banners, zoom-tier re-rasterization, left-drag panning, and backdrop cycling.

use std::sync::Arc;

use gmark_plugin_sdk::PaneItemEvent;
use gmark_ui::theme::Theme;
use gmark_ui::zoom_gesture::{pinch_zoom_factor, wheel_zoom_factor};
use gpui::{prelude::FluentBuilder as _, *};

use super::SvgPreviewView;
use crate::i18n::{MediaStrings, current_strings};
use crate::image_toolbar::{
    ZoomToolbarExtraAction, ZoomToolbarProps, render_viewport_bounds_probe, render_zoom_toolbar,
};
use crate::image_view::current_theme;
use crate::media_controls::render_media_backdrop;
use crate::svg_raster::svg_raster_quality_tier;
use crate::zoom::{
    AnchoredZoomParams, MEDIA_MIN_ZOOM, MEDIA_PREVIEW_PADDING, MEDIA_TOOLBAR_SAFE_HEIGHT,
    MediaZoomAction, compute_fit_stage_layout, media_max_zoom_for_fit_scale,
    media_offset_after_anchored_zoom, media_zoom_for_key_with_fit,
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
        if let Some(next_zoom) = media_zoom_for_key_with_fit(self.zoom, key, self.last_fit_scale) {
            self.zoom = next_zoom;
            self.last_actual_scale = self.last_fit_scale * self.zoom;
            if key == "0" {
                self.scroll_handle.set_offset(point(px(0.0), px(0.0)));
            }
            cx.notify();
            cx.stop_propagation();
        }
    }

    /// Apply a new zoom factor around a pointer anchor and adjust scroll offset to keep the anchor stable.
    fn apply_anchored_zoom(
        &mut self,
        next_zoom: f32,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if (next_zoom - self.zoom).abs() <= f32::EPSILON {
            return;
        }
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
                pointer,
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
        if let Some(factor) = wheel_zoom_factor(event, px(28.0)) {
            let max_zoom = media_max_zoom_for_fit_scale(self.last_fit_scale);
            let next_zoom = (self.zoom * factor).clamp(MEDIA_MIN_ZOOM, max_zoom);
            self.apply_anchored_zoom(next_zoom, event.position, cx);
        }
        cx.stop_propagation();
    }

    /// Handle trackpad pinch gestures, continuously zooming the SVG preview around the gesture location.
    pub(super) fn on_pinch(
        &mut self,
        event: &gpui::PinchEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(factor) = pinch_zoom_factor(event) {
            let max_zoom = media_max_zoom_for_fit_scale(self.last_fit_scale);
            let next_zoom = (self.zoom * factor).clamp(MEDIA_MIN_ZOOM, max_zoom);
            self.apply_anchored_zoom(next_zoom, event.position, cx);
        }
        cx.stop_propagation();
    }

    fn resolve_viewport(&self, window: &Window) -> (f32, f32) {
        let probed_viewport = self
            .observed_viewport
            .lock()
            .ok()
            .and_then(|guard| *guard)
            .filter(|(w, h)| *w > 1.0 && *h > 1.0);
        if let Some((w, h)) = probed_viewport {
            return (w, h);
        }
        let viewport = self.scroll_handle.bounds().size;
        let fallback_viewport = window.viewport_size();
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
    }

    fn build_toolbar(
        &self,
        fit_scale: f32,
        actual_scale: f32,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let strings = current_strings(cx);
        let media_strings = MediaStrings::for_app(cx);
        let weak_zoom = cx.entity().downgrade();
        let on_zoom = Arc::new(
            move |action: MediaZoomAction, _window: &mut Window, cx: &mut App| {
                let _ = weak_zoom.update(cx, |view, cx| {
                    view.apply_zoom_action(action, fit_scale, cx);
                });
            },
        );
        let weak_backdrop = cx.entity().downgrade();
        let mut extra_actions = vec![ZoomToolbarExtraAction {
            id: "svg-preview-backdrop-toggle",
            icon: self.backdrop_mode.icon_path(),
            tooltip: media_strings.backdrop_mode_tooltip(self.backdrop_mode),
            focus_handle: self.backdrop_focus_handle.clone(),
            on_activate: Arc::new(move |_window: &mut Window, cx: &mut App| {
                let _ = weak_backdrop.update(cx, |view, cx| view.cycle_backdrop_mode(cx));
            }),
        }];
        if !self.embedded_in_split {
            let weak_source = cx.entity().downgrade();
            extra_actions.push(ZoomToolbarExtraAction {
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
        }
        render_zoom_toolbar(
            ZoomToolbarProps {
                toolbar_id: "svg-preview-zoom-toolbar",
                zoom_out_id: "svg-preview-zoom-out",
                actual_size_id: "svg-preview-actual-size",
                zoom_in_id: "svg-preview-zoom-in",
                fit_width_id: "svg-preview-fit-width",
                focus_handles: &self.toolbar_focus_handles,
                actual_scale,
                theme,
                strings: &strings,
                on_zoom,
                extra_actions,
            },
            cx,
        )
    }

    fn render_error_banner(&self, error: &str, theme: &Theme, cx: &App) -> AnyElement {
        let wb = &theme.colors.workbench;
        let message = MediaStrings::for_app(cx).svg_stale_preview_banner(error);
        div()
            .id("svg-preview-error-banner")
            .debug_selector(|| "svg-preview-error-banner".to_owned())
            .w_full()
            .min_w(px(0.0))
            .flex_shrink_0()
            .px(px(12.0))
            .py(px(6.0))
            .bg(wb.elevated_surface)
            .border_t(px(1.0))
            .border_b(px(1.0))
            .border_color(wb.danger)
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                svg()
                    .path("icon/ui/triangle-alert.svg")
                    .size(px(14.0))
                    .flex_shrink_0()
                    .text_color(wb.danger),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(wb.text_primary)
                    .child(message),
            )
            .into_any_element()
    }

    fn render_empty_error_card(
        &self,
        error: &str,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let media_strings = MediaStrings::for_app(cx);
        let show_switch = !self.embedded_in_split;
        let weak_switch = cx.entity().downgrade();
        div()
            .id("svg-preview-error")
            .debug_selector(|| "svg-preview-error".to_owned())
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_y_scroll()
            .p(px(MEDIA_PREVIEW_PADDING))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .text_align(TextAlign::Center)
            .child(
                svg()
                    .path("icon/ui/triangle-alert.svg")
                    .size(px(28.0))
                    .text_color(wb.warning),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(wb.text_primary)
                    .child(media_strings.svg_preview_error_title()),
            )
            .child(
                div()
                    .max_w(px(520.0))
                    .text_size(px(12.5))
                    .text_color(wb.text_secondary)
                    .child(error.to_owned()),
            )
            .when(show_switch, |this| {
                this.child(
                    div()
                        .id("svg-preview-error-switch-source")
                        .debug_selector(|| "svg-preview-error-switch-source".to_owned())
                        .h(px(32.0))
                        .px(px(12.0))
                        .mt(px(4.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .rounded(px(6.0))
                        .border(px(1.0))
                        .border_color(wb.border_subtle)
                        .bg(wb.control_surface)
                        .hover(|btn| btn.bg(wb.control_hover))
                        .cursor_pointer()
                        .text_size(px(13.0))
                        .text_color(wb.text_primary)
                        .child(
                            svg()
                                .path("icon/ui/source.svg")
                                .size(px(14.0))
                                .text_color(wb.icon),
                        )
                        .child(media_strings.source_label())
                        .on_click(move |_event, window, cx| {
                            let _ = weak_switch.update(cx, |view, cx| {
                                view.request_switch_to_source(window, cx);
                            });
                            cx.stop_propagation();
                        }),
                )
            })
            .into_any_element()
    }
    fn display_asset_and_layout(
        &self,
        viewport_width: f32,
        viewport_height: f32,
    ) -> (
        Option<Arc<crate::svg_raster::SvgPreviewAsset>>,
        Option<crate::zoom::MediaStageLayout>,
    ) {
        let display_asset = self
            .active_asset
            .as_ref()
            .or(self.last_valid_asset.as_ref())
            .cloned();
        let layout = display_asset.as_ref().map(|asset| {
            compute_fit_stage_layout(
                viewport_width,
                viewport_height,
                asset.logical_width,
                asset.logical_height,
                0.0,
                true,
                self.zoom,
            )
        });
        (display_asset, layout)
    }
}

impl Render for SvgPreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = current_theme(cx);
        if let Some(offset) = self.pending_scroll_restore.take() {
            self.scroll_handle.set_offset(offset);
        }

        let (viewport_width, viewport_height) = self.resolve_viewport(window);
        let (mut display_asset, mut layout) =
            self.display_asset_and_layout(viewport_width, viewport_height);
        let desired_tier = layout
            .map(|l| svg_raster_quality_tier(l.actual_scale))
            .unwrap_or(2);
        if self.schedule_raster_if_needed(desired_tier, true, cx) {
            (display_asset, layout) =
                self.display_asset_and_layout(viewport_width, viewport_height);
            if let Some(next_tier) = layout
                .map(|l| svg_raster_quality_tier(l.actual_scale))
                .filter(|&tier| tier != desired_tier)
                && self.schedule_raster_if_needed(next_tier, true, cx)
            {
                (display_asset, layout) =
                    self.display_asset_and_layout(viewport_width, viewport_height);
            }
        }

        let (fit_scale, actual_scale) = if let Some(layout) = layout {
            self.last_fit_scale = layout.fit_scale;
            self.last_actual_scale = layout.actual_scale;
            (layout.fit_scale, layout.actual_scale)
        } else {
            (self.last_fit_scale, self.last_actual_scale)
        };

        let status_key = (self.last_dimensions, (actual_scale * 100.0).round() as i32);
        if self.last_notified_status != Some(status_key) {
            self.last_notified_status = Some(status_key);
            if let Some(sink) = self.hooks().event_sink {
                let item_id = self.item_id();
                window.defer(cx, move |window, cx| {
                    sink(PaneItemEvent::AccessibilityChanged { item_id }, window, cx);
                });
            }
        }

        let toolbar = self.build_toolbar(fit_scale, actual_scale, &theme, cx);
        let bounds_probe =
            render_viewport_bounds_probe(Arc::clone(&self.observed_viewport), cx.weak_entity());
        let is_dragging = self.drag_pan.is_dragging();

        let body = if let (Some(asset), Some(layout)) = (display_asset, layout) {
            let canvas_height = (asset.logical_height as f32 * layout.actual_scale).max(1.0);
            let backdrop = render_media_backdrop(
                self.backdrop_mode,
                asset.has_transparency,
                &theme,
                Some((asset.logical_width, asset.logical_height)),
            );
            let stage = div()
                .id("svg-preview-content")
                .debug_selector(|| "svg-preview-content".to_owned())
                .relative()
                .w(px(layout.canvas_width))
                .h(px(canvas_height))
                .min_w(px(1.0))
                .flex_shrink_0()
                .children(backdrop)
                .child(
                    img(Arc::clone(&asset.image))
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                );
            let banner = self
                .last_error
                .as_deref()
                .map(|error| self.render_error_banner(error, &theme, cx));
            div()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .children(banner)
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
                                .on_mouse_move(cx.listener(
                                    |this, event: &MouseMoveEvent, _window, cx| {
                                        if this.drag_pan.update_drag(event, &this.scroll_handle) {
                                            cx.notify();
                                        }
                                    },
                                ))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                                        if this.drag_pan.end() {
                                            cx.notify();
                                        }
                                    }),
                                )
                                .on_mouse_up_out(
                                    MouseButton::Left,
                                    cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                                        if this.drag_pan.end() {
                                            cx.notify();
                                        }
                                    }),
                                )
                                .on_pinch(cx.listener(Self::on_pinch))
                                .child(
                                    // `on_scroll` is attached to the inner viewport child so it intercepts `Ctrl/Cmd`+wheel before the outer `overflow_scroll`.
                                    div()
                                        .id("svg-preview-viewport")
                                        .debug_selector(|| "svg-preview-viewport".to_owned())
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
                                        .child(stage),
                                ),
                        ),
                )
                .into_any_element()
        } else if let Some(error) = self.last_error.clone() {
            self.render_empty_error_card(&error, &theme, cx)
        } else {
            let label = MediaStrings::for_app(cx).svg_preview_loading_label();
            div()
                .id("svg-preview-loading")
                .debug_selector(|| "svg-preview-loading".to_owned())
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .text_color(theme.colors.workbench.text_secondary)
                .child(bounds_probe)
                .child(
                    svg()
                        .path("icon/ui/image.svg")
                        .size(px(28.0))
                        .text_color(theme.colors.workbench.text_secondary),
                )
                .child(label)
                .into_any_element()
        };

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
            .child(body)
            .into_any_element()
    }
}
