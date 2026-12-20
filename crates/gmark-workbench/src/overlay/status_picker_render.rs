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

/// Theme and localization context shared by generic picker rendering.
pub(super) struct StatusPickerRenderContext<'a> {
    pub(super) theme: &'a Theme,
    pub(super) visual_prefs: ResolvedVisualPreferences,
    pub(super) strings: &'a I18nStrings,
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

/// Renders non-view-mode pickers without duplicating popover policy in the overlay dispatcher.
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
    } = context;
    let wb = &theme.colors.workbench;
    let d = &theme.dimensions;
    let material = status_picker_surface_style(theme, visual_prefs);
    let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
    let mut popup = div()
        .id("wb-transient-status-picker")
        .debug_selector(|| "wb-transient-status-picker".to_owned())
        .occlude()
        .w(px(d.menu_panel_width))
        .p(px(d.menu_panel_padding))
        .flex()
        .flex_col()
        .gap(px(d.menu_panel_gap))
        .rounded(px(d.menu_panel_radius))
        .border(px(d.dialog_border_width))
        .border_color(material.border)
        .bg(material.background)
        .when(show_shadow, |this| this.shadow_lg());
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
        popup = popup.child(row);
    }
    let title = picker.title.clone();
    let scrollable = matches!(
        picker.category.as_ref(),
        "source_language" | "symbol_definitions" | "symbol_usages"
    );
    div()
        .size_full()
        .pb(px(theme.dimensions.status_bar_height + 4.0))
        .pr(px(12.0))
        .flex()
        .items_end()
        .justify_end()
        .child(
            div()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .max_w(px(720.0))
                        .when_some(title, |this, title| {
                            this.child(
                                div()
                                    .px(px(12.0))
                                    .py(px(8.0))
                                    .bg(material.background)
                                    .border_b(px(1.0))
                                    .border_color(material.border)
                                    .text_size(px(12.0))
                                    .text_color(wb.text_secondary)
                                    .child(title),
                            )
                        })
                        .child(
                            div()
                                .id("wb-status-picker-scroll")
                                .when(scrollable, |this| this.max_h(px(360.0)).overflow_y_scroll())
                                .child(popup),
                        ),
                ),
        )
        .into_any_element()
}
