// @author kongweiguang

//! 9. 插件（Plugins）分区：单层扁平分组只读展示宿主已注册的真实内置插件目录（零硬编码假数据）。

use gmark_ui::theme::{Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::hooks::SettingsPluginMetadata;
use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::settings_block;

/// 按当前设置页语言本地化内置插件的名称、说明与格式标签，消除中文界面中英混排。
///
/// 未知或第三方插件自动回退展示宿主上报的原始名称与描述。
#[must_use]
pub(crate) fn localized_plugin_display(
    plugin: &SettingsPluginMetadata,
    i18n: &SettingsI18n,
) -> (String, String, Vec<String>) {
    let (name, description) = match plugin.id.as_ref() {
        "gmark.markdown" => (
            i18n.text("plugin_name_markdown"),
            i18n.text("plugin_desc_markdown"),
        ),
        "gmark.structured" => (
            i18n.text("plugin_name_structured"),
            i18n.text("plugin_desc_structured"),
        ),
        "gmark.media" => (
            i18n.text("plugin_name_media"),
            i18n.text("plugin_desc_media"),
        ),
        "gmark.pdf" => {
            let ui = i18n.ui();
            if ui.menu_file == "文件" || ui.workspace_tab_files == "文件" {
                (
                    "PDF 阅读器".to_owned(),
                    "内置只读 PDF 阅读插件，支持瓦片渲染、书签大纲、全文搜索与文本复制".to_owned(),
                )
            } else {
                (
                    "PDF Reader".to_owned(),
                    "Built-in read-only PDF reader with tiled rendering, bookmarks outline, search, and text copy."
                        .to_owned(),
                )
            }
        }
        "gmark.source" => (
            i18n.text("plugin_name_source"),
            i18n.text("plugin_desc_source"),
        ),
        "gmark.settings" => (
            i18n.text("plugin_name_settings"),
            i18n.text("plugin_desc_settings"),
        ),
        _ => (
            plugin.display_name.to_string(),
            plugin.description.to_string(),
        ),
    };
    let formats = plugin
        .formats
        .iter()
        .map(|fmt| match fmt.as_ref() {
            "JSON Lines" => i18n.text("plugin_format_json_lines"),
            "Image" => i18n.text("plugin_format_image"),
            "Plain Text" => i18n.text("plugin_format_plain_text"),
            "Settings" => i18n.text("plugin_format_settings"),
            other => other.to_owned(),
        })
        .collect();
    (name, description, formats)
}

/// 渲染「插件」只读目录分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
) -> Vec<AnyElement> {
    let wb = &theme.colors.workbench;
    let mut blocks = Vec::new();
    let mut rows = Vec::new();

    for plugin in &view.hooks.plugins {
        let (display_name, description, localized_formats) = localized_plugin_display(plugin, i18n);
        let raw_formats_joined = plugin
            .formats
            .iter()
            .map(|fmt| fmt.as_ref())
            .collect::<Vec<_>>()
            .join(" ");
        let localized_formats_joined = localized_formats.join(" ");
        if !matches_query(
            query,
            &[
                &display_name,
                &description,
                &localized_formats_joined,
                plugin.display_name.as_ref(),
                plugin.id.as_ref(),
                plugin.description.as_ref(),
                &raw_formats_joined,
                "plugin 插件",
            ],
        ) {
            continue;
        }

        let mut format_pills = div().flex().flex_wrap().items_center().gap(px(5.0));
        for format_name in localized_formats {
            format_pills = format_pills.child(
                div()
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(99.0))
                    .bg(wb.control_hover.opacity(0.65))
                    .text_xs()
                    .text_color(wb.text_secondary)
                    .child(format_name),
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
                                        .child(display_name),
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
                        .child(description),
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
