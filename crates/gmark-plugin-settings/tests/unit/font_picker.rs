// @author kongweiguang

//! 设置页字体回退链状态操作、去重、开关切换与搜索命中单元测试。

use std::sync::Arc;

use gmark_config::{AppPreferences, ThemeAppearance, ThemePalette};
use gmark_ui::{
    i18n::I18nManager,
    theme::{ThemeManager, init_gpui_kit},
    visual_preferences::VisualPreferencesManager,
};
use gpui::TestAppContext;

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
