// @author kongweiguang

//! Floating zoom toolbar shared by `ImagePreviewView` and `SvgPreviewView`.
//!
//! Surface colors, borders, and shadows are resolved strictly through
//! `WorkbenchThemeTokens::material(SurfaceKind::Glass, visual_preferences)` so
//! `reduced_transparency` and `high_contrast` accessibility preferences degrade
//! the floating glass bar to an opaque elevated surface automatically.

use std::sync::{Arc, Mutex};

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    i18n::I18nStrings,
    theme::{MaterialStyle, SurfaceKind, Theme},
    ui_tooltip,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder as _, *};

use crate::i18n::MediaStrings;
use crate::zoom::{MEDIA_TOOLBAR_SAFE_HEIGHT, MediaZoomAction};

/// Fully resolved visual style for the floating media zoom toolbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomToolbarMaterialStyle {
    pub material: MaterialStyle,
    pub show_shadow: bool,
}

/// Resolves the floating zoom toolbar material via `WorkbenchThemeTokens::material(SurfaceKind::Glass, ...)`.
///
/// Exposed as a pure helper so accessibility tests can assert exact light/dark,
/// reduced-transparency, and high-contrast degradation without scraping rendered pixels.
#[must_use]
pub fn resolve_zoom_toolbar_material(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> ZoomToolbarMaterialStyle {
    let material = theme
        .colors
        .workbench
        .material(SurfaceKind::Glass, visual_preferences);
    ZoomToolbarMaterialStyle {
        material,
        show_shadow: !visual_preferences.high_contrast && material.shadow.a > 0.0,
    }
}

/// Callback invoked when an optional extra toolbar button (e.g. switch-to-source) activates.
pub type ToolbarExtraCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// Optional source-view toggle button appended to the SVG zoom toolbar.
pub struct ZoomToolbarExtraAction {
    pub id: &'static str,
    pub icon: &'static str,
    pub tooltip: SharedString,
    pub focus_handle: FocusHandle,
    pub on_activate: ToolbarExtraCallback,
}

/// Callback invoked when any of the four core zoom buttons is clicked or activated via keyboard.
pub type ZoomActionCallback = Arc<dyn Fn(MediaZoomAction, &mut Window, &mut App) + Send + Sync>;

/// Parameters needed to render a keyboard-navigable floating media zoom toolbar.
pub struct ZoomToolbarProps<'a> {
    pub toolbar_id: &'static str,
    pub zoom_out_id: &'static str,
    pub actual_size_id: &'static str,
    pub zoom_in_id: &'static str,
    pub fit_width_id: &'static str,
    pub focus_handles: &'a [FocusHandle; 4],
    pub actual_scale: f32,
    pub theme: &'a Theme,
    pub strings: &'a I18nStrings,
    pub on_zoom: ZoomActionCallback,
    pub extra_actions: Vec<ZoomToolbarExtraAction>,
}

/// Renders the floating zoom toolbar in stable keyboard focus order:
/// `[ZoomOut, ActualSize, ZoomIn, FitWidth]` (followed by optional `extra_action`).
pub fn render_zoom_toolbar(props: ZoomToolbarProps<'_>, cx: &App) -> AnyElement {
    let wb = &props.theme.colors.workbench;
    let visual_preferences = VisualPreferencesManager::resolved_in(cx);
    let style = resolve_zoom_toolbar_material(props.theme, visual_preferences);
    let media_strings = MediaStrings::for_app(cx);

    let icon_button = |id: &'static str,
                       icon: &'static str,
                       focus: FocusHandle,
                       action: MediaZoomAction,
                       tooltip: SharedString,
                       on_zoom: ZoomActionCallback| {
        let pointer_focus = focus.clone();
        let click_zoom = Arc::clone(&on_zoom);
        let key_zoom = on_zoom;
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .size(px(30.0))
            .flex_shrink_0()
            .tab_index(0)
            .track_focus(&focus)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.0))
            .border(px(1.0))
            .border_color(wb.control_surface.opacity(0.0))
            .hover(|button| button.bg(wb.control_hover))
            .focus(|button| button.border_color(wb.focus_ring))
            .cursor_pointer()
            .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
            .child(svg().path(icon).size(px(14.0)).text_color(wb.icon))
            .on_click(move |_event, window, cx| {
                pointer_focus.focus(window, cx);
                click_zoom(action, window, cx);
                cx.stop_propagation();
            })
            .on_key_down(move |event, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    key_zoom(action, window, cx);
                    cx.stop_propagation();
                }
            })
            .into_any_element()
    };

    let actual_focus = props.focus_handles[1].clone();
    let actual_pointer_focus = actual_focus.clone();
    let actual_click_zoom = Arc::clone(&props.on_zoom);
    let actual_key_zoom = Arc::clone(&props.on_zoom);
    let actual_label = format!("{}%", (props.actual_scale * 100.0).round() as i32);
    let actual_tooltip = media_strings.actual_size_tooltip();
    let actual_id = props.actual_size_id;
    let actual_size = div()
        .id(actual_id)
        .debug_selector(move || actual_id.to_owned())
        .h(px(30.0))
        .min_w(px(46.0))
        .px(px(6.0))
        .flex_shrink_0()
        .tab_index(0)
        .track_focus(&actual_focus)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .border(px(1.0))
        .border_color(wb.control_surface.opacity(0.0))
        .hover(|button| button.bg(wb.control_hover))
        .focus(|button| button.border_color(wb.focus_ring))
        .cursor_pointer()
        .text_size(px(12.0))
        .text_color(wb.text_primary)
        .tooltip(move |_window, cx| ui_tooltip(actual_tooltip.clone(), cx))
        .child(actual_label)
        .on_click(move |_event, window, cx| {
            actual_pointer_focus.focus(window, cx);
            actual_click_zoom(MediaZoomAction::ActualSize, window, cx);
            cx.stop_propagation();
        })
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                actual_key_zoom(MediaZoomAction::ActualSize, window, cx);
                cx.stop_propagation();
            }
        });

    let extra_elements = props.extra_actions.into_iter().map(|extra| {
        let focus = extra.focus_handle;
        let pointer_focus = focus.clone();
        let click_cb = Arc::clone(&extra.on_activate);
        let key_cb = extra.on_activate;
        let id = extra.id;
        let tooltip = extra.tooltip;
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .size(px(30.0))
            .flex_shrink_0()
            .tab_index(0)
            .track_focus(&focus)
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(7.0))
            .border(px(1.0))
            .border_color(wb.control_surface.opacity(0.0))
            .hover(|button| button.bg(wb.control_hover))
            .focus(|button| button.border_color(wb.focus_ring))
            .cursor_pointer()
            .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
            .child(svg().path(extra.icon).size(px(14.0)).text_color(wb.icon))
            .on_click(move |_event, window, cx| {
                pointer_focus.focus(window, cx);
                click_cb(window, cx);
                cx.stop_propagation();
            })
            .on_key_down(move |event, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    key_cb(window, cx);
                    cx.stop_propagation();
                }
            })
            .into_any_element()
    });

    let toolbar_id = props.toolbar_id;
    let toolbar_pill = div()
        .id(toolbar_id)
        .debug_selector(move || toolbar_id.to_owned())
        .h(px(38.0))
        .min_w(px(0.0))
        .max_w_full()
        .px(px(4.0))
        .flex()
        .items_center()
        .gap(px(2.0))
        .overflow_hidden()
        .rounded(px(10.0))
        .border(px(1.0))
        .border_color(style.material.border)
        .bg(style.material.background)
        .when(style.show_shadow, |this| this.shadow_md())
        .occlude()
        .child(icon_button(
            props.zoom_out_id,
            "icon/ui/minus.svg",
            props.focus_handles[0].clone(),
            MediaZoomAction::ZoomOut,
            props.strings.json_graph_zoom_out.clone().into(),
            Arc::clone(&props.on_zoom),
        ))
        .child(actual_size)
        .child(icon_button(
            props.zoom_in_id,
            "icon/ui/plus.svg",
            props.focus_handles[2].clone(),
            MediaZoomAction::ZoomIn,
            props.strings.json_graph_zoom_in.clone().into(),
            Arc::clone(&props.on_zoom),
        ))
        .child(icon_button(
            props.fit_width_id,
            "icon/ui/expand.svg",
            props.focus_handles[3].clone(),
            MediaZoomAction::FitWidth,
            props.strings.json_graph_fit.clone().into(),
            props.on_zoom,
        ))
        .children(extra_elements);

    // Reserve a dedicated, seamless top safe band above the scroll viewport so
    // the toolbar pill never overlaps SVG or raster canvas content in any zoom mode.
    div()
        .w_full()
        .min_w(px(0.0))
        .h(px(MEDIA_TOOLBAR_SAFE_HEIGHT))
        .flex_shrink_0()
        .px(px(16.0))
        .pt(px(10.0))
        .pb(px(4.0))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_end()
        .child(toolbar_pill)
        .into_any_element()
}

/// Renders an invisible prepaint bounds probe that notifies `weak` whenever the media scroll
/// container's rendered width or height changes (e.g. when mounted or resized in a Split pane).
pub(crate) fn render_viewport_bounds_probe<V: 'static>(
    viewport_slot: Arc<Mutex<Option<(f32, f32)>>>,
    weak: WeakEntity<V>,
) -> AnyElement {
    canvas(
        move |bounds, window, cx| {
            let next = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            if next.0 <= 1.0 || next.1 <= 1.0 {
                return;
            }
            let changed = if let Ok(mut guard) = viewport_slot.lock() {
                let prev = *guard;
                *guard = Some(next);
                prev.is_none_or(|(pw, ph)| (next.0 - pw).abs() > 1.0 || (next.1 - ph).abs() > 1.0)
            } else {
                false
            };
            if changed {
                let weak = weak.clone();
                window.defer(cx, move |_, cx| {
                    let _ = weak.update(cx, |_, cx| cx.notify());
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
    .into_any_element()
}
