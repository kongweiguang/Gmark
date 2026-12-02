// @author kongweiguang

//! 7. 媒体与大文件 (SVG / 文本) 分区：
//!    - SVG 默认打开模式（仅 `preview`/`source`/`split`，明确不提供 `live`）；
//!    - 位图图片固定 `预览` 只读说明；
//!    - 纯文本固定 `源码` 说明；
//!    - 大文件分级加载策略（真实绑定 `AppPreferences.document_loading.max_resident_mib`，零僵尸项）。

use std::rc::Rc;

use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{
    settings_block, settings_readonly_badge, settings_row, svg_mode_selector,
};

/// 渲染「媒体与大文件 (SVG / 文本)」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let mut blocks = Vec::new();
    let section_hit = matches_query(
        query,
        &[
            &i18n.text("nav_media_large_files"),
            "media large files svg image text 媒体 大文件 矢量 图片 文本",
        ],
    );

    // 1. 矢量图、图片与纯文本打开模式
    let mut format_rows = Vec::new();

    let svg_label = i18n.text("label_default_mode_svg");
    let svg_desc = i18n.text("desc_default_mode_svg");
    if section_hit
        || matches_query(
            query,
            &[&svg_label, &svg_desc, "svg vector preview source split 矢量图 默认打开模式"],
        )
    {
        let weak = cx.entity().downgrade();
        let control = svg_mode_selector(
            "settings-format-mode-svg",
            &view.preferences.default_view_modes.svg,
            Rc::new(move |next, _window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.set_format_default_mode("svg", next, cx);
                });
            }),
            theme,
            visual_prefs,
            i18n,
        );
        format_rows.push(settings_row(
            "settings-row-default-mode-svg",
            Some("icon/ui/image.svg"),
            svg_label,
            Some(svg_desc.into()),
            control,
            theme,
        ));
    }

    let img_label = i18n.text("label_fixed_mode_image");
    let img_desc = i18n.text("desc_fixed_mode_image");
    if section_hit
        || matches_query(
            query,
            &[&img_label, &img_desc, "image png jpg webp gif preview 图片 预览"],
        )
    {
        format_rows.push(settings_row(
            "settings-row-fixed-mode-image",
            Some("icon/ui/preview.svg"),
            img_label,
            Some(img_desc.into()),
            settings_readonly_badge(
                Some("icon/ui/preview.svg"),
                i18n.text("badge_fixed_preview"),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    let txt_label = i18n.text("label_fixed_mode_plain_text");
    let txt_desc = i18n.text("desc_fixed_mode_plain_text");
    if section_hit
        || matches_query(
            query,
            &[&txt_label, &txt_desc, "plain text txt log source 纯文本 文本 源码"],
        )
    {
        format_rows.push(settings_row(
            "settings-row-fixed-mode-plain-text",
            Some("icon/ui/file.svg"),
            txt_label,
            Some(txt_desc.into()),
            settings_readonly_badge(
                Some("icon/ui/source.svg"),
                i18n.text("badge_fixed_source"),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    if !format_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_media_formats_modes"),
            None,
            format_rows,
            theme,
            visual_prefs,
        ));
    }

    // 2. 大文件分级加载策略（真实绑定 DocumentLoadingPreferences）
    let mut large_rows = Vec::new();
    let mib_label = i18n.text("label_max_resident_mib");
    let mib_desc = i18n.text("desc_max_resident_mib");
    if section_hit
        || matches_query(
            query,
            &[&mib_label, &mib_desc, "large file paged mib threshold 大文件 分页 阈值"],
        )
    {
        let input_box = div()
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
        large_rows.push(settings_row(
            "settings-row-max-resident",
            Some("icon/ui/shield.svg"),
            mib_label,
            Some(mib_desc.into()),
            input_box.into_any_element(),
            theme,
        ));
    }

    let strat_label = i18n.text("label_large_file_strategy");
    let strat_desc = i18n.text("desc_large_file_strategy");
    if section_hit
        || matches_query(
            query,
            &[&strat_label, &strat_desc, "large file tiered paged safe source 大文件 分级 分页"],
        )
    {
        large_rows.push(settings_row(
            "settings-row-large-file-strategy",
            Some("icon/ui/sliders.svg"),
            strat_label,
            Some(strat_desc.into()),
            settings_readonly_badge(
                Some("icon/ui/source.svg"),
                i18n.text("badge_tiered_paged"),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    if !large_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_large_file_loading"),
            None,
            large_rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}
