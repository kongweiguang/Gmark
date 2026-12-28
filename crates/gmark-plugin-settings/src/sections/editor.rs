// @author kongweiguang

//! 编辑器分区：字体、排版与写作辅助。
//!    - 全局排版与字体参数（字体族、正文字号、行高、页面最大宽度）；
//!    - 写作与编辑辅助（自动补全括号/标记、代码与标题折叠、保存时自动格式化）。

use std::rc::Rc;

use gmark_application::settings::{
    EDITOR_CONTENT_WIDTH_STEP, EDITOR_FONT_SIZE_STEP, EDITOR_LINE_HEIGHT_STEP,
    MAX_EDITOR_CONTENT_WIDTH, MAX_EDITOR_FONT_SIZE, MAX_EDITOR_LINE_HEIGHT_PERCENT,
    MIN_EDITOR_CONTENT_WIDTH, MIN_EDITOR_FONT_SIZE, MIN_EDITOR_LINE_HEIGHT_PERCENT,
};
use gmark_ui::theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{
    PresetPill, StepperSpec, settings_block, settings_row, settings_switch_row,
    stepper_with_presets,
};

const COARSE_STEP_MULTIPLIER_U8: u8 = 5;
const COARSE_STEP_MULTIPLIER_U16: u16 = 5;

/// 字体与写作辅助集中展示，避免与文件打开方式重复。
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
    let mut blocks = Vec::new();

    // 2. 全局字体与版式
    let mut typo_rows = Vec::new();
    let label_font = i18n.text("label_font_family");
    let desc_font = i18n.text("desc_font_family");
    if matches_query(query, &[&label_font, &desc_font, "font family 字体"]) {
        let input_host = div()
            .w(px(220.0))
            .max_w_full()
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
        typo_rows.push(settings_row(
            "settings-row-font-family",
            Some("icon/ui/type.svg"),
            label_font,
            Some(desc_font.into()),
            input_host.into_any_element(),
            theme,
        ));
    }

    let label_size = i18n.text("label_font_size");
    let desc_size = i18n.text("desc_font_size");
    if matches_query(query, &[&label_size, &desc_size, "font size 字号"]) {
        let current = prefs.editor_font_size;
        let presets = [(14u8, "14"), (16, "16"), (18, "18"), (22, "22")]
            .into_iter()
            .map(|(size, slug)| {
                let weak = cx.entity().downgrade();
                PresetPill {
                    label: format!("{size}").into(),
                    slug,
                    active: current == size,
                    on_select: Rc::new(move |_, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_preferences(|p| p.editor_font_size = size, cx);
                        });
                    }),
                }
            })
            .collect();
        let step_u8 = |event: &ClickEvent| {
            EDITOR_FONT_SIZE_STEP
                * if event.modifiers().shift {
                    COARSE_STEP_MULTIPLIER_U8
                } else {
                    1
                }
        };
        typo_rows.push(settings_row(
            "settings-row-font-size",
            Some("icon/ui/heading-1.svg"),
            label_size,
            Some(desc_size.into()),
            stepper_with_presets(
                StepperSpec {
                    id_prefix: "settings-font-size",
                    value_text: format!("{current} px").into(),
                    can_decrease: current > MIN_EDITOR_FONT_SIZE,
                    can_increase: current < MAX_EDITOR_FONT_SIZE,
                },
                presets,
                cx.listener(move |this, e: &ClickEvent, _, cx| {
                    let s = step_u8(e);
                    this.mutate_preferences(
                        |p| p.editor_font_size = p.editor_font_size.saturating_sub(s),
                        cx,
                    );
                }),
                cx.listener(move |this, e: &ClickEvent, _, cx| {
                    let s = step_u8(e);
                    this.mutate_preferences(
                        |p| p.editor_font_size = p.editor_font_size.saturating_add(s),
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
        let presets = [(140u16, "140"), (160, "160"), (180, "180"), (200, "200")]
            .into_iter()
            .map(|(pct, slug)| {
                let weak = cx.entity().downgrade();
                PresetPill {
                    label: format!("{pct}%").into(),
                    slug,
                    active: current == pct,
                    on_select: Rc::new(move |_, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.mutate_preferences(|p| p.editor_line_height_percent = pct, cx);
                        });
                    }),
                }
            })
            .collect();
        let step_lh = |event: &ClickEvent| {
            EDITOR_LINE_HEIGHT_STEP
                * if event.modifiers().shift {
                    COARSE_STEP_MULTIPLIER_U16
                } else {
                    1
                }
        };
        typo_rows.push(settings_row(
            "settings-row-line-height",
            Some("icon/ui/align-left.svg"),
            label_lh,
            Some(desc_lh.into()),
            stepper_with_presets(
                StepperSpec {
                    id_prefix: "settings-line-height",
                    value_text: format!("{current}%").into(),
                    can_decrease: current > MIN_EDITOR_LINE_HEIGHT_PERCENT,
                    can_increase: current < MAX_EDITOR_LINE_HEIGHT_PERCENT,
                },
                presets,
                cx.listener(move |this, e: &ClickEvent, _, cx| {
                    let s = step_lh(e);
                    this.mutate_preferences(
                        |p| {
                            p.editor_line_height_percent =
                                p.editor_line_height_percent.saturating_sub(s)
                        },
                        cx,
                    );
                }),
                cx.listener(move |this, e: &ClickEvent, _, cx| {
                    let s = step_lh(e);
                    this.mutate_preferences(
                        |p| {
                            p.editor_line_height_percent =
                                p.editor_line_height_percent.saturating_add(s)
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
    let label_unlimited = i18n.text("label_content_width_unlimited");
    if matches_query(
        query,
        &[
            &label_width,
            &desc_width,
            &label_unlimited,
            "width column unlimited full 宽度 栏宽 铺满",
        ],
    ) {
        let current = prefs.editor_content_width;
        let unlimited = prefs.editor_content_width_unlimited;
        let full_label = i18n.text("preset_full_width");
        let mut presets: Vec<PresetPill> = [
            (720u16, "720"),
            (960, "960"),
            (1200, "1200"),
            (1600, "1600"),
        ]
        .into_iter()
        .map(|(w, slug)| {
            let weak = cx.entity().downgrade();
            PresetPill {
                label: format!("{w}").into(),
                slug,
                active: !unlimited && current == w,
                on_select: Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_preferences(
                            |p| {
                                p.editor_content_width = w;
                                p.editor_content_width_unlimited = false;
                            },
                            cx,
                        );
                    });
                }),
            }
        })
        .collect();
        let weak_full = cx.entity().downgrade();
        presets.push(PresetPill {
            label: full_label.clone().into(),
            slug: "full",
            active: unlimited,
            on_select: Rc::new(move |_, cx| {
                let _ = weak_full.update(cx, |this, cx| {
                    this.mutate_preferences(|p| p.editor_content_width_unlimited = true, cx);
                });
            }),
        });
        let step_w = |event: &ClickEvent| {
            EDITOR_CONTENT_WIDTH_STEP
                * if event.modifiers().shift {
                    COARSE_STEP_MULTIPLIER_U16
                } else {
                    1
                }
        };
        typo_rows.push(settings_row(
            "settings-row-content-width",
            Some("icon/ui/expand.svg"),
            label_width,
            Some(desc_width.into()),
            stepper_with_presets(
                StepperSpec {
                    id_prefix: "settings-content-width",
                    value_text: if unlimited {
                        full_label.into()
                    } else {
                        format!("{current} px").into()
                    },
                    can_decrease: !unlimited && current > MIN_EDITOR_CONTENT_WIDTH,
                    can_increase: !unlimited && current < MAX_EDITOR_CONTENT_WIDTH,
                },
                presets,
                cx.listener(move |this, e: &ClickEvent, _, cx| {
                    let s = step_w(e);
                    this.mutate_preferences(
                        |p| {
                            p.editor_content_width_unlimited = false;
                            p.editor_content_width = p.editor_content_width.saturating_sub(s);
                        },
                        cx,
                    );
                }),
                cx.listener(move |this, e: &ClickEvent, _, cx| {
                    let s = step_w(e);
                    this.mutate_preferences(
                        |p| {
                            p.editor_content_width_unlimited = false;
                            p.editor_content_width = p.editor_content_width.saturating_add(s);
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
        blocks.push(settings_block(
            i18n.text("group_typography"),
            None,
            typo_rows,
            theme,
            visual_prefs,
        ));
    }

    // 3. 编辑辅助开关
    let mut aid_rows = Vec::new();
    let label_brackets = i18n.text("label_auto_pair_brackets");
    let desc_brackets = i18n.text("desc_auto_pair_brackets");
    if matches_query(
        query,
        &[&label_brackets, &desc_brackets, "pair brackets 括号"],
    ) {
        aid_rows.push(settings_switch_row(
            "settings-auto-pair-brackets",
            Some("icon/ui/code.svg"),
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
    if matches_query(
        query,
        &[&label_md_pair, &desc_md_pair, "pair markdown 标记"],
    ) {
        aid_rows.push(settings_switch_row(
            "settings-auto-pair-markdown",
            Some("icon/ui/sigma.svg"),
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
        aid_rows.push(settings_switch_row(
            "settings-code-folding",
            Some("icon/ui/list.svg"),
            label_fold,
            desc_fold,
            prefs.code_folding,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.code_folding = !p.code_folding, cx);
            }),
            theme,
        ));
    }

    let label_wrap = i18n.text("label_soft_wrap");
    let desc_wrap = i18n.text("desc_soft_wrap");
    if matches_query(
        query,
        &[
            &label_wrap,
            &desc_wrap,
            "soft wrap word wrap line wrap 自动换行 自动分行 自动折行 折行 换行",
        ],
    ) {
        aid_rows.push(settings_switch_row(
            "settings-soft-wrap",
            Some("icon/ui/align-left.svg"),
            label_wrap,
            desc_wrap,
            prefs.soft_wrap,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(|p| p.soft_wrap = !p.soft_wrap, cx);
            }),
            theme,
        ));
    }

    let label_fmt = i18n.text("label_format_on_save");
    let desc_fmt = i18n.text("desc_format_on_save");
    if matches_query(
        query,
        &[&label_fmt, &desc_fmt, "format save json jsonl 格式化 保存"],
    ) {
        aid_rows.push(settings_switch_row(
            "settings-format-on-save",
            Some("icon/ui/save.svg"),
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
        blocks.push(settings_block(
            i18n.text("group_writing_aids"),
            None,
            aid_rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}
