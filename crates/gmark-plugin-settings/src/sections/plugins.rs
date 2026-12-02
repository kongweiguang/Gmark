// @author kongweiguang

//! 9. 插件（Plugins）分区：单层扁平分组只读展示宿主已注册的真实内置插件目录（零硬编码假数据）。

use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::settings_block;

/// 渲染「插件」只读目录分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
) -> Vec<AnyElement> {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let mut blocks = Vec::new();
    let mut rows = Vec::new();

    for plugin in &view.hooks.plugins {
        let formats_joined = plugin
            .formats
            .iter()
            .map(|fmt| fmt.as_ref())
            .collect::<Vec<_>>()
            .join(" ");
        if !matches_query(
            query,
            &[
                plugin.display_name.as_ref(),
                plugin.id.as_ref(),
                plugin.description.as_ref(),
                &formats_joined,
                "plugin 插件",
            ],
        ) {
            continue;
        }

        let mut format_pills = div().flex().flex_wrap().items_center().gap(px(4.0));
        for format_name in &plugin.formats {
            format_pills = format_pills.child(
                div()
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(solid.border)
                    .bg(wb.app_background)
                    .text_xs()
                    .text_color(wb.text_secondary)
                    .child(format_name.clone()),
            );
        }

        rows.push(
            div()
                .id(SharedString::from(format!("settings-plugin-{}", plugin.id)))
                .w_full()
                .min_w(px(0.0))
                .px(px(14.0))
                .py(px(12.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    svg()
                                        .path("icon/ui/files.svg")
                                        .size(px(14.0))
                                        .flex_shrink_0()
                                        .text_color(wb.icon),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(wb.text_primary)
                                        .child(plugin.display_name.clone()),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(wb.text_tertiary)
                                        .child(plugin.id.clone()),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(99.0))
                                .bg(wb.accent_soft)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(wb.accent)
                                .child(format!("v{}", plugin.version)),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(wb.text_secondary)
                        .child(plugin.description.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_xs()
                                .text_color(wb.text_tertiary)
                                .child(format!("{}:", i18n.text("plugins_formats_label"))),
                        )
                        .child(format_pills),
                )
                .into_any_element(),
        );
    }

    if rows.is_empty() && view.hooks.plugins.is_empty() {
        rows.push(
            div()
                .px(px(14.0))
                .py(px(14.0))
                .text_xs()
                .text_color(wb.text_tertiary)
                .child(i18n.text("plugins_empty"))
                .into_any_element(),
        );
    }

    if !rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_builtin_plugins"),
            None,
            rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}
