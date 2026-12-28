// @author kongweiguang

//! Physical-pixel-aligned GPUI `Element` canvas for Typst paged preview.
//!
//! Synchronizes viewport bounds and HiDPI scale in `prepaint`, flushes evicted GPU textures
//! via `window.drop_image` inside `paint`, renders crisp white paper sheets with subtle 1px
//! border and elevation shadow, and paints exact or stale-scale fallback bitmaps with zero flicker.

use std::sync::Arc;

use gmark_typst::TypstPreviewTone;
use gmark_ui::{theme::Theme, visual_preferences::VisualPreferencesManager};
use gpui::*;

use super::TypstPreviewView;
use super::cache::PageCacheKey;
use super::layout::{PT_TO_LPX, SCROLLBAR_ACTIVE_WIDTH, SCROLLBAR_MARGIN, SCROLLBAR_WIDTH};

const PAGE_CORNER_RADIUS: f32 = 2.0;

/// Lightweight GPUI [`Element`] that paints visible compiled Typst pages directly into the scene.
pub struct TypstCanvasElement {
    view: Entity<TypstPreviewView>,
}

impl TypstCanvasElement {
    /// Creates a canvas element bound to the owning [`TypstPreviewView`] entity.
    #[must_use]
    pub const fn new(view: Entity<TypstPreviewView>) -> Self {
        Self { view }
    }
}

impl Element for TypstCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("typst-preview-canvas".into())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let device_scale = window.scale_factor();
        let outcome = self.view.update(cx, |view, _cx| {
            view.sync_canvas_bounds(bounds, device_scale)
        });
        // Defer a single refresh outside prepaint when cached pages already existed and only
        // toolbar chrome or a replayed jump highlight timer needs to update.
        if outcome.chrome_changed || outcome.replayed_jump {
            let weak = self.view.downgrade();
            window.defer(cx, move |_window, cx| {
                let _ = weak.update(cx, |v, cx| {
                    if outcome.replayed_jump {
                        v.restart_jump_highlight_timer(cx);
                    }
                    cx.notify();
                });
            });
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // Flush all evicted GPU textures before painting the current frame.
        let pending_drops = self
            .view
            .update(cx, |view, _cx| view.cache_mut().take_pending_drops());
        for image in pending_drops {
            let _ = window.drop_image(image);
        }

        if bounds.size.width <= px(1.0) || bounds.size.height <= px(1.0) {
            return;
        }

        let theme = super::current_theme(cx);
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let device = window.scale_factor().max(0.5);
        let view = self.view.read(cx);

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            paint_pages(
                view,
                bounds,
                device,
                &theme,
                visual_prefs.high_contrast,
                window,
            );
            paint_scrollbar_thumb(view, bounds, &theme, window);
        });
    }
}

fn paint_pages(
    view: &TypstPreviewView,
    bounds: Bounds<Pixels>,
    device: f32,
    theme: &Theme,
    high_contrast: bool,
    window: &mut Window,
) {
    let layout = view.layout();
    let (viewport_w, viewport_h) = layout.viewport_size();
    if layout.page_count() == 0 || viewport_w <= 1.0 || viewport_h <= 1.0 {
        return;
    }

    let (scroll_x, scroll_y) = (layout.scroll_x(), layout.scroll_y());
    let scale_milli = layout.render_scale_milli(device);
    let visible = layout.visible_pages(scroll_y, viewport_h);
    let (origin_x, origin_y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let wb = &theme.colors.workbench;
    let border_color = if high_contrast {
        wb.border_strong
    } else {
        wb.border_subtle
    };
    let tone = view.preview_tone();
    let paper_bg: Hsla = match tone {
        TypstPreviewTone::Paper => rgb(0xffffff).into(),
        TypstPreviewTone::SoftPaper => rgb(0xf3efe6).into(),
        TypstPreviewTone::DarkInvert => rgb(0x1e2025).into(),
    };
    let jump_highlight = view.jump_highlight();

    for page_index in visible {
        let (Some(meta), Some(page_rect)) =
            (layout.pages().get(page_index), layout.page_rect(page_index))
        else {
            continue;
        };

        let raw_x_lpx = origin_x + page_rect.x - scroll_x;
        let raw_y_lpx = origin_y + (page_rect.y - scroll_y) as f32;
        let page_x_lpx = (raw_x_lpx * device).round() / device;
        let page_y_lpx = (raw_y_lpx * device).round() / device;
        let page_w_lpx = (page_rect.width * device).round().max(1.0) / device;
        let page_h_lpx = (page_rect.height * device).round().max(1.0) / device;
        let page_bounds = Bounds::new(
            point(px(page_x_lpx), px(page_y_lpx)),
            size(px(page_w_lpx), px(page_h_lpx)),
        );

        if !high_contrast && wb.shadow.a > 0.0 {
            window.paint_drop_shadows(
                page_bounds,
                Corners::all(px(PAGE_CORNER_RADIUS)),
                &[BoxShadow {
                    color: wb.shadow,
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(10.0),
                    spread_radius: px(0.0),
                    inset: false,
                }],
            );
        }

        // Crisp white publication paper sheet with subtle 1px edge.
        window.paint_quad(PaintQuad {
            bounds: page_bounds,
            corner_radii: Corners::all(px(PAGE_CORNER_RADIUS)),
            background: paper_bg.into(),
            border_widths: Edges::all(px(1.0)),
            border_color,
            border_style: BorderStyle::Solid,
        });

        let exact_key = PageCacheKey::with_tone(page_index, meta.content_hash, scale_milli, tone);
        let cache = view.cache();
        if let Some(exact) = cache.peek_exact(&exact_key) {
            let _ = window.paint_image(
                page_bounds,
                page_bounds,
                Corners::all(px(PAGE_CORNER_RADIUS)),
                Arc::clone(&exact.image),
                0,
                false,
            );
        } else if let Some(fallback) =
            cache.peek_fallback_with_tone(page_index, meta.content_hash, tone)
        {
            let _ = window.paint_image(
                page_bounds,
                page_bounds,
                Corners::all(px(PAGE_CORNER_RADIUS)),
                Arc::clone(&fallback.image),
                0,
                false,
            );
        }

        // Subtle transient forward-sync highlight band when jumping from source cursor to preview.
        if let Some((hl_page, y_pt)) = jump_highlight
            && hl_page == page_index
            && y_pt.is_finite()
        {
            let inset_x = 10.0_f32.min(page_w_lpx * 0.08);
            let band_w = (page_w_lpx - inset_x * 2.0).clamp(0.0, page_w_lpx);
            if band_w >= 1.0 && page_h_lpx >= 4.0 {
                let band_h = (22.0 * layout.zoom())
                    .clamp(12.0, 44.0)
                    .min((page_h_lpx - 4.0).max(4.0));
                let target_y = (y_pt * PT_TO_LPX * layout.zoom() - band_h * 0.5)
                    .clamp(0.0, (page_h_lpx - band_h).max(0.0));
                let band_bounds = Bounds::new(
                    point(px(page_x_lpx + inset_x), px(page_y_lpx + target_y)),
                    size(px(band_w), px(band_h)),
                );
                window.paint_quad(PaintQuad {
                    bounds: band_bounds,
                    corner_radii: Corners::all(px(4.0)),
                    background: wb
                        .accent
                        .opacity(if high_contrast { 0.22 } else { 0.14 })
                        .into(),
                    border_widths: Edges::default(),
                    border_color: wb.accent.opacity(0.0),
                    border_style: BorderStyle::Solid,
                });
                let bar_w = 3.0_f32.min(band_w);
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(
                        point(px(page_x_lpx + inset_x), px(page_y_lpx + target_y)),
                        size(px(bar_w), px(band_h)),
                    ),
                    corner_radii: Corners {
                        top_left: px(4.0),
                        bottom_left: px(4.0),
                        top_right: px(0.0),
                        bottom_right: px(0.0),
                    },
                    background: wb.accent.opacity(0.88).into(),
                    border_widths: Edges::default(),
                    border_color: wb.accent.opacity(0.0),
                    border_style: BorderStyle::Solid,
                });
            }
        }
    }
}

fn paint_scrollbar_thumb(
    view: &TypstPreviewView,
    bounds: Bounds<Pixels>,
    theme: &Theme,
    window: &mut Window,
) {
    let Some(geom) = view.layout().scrollbar_geometry() else {
        return;
    };
    let active = view.is_scrollbar_active();
    let width = if active {
        SCROLLBAR_ACTIVE_WIDTH
    } else {
        SCROLLBAR_WIDTH
    };
    let color = if active {
        theme.colors.workbench.text_tertiary
    } else {
        theme.colors.scrollbar_thumb
    };
    let thumb_x = f32::from(bounds.origin.x + bounds.size.width) - width - SCROLLBAR_MARGIN;
    let thumb_y = f32::from(bounds.origin.y) + geom.thumb_top;
    window.paint_quad(PaintQuad {
        bounds: Bounds::new(
            point(px(thumb_x), px(thumb_y)),
            size(px(width), px(geom.thumb_height)),
        ),
        corner_radii: Corners::all(px(width * 0.5)),
        background: color.into(),
        border_widths: Edges::default(),
        border_color: color.opacity(0.0),
        border_style: BorderStyle::Solid,
    });
}
