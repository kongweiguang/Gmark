// @author kongweiguang

//! 6. 快捷键（Shortcuts）分区：只读核心快捷键分组速查表，随顶部搜索实时过滤。

use gmark_ui::{
    actions::{
        ShortcutCategory, format_shortcut_for_display, resolved_shortcut_keys, shortcut_definitions,
    },
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::*;

use crate::i18n::{SettingsI18n, shortcut_category_label, shortcut_command_label};
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::widgets::setting_group;

const CATEGORIES: [ShortcutCategory; 6] = [
    ShortcutCategory::File,
    ShortcutCategory::Edit,
    ShortcutCategory::Navigation,
    ShortcutCategory::Formatting,
    ShortcutCategory::Block,
    ShortcutCategory::Other,
];

/// 渲染「快捷键」只读速查分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
) -> Vec<AnyElement> {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let ui = i18n.ui();
    let unbound_label = i18n.text("shortcuts_unbound");
    let mut groups = Vec::new();

    groups.push(
        div()
            .text_xs()
            .text_color(wb.text_secondary)
            .child(i18n.text("shortcuts_desc"))
            .into_any_element(),
    );

    for category in CATEGORIES {
        let cat_label = shortcut_category_label(category, ui);
        let mut rows = Vec::new();

        for def in shortcut_definitions()
            .iter()
            .filter(|def| def.category == category)
        {
            let cmd_label = shortcut_command_label(def.command, ui);
            let keys = resolved_shortcut_keys(&view.preferences.keybindings, def.command);
            let formatted_keys: Vec<String> = keys
                .iter()
                .map(|raw| format_shortcut_for_display(raw))
                .collect();
            let joined_keys = formatted_keys.join(" ");

            if !matches_query(query, &[&cmd_label, &cat_label, def.id, &joined_keys]) {
                continue;
            }

            let mut key_pills = div().flex().flex_wrap().items_center().gap(px(4.0));
            if formatted_keys.is_empty() {
                key_pills = key_pills.child(
                    div()
                        .text_xs()
                        .text_color(wb.text_tertiary)
                        .child(unbound_label.clone()),
                );
            } else {
                for key_text in formatted_keys {
                    key_pills = key_pills.child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(solid.border)
                            .bg(wb.app_background)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(wb.text_primary)
                            .child(key_text),
                    );
                }
            }

            rows.push(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(wb.text_primary)
                                    .child(cmd_label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(wb.text_tertiary)
                                    .child(def.id),
                            ),
                    )
                    .child(key_pills)
                    .into_any_element(),
            );
        }

        if !rows.is_empty() {
            groups.push(setting_group(cat_label, rows, theme, visual_prefs));
        }
    }

    groups
}
