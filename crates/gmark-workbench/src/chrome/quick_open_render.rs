// @author kongweiguang

//! QuickOpen material resolution and GPUI rendering for file, line, and symbol rows.

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    controls::ui_tooltip,
    text::text_input_host,
    theme::{MaterialStyle, SurfaceKind, Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::quick_open::QuickOpenView;
use crate::chrome::quick_open_query::{QuickOpenMode, QuickOpenRow};
use crate::i18n::{current_i18n, is_chinese_strings};

const CLOSE_ICON: &str = "icon/ui/close.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";
const FILE_ICON: &str = "icon/ui/files.svg";

/// QuickOpen resolved surface material and high-contrast fallback tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuickOpenSurfaceStyle {
    pub overlay_material: MaterialStyle,
    pub input_material: MaterialStyle,
    pub scrim: Hsla,
    pub selection_bg: Hsla,
    pub hover_bg: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub icon: Hsla,
    pub show_shadow: bool,
}

/// Resolves QuickOpen surfaces exclusively through WorkbenchThemeTokens::material.
#[must_use]
pub fn quick_open_surface_style(
    theme: &Theme,
    visual_preferences: ResolvedVisualPreferences,
) -> QuickOpenSurfaceStyle {
    let wb = &theme.colors.workbench;
    let overlay_material = wb.material(SurfaceKind::GlassStrong, visual_preferences);
    let input_material = wb.material(SurfaceKind::Solid, visual_preferences);
    QuickOpenSurfaceStyle {
        overlay_material,
        input_material,
        scrim: wb.overlay_scrim,
        selection_bg: wb.selection,
        hover_bg: wb.control_hover,
        text_primary: wb.text_primary,
        text_secondary: wb.text_secondary,
        icon: wb.icon,
        show_shadow: !visual_preferences.high_contrast && overlay_material.shadow.a > 0.0,
    }
}

impl Render for QuickOpenView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open || !self.owns_active_overlay(cx) {
            return div().id("wb-quick-open-hidden").into_any_element();
        }

        let theme = cx.global::<ThemeManager>().current_arc();
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let strings = current_i18n(cx);
        let chinese = is_chinese_strings(&strings);
        let style = quick_open_surface_style(&theme, visual_prefs);
        let d = &theme.dimensions;
        let t = &theme.typography;
        let dialog_radius = d.dialog_radius.clamp(12.0, 20.0);
        let input_radius = (dialog_radius - 12.0).max(4.0);
        let row_radius = (dialog_radius - 10.0).max(4.0);
        let transparent = style.overlay_material.background.opacity(0.0);
        let close_tooltip: SharedString = strings.ui_close.clone().into();
        let rows = self.rows();
        let title = match &self.mode {
            QuickOpenMode::Symbols => {
                if chinese {
                    "转到符号"
                } else {
                    "Go to Symbol"
                }
            }
            QuickOpenMode::Line(_) => {
                if chinese {
                    "转到行"
                } else {
                    "Go to Line"
                }
            }
            QuickOpenMode::Files => strings.quick_open_title.as_ref(),
        };
        let empty_text = match &self.mode {
            QuickOpenMode::Symbols if self.symbol_query.is_empty() => {
                if chinese {
                    "当前文档没有大纲符号"
                } else {
                    "No outline symbols"
                }
            }
            QuickOpenMode::Files if self.input.read(cx).text().trim().is_empty() => {
                strings.workspace_empty_files.as_ref()
            }
            _ => strings.quick_open_no_results.as_ref(),
        };

        div()
            .id("wb-quick-open-overlay")
            .debug_selector(|| "wb-quick-open-overlay".to_owned())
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
                    .id("wb-quick-open-dialog")
                    .debug_selector(|| "wb-quick-open-dialog".to_owned())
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
                                    .child(title.to_owned()),
                            )
                            .child(
                                div()
                                    .id("wb-quick-open-close")
                                    .debug_selector(|| "wb-quick-open-close".to_owned())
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
                            .id("wb-quick-open-input-row")
                            .debug_selector(|| "wb-quick-open-input-row".to_owned())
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
                            .id("wb-quick-open-results")
                            .debug_selector(|| "wb-quick-open-results".to_owned())
                            .flex_1()
                            .min_h(px(48.0))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll_handle)
                            .px(px(8.0))
                            .pb(px(8.0))
                            .when(rows.is_empty(), |this| {
                                this.child(
                                    div()
                                        .px(px(10.0))
                                        .py(px(12.0))
                                        .text_size(px(t.dialog_body_size))
                                        .text_color(style.text_secondary)
                                        .child(empty_text.to_owned()),
                                )
                            })
                            .children(rows.iter().enumerate().filter_map(|(row_index, row)| {
                                let row = *row;
                                let highlighted = row_index == self.selected;
                                let base = div()
                                    .id(("wb-quick-open-item", row_index))
                                    .debug_selector(move || {
                                        format!("wb-quick-open-item-{row_index}")
                                    })
                                    .w_full()
                                    .min_h(px(34.0))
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
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(style.hover_bg))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let _ = this.confirm_row(row, window, cx);
                                    }));
                                match row {
                                    QuickOpenRow::File(candidate_index) => {
                                        let item = self.candidates.get(candidate_index)?;
                                        let target_label = self.file_target.map(|target| {
                                            if target.column > 1 {
                                                format!(":{}:{}", target.line, target.column)
                                            } else {
                                                format!(":{}", target.line)
                                            }
                                        });
                                        Some(
                                            base.child(
                                                svg()
                                                    .path(FILE_ICON)
                                                    .size(px(15.0))
                                                    .text_color(style.icon),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .line_clamp(1)
                                                    .text_size(px(t.dialog_body_size))
                                                    .text_color(style.text_primary)
                                                    .child(item.relative_path.clone()),
                                            )
                                            .when_some(target_label, |this, label| {
                                                this.child(
                                                    div()
                                                        .text_size(px(11.0))
                                                        .text_color(style.text_secondary)
                                                        .child(label),
                                                )
                                            })
                                            .into_any_element(),
                                        )
                                    }
                                    QuickOpenRow::Symbol(entry_index) => {
                                        let entry = self.symbol_entries.get(entry_index)?;
                                        let indent = 10.0 + f32::from(entry.level) * 14.0;
                                        Some(
                                            base.pl(px(indent))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .overflow_hidden()
                                                        .text_ellipsis()
                                                        .line_clamp(1)
                                                        .text_size(px(t.dialog_body_size))
                                                        .text_color(style.text_primary)
                                                        .child(entry.title.clone()),
                                                )
                                                .when(!self.symbol_query.is_empty(), |this| {
                                                    this.child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_size(px(11.0))
                                                            .text_color(style.text_secondary)
                                                            .child(format!(
                                                                "L{}",
                                                                entry.source_line.saturating_add(1)
                                                            )),
                                                    )
                                                })
                                                .into_any_element(),
                                        )
                                    }
                                    QuickOpenRow::Line(target) => {
                                        let label = if chinese && target.column > 1 {
                                            format!(
                                                "跳转到第 {} 行，第 {} 列",
                                                target.line, target.column
                                            )
                                        } else if chinese {
                                            format!("跳转到第 {} 行", target.line)
                                        } else if target.column > 1 {
                                            format!(
                                                "Go to line {}, column {}",
                                                target.line, target.column
                                            )
                                        } else {
                                            format!("Go to line {}", target.line)
                                        };
                                        Some(
                                            base.child(
                                                svg()
                                                    .path(SEARCH_ICON)
                                                    .size(px(15.0))
                                                    .text_color(style.icon),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(t.dialog_body_size))
                                                    .text_color(style.text_primary)
                                                    .child(label),
                                            )
                                            .into_any_element(),
                                        )
                                    }
                                }
                            })),
                    ),
            )
            .into_any_element()
    }
}
