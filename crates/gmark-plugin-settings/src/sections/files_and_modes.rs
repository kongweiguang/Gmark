// @author kongweiguang

//! 文件打开方式集中在一个位置，固定模式与加载阈值紧邻可编辑项。
use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{settings_block, settings_readonly_badge, settings_row};
use crate::ui_select::{SelectAppearance, SelectOption, dropdown_select};
use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::{prelude::FluentBuilder, *};
use std::rc::Rc;

fn owning_plugin_for_format(format: &str) -> &'static str {
    match format {
        "markdown" => "gmark.markdown",
        "json" | "jsonl" | "csv_tsv" => "gmark.structured",
        "svg" | "image" => "gmark.media",
        "typst" => "gmark.typst",
        "pdf" => "gmark.pdf",
        _ => "gmark.source",
    }
}

/// 将不同格式共享的行为集中渲染，避免同一偏好出现多份控件。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let modes = &view.preferences.default_view_modes;
    let mut blocks = Vec::new();
    let mut rows = Vec::new();
    let entries = [
        (
            "markdown",
            "settings-format-mode-markdown",
            "label_default_mode_markdown",
            "desc_default_mode_markdown",
            "markdown md 默认模式",
            modes.markdown.as_str(),
            "icon/workspace/markdown.svg",
        ),
        (
            "json",
            "settings-format-mode-json",
            "label_default_mode_json",
            "desc_default_mode_json",
            "json structured data 结构化数据 默认模式",
            modes.json.as_str(),
            "icon/ui/code.svg",
        ),
        (
            "jsonl",
            "settings-format-mode-jsonl",
            "label_default_mode_jsonl",
            "desc_default_mode_jsonl",
            "jsonl ndjson json lines structured data 行分隔 结构化数据 默认模式",
            modes.jsonl.as_str(),
            "icon/ui/list.svg",
        ),
        (
            "csv_tsv",
            "settings-format-mode-csv",
            "label_default_mode_csv_tsv",
            "desc_default_mode_csv_tsv",
            "csv tsv table tabular structured data 表格 结构化数据 默认模式",
            modes.csv_tsv.as_str(),
            "icon/ui/table.svg",
        ),
        (
            "svg",
            "settings-format-mode-svg",
            "label_default_mode_svg",
            "desc_default_mode_svg",
            "svg vector graphics image media 矢量图 图片 媒体 默认模式",
            modes.svg.as_str(),
            "icon/ui/image.svg",
        ),
        (
            "typst",
            "settings-format-mode-typst",
            "label_default_mode_typst",
            "desc_default_mode_typst",
            "typst typ document typesetting 排版 默认模式",
            modes.typst.as_str(),
            "icon/ui/type.svg",
        ),
    ];
    let all_modes = matches_query(
        query,
        &[
            &i18n.text("group_default_modes_overview"),
            "default mode default open mode open 默认模式 默认打开方式 默认打开模式",
        ],
    );
    for (format, id, label_key, desc_key, keywords, current, icon) in entries {
        let label = i18n.text(label_key);
        let desc = i18n.text(desc_key);
        if !all_modes
            && !matches_query(
                query,
                &[
                    &label,
                    &desc,
                    keywords,
                    "live source split preview 实时编辑 源码 分屏 预览",
                ],
            )
        {
            continue;
        }
        let choices: &[&str] = match format {
            "svg" => &["preview", "source", "split"],
            "typst" => &["split", "source", "preview"],
            _ => &["live", "source", "split", "preview"],
        };
        let options = choices
            .iter()
            .map(|&choice| SelectOption {
                value: choice.to_owned(),
                label: i18n.text(&format!("opt_view_mode_{choice}")).into(),
                slug: choice.to_owned(),
            })
            .collect();
        let plugin_disabled = !view
            .preferences
            .plugins
            .is_enabled(owning_plugin_for_format(format));
        let control = dropdown_select(
            view,
            id,
            options,
            current.to_owned(),
            Rc::new(move |next: String, this, cx| {
                this.set_format_default_mode(format, &next, cx);
            }),
            SelectAppearance {
                theme,
                visual_prefs,
                disabled: plugin_disabled,
            },
            cx,
        );
        rows.push(mode_row(
            format!("settings-row-default-mode-{format}"),
            label,
            desc,
            control,
            icon,
            plugin_disabled.then(|| i18n.text("plugins_disabled_badge")),
            theme,
        ));
    }
    if !rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_default_modes_overview"),
            None,
            rows,
            theme,
            visual_prefs,
        ));
    }
    let mut rows = Vec::new();
    for (id, label_key, desc_key, badge_key, keywords, icon) in [
        (
            "image",
            "label_fixed_mode_image",
            "desc_fixed_mode_image",
            "badge_fixed_preview",
            "image raster png jpg jpeg webp gif bmp ico preview canvas readonly media 图片 位图 预览 画布 媒体",
            "icon/ui/preview.svg",
        ),
        (
            "pdf",
            "label_fixed_mode_pdf",
            "desc_fixed_mode_pdf",
            "badge_fixed_preview",
            "pdf fixed preview 只读预览 默认模式 文档",
            "icon/ui/file.svg",
        ),
        (
            "plain-text",
            "label_fixed_mode_plain_text",
            "desc_fixed_mode_plain_text",
            "badge_fixed_source",
            "plain text txt log code source editor fixed 纯文本 文本 代码 源码 固定",
            "icon/ui/align-left.svg",
        ),
    ] {
        let label = i18n.text(label_key);
        let desc = i18n.text(desc_key);
        if matches_query(
            query,
            &[&label, &desc, keywords, &i18n.text("group_fixed_modes")],
        ) {
            let plugin_disabled = !view
                .preferences
                .plugins
                .is_enabled(owning_plugin_for_format(id));
            let badge = if plugin_disabled {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(settings_readonly_badge(
                        i18n.text("plugins_disabled_badge"),
                        theme,
                    ))
                    .child(settings_readonly_badge(i18n.text(badge_key), theme))
                    .into_any_element()
            } else {
                settings_readonly_badge(i18n.text(badge_key), theme)
            };
            let row = settings_row(
                format!("settings-row-fixed-mode-{id}"),
                Some(icon),
                label,
                Some(desc.into()),
                badge,
                theme,
            );
            rows.push(
                div()
                    .when(plugin_disabled, |el| el.opacity(0.55))
                    .child(row)
                    .into_any_element(),
            );
        }
    }
    if !rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_fixed_modes"),
            None,
            rows,
            theme,
            visual_prefs,
        ));
    }
    let mut rows = Vec::new();
    let label = i18n.text("label_max_resident_mib");
    let desc = i18n.text("desc_max_resident_mib");
    if matches_query(
        query,
        &[
            &label,
            &desc,
            "large file paged safe source mib threshold memory tiered loading 大文件 分级加载 分页 常驻内存 阈值 内存",
        ],
    ) {
        let wb = &theme.colors.workbench;
        let solid = wb.material(SurfaceKind::Solid, visual_prefs);
        let input = div()
            .id("settings-max-resident-box")
            .debug_selector(|| "settings-max-resident-box".to_owned())
            .w(px(116.0))
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(solid.border)
            .bg(wb.input_surface)
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(view.max_resident_input.clone()),
            )
            .child(div().text_xs().text_color(wb.text_tertiary).child("MiB"));
        let mut pills = div().flex().flex_wrap().justify_end().gap(px(4.0));
        for value in [4_u64, 8, 16, 32, 64] {
            let active = view
                .preferences
                .document_loading
                .effective_max_resident_mib()
                == value;
            let id = format!("settings-max-resident-preset-{value}");
            let selector = id.clone();
            pills = pills.child(
                div()
                    .id(SharedString::from(id))
                    .debug_selector(move || selector.clone())
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .border_1()
                    .border_color(if active { wb.accent } else { solid.border })
                    .bg(if active {
                        wb.accent_soft
                    } else {
                        wb.control_surface
                    })
                    .text_xs()
                    .text_color(if active { wb.accent } else { wb.text_secondary })
                    .cursor_pointer()
                    .hover(move |s| s.bg(wb.control_hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.choose_resident_preset(value, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .child(value.to_string()),
            );
        }
        rows.push(settings_row(
            "settings-row-max-resident",
            Some("icon/ui/shield.svg"),
            label,
            Some(desc.into()),
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(6.0))
                .child(input)
                .child(pills)
                .into_any_element(),
            theme,
        ));
    }
    let label = i18n.text("label_large_file_strategy");
    let desc = i18n.text("desc_large_file_strategy");
    if matches_query(
        query,
        &[
            &label,
            &desc,
            "large file tiered paged safe source fallback 大文件 分级 分页 安全源码 策略",
        ],
    ) {
        rows.push(settings_row(
            "settings-row-large-file-strategy",
            Some("icon/ui/sliders.svg"),
            label,
            Some(desc.into()),
            settings_readonly_badge(i18n.text("badge_tiered_paged"), theme),
            theme,
        ));
    }
    if !rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_large_file_loading"),
            None,
            rows,
            theme,
            visual_prefs,
        ));
    }
    blocks
}

/// 默认模式始终保持单行；左侧可压缩，避免窄窗中控件错列；所属插件禁用时淡化并给出提示徽章。
fn mode_row(
    id: String,
    label: String,
    description: String,
    control: AnyElement,
    icon: &'static str,
    disabled_badge: Option<String>,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let is_disabled = disabled_badge.is_some();
    let selector = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .w_full()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(11.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .when(is_disabled, |el| el.opacity(0.55))
        .child(
            svg()
                .path(icon)
                .size(px(15.0))
                .flex_shrink_0()
                .text_color(wb.icon),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(wb.text_primary)
                                .truncate()
                                .child(label),
                        )
                        .when_some(disabled_badge, |row, badge| {
                            row.child(settings_readonly_badge(badge, theme))
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(wb.text_secondary)
                        .truncate()
                        .child(description),
                ),
        )
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}
