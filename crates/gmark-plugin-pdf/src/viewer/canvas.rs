// @author kongweiguang

//! Physical-pixel-aligned GPUI `Element` canvas and fallback status surfaces for PDF rendering.
//!
//! Synchronizes viewport bounds and scale factor in `prepaint` without circular notifies,
//! flushes evicted GPU textures via `window.drop_image` in `paint`, renders crisp zero-seam
//! tiles with stale-scale / thumbnail fallback, and paints search & selection highlights.

use std::sync::Arc;

use gmark_ui::{theme::Theme, visual_preferences::VisualPreferencesManager};
use gpui::{prelude::FluentBuilder as _, *};

use super::PdfViewerView;
use super::cache::{all_tile_keys_for_page, visible_tile_keys_for_page};
use super::layout::{LayoutRect, SCROLLBAR_ACTIVE_WIDTH, SCROLLBAR_MARGIN, SCROLLBAR_WIDTH};
use crate::engine::{PageSize, page_pixels};
use crate::i18n::PdfStrings;

const PAGE_CORNER_RADIUS: f32 = 2.0;

/// Lightweight GPUI [`Element`] that paints visible PDF pages directly into the window scene.
pub struct PdfCanvasElement {
    view: Entity<PdfViewerView>,
}

impl PdfCanvasElement {
    /// Creates a canvas element bound to the owning [`PdfViewerView`] entity.
    #[must_use]
    pub const fn new(view: Entity<PdfViewerView>) -> Self {
        Self { view }
    }
}

impl Element for PdfCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some("pdf-canvas".into())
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
        self.view.update(cx, |view, _cx| {
            view.sync_canvas_bounds(bounds, device_scale)
        });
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
    view: &PdfViewerView,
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
    let scale = layout.render_scale(device);
    let visible = layout.visible_pages(scroll_y, viewport_h);
    let (origin_x, origin_y) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let wb = &theme.colors.workbench;
    let border_color = if high_contrast {
        wb.border_strong
    } else {
        wb.border_subtle
    };

    for page in visible {
        let (Some(&page_size), Some(page_rect)) =
            (layout.pages().get(page as usize), layout.page_rect(page))
        else {
            continue;
        };
        let raw_x_lpx = origin_x + page_rect.x - scroll_x;
        let raw_y_lpx = origin_y + (page_rect.y - scroll_y) as f32;
        let rect_x_px = (raw_x_lpx * device).round();
        let rect_y_px = (raw_y_lpx * device).round();
        let page_x_lpx = rect_x_px / device;
        let page_y_lpx = rect_y_px / device;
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
                    blur_radius: px(8.0),
                    spread_radius: px(0.0),
                    inset: false,
                }],
            );
        }

        window.paint_quad(PaintQuad {
            bounds: page_bounds,
            corner_radii: Corners::all(px(PAGE_CORNER_RADIUS)),
            background: wb.elevated_surface.into(),
            border_widths: Edges::all(px(1.0)),
            border_color,
            border_style: BorderStyle::Solid,
        });

        let visible_keys = visible_tile_keys_for_page(
            page, page_size, scale, page_rect, scroll_x, scroll_y, viewport_w, viewport_h, device,
        );

        if view.cache().are_tiles_complete(&visible_keys) {
            for key in &visible_keys {
                if let Some(tile) = view.cache().peek_tile(key) {
                    let tb = Bounds::new(
                        point(
                            px((rect_x_px + key.x as f32) / device),
                            px((rect_y_px + key.y as f32) / device),
                        ),
                        size(
                            px(tile.width as f32 / device),
                            px(tile.height as f32 / device),
                        ),
                    );
                    let _ = window.paint_image(
                        page_bounds,
                        tb,
                        Corners::default(),
                        Arc::clone(&tile.image),
                        0,
                        false,
                    );
                }
            }
        } else {
            paint_page_fallback(
                view,
                page,
                page_size,
                page_rect,
                page_x_lpx,
                page_y_lpx,
                page_bounds,
                window,
            );
        }

        paint_search_highlights(view, page, origin_x, origin_y, theme, window);
        paint_selection_highlights(view, page, origin_x, origin_y, theme, window);
    }
}

// reason: fallback painter takes page geometry and window bounds directly; remove when: unified paint context struct is introduced.
#[allow(clippy::too_many_arguments)]
fn paint_page_fallback(
    view: &PdfViewerView,
    page: u32,
    page_size: PageSize,
    page_rect: LayoutRect,
    page_x_lpx: f32,
    page_y_lpx: f32,
    page_bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let cache = view.cache();
    if let Some(thumb) = cache.peek_thumbnail(page) {
        let _ = window.paint_image(
            page_bounds,
            page_bounds,
            Corners::default(),
            Arc::clone(thumb),
            0,
            false,
        );
    }
    for &stale_scale in cache.stale_scales() {
        let stale_keys = all_tile_keys_for_page(page, page_size, stale_scale);
        if !stale_keys.iter().any(|k| cache.peek_tile(k).is_some()) {
            continue;
        }
        let (stale_w, stale_h) = page_pixels(page_size, stale_scale);
        let (sx, sy) = (
            page_rect.width / stale_w.max(1) as f32,
            page_rect.height / stale_h.max(1) as f32,
        );
        for key in &stale_keys {
            if let Some(tile) = cache.peek_tile(key) {
                let tb = Bounds::new(
                    point(
                        px(page_x_lpx + key.x as f32 * sx),
                        px(page_y_lpx + key.y as f32 * sy),
                    ),
                    size(px(tile.width as f32 * sx), px(tile.height as f32 * sy)),
                );
                let _ = window.paint_image(
                    page_bounds,
                    tb,
                    Corners::default(),
                    Arc::clone(&tile.image),
                    0,
                    false,
                );
            }
        }
        break;
    }
}

fn paint_search_highlights(
    view: &PdfViewerView,
    page: u32,
    origin_x: f32,
    origin_y: f32,
    theme: &Theme,
    window: &mut Window,
) {
    let active_idx = view.active_match_index();
    let layout = view.layout();
    for (idx, found) in view.search_matches().iter().enumerate() {
        if found.page != page {
            continue;
        }
        let is_active = active_idx == Some(idx);
        let bg = if is_active {
            theme.colors.find_match_active_bg
        } else {
            theme.colors.find_match_bg
        };
        let (border_widths, border_color) = if is_active {
            (Edges::all(px(1.0)), theme.colors.workbench.accent)
        } else {
            (Edges::default(), bg.opacity(0.0))
        };
        for &rect in &found.rects {
            if let Some((rx, ry, rw, rh)) = layout.page_rect_to_viewport(page, rect)
                && rw > 0.5
                && rh > 0.5
            {
                window.paint_quad(PaintQuad {
                    bounds: Bounds::new(
                        point(px(origin_x + rx), px(origin_y + ry)),
                        size(px(rw), px(rh)),
                    ),
                    corner_radii: Corners::all(px(2.0)),
                    background: bg.into(),
                    border_widths,
                    border_color,
                    border_style: BorderStyle::Solid,
                });
            }
        }
    }
}

fn paint_selection_highlights(
    view: &PdfViewerView,
    page: u32,
    origin_x: f32,
    origin_y: f32,
    theme: &Theme,
    window: &mut Window,
) {
    let rects = view.selection_rects_for_page(page);
    if rects.is_empty() {
        return;
    }
    let layout = view.layout();
    for rect in rects {
        if let Some((rx, ry, rw, rh)) = layout.page_rect_to_viewport(page, rect)
            && rw > 0.5
            && rh > 0.5
        {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(origin_x + rx), px(origin_y + ry)),
                    size(px(rw), px(rh)),
                ),
                theme.colors.selection,
            ));
        }
    }
}

fn paint_scrollbar_thumb(
    view: &PdfViewerView,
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

/// Recovery actions exposed by the graceful PDF load-failure card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfFailureAction {
    Retry,
    OpenWithSystem,
    RevealInManager,
}

/// Callback invoked when a button on the PDF load-failure card is activated.
pub type PdfFailureCallback = Arc<dyn Fn(PdfFailureAction, &mut Window, &mut App) + Send + Sync>;

/// Renders a quiet centered loading or empty-document message inside the PDF viewport.
pub fn render_pdf_message_surface(
    selector: &'static str,
    message: SharedString,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .size_full()
        .p(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .text_size(px(13.0))
        .text_color(wb.text_secondary)
        .child(
            svg()
                .path("icon/ui/file.svg")
                .size(px(28.0))
                .text_color(wb.text_tertiary),
        )
        .child(message)
        .into_any_element()
}

/// Renders a graceful PDF open-failure card matching `OpenFailureView` visual tokens
/// with Retry, Open with System App, and Reveal in File Manager actions.
pub fn render_pdf_failure_card(
    file_name: SharedString,
    reason: SharedString,
    focus_handles: &[FocusHandle; 3],
    theme: &Theme,
    on_action: PdfFailureCallback,
    cx: &App,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let strings = PdfStrings::for_app(cx);
    let typography = &theme.typography;
    let buttons = [
        (
            "pdf-failure-retry",
            "icon/ui/refresh.svg",
            strings.retry_label(),
            true,
            0,
            PdfFailureAction::Retry,
        ),
        (
            "pdf-failure-open-system",
            "icon/ui/file.svg",
            strings.open_with_system_label(),
            false,
            1,
            PdfFailureAction::OpenWithSystem,
        ),
        (
            "pdf-failure-reveal",
            "icon/workspace/folder.svg",
            strings.reveal_in_manager_label(),
            false,
            2,
            PdfFailureAction::RevealInManager,
        ),
    ];

    div()
        .id("pdf-open-failure")
        .debug_selector(|| "pdf-open-failure".to_owned())
        .size_full()
        .overflow_y_scroll()
        .px(px(28.0))
        .py(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .text_align(TextAlign::Center)
        .child(
            svg()
                .path("icon/ui/triangle-alert.svg")
                .size(px(36.0))
                .text_color(wb.warning),
        )
        .child(
            div()
                .w(px(520.0))
                .max_w(relative(1.0))
                .text_size(px(typography.text_size.clamp(14.0, 20.0)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(wb.text_primary)
                .child(strings.load_failed_title()),
        )
        .child(
            div()
                .w(px(520.0))
                .max_w(relative(1.0))
                .overflow_hidden()
                .truncate()
                .text_size(px((typography.text_size * 0.9).clamp(12.0, 16.0)))
                .text_color(wb.text_secondary)
                .child(file_name),
        )
        .child(
            div()
                .w(px(520.0))
                .max_w(relative(1.0))
                .text_size(px((typography.text_size * 0.85).clamp(12.0, 15.0)))
                .text_color(wb.text_tertiary)
                .child(reason),
        )
        .child(
            div()
                .mt(px(4.0))
                .max_w(relative(1.0))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .children(
                    buttons
                        .into_iter()
                        .map(|(id, icon, label, primary, idx, action)| {
                            failure_action_button(
                                id,
                                icon,
                                label,
                                primary,
                                focus_handles[idx].clone(),
                                action,
                                theme,
                                Arc::clone(&on_action),
                            )
                        }),
                ),
        )
        .into_any_element()
}

// reason: failure action button takes explicit id, icon, label, style flag, focus, action, theme, and callback; remove when: unified into a button spec struct.
#[allow(clippy::too_many_arguments)]
fn failure_action_button(
    id: &'static str,
    icon: &'static str,
    label: SharedString,
    primary: bool,
    focus: FocusHandle,
    action: PdfFailureAction,
    theme: &Theme,
    on_action: PdfFailureCallback,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let pointer_focus = focus.clone();
    let click_cb = Arc::clone(&on_action);
    let key_cb = on_action;
    let (bg, border, fg) = if primary {
        (wb.control_surface, wb.border_subtle, wb.text_primary)
    } else {
        (
            wb.control_surface.opacity(0.0),
            wb.control_surface.opacity(0.0),
            wb.text_secondary,
        )
    };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(32.0))
        .tab_index(0)
        .track_focus(&focus)
        .px(px(12.0))
        .flex()
        .items_center()
        .gap(px(7.0))
        .rounded(px(6.0))
        .border(px(1.0))
        .border_color(border)
        .bg(bg)
        .hover(|this| this.bg(wb.control_hover))
        .focus(|this| this.border_color(wb.focus_ring))
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(fg)
        .when(primary, |this| this.font_weight(FontWeight::MEDIUM))
        .child(svg().path(icon).size(px(15.0)).text_color(fg))
        .child(label)
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            pointer_focus.focus(window, cx);
            click_cb(action, window, cx);
        })
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                key_cb(action, window, cx);
                cx.stop_propagation();
            }
        })
        .into_any_element()
}
