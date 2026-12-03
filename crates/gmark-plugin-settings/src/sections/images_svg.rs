// @author kongweiguang

//! 7. 图片与 SVG（Images & SVG）分区：
//!    - `SVG (.svg)` 默认打开模式（仅 `preview`/`source`/`split`，明确不提供 `live`）；
//!    - 位图图片（`.png / .jpg / .webp / .gif / .bmp / .ico`）固定只读画布预览说明。

use std::rc::Rc;

use gmark_ui::theme::{Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{settings_block, settings_readonly_badge, settings_row, svg_mode_selector};

/// 渲染「图片与 SVG」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let mut blocks = Vec::new();
    let section_hit = matches_query(
        query,
        &[
            &i18n.text("nav_images_svg"),
            "images svg vector raster media 图片 矢量 媒体",
        ],
    );

    let mut rows = Vec::new();

    let svg_label = i18n.text("label_default_mode_svg");
    let svg_desc = i18n.text("desc_default_mode_svg");
    if section_hit
        || matches_query(
            query,
            &[
                &svg_label,
                &svg_desc,
                "svg vector preview source split 矢量图 默认打开模式",
            ],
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
        rows.push(settings_row(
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
            &[
                &img_label,
                &img_desc,
                "image raster png jpg jpeg webp gif bmp ico preview canvas 图片 位图 预览 画布",
            ],
        )
    {
        rows.push(settings_row(
            "settings-row-fixed-mode-image",
            Some("icon/ui/preview.svg"),
            img_label,
            Some(img_desc.into()),
            settings_readonly_badge(i18n.text("badge_fixed_preview"), theme),
            theme,
        ));
    }

    if !rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_images_svg_modes"),
            None,
            rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}
