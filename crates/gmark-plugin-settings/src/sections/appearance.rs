// @author kongweiguang

//! 2. 外观与主题（Appearance & Themes）分区：明暗模式、2 列扁平主题色板网格、
//!    页头导入/导出/打开目录/重新加载操作、可折叠诊断告警与视觉无障碍覆盖。

use std::rc::Rc;

use gmark_config::{AccessibilityOverride, ThemeAppearance};
use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    theme::{Theme, ThemeManager, ThemePackAppearance, workbench::ResolvedVisualPreferences},
};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::sections::theme_card::{ThemeCardRenderCtx, render_theme_swatch_card};
use crate::state::SettingsView;
use crate::ui::{
    SegmentedOption, segmented_selector, settings_block, settings_row, settings_section_heading,
};

/// 渲染「外观与主题」页头右侧页级操作按钮（导入/导出/打开目录/重新加载）。
pub(crate) fn render_page_actions(
    view: &SettingsView,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let mut actions = div().flex().flex_wrap().items_center().gap(px(6.0));
    if let Some(import_cb) = view.hooks.import_theme.clone() {
        let weak_view = cx.entity().downgrade();
        actions = actions.child(
            Button::new("settings-import-theme")
                .debug_selector("settings-import-theme")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/plus.svg")
                .label(i18n.text("btn_import_theme"))
                .on_click(move |_, window, cx| import_cb(weak_view.clone(), window, cx)),
        );
    }
    if let Some(export_cb) = view.hooks.export_theme.clone() {
        actions = actions.child(
            Button::new("settings-export-theme")
                .debug_selector("settings-export-theme")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Compact)
                .icon("icon/ui/file-output.svg")
                .label(i18n.text("btn_export_theme"))
                .on_click(move |_, window, cx| export_cb(window, cx)),
        );
    }
    if let Some(open_dir_cb) = view.hooks.open_themes_dir.clone() {
        actions = actions.child(
            Button::new("settings-open-themes-dir")
                .debug_selector("settings-open-themes-dir")
                .variant(ButtonVariant::Ghost)
                .size(ButtonSize::Compact)
                .icon("icon/workspace/folder.svg")
                .label(i18n.text("btn_open_themes_dir"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Err(error) = open_dir_cb(window, cx) {
                        this.set_status_notice(
                            NoticeLevel::Error,
                            SharedString::from(error.to_string()),
                            cx,
                        );
                    }
                })),
        );
    }
    actions = actions.child(
        Button::new("settings-reload-packs")
            .debug_selector("settings-reload-packs")
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Compact)
            .icon("icon/ui/refresh.svg")
            .label(i18n.text("btn_reload_packs"))
            .on_click(cx.listener(|this, _, _window, cx| {
                this.trigger_reload_packs(cx);
            })),
    );
    Some(actions.into_any_element())
}

/// 渲染「外观与主题」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let wb = &theme.colors.workbench;
    let mut blocks = Vec::new();

    // 1. 明暗模式
    let label_mode = i18n.text("label_color_mode");
    let desc_mode = i18n.text("desc_color_mode");
    if matches_query(
        query,
        &[
            &label_mode,
            &desc_mode,
            "appearance light dark system 明暗 浅色 深色",
        ],
    ) {
        let weak = cx.entity().downgrade();
        let control = segmented_selector(
            "settings-appearance-mode",
            vec![
                SegmentedOption {
                    value: ThemeAppearance::System,
                    label: i18n.text("opt_appearance_system").into(),
                    slug: "system",
                },
                SegmentedOption {
                    value: ThemeAppearance::Light,
                    label: i18n.text("opt_appearance_light").into(),
                    slug: "light",
                },
                SegmentedOption {
                    value: ThemeAppearance::Dark,
                    label: i18n.text("opt_appearance_dark").into(),
                    slug: "dark",
                },
            ],
            view.preferences.theme_appearance,
            Rc::new(move |next, _window, cx| {
                let _ =
                    weak.update(cx, |this, cx| {
                        this.mutate_preferences(
                            |prefs| {
                                prefs.theme_appearance = next;
                                // 若当前处于内置调色板或具体明暗 ID，切回按极性解析，保留用户自定义主题族。
                                if prefs.custom_theme_id.as_deref().is_some_and(|id| {
                                    id.ends_with("-light") || id.ends_with("-dark")
                                }) && let Some(base) = prefs
                                    .custom_theme_id
                                    .as_deref()
                                    .and_then(|id| {
                                        id.strip_suffix("-light")
                                            .or_else(|| id.strip_suffix("-dark"))
                                    })
                                    .map(str::to_owned)
                                {
                                    prefs.custom_theme_id = Some(base);
                                }
                            },
                            cx,
                        );
                    });
            }),
            theme,
            visual_prefs,
        );
        blocks.push(settings_block(
            i18n.text("group_color_mode"),
            None,
            vec![settings_row(
                "settings-row-color-mode",
                Some("icon/ui/monitor.svg"),
                label_mode,
                Some(desc_mode.into()),
                control,
                theme,
            )],
            theme,
            visual_prefs,
        ));
    }

    // 2. 主题包诊断告警（仅非空时克制展示，支持折叠）
    let diagnostics: Vec<String> = cx
        .try_global::<ThemeManager>()
        .map(|manager| {
            manager
                .theme_diagnostics()
                .iter()
                .chain(manager.style_diagnostics().iter())
                .map(|diag| format!("{}: {}", diag.path.display(), diag.message))
                .collect()
        })
        .unwrap_or_default();
    if !diagnostics.is_empty() {
        let diag_count = diagnostics.len();
        let expanded = view.diagnostics_expanded;
        let toggle_label = if expanded {
            i18n.text("diagnostics_toggle_hide")
        } else {
            i18n.text("diagnostics_toggle_show")
        };
        let mut diag_box = div()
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
                                        "{} ({diag_count})",
                                        i18n.text("diagnostics_title")
                                    )),
                            ),
                    )
                    .child(
                        Button::new("settings-toggle-diagnostics")
                            .variant(ButtonVariant::Ghost)
                            .size(ButtonSize::Compact)
                            .label(toggle_label)
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.diagnostics_expanded = !this.diagnostics_expanded;
                                cx.notify();
                            })),
                    ),
            );
        if expanded {
            for line in diagnostics {
                diag_box =
                    diag_box.child(div().text_xs().text_color(wb.text_secondary).child(line));
            }
        }
        blocks.push(diag_box.into_any_element());
    }

    // 3. 2 列主题家族色板网格（按家族合并渲染，色板随生效明暗极性自动切换）
    let active_theme_id = cx
        .try_global::<ThemeManager>()
        .map(|m| m.current_theme_id().to_owned())
        .unwrap_or_else(|| view.preferences.effective_theme_id());
    let resolved_appearance = cx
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
    let gallery_matches = matches_query(
        query,
        &[
            &i18n.text("group_theme_gallery"),
            &i18n.text("group_theme_actions"),
            "theme palette import export reload 主题 色板 导入 导出 重新加载",
        ],
    );
    let filtered_families: Vec<_> = if query.is_empty() || gallery_matches {
        families
    } else {
        families
            .into_iter()
            .filter(|fam| {
                let light_id = fam.light.as_ref().map_or("", |s| s.id.as_str());
                let dark_id = fam.dark.as_ref().map_or("", |s| s.id.as_str());
                matches_query(query, &[&fam.id, &fam.name, light_id, dark_id])
            })
            .collect()
    };

    if !filtered_families.is_empty() || gallery_matches {
        let mut grid = div()
            .id("settings-theme-grid")
            .debug_selector(|| "settings-theme-grid".to_owned())
            .w_full()
            .grid()
            .grid_cols(2)
            .gap(px(10.0));

        for family in filtered_families {
            let is_active = family.contains_theme_id(&active_theme_id);
            grid = grid.child(render_theme_swatch_card(
                view,
                family,
                ThemeCardRenderCtx {
                    resolved_appearance,
                    is_active,
                    theme,
                    visual_prefs,
                    i18n,
                },
                cx,
            ));
        }

        blocks.push(
            div()
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(settings_section_heading(
                    i18n.text("group_theme_gallery"),
                    None,
                    theme,
                ))
                .child(grid)
                .into_any_element(),
        );
    }

    // 4. 视觉无障碍覆盖
    let label_motion = i18n.text("label_reduced_motion");
    let label_trans = i18n.text("label_reduced_transparency");
    let label_contrast = i18n.text("label_high_contrast");
    if matches_query(
        query,
        &[
            &label_motion,
            &label_trans,
            &label_contrast,
            &i18n.text("desc_reduced_motion"),
            &i18n.text("desc_reduced_transparency"),
            &i18n.text("desc_high_contrast"),
            "accessibility motion transparency contrast 无障碍 动效 透明 减少透明度 高对比度",
        ],
    ) {
        let a11y = view.preferences.visual_accessibility;
        let mk_override_options = || {
            vec![
                SegmentedOption {
                    value: AccessibilityOverride::System,
                    label: i18n.text("opt_override_system").into(),
                    slug: "system",
                },
                SegmentedOption {
                    value: AccessibilityOverride::Enabled,
                    label: i18n.text("opt_override_enabled").into(),
                    slug: "enabled",
                },
                SegmentedOption {
                    value: AccessibilityOverride::Disabled,
                    label: i18n.text("opt_override_disabled").into(),
                    slug: "disabled",
                },
            ]
        };

        let weak_m = cx.entity().downgrade();
        let weak_t = cx.entity().downgrade();
        let weak_c = cx.entity().downgrade();
        blocks.push(settings_block(
            i18n.text("group_accessibility"),
            None,
            vec![
                settings_row(
                    "settings-row-reduced-motion",
                    Some("icon/ui/sliders.svg"),
                    label_motion,
                    Some(i18n.text("desc_reduced_motion").into()),
                    segmented_selector(
                        "settings-reduced-motion",
                        mk_override_options(),
                        a11y.reduced_motion,
                        Rc::new(move |next, _window, cx| {
                            let _ = weak_m.update(cx, |this, cx| {
                                this.mutate_preferences(
                                    |p| p.visual_accessibility.reduced_motion = next,
                                    cx,
                                );
                            });
                        }),
                        theme,
                        visual_prefs,
                    ),
                    theme,
                ),
                settings_row(
                    "settings-row-reduced-transparency",
                    Some("icon/ui/shield.svg"),
                    label_trans,
                    Some(i18n.text("desc_reduced_transparency").into()),
                    segmented_selector(
                        "settings-reduced-transparency",
                        mk_override_options(),
                        a11y.reduced_transparency,
                        Rc::new(move |next, _window, cx| {
                            let _ = weak_t.update(cx, |this, cx| {
                                this.mutate_preferences(
                                    |p| p.visual_accessibility.reduced_transparency = next,
                                    cx,
                                );
                            });
                        }),
                        theme,
                        visual_prefs,
                    ),
                    theme,
                ),
                settings_row(
                    "settings-row-high-contrast",
                    Some("icon/ui/sun.svg"),
                    label_contrast,
                    Some(i18n.text("desc_high_contrast").into()),
                    segmented_selector(
                        "settings-high-contrast",
                        mk_override_options(),
                        a11y.high_contrast,
                        Rc::new(move |next, _window, cx| {
                            let _ = weak_c.update(cx, |this, cx| {
                                this.mutate_preferences(
                                    |p| p.visual_accessibility.high_contrast = next,
                                    cx,
                                );
                            });
                        }),
                        theme,
                        visual_prefs,
                    ),
                    theme,
                ),
            ],
            theme,
            visual_prefs,
        ));
    }

    blocks
}
