// @author kongweiguang

//! 6. 结构化数据 (JSON / CSV) 分区：
//!    - JSON 默认打开模式（`live`/`source`/`split`/`preview`）；
//!    - JSONL / NDJSON 默认打开模式（`live`/`source`/`split`/`preview`）；
//!    - CSV / TSV 默认打开模式（`live`/`source`/`split`/`preview`）；
//!    - 结构化数据渲染与只读预览说明 + 保存时自动格式化联动开关。

use std::rc::Rc;

use gmark_ui::theme::{Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{
    four_mode_selector, settings_block, settings_readonly_badge, settings_row, settings_switch_row,
};

/// 渲染「结构化数据 (JSON / CSV)」设置分区。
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
    let section_hit = matches_query(
        query,
        &[
            &i18n.text("nav_structured_data"),
            &i18n.text("group_structured_default_modes"),
            "structured data json jsonl csv tsv 结构化数据",
        ],
    );

    // 1. JSON / JSONL / CSV·TSV 默认打开模式
    let mut mode_rows = Vec::new();

    let json_label = i18n.text("label_default_mode_json");
    let json_desc = i18n.text("desc_default_mode_json");
    if section_hit
        || matches_query(
            query,
            &[
                &json_label,
                &json_desc,
                "json default mode live source split preview",
            ],
        )
    {
        let weak = cx.entity().downgrade();
        let control = four_mode_selector(
            "settings-format-mode-json",
            &modes.json,
            Rc::new(move |next, _window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.set_format_default_mode("json", next, cx);
                });
            }),
            theme,
            visual_prefs,
            i18n,
        );
        mode_rows.push(settings_row(
            "settings-row-default-mode-json",
            Some("icon/ui/code.svg"),
            json_label,
            Some(json_desc.into()),
            control,
            theme,
        ));
    }

    let jsonl_label = i18n.text("label_default_mode_jsonl");
    let jsonl_desc = i18n.text("desc_default_mode_jsonl");
    if section_hit
        || matches_query(
            query,
            &[
                &jsonl_label,
                &jsonl_desc,
                "jsonl ndjson json lines default mode",
            ],
        )
    {
        let weak = cx.entity().downgrade();
        let control = four_mode_selector(
            "settings-format-mode-jsonl",
            &modes.jsonl,
            Rc::new(move |next, _window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.set_format_default_mode("jsonl", next, cx);
                });
            }),
            theme,
            visual_prefs,
            i18n,
        );
        mode_rows.push(settings_row(
            "settings-row-default-mode-jsonl",
            Some("icon/ui/list.svg"),
            jsonl_label,
            Some(jsonl_desc.into()),
            control,
            theme,
        ));
    }

    let csv_label = i18n.text("label_default_mode_csv_tsv");
    let csv_desc = i18n.text("desc_default_mode_csv_tsv");
    if section_hit
        || matches_query(
            query,
            &[
                &csv_label,
                &csv_desc,
                "csv tsv table tabular default mode 表格",
            ],
        )
    {
        let weak = cx.entity().downgrade();
        let control = four_mode_selector(
            "settings-format-mode-csv",
            &modes.csv_tsv,
            Rc::new(move |next, _window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.set_format_default_mode("csv_tsv", next, cx);
                });
            }),
            theme,
            visual_prefs,
            i18n,
        );
        mode_rows.push(settings_row(
            "settings-row-default-mode-csv",
            Some("icon/ui/table.svg"),
            csv_label,
            Some(csv_desc.into()),
            control,
            theme,
        ));
    }

    if !mode_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_structured_default_modes"),
            None,
            mode_rows,
            theme,
            visual_prefs,
        ));
    }

    // 2. 结构化数据渲染与只读预览说明 + 保存时自动格式化联动
    let mut behavior_rows = Vec::new();
    let note_label = i18n.text("label_structured_preview_note");
    let note_desc = i18n.text("desc_structured_preview_note");
    if section_hit
        || matches_query(
            query,
            &[&note_label, &note_desc, "preview readonly 渲染 预览"],
        )
    {
        behavior_rows.push(settings_row(
            "settings-row-structured-preview-note",
            Some("icon/ui/preview.svg"),
            note_label,
            Some(note_desc.into()),
            settings_readonly_badge(i18n.text("badge_structured_modes"), theme),
            theme,
        ));
    }

    let fmt_label = i18n.text("label_format_on_save");
    let fmt_desc = i18n.text("desc_format_on_save");
    if section_hit || matches_query(query, &[&fmt_label, &fmt_desc, "format save 格式化"]) {
        behavior_rows.push(settings_switch_row(
            "settings-structured-format-on-save",
            Some("icon/ui/save.svg"),
            fmt_label,
            fmt_desc,
            view.preferences.format_on_save,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.format_on_save = !p.format_on_save, cx);
            }),
            theme,
        ));
    }

    if !behavior_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_structured_rendering"),
            None,
            behavior_rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}
