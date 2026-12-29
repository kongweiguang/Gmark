// @author kongweiguang

//! 设置页字体回退链状态操作、去重、开关切换与搜索命中单元测试。

use std::sync::Arc;

use gmark_config::{AppPreferences, EditorFontStack, ThemeAppearance, ThemePalette};
use gmark_plugin_sdk::NoticeLevel;
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{SharedString, TestAppContext};

use crate::state_font::normalize_installed_font_names;
use crate::{SettingsHostHooks, SettingsSection, SettingsView};

fn init_globals(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::Paper);
        init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
async fn font_stack_helpers_update_preferences_and_input_silently(cx: &mut TestAppContext) {
    init_globals(cx);
    let hooks = SettingsHostHooks {
        persist_preferences: Arc::new(|_| Ok(())),
        ..SettingsHostHooks::default()
    };
    let handle =
        cx.add_window(|window, cx| SettingsView::new(AppPreferences::default(), hooks, window, cx));

    handle
        .update(cx, |view, _w, cx| {
            // 追加主字体、回退字体与通用关键字，重复项大小写无关去重。
            view.append_font_to_stack("Liga SFMono Nerd Font", cx);
            view.append_font_to_stack("'LXGW WenKai Mono Medium'", cx);
            view.append_font_to_stack("monospace", cx);
            view.append_font_to_stack("liga sfmono nerd font", cx);
            let expected = "Liga SFMono Nerd Font, LXGW WenKai Mono Medium, monospace";
            assert_eq!(view.preferences().editor_font_family, expected);
            assert_eq!(view.font_family_input.read(cx).text(), expected);

            // 左移/右移交换顺序，越界移动保持幂等。
            let gen_before_noop = view.edit_generation();
            view.move_font_in_stack(0, -1, cx);
            view.move_font_in_stack(2, 1, cx);
            assert_eq!(view.edit_generation(), gen_before_noop);

            view.move_font_in_stack(1, -1, cx);
            let swapped = "LXGW WenKai Mono Medium, Liga SFMono Nerd Font, monospace";
            assert_eq!(view.preferences().editor_font_family, swapped);
            assert_eq!(view.font_family_input.read(cx).text(), swapped);

            // 移除中间项并校验同步；越界移除忽略。
            view.remove_font_from_stack(9, cx);
            view.remove_font_from_stack(1, cx);
            let removed = "LXGW WenKai Mono Medium, monospace";
            assert_eq!(view.preferences().editor_font_family, removed);
            assert_eq!(view.font_family_input.read(cx).text(), removed);

            // 清空恢复系统默认。
            view.clear_font_stack(cx);
            assert_eq!(view.preferences().editor_font_family, "");
            assert_eq!(view.font_family_input.read(cx).text(), "");

            // toggle_font_in_stack: 添加 -> 大小写无关再次点击移除 -> 重新添加。
            view.toggle_font_in_stack("Fira Code", cx);
            assert_eq!(view.preferences().editor_font_family, "Fira Code");
            view.toggle_font_in_stack("fira code", cx);
            assert_eq!(view.preferences().editor_font_family, "");
            view.toggle_font_in_stack("Fira Code", cx);
            assert_eq!(view.preferences().editor_font_family, "Fira Code");

            // font_family_input 必须与配置层 MAX_EDITOR_FONT_FAMILY_CHARS 上限一致。
            let max_len = gmark_application::settings::MAX_EDITOR_FONT_FAMILY_CHARS;
            let oversized = "a".repeat(max_len + 32);
            view.font_family_input.update(cx, |input, cx| {
                input.set_text(oversized, cx);
                assert_eq!(input.text().chars().count(), max_len);
            });
        })
        .expect("font stack helpers");
}

#[gpui::test]
async fn font_family_input_accepts_vscode_string_and_search_matches_fallback_keywords(
    cx: &mut TestAppContext,
) {
    init_globals(cx);
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });

    let vscode_raw = "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace";
    handle
        .update(cx, |view, _w, cx| {
            view.font_family_input.update(cx, |input, cx| {
                input.set_text(vscode_raw, cx);
            });
        })
        .expect("set vscode font string");
    cx.run_until_parked();
    handle
        .update(cx, |view, _w, cx| {
            assert_eq!(view.preferences().editor_font_family, vscode_raw);
            assert_eq!(view.edit_generation(), 1);

            view.set_search_query("fallback", cx);
            assert!(
                view.matching_sections(cx)
                    .contains_key(&SettingsSection::Editor),
                "search query 'fallback' must hit Editor section"
            );
            view.set_search_query("回退", cx);
            assert!(
                view.matching_sections(cx)
                    .contains_key(&SettingsSection::Editor),
                "search query '回退' must hit Editor section"
            );
        })
        .expect("vscode string input and search");
}

#[test]
fn normalize_installed_font_names_filters_vertical_dedups_and_sorts() {
    let raw = vec![
        "@SimSun".to_owned(),
        "Consolas".to_owned(),
        "arial".to_owned(),
        "@MS Gothic".to_owned(),
        "Arial".to_owned(),
        "beta".to_owned(),
        "CONSOLAS".to_owned(),
        "Alpha".to_owned(),
    ];
    let normalized = normalize_installed_font_names(raw);
    assert_eq!(
        normalized,
        vec![
            SharedString::from("Alpha"),
            SharedString::from("arial"),
            SharedString::from("beta"),
            SharedString::from("Consolas"),
        ]
    );
}

#[gpui::test]
async fn toggle_font_preserves_comma_name_and_apply_warns_on_max_length(cx: &mut TestAppContext) {
    init_globals(cx);
    let handle = cx.add_window(|window, cx| {
        SettingsView::new(
            AppPreferences::default(),
            SettingsHostHooks::default(),
            window,
            cx,
        )
    });

    handle
        .update(cx, |view, _w, cx| {
            // 含逗号的字体名经 from_entries 保持为单一目标，不得被误拆为两段或丢弃后半段。
            view.toggle_font_in_stack("Acme, Sans", cx);
            assert_eq!(view.preferences().editor_font_family, "Acme, Sans");
            assert!(view.status_notice.is_none());

            // 超过 256 字符上限时应触发 Warning 提示而非静默吞掉多余条目。
            let entries: Vec<String> = (0..12)
                .map(|idx| format!("VeryLongFontFamilyName_{idx:02}_Extra"))
                .collect();
            let oversized = EditorFontStack::from_entries(entries);
            view.apply_font_stack(oversized, cx);
            assert!(
                view.preferences().editor_font_family.chars().count()
                    <= gmark_application::settings::MAX_EDITOR_FONT_FAMILY_CHARS
            );
            let (level, message) = view
                .status_notice
                .as_ref()
                .expect("expected warning notice when font stack exceeds 256 chars");
            assert_eq!(*level, NoticeLevel::Warning);
            assert!(message.contains("256"), "unexpected notice: {message}");

            // 值未变化但仍超限时也必须保持警示通知（不因 changed == false 被静默跳过）。
            view.status_notice = None;
            let current = view.preferences().editor_font_family.clone();
            let mut next_entries = EditorFontStack::parse(&current).entries().to_vec();
            next_entries.push("OneMoreVeryLongFontFamilyThatCannotFitInLimit".to_owned());
            view.apply_font_stack(EditorFontStack::from_entries(next_entries), cx);
            assert_eq!(view.preferences().editor_font_family, current);
            assert_eq!(
                view.status_notice.as_ref().map(|(lvl, _)| *lvl),
                Some(NoticeLevel::Warning)
            );
        })
        .expect("comma name and max length warning");
}
