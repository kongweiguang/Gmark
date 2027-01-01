// @author kongweiguang

//! Floating in-canvas search and zoom controls for the JSON Graph subdomain.
//!
//! Overlays a minimal top-left search bar and bottom-center zoom/fit pill directly inside the
//! canvas via `absolute` positioning so no top solid bar consumes vertical canvas height.

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gmark_ui::ui_tooltip;
use gpui::{
    AnyElement, Context, SharedString, Styled, div, prelude::FluentBuilder as _, prelude::*, px,
    svg,
};

use crate::i18n;
use crate::view::StructuredSurfaceView;

use super::layout::MIN_ZOOM;
use super::state::JsonGraphState;

const ICON_MINUS: &str = "icon/ui/minus.svg";
const ICON_PLUS: &str = "icon/ui/plus.svg";
const ICON_REFRESH: &str = "icon/ui/refresh.svg";
const ICON_CHEVRON_UP: &str = "icon/ui/chevron-up.svg";
const ICON_CHEVRON_DOWN: &str = "icon/ui/chevron-down.svg";

/// Floating controls overlaid inside the JSON Graph canvas.
pub(super) struct JsonGraphFloatingControls {
    pub(super) search_toolbar: AnyElement,
    pub(super) zoom_toolbar: AnyElement,
}

/// Renders the minimal floating top-left search toolbar and bottom-center zoom/fit pill.
pub(super) fn render_json_graph_floating_controls(
    state: &JsonGraphState,
    colors: &ThemeColors,
    prefs: ResolvedVisualPreferences,
    cx: &mut Context<StructuredSurfaceView>,
) -> JsonGraphFloatingControls {
    let wb = &colors.workbench;
    let control_material = wb.material(SurfaceKind::Glass, prefs);
    let floating_material = wb.material(SurfaceKind::GlassStrong, prefs);
    let zh = i18n::is_chinese(cx);

    let icon_button = |id: &'static str,
                       selector: &'static str,
                       icon: &'static str,
                       glyph_size: f32,
                       tooltip: SharedString| {
        div()
            .id(id)
            .debug_selector(move || selector.to_owned())
            .size(px(28.0))
            .tab_index(0)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(control_material.border)
            .bg(control_material.background)
            .hover(|button| button.bg(wb.control_hover))
            .focus(|button| button.border_color(wb.focus_ring))
            .cursor_pointer()
            .occlude()
            .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
            .child(
                svg()
                    .path(icon)
                    .size(px(glyph_size))
                    .text_color(wb.text_secondary),
            )
    };

    let has_query = !state.filter_query.trim().is_empty();
    // `TextInput` already provides its own rounded border and background, so the outer container no longer nests a duplicate border (consistent with CSV/JSONL filter boxes).
    let search_box = div()
        .id("json-graph-search")
        .debug_selector(|| "json-graph-search".to_owned())
        .w(px(200.0))
        .min_w(px(140.0))
        .max_w(px(220.0))
        .flex()
        .items_center()
        .occlude()
        .child(text_input_host(&state.filter_input));

    let match_count = has_query.then(|| {
        let label = if state.matches.is_empty() {
            "0 / 0".to_owned()
        } else {
            format!(
                "{} / {}",
                state.active_match.saturating_add(1),
                state.matches.len()
            )
        };
        div()
            .id("json-graph-search-count")
            .debug_selector(|| "json-graph-search-count".to_owned())
            .h(px(28.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(control_material.border)
            .bg(control_material.background)
            .whitespace_nowrap()
            .text_size(px(11.0))
            .text_color(wb.text_tertiary)
            .child(label)
    });

    let search_prev = has_query.then(|| {
        icon_button(
            "json-find-prev",
            "json-graph-search-previous",
            ICON_CHEVRON_UP,
            14.0,
            i18n::json_graph_prev_match(cx),
        )
        .on_click(cx.listener(|this, _, _, cx| this.json_graph_find_previous(cx)))
    });
    let search_next = has_query.then(|| {
        icon_button(
            "json-find-next",
            "json-graph-search-next",
            ICON_CHEVRON_DOWN,
            14.0,
            i18n::json_graph_next_match(cx),
        )
        .on_click(cx.listener(|this, _, _, cx| this.json_graph_find_next(cx)))
    });

    let search_toolbar = div()
        .id("json-graph-floating-toolbar")
        .debug_selector(|| "json-graph-floating-toolbar".to_owned())
        .absolute()
        .top(px(10.0))
        .left(px(10.0))
        .right(px(10.0))
        .h(px(32.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .min_w(px(0.0))
                .overflow_hidden()
                .occlude()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(search_box)
                .children(match_count)
                .children(search_prev)
                .children(search_next),
        )
        .into_any_element();

    let zoom_out = icon_button(
        "json-graph-zoom-out",
        "json-graph-zoom-out",
        ICON_MINUS,
        14.0,
        SharedString::from(if zh { "缩小" } else { "Zoom Out" }),
    )
    .on_click(cx.listener(|this, _, _, cx| this.json_graph_adjust_zoom(-0.1, cx)));

    let zoom_label = SharedString::from(format!("{}%", (state.zoom * 100.0).round() as i32));
    let actual_tooltip: SharedString = if zh {
        "实际大小（100%）".into()
    } else {
        "Actual Size (100%)".into()
    };
    let actual_size = div()
        .id("json-graph-actual-size")
        .debug_selector(|| "json-graph-actual-size".to_owned())
        .h(px(28.0))
        .min_w(px(48.0))
        .px(px(8.0))
        .tab_index(0)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .cursor_pointer()
        .text_size(px(11.0))
        .text_color(wb.text_secondary)
        .hover(|button| button.bg(wb.control_hover))
        .focus(|button| button.text_color(wb.text_primary))
        .tooltip(move |_window, cx| ui_tooltip(actual_tooltip.clone(), cx))
        .child(zoom_label)
        .on_click(cx.listener(|this, _, _, cx| this.json_graph_reset_actual_size(cx)));

    let zoom_in = icon_button(
        "json-graph-zoom-in",
        "json-graph-zoom-in",
        ICON_PLUS,
        14.0,
        SharedString::from(if zh { "放大" } else { "Zoom In" }),
    )
    .on_click(cx.listener(|this, _, _, cx| this.json_graph_adjust_zoom(0.1, cx)));

    let fit = icon_button(
        "json-fit",
        "json-graph-fit",
        ICON_REFRESH,
        12.0,
        i18n::json_graph_fit(cx),
    )
    .on_click(cx.listener(|this, _, _, cx| this.json_graph_fit(MIN_ZOOM, cx)));

    let zoom_pill = div()
        .id("json-graph-zoom-toolbar")
        .debug_selector(|| "json-graph-zoom-toolbar".to_owned())
        .h(px(36.0))
        .px(px(4.0))
        .flex()
        .items_center()
        .gap(px(3.0))
        .rounded(px(9.0))
        .border_1()
        .border_color(floating_material.border)
        .bg(floating_material.background)
        .when(!prefs.high_contrast, |el| el.shadow_md())
        .occlude()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(zoom_out)
        .child(actual_size)
        .child(zoom_in)
        .child(fit);

    let zoom_toolbar = div()
        .absolute()
        .bottom(px(12.0))
        .left(px(0.0))
        .right(px(0.0))
        .flex()
        .justify_center()
        .child(zoom_pill)
        .into_any_element();

    JsonGraphFloatingControls {
        search_toolbar,
        zoom_toolbar,
    }
}
