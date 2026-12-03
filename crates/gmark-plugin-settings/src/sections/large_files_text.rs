// @author kongweiguang

//! 8. 大文件与纯文本（Large Files & Plain Text）分区：
//!    - 大文件分级加载策略（真实绑定 `AppPreferences.document_loading.max_resident_mib`，1–1024 MiB 保存即热生效）；
//!    - 纯文本与代码（`.txt / .log / 源码`）固定轻量源码编辑器打开说明。

use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{settings_block, settings_readonly_badge, settings_row};

/// 渲染「大文件与纯文本」设置分区。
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
    let section_hit = matches_query(
        query,
        &[
            &i18n.text("nav_large_files_text"),
            "large files plain text source threshold paged 大文件 纯文本 文本 阈值 分页",
        ],
    );

    // 1. 大文件分级加载策略（真实绑定 DocumentLoadingPreferences）
    let mut large_rows = Vec::new();
    let mib_label = i18n.text("label_max_resident_mib");
    let mib_desc = i18n.text("desc_max_resident_mib");
    if section_hit
        || matches_query(
            query,
            &[
                &mib_label,
                &mib_desc,
                "large file paged mib threshold memory 大文件 分页 阈值 内存",
            ],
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
            &[
                &strat_label,
                &strat_desc,
                "large file tiered paged safe source fallback 大文件 分级 分页 安全源码 策略",
            ],
        )
    {
        large_rows.push(settings_row(
            "settings-row-large-file-strategy",
            Some("icon/ui/sliders.svg"),
            strat_label,
            Some(strat_desc.into()),
            settings_readonly_badge(i18n.text("badge_tiered_paged"), theme),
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

    // 2. 纯文本与代码打开模式说明
    let mut text_rows = Vec::new();
    let txt_label = i18n.text("label_fixed_mode_plain_text");
    let txt_desc = i18n.text("desc_fixed_mode_plain_text");
    if section_hit
        || matches_query(
            query,
            &[
                &txt_label,
                &txt_desc,
                "plain text txt log code source editor 纯文本 文本 代码 源码",
            ],
        )
    {
        text_rows.push(settings_row(
            "settings-row-fixed-mode-plain-text",
            Some("icon/ui/file.svg"),
            txt_label,
            Some(txt_desc.into()),
            settings_readonly_badge(i18n.text("badge_fixed_source"), theme),
            theme,
        ));
    }

    if !text_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_plain_text_modes"),
            None,
            text_rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}
