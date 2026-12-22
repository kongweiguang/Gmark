// @author kongweiguang

//! 3. 工作区与状态栏（Workbench & Status Bar）分区：隐藏文件、标签栏快捷操作与状态栏各段开关。

use gmark_ui::theme::{Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{ChildSwitchState, settings_block, settings_child_switch_row, settings_switch_row};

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
    let mut blocks = Vec::new();

    // 分组 1：工作区与标签栏
    let mut chrome_rows = Vec::new();
    let label_hidden = i18n.text("label_show_hidden_files");
    let desc_hidden = i18n.text("desc_show_hidden_files");
    if matches_query(
        query,
        &[
            &label_hidden,
            &desc_hidden,
            "hidden files dotfiles dot-prefixed workspace 隐藏文件 点文件 工作区 .git .env",
        ],
    ) {
        chrome_rows.push(settings_switch_row(
            "settings-show-hidden-files",
            Some("icon/workspace/folder.svg"),
            label_hidden,
            desc_hidden,
            view.preferences.show_hidden_files,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.show_hidden_files = !p.show_hidden_files, cx);
            }),
            theme,
        ));
    }

    let label_compact = i18n.text("label_compact_folders");
    let desc_compact = i18n.text("desc_compact_folders");
    if matches_query(
        query,
        &[
            &label_compact,
            &desc_compact,
            "compact folders nested single child merge package 紧凑 文件夹 合并 单子目录 多层",
        ],
    ) {
        chrome_rows.push(settings_switch_row(
            "settings-compact-folders",
            Some("icon/workspace/folder.svg"),
            label_compact,
            desc_compact,
            view.preferences.compact_folders,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.compact_folders = !p.compact_folders, cx);
            }),
            theme,
        ));
    }

    let label_tab_actions = i18n.text("label_show_tab_bar_actions");
    let desc_tab_actions = i18n.text("desc_show_tab_bar_actions");
    if matches_query(
        query,
        &[
            &label_tab_actions,
            &desc_tab_actions,
            "tab bar actions 标签栏",
        ],
    ) {
        chrome_rows.push(settings_switch_row(
            "settings-show-tab-bar-actions",
            Some("icon/ui/sliders.svg"),
            label_tab_actions,
            desc_tab_actions,
            view.preferences.show_tab_bar_actions,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.show_tab_bar_actions = !p.show_tab_bar_actions, cx);
            }),
            theme,
        ));
    }

    if !chrome_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_workspace_chrome"),
            None,
            chrome_rows,
            theme,
            visual_prefs,
        ));
    }

    // 分组 2：状态栏与侧栏开关
    let mut sb_rows = Vec::new();
    let label_enabled = i18n.text("label_status_bar_enabled");
    let desc_enabled = i18n.text("desc_status_bar_enabled");
    if matches_query(query, &[&label_enabled, &desc_enabled, "status bar 状态栏"]) {
        sb_rows.push(settings_switch_row(
            "settings-status-bar-enabled",
            Some("icon/ui/panel-bottom.svg"),
            label_enabled,
            desc_enabled,
            sb.enabled,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.status_bar.enabled = !p.status_bar.enabled, cx);
            }),
            theme,
        ));
    }

    let label_sidebar = i18n.text("label_status_sidebar_toggle");
    let desc_sidebar = i18n.text("desc_status_sidebar_toggle");
    if matches_query(
        query,
        &[
            &label_sidebar,
            &desc_sidebar,
            "status bar sidebar outline 侧栏 大纲",
        ],
    ) {
        sb_rows.push(settings_child_switch_row(
            "settings-status-sidebar-toggle",
            Some("icon/ui/panel-left.svg"),
            label_sidebar,
            desc_sidebar,
            ChildSwitchState {
                checked: sb.show_sidebar_toggle,
                disabled: !sb.enabled,
            },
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
        &[
            &label_mode,
            &desc_mode,
            "status bar mode live source split preview 模式",
        ],
    ) {
        sb_rows.push(settings_child_switch_row(
            "settings-status-mode-switch",
            Some("icon/ui/split.svg"),
            label_mode,
            desc_mode,
            ChildSwitchState {
                checked: sb.show_mode_switch,
                disabled: !sb.enabled,
            },
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |p| p.status_bar.show_mode_switch = !p.status_bar.show_mode_switch,
                    cx,
                );
            }),
            theme,
        ));
    }

    let label_words = i18n.text("label_status_word_count");
    let desc_words = i18n.text("desc_status_word_count");
    if matches_query(
        query,
        &[&label_words, &desc_words, "status bar word count 字数"],
    ) {
        sb_rows.push(settings_child_switch_row(
            "settings-status-word-count",
            Some("icon/ui/type.svg"),
            label_words,
            desc_words,
            ChildSwitchState {
                checked: sb.show_word_count,
                disabled: !sb.enabled,
            },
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
    if matches_query(
        query,
        &[&label_cursor, &desc_cursor, "status bar cursor 光标"],
    ) {
        sb_rows.push(settings_child_switch_row(
            "settings-status-cursor",
            Some("icon/ui/code.svg"),
            label_cursor,
            desc_cursor,
            ChildSwitchState {
                checked: sb.show_cursor_position,
                disabled: !sb.enabled,
            },
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |p| p.status_bar.show_cursor_position = !p.status_bar.show_cursor_position,
                    cx,
                );
            }),
            theme,
        ));
    }

    if !sb_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_status_bar"),
            None,
            sb_rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}
