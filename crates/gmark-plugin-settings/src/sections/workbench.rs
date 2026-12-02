// @author kongweiguang

//! 5. 工作区与状态栏（Workbench & Status Bar）分区：状态栏字段显隐、隐藏文件与标签栏快捷动作。

use gmark_ui::theme::{Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::widgets::{setting_group, switch_row};

/// 渲染「工作区与状态栏」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let sb = &view.preferences.status_bar;
    let mut groups = Vec::new();

    let mut sb_rows = Vec::new();
    let label_enabled = i18n.text("label_status_bar_enabled");
    let desc_enabled = i18n.text("desc_status_bar_enabled");
    if matches_query(query, &[&label_enabled, &desc_enabled, "status bar 状态栏"]) {
        sb_rows.push(switch_row(
            "settings-status-bar-enabled",
            label_enabled,
            desc_enabled,
            sb.enabled,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.status_bar.enabled = !p.status_bar.enabled, cx);
            }),
            theme,
        ));
    }

    let label_words = i18n.text("label_status_word_count");
    let desc_words = i18n.text("desc_status_word_count");
    if matches_query(query, &[&label_words, &desc_words, "status bar word count 字数"]) {
        sb_rows.push(switch_row(
            "settings-status-word-count",
            label_words,
            desc_words,
            sb.show_word_count,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |p| p.status_bar.show_word_count = !p.status_bar.show_word_count,
                    cx,
                );
            }),
            theme,
        ));
    }

    let label_cursor = i18n.text("label_status_cursor");
    let desc_cursor = i18n.text("desc_status_cursor");
    if matches_query(query, &[&label_cursor, &desc_cursor, "status bar cursor 光标"]) {
        sb_rows.push(switch_row(
            "settings-status-cursor",
            label_cursor,
            desc_cursor,
            sb.show_cursor_position,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |p| p.status_bar.show_cursor_position = !p.status_bar.show_cursor_position,
                    cx,
                );
            }),
            theme,
        ));
    }

    let label_sidebar = i18n.text("label_status_sidebar_toggle");
    let desc_sidebar = i18n.text("desc_status_sidebar_toggle");
    if matches_query(query, &[&label_sidebar, &desc_sidebar, "status bar sidebar outline 侧栏 大纲"])
    {
        sb_rows.push(switch_row(
            "settings-status-sidebar-toggle",
            label_sidebar,
            desc_sidebar,
            sb.show_sidebar_toggle,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |p| p.status_bar.show_sidebar_toggle = !p.status_bar.show_sidebar_toggle,
                    cx,
                );
            }),
            theme,
        ));
    }

    let label_mode = i18n.text("label_status_mode_switch");
    let desc_mode = i18n.text("desc_status_mode_switch");
    if matches_query(
        query,
        &[&label_mode, &desc_mode, "status bar mode live source split preview 模式"],
    ) {
        sb_rows.push(switch_row(
            "settings-status-mode-switch",
            label_mode,
            desc_mode,
            sb.show_mode_switch,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |p| p.status_bar.show_mode_switch = !p.status_bar.show_mode_switch,
                    cx,
                );
            }),
            theme,
        ));
    }

    if !sb_rows.is_empty() {
        groups.push(setting_group(
            i18n.text("group_status_bar"),
            sb_rows,
            theme,
            visual_prefs,
        ));
    }

    let mut chrome_rows = Vec::new();
    let label_hidden = i18n.text("label_show_hidden_files");
    let desc_hidden = i18n.text("desc_show_hidden_files");
    if matches_query(query, &[&label_hidden, &desc_hidden, "hidden files workspace 隐藏文件 工作区"])
    {
        chrome_rows.push(switch_row(
            "settings-show-hidden-files",
            label_hidden,
            desc_hidden,
            view.preferences.show_hidden_files,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.show_hidden_files = !p.show_hidden_files, cx);
            }),
            theme,
        ));
    }

    let label_tab_actions = i18n.text("label_show_tab_bar_actions");
    let desc_tab_actions = i18n.text("desc_show_tab_bar_actions");
    if matches_query(query, &[&label_tab_actions, &desc_tab_actions, "tab bar actions 标签栏"]) {
        chrome_rows.push(switch_row(
            "settings-show-tab-bar-actions",
            label_tab_actions,
            desc_tab_actions,
            view.preferences.show_tab_bar_actions,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |p| p.show_tab_bar_actions = !p.show_tab_bar_actions,
                    cx,
                );
            }),
            theme,
        ));
    }

    if !chrome_rows.is_empty() {
        groups.push(setting_group(
            i18n.text("group_workspace_chrome"),
            chrome_rows,
            theme,
            visual_prefs,
        ));
    }

    groups
}
