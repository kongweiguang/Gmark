// @author kongweiguang

//! 1. 通用（General）分区：界面语言、启动打开行为、自动保存与自动检查更新。

use std::rc::Rc;

use gmark_config::{AutoSavePreference, NewFileFormatPreference, StartupOpenPreference};
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    i18n::I18nManager,
    theme::{Theme, workbench::ResolvedVisualPreferences},
};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{
    SegmentedOption, segmented_selector, settings_block, settings_row, settings_switch_row,
};
use crate::ui_select::{SelectAppearance, SelectOption, dropdown_select};

/// 渲染「通用」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let mut blocks = Vec::new();

    // 分组 1：语言与启动
    let mut lang_rows = Vec::new();
    let label_lang = i18n.text("label_language");
    let desc_lang = i18n.text("desc_language");
    let custom_lang_hit = !query.trim().is_empty()
        && cx.try_global::<I18nManager>().is_some_and(|manager| {
            manager.custom_language_summaries().into_iter().any(|lang| {
                let desc = lang.description.as_deref().unwrap_or("");
                matches_query(query, &[&lang.id, &lang.name, desc])
            })
        });
    if custom_lang_hit
        || matches_query(
            query,
            &[&label_lang, &desc_lang, "language locale 语言 中文 english"],
        )
    {
        let languages = cx
            .try_global::<I18nManager>()
            .map(|manager| manager.available_languages().to_vec())
            .unwrap_or_default();
        let active_lang = view.preferences.default_language_id.clone();

        let options = languages
            .into_iter()
            .map(|entry| SelectOption {
                slug: entry.id.to_string(),
                value: entry.id.to_string(),
                label: entry.name.into(),
            })
            .collect();
        let control = dropdown_select(
            view,
            "settings-language-select",
            options,
            active_lang,
            Rc::new(move |next, this, cx| {
                this.mutate_preferences(|prefs| prefs.default_language_id = next, cx);
            }),
            SelectAppearance {
                theme,
                visual_prefs,
                disabled: false,
            },
            cx,
        );
        let mut lang_controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(control);
        if let Some(import_cb) = view.hooks.import_language.clone() {
            let weak_view = cx.entity().downgrade();
            lang_controls = lang_controls.child(
                Button::new("settings-import-language")
                    .debug_selector("settings-import-language")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .icon("icon/ui/plus.svg")
                    .label(i18n.text("btn_import_language"))
                    .on_click(move |_, window, cx| {
                        import_cb(weak_view.clone(), window, cx);
                    }),
            );
        }

        lang_rows.push(settings_row(
            "settings-row-language",
            Some("icon/ui/type.svg"),
            label_lang,
            Some(desc_lang.into()),
            lang_controls.into_any_element(),
            theme,
        ));
    }

    let label_startup = i18n.text("label_startup_open");
    let desc_startup = i18n.text("desc_startup_open");
    if matches_query(
        query,
        &[&label_startup, &desc_startup, "startup session 启动 会话"],
    ) {
        let weak = cx.entity().downgrade();
        let control = segmented_selector(
            "settings-startup",
            vec![
                SegmentedOption {
                    value: StartupOpenPreference::NewFile,
                    label: i18n.text("opt_startup_new_file").into(),
                    slug: "new-file",
                },
                SegmentedOption {
                    value: StartupOpenPreference::LastOpenedFile,
                    label: i18n.text("opt_startup_last_file").into(),
                    slug: "last-file",
                },
            ],
            view.preferences.startup_open,
            Rc::new(move |next, _window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.mutate_preferences(|prefs| prefs.startup_open = next, cx);
                });
            }),
            theme,
            visual_prefs,
        );
        lang_rows.push(settings_row(
            "settings-row-startup",
            Some("icon/ui/power.svg"),
            label_startup,
            Some(desc_startup.into()),
            control,
            theme,
        ));
    }

    let label_new_file_format = i18n.text("label_default_new_file_format");
    let new_shortcut = gmark_ui::actions::format_shortcut_for_display("secondary-n");
    let desc_new_file_format = i18n
        .text("desc_default_new_file_format")
        .replace("Ctrl+N", &new_shortcut);
    if matches_query(
        query,
        &[
            &label_new_file_format,
            &desc_new_file_format,
            "new tab file type format untitled ctrl+n markdown md json jsonl csv tsv txt typst typ 新建 标签页 文件类型 格式 默认",
        ],
    ) {
        let options = NewFileFormatPreference::all()
            .into_iter()
            .map(|format| {
                let key = format!("opt_new_file_{}", format.as_str());
                let base_label = i18n.text(&key);
                let plugin_id = owning_plugin_for_new_file_format(format);
                let label = if view.preferences.plugins.is_enabled(plugin_id) {
                    base_label
                } else {
                    i18n.text("opt_new_file_disabled_fallback")
                        .replace("{label}", &base_label)
                };
                SelectOption {
                    value: format,
                    label: label.into(),
                    slug: format.as_str().replace('_', "-"),
                }
            })
            .collect();
        let control = dropdown_select(
            view,
            "settings-default-new-file-format",
            options,
            view.preferences.default_new_file_format,
            Rc::new(move |next, this, cx| {
                this.set_default_new_file_format(next, cx);
            }),
            SelectAppearance {
                theme,
                visual_prefs,
                disabled: false,
            },
            cx,
        );
        lang_rows.push(settings_row(
            "settings-row-default-new-file-format",
            Some("icon/ui/file.svg"),
            label_new_file_format,
            Some(desc_new_file_format.into()),
            control,
            theme,
        ));
    }

    if !lang_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_language_startup"),
            None,
            lang_rows,
            theme,
            visual_prefs,
        ));
    }

    // 分组 2：自动保存与更新
    let mut save_rows = Vec::new();
    let label_autosave = i18n.text("label_auto_save");
    let desc_autosave = i18n.text("desc_auto_save");
    if matches_query(
        query,
        &[
            &label_autosave,
            &desc_autosave,
            "autosave auto save 自动保存",
        ],
    ) {
        save_rows.push(settings_switch_row(
            "settings-autosave-switch",
            Some("icon/ui/save.svg"),
            label_autosave,
            desc_autosave,
            view.preferences.auto_save == AutoSavePreference::AfterDelay,
            cx.listener(|this, _, _, cx| {
                this.mutate_preferences(
                    |prefs| {
                        prefs.auto_save = if prefs.auto_save == AutoSavePreference::Off {
                            AutoSavePreference::AfterDelay
                        } else {
                            AutoSavePreference::Off
                        }
                    },
                    cx,
                );
            }),
            theme,
        ));
    }

    let label_updates = i18n.text("label_auto_check_updates");
    let desc_updates = i18n.text("desc_auto_check_updates");
    if matches_query(query, &[&label_updates, &desc_updates, "update 更新"]) {
        save_rows.push(settings_switch_row(
            "settings-auto-check-updates",
            Some("icon/ui/update.svg"),
            label_updates,
            desc_updates,
            view.preferences.auto_check_updates,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |prefs| prefs.auto_check_updates = !prefs.auto_check_updates,
                    cx,
                );
            }),
            theme,
        ));
    }

    if !save_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_autosave_updates"),
            None,
            save_rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}

/// 返回新建文件格式归属的内置插件 ID，用于在选项中标注已禁用回退提示。
fn owning_plugin_for_new_file_format(format: NewFileFormatPreference) -> &'static str {
    match format {
        NewFileFormatPreference::Markdown => "gmark.markdown",
        NewFileFormatPreference::PlainText => "gmark.source",
        NewFileFormatPreference::Json
        | NewFileFormatPreference::JsonLines
        | NewFileFormatPreference::Csv
        | NewFileFormatPreference::Tsv => "gmark.structured",
        NewFileFormatPreference::Typst => "gmark.typst",
    }
}
