// @author kongweiguang

//! 9. 插件与扩展（Plugins & Extensions）分区：
//!    - 分组 1：内置插件（隐藏内部 `gmark.open_failure`；核心插件显示只读「核心」徽章；
//!      可选插件提供实时启用/禁用 `Switch`）；
//!    - 分组 2：五类声明式扩展包（见 `plugins_packs.rs`）；
//!    - 分组 3：跨五类管理器的统一可折叠诊断横幅（零错误时完全隐藏）。

use gmark_config::{OPEN_FAILURE_PLUGIN_ID, is_core_plugin, is_optional_plugin};
use gmark_ui::{
    controls::Switch,
    theme::{Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

use crate::hooks::SettingsPluginMetadata;
use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::sections::plugins_diagnostics;
use crate::sections::plugins_packs;
use crate::state::SettingsView;
use crate::ui::{settings_block, settings_readonly_badge};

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
        "gmark.pdf" => (i18n.text("plugin_name_pdf"), i18n.text("plugin_desc_pdf")),
        "gmark.typst" => (
            i18n.text("plugin_name_typst"),
            i18n.text("plugin_desc_typst"),
        ),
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

/// 渲染「插件与扩展」分区（内置插件 + 五类声明式扩展 + 统一诊断横幅）。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let mut blocks = Vec::new();

    if let Some(diag_banner) =
        plugins_diagnostics::render_unified_diagnostics(view, theme, i18n, cx)
    {
        blocks.push(diag_banner);
    }

    if let Some(builtin_block) = render_builtin_plugins(view, query, theme, visual_prefs, i18n, cx)
    {
        blocks.push(builtin_block);
    }

    if let Some(packs_block) =
        plugins_packs::render_declarative_extensions(view, query, theme, visual_prefs, i18n, cx)
    {
        blocks.push(packs_block);
    }

    blocks
}

/// 渲染分组 1「内置插件」：隐藏 `gmark.open_failure`，核心插件只读徽章，可选插件提供实时开关。
fn render_builtin_plugins(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let wb = &theme.colors.workbench;
    let mut rows = Vec::new();
    let mut visible_plugins: Vec<&SettingsPluginMetadata> = view
        .hooks
        .plugins
        .iter()
        .filter(|plugin| plugin.id.as_ref() != OPEN_FAILURE_PLUGIN_ID)
        .collect();
    // 核心插件统一置顶展示，同组内保持注册顺序，便于区分核心能力与可选开关。
    visible_plugins.sort_by_key(|plugin| !is_core_plugin(plugin.id.as_ref()));

    for plugin in &visible_plugins {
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

        let plugin_id = plugin.id.to_string();
        let is_core = is_core_plugin(&plugin_id);
        let is_optional = is_optional_plugin(&plugin_id);
        let enabled = view.preferences.plugins.is_enabled(&plugin_id);

        let right_control = if is_optional {
            let toggle_id = SharedString::from(format!("settings-plugin-toggle-{plugin_id}"));
            let selector = toggle_id.to_string();
            let toggle_target = plugin_id.clone();
            Some(
                div()
                    .debug_selector(move || selector.clone())
                    .child(
                        Switch::new(toggle_id)
                            .checked(enabled)
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.toggle_plugin_enabled(&toggle_target, !enabled, cx);
                            })),
                    )
                    .into_any_element(),
            )
        } else if is_core {
            Some(
                div()
                    .debug_selector({
                        let pid = plugin_id.clone();
                        move || format!("settings-plugin-core-{pid}")
                    })
                    .child(settings_readonly_badge(
                        i18n.text("plugins_core_badge"),
                        theme,
                    ))
                    .into_any_element(),
            )
        } else {
            None
        };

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

        let row_selector = format!("settings-plugin-{}", plugin.id);
        let details = div()
            .flex_1()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .when(!enabled, |col| col.opacity(0.6))
            .child(
                div()
                    .flex()
                    .flex_wrap()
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
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(1.5))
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
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(wb.text_tertiary)
                            .child(format!("{}:", i18n.text("plugins_formats_label"))),
                    )
                    .child(format_pills),
            );

        rows.push(
            div()
                .id(SharedString::from(row_selector.clone()))
                .debug_selector(move || row_selector.clone())
                .w_full()
                .min_w(px(0.0))
                .px(px(14.0))
                .py(px(12.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(14.0))
                .child(details)
                .when_some(right_control, |row, control| {
                    row.child(div().flex_shrink_0().child(control))
                })
                .into_any_element(),
        );
    }

    if rows.is_empty() && visible_plugins.is_empty() {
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

    (!rows.is_empty()).then(|| {
        settings_block(
            i18n.text("group_builtin_plugins"),
            None,
            rows,
            theme,
            visual_prefs,
        )
    })
}
