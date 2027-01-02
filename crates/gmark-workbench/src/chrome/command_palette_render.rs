// @author kongweiguang

//! Command panel material parsing and implementation with GPUI rendering.

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    controls::ui_tooltip,
    text::text_input_host,
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};
use kong_gpui_workbench::{highlight_runs, normalize_palette_query};

use crate::chrome::command_palette::CommandPaletteView;
use crate::i18n::current_i18n;

const CLOSE_ICON: &str = "icon/ui/close.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";

/// The material token parsed from the command panel (used for assertions in single tests with high contrast/low transparency settings).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CommandPaletteSurfaceStyle {
    pub overlay_material: MaterialStyle,
    pub input_material: MaterialStyle,
    pub scrim: Hsla,
    pub selection_bg: Hsla,
    pub hover_bg: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_disabled: Hsla,
    pub accent: Hsla,
    pub icon: Hsla,
    pub show_shadow: bool,
}

/// After parsing the command panel material and high contrast fallback by `WorkbenchThemeTokens::material`.
#[must_use]
pub fn command_palette_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> CommandPaletteSurfaceStyle {
    let wb = &theme.colors.workbench;
    let overlay_material = wb.material(SurfaceKind::GlassStrong, visual_preferences);
    let input_material = wb.material(SurfaceKind::Solid, visual_preferences);
    CommandPaletteSurfaceStyle {
        overlay_material,
        input_material,
        scrim: wb.overlay_scrim,
        selection_bg: wb.selection,
        hover_bg: wb.control_hover,
        text_primary: wb.text_primary,
        text_secondary: wb.text_secondary,
        text_disabled: wb.text_tertiary,
        accent: wb.accent,
        icon: wb.icon,
        show_shadow: !visual_preferences.high_contrast && overlay_material.shadow.a > 0.0,
    }
}

impl Render for CommandPaletteView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open || !self.owns_active_overlay(cx) {
            return div().id("wb-command-palette-hidden").into_any_element();
        }

        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let strings = current_i18n(cx);
        let style = command_palette_surface_style(&theme, visual_prefs);
        let d = &theme.dimensions;
        let t = &theme.typography;
        let transparent = style.overlay_material.background.opacity(0.0);
        let close_tooltip: SharedString = strings.ui_close.clone().into();
        let empty_text = strings.command_palette_no_results.clone();
        let normalized_query = normalize_palette_query(self.input.read(cx).text());
        let dialog_radius = d.dialog_radius.clamp(12.0, 20.0);
        let input_radius = (dialog_radius - 12.0).max(4.0);
        let row_radius = (dialog_radius - 10.0).max(4.0);

        div()
            .id("wb-command-palette-overlay")
            .debug_selector(|| "wb-command-palette-overlay".to_owned())
            .track_focus(&self.focus_handle)
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(76.0))
            .bg(style.scrim)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    let _ = this.close(window, cx);
                }),
            )
            .child(
                div()
                    .id("wb-command-palette-dialog")
                    .debug_selector(|| "wb-command-palette-dialog".to_owned())
                    .w(px(560.0))
                    .max_w(relative(0.92))
                    .max_h(relative(0.72))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(dialog_radius))
                    .border(px(d.dialog_border_width))
                    .border_color(style.overlay_material.border)
                    .bg(style.overlay_material.background)
                    .when(style.show_shadow, |this| this.shadow_lg())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .h(px(38.0))
                            .px(px(14.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(t.dialog_title_size))
                                    .font_weight(t.dialog_title_weight.to_font_weight())
                                    .text_color(style.text_primary)
                                    .child(strings.command_palette_title.clone()),
                            )
                            .child(
                                div()
                                    .id("wb-command-palette-close")
                                    .debug_selector(|| "wb-command-palette-close".to_owned())
                                    .role(Role::Button)
                                    .aria_label(close_tooltip.clone())
                                    .tab_index(0)
                                    .size(px(28.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(row_radius))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(style.hover_bg))
                                    .active(move |s| s.bg(style.selection_bg))
                                    .tooltip(move |_window, cx| {
                                        ui_tooltip(close_tooltip.clone(), cx)
                                    })
                                    .child(
                                        svg()
                                            .path(CLOSE_ICON)
                                            .size(px(14.0))
                                            .text_color(style.icon),
                                    )
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let _ = this.close(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("wb-command-palette-input-row")
                            .debug_selector(|| "wb-command-palette-input-row".to_owned())
                            .mx(px(12.0))
                            .mb(px(10.0))
                            .min_h(px(38.0))
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .rounded(px(input_radius))
                            .border(px(d.dialog_border_width))
                            .border_color(style.input_material.border)
                            .bg(style.input_material.background)
                            .child(
                                svg()
                                    .path(SEARCH_ICON)
                                    .size(px(15.0))
                                    .text_color(style.icon),
                            )
                            .child(text_input_host(&self.input)),
                    )
                    .child(
                        div()
                            .id("wb-command-palette-results")
                            .debug_selector(|| "wb-command-palette-results".to_owned())
                            .flex_1()
                            .min_h(px(48.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .px(px(8.0))
                            .pb(px(8.0))
                            .when(self.filtered.is_empty(), |this| {
                                this.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(12.0))
                                        .text_size(px(t.dialog_body_size))
                                        .text_color(style.text_secondary)
                                        .child(empty_text),
                                )
                            })
                            .children(self.filtered.iter().enumerate().filter_map(
                                |(row, resolved_index)| {
                                    let entry = self.resolved.get(*resolved_index)?;
                                    let enabled = entry.enabled;
                                    let highlighted = row == self.selected;
                                    let target_index = *resolved_index;
                                    let fg = if enabled {
                                        style.text_primary
                                    } else {
                                        style.text_disabled
                                    };
                                    let desc_fg = if enabled {
                                        style.text_secondary
                                    } else {
                                        style.text_disabled
                                    };
                                    let icon_fg = if enabled {
                                        style.icon
                                    } else {
                                        style.text_disabled
                                    };

                                    Some(
                                        div()
                                            .id(("wb-command-palette-item", row))
                                            .debug_selector(move || {
                                                format!("wb-command-palette-item-{row}")
                                            })
                                            .w_full()
                                            .min_h(px(44.0))
                                            .px(px(10.0))
                                            .py(px(6.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .rounded(px(row_radius))
                                            .bg(if highlighted {
                                                style.selection_bg
                                            } else {
                                                transparent
                                            })
                                            .when(enabled, |this| {
                                                this.cursor_pointer()
                                                    .hover(move |s| s.bg(style.hover_bg))
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            let _ = this.execute_resolved_index(
                                                                target_index,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                            })
                                            .child(
                                                svg()
                                                    .path(entry.descriptor.icon)
                                                    .size(px(15.0))
                                                    .text_color(icon_fg),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .flex()
                                                    .flex_col()
                                                    .overflow_hidden()
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .overflow_hidden()
                                                            .text_ellipsis()
                                                            .line_clamp(1)
                                                            .text_size(px(t.dialog_body_size))
                                                            .children(
                                                                highlight_runs(
                                                                    entry.descriptor.label.as_ref(),
                                                                    &normalized_query,
                                                                )
                                                                .into_iter()
                                                                .map(|(segment, matched)| {
                                                                    let span = div().child(
                                                                        SharedString::from(segment),
                                                                    );
                                                                    if matched && enabled {
                                                                        span.text_color(
                                                                            style.accent,
                                                                        )
                                                                        .font_weight(
                                                                            FontWeight::SEMIBOLD,
                                                                        )
                                                                    } else {
                                                                        span.text_color(fg)
                                                                    }
                                                                }),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .overflow_hidden()
                                                            .text_ellipsis()
                                                            .line_clamp(1)
                                                            .text_size(
                                                                px(t.dialog_body_size * 0.82),
                                                            )
                                                            .text_color(desc_fg)
                                                            .child(
                                                                entry
                                                                    .descriptor
                                                                    .description
                                                                    .clone(),
                                                            ),
                                                    ),
                                            )
                                            .when_some(
                                                entry.descriptor.shortcut.clone(),
                                                |this, shortcut| {
                                                    this.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_size(
                                                                px(t.dialog_body_size * 0.85),
                                                            )
                                                            .text_color(desc_fg)
                                                            .child(shortcut),
                                                    )
                                                },
                                            ),
                                    )
                                },
                            )),
                    ),
            )
            .into_any_element()
    }
}
