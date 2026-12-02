// @author kongweiguang

//! 4. 编辑器（Editor）分区：字体族、正文字号、行高、页面最大宽度、表头、拼写检查、
//!    自动配对、代码折叠与保存时格式化（100% 映射真实 `AppPreferences` 字段，零僵尸项）。

use gmark_application::settings::{
    EDITOR_CONTENT_WIDTH_STEP, EDITOR_LINE_HEIGHT_STEP, MAX_EDITOR_CONTENT_WIDTH,
    MAX_EDITOR_FONT_SIZE, MAX_EDITOR_LINE_HEIGHT_PERCENT, MIN_EDITOR_CONTENT_WIDTH,
    MIN_EDITOR_FONT_SIZE, MIN_EDITOR_LINE_HEIGHT_PERCENT,
};
use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::widgets::{StepperSpec, setting_group, setting_row, stepper_control, switch_row};

/// 渲染「编辑器」设置分区。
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
    let prefs = &view.preferences;
    let mut groups = Vec::new();

    // 1. 字体与版式
    let mut typo_rows = Vec::new();
    let label_font = i18n.text("label_font_family");
    let desc_font = i18n.text("desc_font_family");
    if matches_query(query, &[&label_font, &desc_font, "font family 字体"]) {
        let input_host = div()
            .w(px(220.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(solid.border)
            .bg(wb.input_surface)
            .flex()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(view.font_family_input.clone()),
            );
        typo_rows.push(setting_row(
            "settings-row-font-family",
            label_font,
            desc_font,
            input_host.into_any_element(),
            theme,
        ));
    }

    let label_size = i18n.text("label_font_size");
    let desc_size = i18n.text("desc_font_size");
    if matches_query(query, &[&label_size, &desc_size, "font size 字号"]) {
        let current = prefs.editor_font_size;
        typo_rows.push(setting_row(
            "settings-row-font-size",
            label_size,
            desc_size,
            stepper_control(
                StepperSpec {
                    id_prefix: "settings-font-size",
                    value_text: format!("{current} px").into(),
                    can_decrease: current > MIN_EDITOR_FONT_SIZE,
                    can_increase: current < MAX_EDITOR_FONT_SIZE,
                },
                cx.listener(|this, _, _window, cx| {
                    this.mutate_preferences(
                        |p| p.editor_font_size = p.editor_font_size.saturating_sub(1),
                        cx,
                    );
                }),
                cx.listener(|this, _, _window, cx| {
                    this.mutate_preferences(
                        |p| p.editor_font_size = p.editor_font_size.saturating_add(1),
                        cx,
                    );
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    let label_lh = i18n.text("label_line_height");
    let desc_lh = i18n.text("desc_line_height");
    if matches_query(query, &[&label_lh, &desc_lh, "line height 行高"]) {
        let current = prefs.editor_line_height_percent;
        typo_rows.push(setting_row(
            "settings-row-line-height",
            label_lh,
            desc_lh,
            stepper_control(
                StepperSpec {
                    id_prefix: "settings-line-height",
                    value_text: format!("{current}%").into(),
                    can_decrease: current > MIN_EDITOR_LINE_HEIGHT_PERCENT,
                    can_increase: current < MAX_EDITOR_LINE_HEIGHT_PERCENT,
                },
                cx.listener(|this, _, _window, cx| {
                    this.mutate_preferences(
                        |p| {
                            p.editor_line_height_percent = p
                                .editor_line_height_percent
                                .saturating_sub(EDITOR_LINE_HEIGHT_STEP);
                        },
                        cx,
                    );
                }),
                cx.listener(|this, _, _window, cx| {
                    this.mutate_preferences(
                        |p| {
                            p.editor_line_height_percent = p
                                .editor_line_height_percent
                                .saturating_add(EDITOR_LINE_HEIGHT_STEP);
                        },
                        cx,
                    );
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    let label_width = i18n.text("label_content_width");
    let desc_width = i18n.text("desc_content_width");
    if matches_query(query, &[&label_width, &desc_width, "width column 宽度 栏宽"]) {
        let current = prefs.editor_content_width;
        typo_rows.push(setting_row(
            "settings-row-content-width",
            label_width,
            desc_width,
            stepper_control(
                StepperSpec {
                    id_prefix: "settings-content-width",
                    value_text: format!("{current} px").into(),
                    can_decrease: current > MIN_EDITOR_CONTENT_WIDTH,
                    can_increase: current < MAX_EDITOR_CONTENT_WIDTH,
                },
                cx.listener(|this, _, _window, cx| {
                    this.mutate_preferences(
                        |p| {
                            p.editor_content_width = p
                                .editor_content_width
                                .saturating_sub(EDITOR_CONTENT_WIDTH_STEP);
                        },
                        cx,
                    );
                }),
                cx.listener(|this, _, _window, cx| {
                    this.mutate_preferences(
                        |p| {
                            p.editor_content_width = p
                                .editor_content_width
                                .saturating_add(EDITOR_CONTENT_WIDTH_STEP);
                        },
                        cx,
                    );
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    if !typo_rows.is_empty() {
        groups.push(setting_group(
            i18n.text("group_typography"),
            typo_rows,
            theme,
            visual_prefs,
        ));
    }

    // 2. 写作与编辑辅助开关
    let mut aid_rows = Vec::new();
    let label_th = i18n.text("label_show_table_headers");
    let desc_th = i18n.text("desc_show_table_headers");
    if matches_query(query, &[&label_th, &desc_th, "table header 表格 表头"]) {
        aid_rows.push(switch_row(
            "settings-show-table-headers",
            label_th,
            desc_th,
            prefs.show_table_headers,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.show_table_headers = !p.show_table_headers, cx);
            }),
            theme,
        ));
    }

    let label_spell = i18n.text("label_spell_check");
    let desc_spell = i18n.text("desc_spell_check");
    if matches_query(query, &[&label_spell, &desc_spell, "spell check 拼写"]) {
        aid_rows.push(switch_row(
            "settings-spell-check",
            label_spell,
            desc_spell,
            prefs.spell_check,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.spell_check = !p.spell_check, cx);
            }),
            theme,
        ));
    }

    let label_brackets = i18n.text("label_auto_pair_brackets");
    let desc_brackets = i18n.text("desc_auto_pair_brackets");
    if matches_query(query, &[&label_brackets, &desc_brackets, "pair brackets 括号"]) {
        aid_rows.push(switch_row(
            "settings-auto-pair-brackets",
            label_brackets,
            desc_brackets,
            prefs.auto_pair_brackets,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.auto_pair_brackets = !p.auto_pair_brackets, cx);
            }),
            theme,
        ));
    }

    let label_md_pair = i18n.text("label_auto_pair_markdown");
    let desc_md_pair = i18n.text("desc_auto_pair_markdown");
    if matches_query(query, &[&label_md_pair, &desc_md_pair, "pair markdown 标记"]) {
        aid_rows.push(switch_row(
            "settings-auto-pair-markdown",
            label_md_pair,
            desc_md_pair,
            prefs.auto_pair_markdown,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.auto_pair_markdown = !p.auto_pair_markdown, cx);
            }),
            theme,
        ));
    }

    let label_fold = i18n.text("label_code_folding");
    let desc_fold = i18n.text("desc_code_folding");
    if matches_query(query, &[&label_fold, &desc_fold, "code folding 折叠"]) {
        aid_rows.push(switch_row(
            "settings-code-folding",
            label_fold,
            desc_fold,
            prefs.code_folding,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.code_folding = !p.code_folding, cx);
            }),
            theme,
        ));
    }

    let label_fmt = i18n.text("label_format_on_save");
    let desc_fmt = i18n.text("desc_format_on_save");
    if matches_query(query, &[&label_fmt, &desc_fmt, "format save 格式化"]) {
        aid_rows.push(switch_row(
            "settings-format-on-save",
            label_fmt,
            desc_fmt,
            prefs.format_on_save,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.format_on_save = !p.format_on_save, cx);
            }),
            theme,
        ));
    }

    if !aid_rows.is_empty() {
        groups.push(setting_group(
            i18n.text("group_writing_aids"),
            aid_rows,
            theme,
            visual_prefs,
        ));
    }

    groups
}
