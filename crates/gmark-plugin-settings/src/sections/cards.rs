// @author kongweiguang

//! Theme palette family card grid, theme/style diagnostics collapsible strip, and Markdown style preset card grid.

use gmark_config::ThemeAppearance;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::{
        SurfaceKind, Theme, ThemeFamily, ThemeManager, ThemePackAppearance,
        workbench::ResolvedVisualPreferences,
    },
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::SettingsI18n;
use crate::model::{ThemePreviewSwatch, matches_query};
use crate::search_index::SettingGroupSchema;
use crate::state::SettingsView;
use crate::ui::settings_section_heading;

pub(super) fn render_theme_diagnostics(
    view: &SettingsView,
    theme: &Theme,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let diagnostics: Vec<String> = cx
        .try_global::<ThemeManager>()
        .map(|m| {
            m.theme_diagnostics()
                .iter()
                .chain(m.style_diagnostics().iter())
                .map(|d| format!("{}: {}", d.path.display(), d.message))
                .collect()
        })
        .unwrap_or_default();
    if diagnostics.is_empty() {
        return None;
    }
    let wb = &theme.colors.workbench;
    let expanded = view.diagnostics_expanded;
    let mut box_el = div()
        .id("settings-theme-diagnostics")
        .debug_selector(|| "settings-theme-diagnostics".to_owned())
        .w_full()
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(wb.warning.opacity(0.45))
        .bg(wb.warning.opacity(0.10))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .path("icon/ui/triangle-alert.svg")
                                .size(px(14.0))
                                .flex_shrink_0()
                                .text_color(wb.warning),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(wb.text_primary)
                                .child(format!(
                                    "{} ({})",
                                    i18n.text("diagnostics_title"),
                                    diagnostics.len()
                                )),
                        ),
                )
                .child(
                    Button::new("settings-toggle-diagnostics")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .label(i18n.text(if expanded {
                            "diagnostics_toggle_hide"
                        } else {
                            "diagnostics_toggle_show"
                        }))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.diagnostics_expanded = !this.diagnostics_expanded;
                            cx.notify();
                        })),
                ),
        );
    if expanded {
        for line in diagnostics {
            box_el = box_el.child(div().text_xs().text_color(wb.text_secondary).child(line));
        }
    }
    Some(box_el.into_any_element())
}

pub(super) fn render_theme_gallery(
    view: &SettingsView,
    query: &str,
    group: &SettingGroupSchema,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let active_id = cx
        .try_global::<ThemeManager>()
        .map(|m| m.current_theme_id().to_owned())
        .unwrap_or_else(|| view.preferences.effective_theme_id());
    let resolved = cx
        .try_global::<ThemeManager>()
        .map(ThemeManager::resolved_appearance)
        .unwrap_or_else(|| match view.preferences.theme_appearance {
            ThemeAppearance::Light => ThemePackAppearance::Light,
            ThemeAppearance::Dark => ThemePackAppearance::Dark,
            ThemeAppearance::System => match cx.window_appearance() {
                WindowAppearance::Light | WindowAppearance::VibrantLight => {
                    ThemePackAppearance::Light
                }
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemePackAppearance::Dark,
            },
        });
    let families = view.available_theme_families(cx);
    let title = i18n.text(group.title_key);
    let hit = matches_query(
        query,
        &[
            &title,
            &i18n.text("group_theme_actions"),
            group.group_keywords,
        ],
    );
    let filtered: Vec<_> = if query.trim().is_empty() || hit {
        families
    } else {
        families
            .into_iter()
            .filter(|f| {
                matches_query(
                    query,
                    &[
                        &f.id,
                        &f.name,
                        f.light.as_ref().map_or("", |s| s.id.as_str()),
                        f.dark.as_ref().map_or("", |s| s.id.as_str()),
                    ],
                )
            })
            .collect()
    };
    if filtered.is_empty() && !hit {
        return None;
    }
    let mut grid = div()
        .id("settings-theme-grid")
        .debug_selector(|| "settings-theme-grid".to_owned())
        .w_full()
        .grid()
        .grid_cols(2)
        .gap(px(10.0));
    for family in filtered {
        let is_active = family.contains_theme_id(&active_id);
        grid = grid.child(render_theme_card(
            view, family, resolved, is_active, theme, vp, i18n, cx,
        ));
    }
    Some(
        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(settings_section_heading(title, None, theme))
            .child(grid)
            .into_any_element(),
    )
}

fn render_theme_card(
    view: &SettingsView,
    family: ThemeFamily,
    resolved: ThemePackAppearance,
    is_active: bool,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, vp);
    let swatch = family
        .resolve_variant(resolved)
        .map(|s| view.preview_swatch(s, cx))
        .unwrap_or(ThemePreviewSwatch {
            background: wb.editor_surface,
            surface: wb.navigation_surface,
            border: wb.border_subtle,
            text: wb.text_primary,
            accent: wb.accent,
        });
    let card_id = format!("settings-theme-card-{}", family.id);
    let sel = card_id.clone();
    let badge_text = family_badge_label(&family, i18n);
    let badge_sel = (family.is_builtin && family.id == "gmark")
        .then(|| "settings-theme-badge-default".to_owned());
    let click_family = family.clone();

    div()
        .id(SharedString::from(card_id))
        .debug_selector(move || sel.clone())
        .w_full()
        .min_w(px(0.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(if is_active { wb.accent } else { solid.border })
        .bg(if is_active {
            wb.accent_soft
        } else {
            solid.background
        })
        .flex()
        .flex_col()
        .gap(px(8.0))
        .cursor_pointer()
        .when(!is_active, |el| el.hover(move |s| s.bg(wb.control_hover)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.select_theme_family(&click_family, cx);
                cx.stop_propagation();
            }),
        )
        .child(
            div()
                .w_full()
                .h(px(44.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(swatch.border)
                .bg(swatch.background)
                .flex()
                .overflow_hidden()
                .child(
                    div()
                        .w(px(48.0))
                        .h_full()
                        .bg(swatch.surface)
                        .border_r_1()
                        .border_color(swatch.border)
                        .p(px(6.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(div().w_full().h(px(4.0)).rounded(px(2.0)).bg(swatch.accent))
                        .child(
                            div()
                                .w(px(22.0))
                                .h(px(3.0))
                                .rounded(px(2.0))
                                .bg(swatch.text.opacity(0.4)),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .w(px(88.0))
                                .h(px(4.0))
                                .rounded(px(2.0))
                                .bg(swatch.text.opacity(0.85)),
                        )
                        .child(
                            div()
                                .w(px(60.0))
                                .h(px(3.0))
                                .rounded(px(2.0))
                                .bg(swatch.accent.opacity(0.85)),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(wb.text_primary)
                        .truncate()
                        .child(family.name),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .when_some(badge_text, |row, label| {
                            let b = div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(4.0))
                                .bg(wb.control_surface)
                                .text_xs()
                                .text_color(wb.text_tertiary)
                                .child(label);
                            row.child(match badge_sel {
                                Some(s) => b.debug_selector(move || s.clone()),
                                None => b,
                            })
                        })
                        .when(is_active, |row| {
                            row.child(
                                svg()
                                    .path("icon/ui/check.svg")
                                    .size(px(12.0))
                                    .flex_shrink_0()
                                    .text_color(wb.accent),
                            )
                        }),
                ),
        )
        .into_any_element()
}

fn family_badge_label(family: &ThemeFamily, i18n: &SettingsI18n) -> Option<String> {
    let pol = || {
        i18n.text(if family.dark.is_some() {
            "badge_dark_only"
        } else {
            "badge_light_only"
        })
    };
    if family.is_builtin {
        if family.id == "gmark" {
            Some(i18n.text("badge_default"))
        } else if family.is_dual_polarity() {
            None
        } else {
            Some(pol())
        }
    } else if family.is_dual_polarity() {
        Some(i18n.text("badge_custom"))
    } else {
        Some(format!("{} · {}", pol(), i18n.text("badge_custom")))
    }
}

pub(super) fn render_markdown_styles(
    view: &SettingsView,
    query: &str,
    group: &SettingGroupSchema,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let title = i18n.text(group.title_key);
    let custom_hit = !query.trim().is_empty()
        && cx.try_global::<ThemeManager>().is_some_and(|m| {
            m.available_markdown_styles()
                .into_iter()
                .any(|s| !s.is_builtin && matches_query(query, &[&s.id, &s.name]))
        });
    if !custom_hit
        && !matches_query(
            query,
            &[
                &title,
                &i18n.text("group_style_preview"),
                group.group_keywords,
            ],
        )
    {
        return None;
    }
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, vp);
    let styles = cx
        .try_global::<ThemeManager>()
        .map(ThemeManager::available_markdown_styles)
        .unwrap_or_default();
    let active = cx
        .try_global::<ThemeManager>()
        .map(|m| m.current_markdown_style_id().to_owned())
        .unwrap_or_else(|| view.preferences.markdown_style_id.clone());

    let mut grid = div()
        .id("settings-md-style-grid")
        .w_full()
        .grid()
        .grid_cols(3)
        .gap(px(10.0));
    for preset in styles {
        let is_active = preset.id == active;
        let style_id = preset.id.clone();
        let card_id = format!("settings-md-style-{}", preset.id);
        let sel = card_id.clone();
        let origin = i18n.text(if preset.is_builtin {
            "badge_builtin"
        } else {
            "badge_custom"
        });
        grid = grid.child(
            div()
                .id(SharedString::from(card_id))
                .debug_selector(move || sel.clone())
                .w_full()
                .min_w(px(0.0))
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(if is_active { wb.accent } else { solid.border })
                .bg(if is_active {
                    wb.accent_soft
                } else {
                    solid.background
                })
                .flex()
                .flex_col()
                .gap(px(4.0))
                .cursor_pointer()
                .when(!is_active, |el| el.hover(move |s| s.bg(wb.control_hover)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.select_markdown_style_id(style_id.clone(), cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(wb.text_primary)
                                .truncate()
                                .child(preset.name),
                        )
                        .when(is_active, |row| {
                            row.child(
                                svg()
                                    .path("icon/ui/check.svg")
                                    .size(px(12.0))
                                    .flex_shrink_0()
                                    .text_color(wb.accent),
                            )
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(wb.text_tertiary)
                        .truncate()
                        .child(format!("{} · {origin}", preset.id)),
                ),
        );
    }

    let md = &theme.markdown_style;
    let mut summary = div()
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(6.0))
        .bg(wb.navigation_surface)
        .flex()
        .flex_wrap()
        .gap(px(14.0))
        .text_xs()
        .text_color(wb.text_secondary);
    for (key, val) in [
        (
            "preview_body_size",
            format!("{:.0}px", md.typography.text_size),
        ),
        (
            "preview_heading_size",
            format!("{:.0}px", md.typography.h1.size),
        ),
        (
            "preview_code_size",
            format!("{:.0}px", md.typography.code_size),
        ),
        (
            "preview_line_height",
            format!("{:.2}", md.typography.text_line_height),
        ),
        (
            "preview_max_width",
            format!("{:.0}px", md.layout.content_max_width),
        ),
    ] {
        summary = summary.child(format!("{}: {val}", i18n.text(key)));
    }
    Some(
        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(settings_section_heading(title, None, theme))
            .child(grid)
            .child(summary)
            .into_any_element(),
    )
}
