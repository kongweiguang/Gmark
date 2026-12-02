// @author kongweiguang

//! 1. 通用（General）设置分区：语言、启动行为、自动保存、大文件策略与自动更新。

use std::rc::Rc;

use gmark_config::{AutoSavePreference, StartupOpenPreference};
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    i18n::I18nManager,
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::widgets::{SegmentedOption, segmented_selector, setting_group, setting_row, switch_row};

/// 渲染「通用」设置分区。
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
    let mut groups = Vec::new();

    // 分组 1：语言与启动
    let mut lang_rows = Vec::new();
    let label_lang = i18n.text("label_language");
    let desc_lang = i18n.text("desc_language");
    if matches_query(query, &[&label_lang, &desc_lang, "language locale 语言 中文 english"]) {
        let languages = cx
            .try_global::<I18nManager>()
            .map(|manager| manager.available_languages().to_vec())
            .unwrap_or_default();
        let active_lang = view.preferences.default_language_id.clone();

        let mut lang_controls = div().flex().flex_wrap().items_center().gap(px(6.0));
        for entry in languages {
            let is_selected = entry.id == active_lang;
            let lang_id = entry.id.clone();
            let elem_id = format!("settings-lang-{}", entry.id);
            let selector = elem_id.clone();
            lang_controls = lang_controls.child(
                div()
                    .id(SharedString::from(elem_id))
                    .debug_selector(move || selector.clone())
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(if is_selected { wb.accent } else { solid.border })
                    .bg(if is_selected {
                        wb.accent
                    } else {
                        wb.control_surface
                    })
                    .text_xs()
                    .font_weight(if is_selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if is_selected {
                        wb.text_inverse
                    } else {
                        wb.text_primary
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            let target = lang_id.clone();
                            this.mutate_preferences(
                                |prefs| {
                                    prefs.default_language_id = target;
                                },
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .child(entry.name),
            );
        }
        if let Some(import_cb) = view.hooks.import_language.clone() {
            lang_controls = lang_controls.child(
                Button::new("settings-import-language")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Compact)
                    .label(i18n.text("btn_import_language"))
                    .on_click(move |_, window, cx| {
                        import_cb(window, cx);
                    }),
            );
        }

        lang_rows.push(setting_row(
            "settings-row-language",
            label_lang,
            desc_lang,
            lang_controls.into_any_element(),
            theme,
        ));
    }

    let label_startup = i18n.text("label_startup_open");
    let desc_startup = i18n.text("desc_startup_open");
    if matches_query(query, &[&label_startup, &desc_startup, "startup session 启动 会话"]) {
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
        lang_rows.push(setting_row(
            "settings-row-startup",
            label_startup,
            desc_startup,
            control,
            theme,
        ));
    }

    if !lang_rows.is_empty() {
        groups.push(setting_group(
            i18n.text("group_language_startup"),
            lang_rows,
            theme,
            visual_prefs,
        ));
    }

    // 分组 2：自动保存、大文件与更新
    let mut file_rows = Vec::new();
    let label_autosave = i18n.text("label_auto_save");
    let desc_autosave = i18n.text("desc_auto_save");
    if matches_query(query, &[&label_autosave, &desc_autosave, "autosave auto save 自动保存"]) {
        let weak = cx.entity().downgrade();
        let control = segmented_selector(
            "settings-autosave",
            vec![
                SegmentedOption {
                    value: AutoSavePreference::Off,
                    label: i18n.text("opt_auto_save_off").into(),
                    slug: "off",
                },
                SegmentedOption {
                    value: AutoSavePreference::AfterDelay,
                    label: i18n.text("opt_auto_save_delay").into(),
                    slug: "delay",
                },
            ],
            view.preferences.auto_save,
            Rc::new(move |next, _window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.mutate_preferences(|prefs| prefs.auto_save = next, cx);
                });
            }),
            theme,
            visual_prefs,
        );
        file_rows.push(setting_row(
            "settings-row-autosave",
            label_autosave,
            desc_autosave,
            control,
            theme,
        ));
    }

    let label_mib = i18n.text("label_max_resident_mib");
    let desc_mib = i18n.text("desc_max_resident_mib");
    if matches_query(query, &[&label_mib, &desc_mib, "large file paged mib 大文件 分页"]) {
        let input_box = div()
            .w(px(110.0))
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
        file_rows.push(setting_row(
            "settings-row-max-resident",
            label_mib,
            desc_mib,
            input_box.into_any_element(),
            theme,
        ));
    }

    let label_updates = i18n.text("label_auto_check_updates");
    let desc_updates = i18n.text("desc_auto_check_updates");
    if matches_query(query, &[&label_updates, &desc_updates, "update 更新"]) {
        file_rows.push(switch_row(
            "settings-auto-check-updates",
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

    if !file_rows.is_empty() {
        groups.push(setting_group(
            i18n.text("group_autosave_files"),
            file_rows,
            theme,
            visual_prefs,
        ));
    }

    groups
}
