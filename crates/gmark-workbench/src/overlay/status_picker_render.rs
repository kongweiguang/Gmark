// @author kongweiguang

//! Generic StatusPicker popover rendering, including titles, checked rows, and scrolling.

use std::rc::Rc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    controls::PopupMenuItem,
    i18n::I18nStrings,
    theme::{MaterialStyle, SurfaceKind, Theme},
};
use gpui::{prelude::FluentBuilder, *};

use super::StatusPickerOverlay;
use super::render::CommandHandler;
use super::status_picker_match::is_status_picker_entry_active;

const CHECK_ICON: &str = "icon/ui/check.svg";
const STATUS_PICKER_VIEWPORT_GUTTER: f32 = 24.0;
/// Desired width for cross-file symbol paths and previews; narrow windows clamp it downward.
pub const SYMBOL_STATUS_PICKER_WIDTH: f32 = 520.0;

/// Theme, localization, viewport, and scroll context shared by generic picker rendering.
pub(super) struct StatusPickerRenderContext<'a> {
    pub(super) theme: &'a Theme,
    pub(super) visual_prefs: ResolvedVisualPreferences,
    pub(super) strings: &'a I18nStrings,
    pub(super) scroll_handle: &'a ScrollHandle,
    pub(super) viewport_width: Option<f32>,
}

/// Resolves an opaque elevated status-picker surface with semantic border and shadow tokens.
///
/// Dense menus must not blend with document or outline text behind them; accessibility preferences
/// still control the border and shadow through the shared material resolver.
#[must_use]
pub fn status_picker_surface_style(
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> MaterialStyle {
    let mut material = theme
        .colors
        .workbench
        .material(SurfaceKind::Elevated, visual_prefs);
    material.background.a = 1.0;
    material.is_translucent = false;
    material
}

/// Resolves compact versus symbol-picker width and clamps it to the current window.
///
/// Symbol paths need a wider reading surface, while language/EOL/mode menus stay compact. The
/// gutter prevents either policy from touching narrow window edges; invalid inputs degrade to 1px
/// rather than producing non-finite layout dimensions.
#[must_use]
pub fn resolve_status_picker_width(
    category: &str,
    compact_width: f32,
    viewport_width: Option<f32>,
) -> f32 {
    let desired = if matches!(category, "symbol_definitions" | "symbol_usages") {
        SYMBOL_STATUS_PICKER_WIDTH
    } else {
        compact_width
    };
    let desired = if desired.is_finite() {
        desired.max(1.0)
    } else {
        1.0
    };
    let Some(viewport_width) = viewport_width.filter(|width| width.is_finite()) else {
        return desired;
    };
    desired.min((viewport_width - STATUS_PICKER_VIEWPORT_GUTTER).max(1.0))
}

/// Renders non-view-mode pickers as one opaque rounded card with a single scroll surface.
///
/// One wrapper per option is a direct child of the tracked scroll element, so enumeration indices
/// exactly match `ScrollHandle::scroll_to_item`; the title stays outside the scrolling surface.
pub(super) fn render_generic_status_picker(
    picker: &StatusPickerOverlay,
    active_mode: Option<&str>,
    active_eol: Option<&str>,
    selected_idx: Option<usize>,
    on_command: Option<Rc<CommandHandler>>,
    context: StatusPickerRenderContext<'_>,
) -> AnyElement {
    let StatusPickerRenderContext {
        theme,
        visual_prefs,
        strings,
        scroll_handle,
        viewport_width,
    } = context;
    let wb = &theme.colors.workbench;
    let d = &theme.dimensions;
    let material = status_picker_surface_style(theme, visual_prefs);
    let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
    let scrollable = matches!(
        picker.category.as_ref(),
        "source_language" | "symbol_definitions" | "symbol_usages"
    );
    let width =
        resolve_status_picker_width(picker.category.as_ref(), d.menu_panel_width, viewport_width);

    let mut rows = div()
        .id("wb-status-picker-scroll")
        .debug_selector(|| "wb-status-picker-scroll".to_owned())
        .w_full()
        .p(px(d.menu_panel_padding))
        .flex()
        .flex_col()
        .gap(px(d.menu_panel_gap))
        .when(scrollable, |this| {
            this.max_h(px(360.0))
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
        });
    for (index, item) in picker.options.iter().enumerate() {
        let is_active = picker.active_option_id.as_ref() == Some(&item.id)
            || is_status_picker_entry_active(
                picker.category.as_ref(),
                item.id.as_ref(),
                active_mode,
                active_eol,
                strings,
            );
        let mut row = PopupMenuItem::new(("wb-status-picker-item", index), item.label.clone())
            .highlighted(selected_idx.map_or(is_active, |sel| sel == index))
            .disabled(item.disabled)
            .danger(item.danger);
        if is_active {
            row = row.icon(CHECK_ICON);
        }
        if let Some(shortcut) = &item.shortcut {
            row = row.shortcut(shortcut.clone());
        }
        if !item.disabled
            && let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone())
        {
            row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
        }
        rows = rows.child(
            div()
                .id(("wb-status-picker-row", index))
                .debug_selector(move || format!("wb-status-picker-item-{index}"))
                .w_full()
                .child(row),
        );
    }

    let card = div()
        .id("wb-transient-status-picker")
        .debug_selector(|| "wb-transient-status-picker".to_owned())
        .occlude()
        .w(px(width))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(d.menu_panel_radius))
        .border(px(d.dialog_border_width))
        .border_color(material.border)
        .bg(material.background)
        .when(show_shadow, |this| this.shadow_lg())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when_some(picker.title.clone(), |this, title| {
            this.child(
                div()
                    .id("wb-status-picker-title")
                    .debug_selector(|| "wb-status-picker-title".to_owned())
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b(px(d.dialog_border_width))
                    .border_color(material.border)
                    .text_size(px(12.0))
                    .text_color(wb.text_secondary)
                    .child(title),
            )
        })
        .child(rows);

    div()
        .size_full()
        .pb(px(d.status_bar_height + 4.0))
        .pr(px(12.0))
        .flex()
        .items_end()
        .justify_end()
        .child(card)
        .into_any_element()
}
