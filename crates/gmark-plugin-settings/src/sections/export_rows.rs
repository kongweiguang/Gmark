// @author kongweiguang

//! Markdown 分区中的导出设置行（跟随编辑器主题、导出引擎、导出模板选择器）。
//!
//! 从 `markdown_media.rs` 拆出以保持单文件精简在 500 行以内。

use std::rc::Rc;

use gmark_config::ExportEnginePreference;
use gmark_ui::{
    extensions::ExportTemplateManager,
    theme::{Theme, workbench::ResolvedVisualPreferences},
};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::sections::plugins_packs::export_template_target_label;
use crate::state::SettingsView;
use crate::ui::{SegmentedOption, segmented_selector, settings_row, settings_switch_row};
use crate::ui_select::{SelectAppearance, SelectOption, dropdown_select};

/// 渲染导出主题配色跟随开关、PDF/图片导出引擎与导出模板下拉选择器。
pub(crate) fn render_export_rows(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let export = &view.preferences.export;
    let group_export = i18n.text("group_export");
    let mut rows = Vec::new();

    let follow_label = i18n.text("label_export_follow_theme");
    let follow_desc = i18n.text("desc_export_follow_theme");
    if matches_query(
        query,
        &[
            &group_export,
            &follow_label,
            &follow_desc,
            "export theme color paper light dark pdf png html 导出 导出配色 主题 配色 白底 深色 浅色",
        ],
    ) {
        rows.push(settings_switch_row(
            "settings-export-follow-theme",
            Some("icon/ui/palette.svg"),
            follow_label,
            follow_desc,
            export.follow_editor_theme,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |prefs| prefs.export.follow_editor_theme = !prefs.export.follow_editor_theme,
                    cx,
                );
            }),
            theme,
        ));
    }

    let engine_label = i18n.text("label_export_engine");
    let engine_desc = i18n.text("desc_export_engine");
    let opt_typst = i18n.text("opt_export_engine_typst");
    let opt_browser = i18n.text("opt_export_engine_browser");
    if matches_query(
        query,
        &[
            &group_export,
            &engine_label,
            &engine_desc,
            &opt_typst,
            &opt_browser,
            "export engine pdf png image typst browser chromium 导出 引擎 图片 浏览器",
        ],
    ) {
        let weak_engine = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-export-engine",
            Some("icon/ui/file-output.svg"),
            engine_label,
            Some(engine_desc.into()),
            segmented_selector(
                "settings-export-engine",
                vec![
                    SegmentedOption {
                        value: ExportEnginePreference::Typst,
                        label: opt_typst.into(),
                        slug: "typst",
                    },
                    SegmentedOption {
                        value: ExportEnginePreference::Browser,
                        label: opt_browser.into(),
                        slug: "browser",
                    },
                ],
                export.engine,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_engine.update(cx, |this, cx| {
                        this.mutate_preferences(|prefs| prefs.export.engine = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    let template_label = i18n.text("export_template_label");
    let template_desc = i18n.text("export_template_desc");
    let template_summaries = cx
        .try_global::<ExportTemplateManager>()
        .map(ExportTemplateManager::summaries)
        .unwrap_or_default();
    let template_item_hit = !query.trim().is_empty()
        && template_summaries.iter().any(|tpl| {
            let desc = tpl.description.as_deref().unwrap_or("");
            matches_query(query, &[&tpl.id, &tpl.name, desc])
        });
    if template_item_hit
        || matches_query(
            query,
            &[
                &group_export,
                &template_label,
                &template_desc,
                "export template pdf html typst layout preset 导出 模板 版式 预设",
            ],
        )
    {
        let selected_template = export.template_id.clone().unwrap_or_default();
        let mut options = Vec::with_capacity(template_summaries.len() + 2);
        options.push(SelectOption {
            value: String::new(),
            label: i18n.text("export_template_default").into(),
            slug: "default".to_owned(),
        });
        let mut selected_found = selected_template.is_empty();
        for tpl in template_summaries {
            if tpl.id == selected_template {
                selected_found = true;
            }
            let target_label = export_template_target_label(&tpl.target, i18n);
            options.push(SelectOption {
                slug: tpl.id.clone(),
                value: tpl.id,
                label: format!("{} ({target_label})", tpl.name).into(),
            });
        }
        // 当持久化引用的模板包已被删除或失效时，显式展示回退提示而非留空下拉框。
        if !selected_found {
            let fallback_label = i18n
                .text("export_template_missing_fallback")
                .replace("{id}", &selected_template);
            options.push(SelectOption {
                slug: format!("missing-{selected_template}"),
                value: selected_template.clone(),
                label: fallback_label.into(),
            });
        }
        rows.push(settings_row(
            "settings-row-export-template",
            Some("icon/ui/file.svg"),
            template_label,
            Some(template_desc.into()),
            dropdown_select(
                view,
                "settings-export-template",
                options,
                selected_template,
                Rc::new(move |next: String, this, cx| {
                    let trimmed = next.trim();
                    let next_id = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                    this.mutate_preferences(|prefs| prefs.export.template_id = next_id, cx);
                }),
                SelectAppearance {
                    theme,
                    visual_prefs,
                    disabled: false,
                },
                cx,
            ),
            theme,
        ));
    }

    rows
}
