// @author kongweiguang

//! 4. 编辑器与默认模式（Editor & Default Modes）分区：
//!    - 各文件类型默认打开模式总览（与 Markdown / 结构化数据 / 媒体与大文件页双向同步 `default_view_modes`）；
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
    PresetPill, StepperSpec, four_mode_selector, settings_block, settings_row, settings_switch_row,
    stepper_with_presets, svg_mode_selector,
};

const COARSE_STEP_MULTIPLIER_U8: u8 = 5;
const COARSE_STEP_MULTIPLIER_U16: u16 = 5;

/// 渲染「编辑器与默认模式」设置分区。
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

    // 1. 各文件类型默认打开模式总览（双向实时同步 AppPreferences.default_view_modes）
    let mode_rows = render_default_modes_overview_rows(view, query, theme, visual_prefs, i18n, cx);
    if !mode_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_default_modes_overview"),
            None,
            mode_rows,
            theme,
            visual_prefs,
        ));
    }

    // 2. 全局字体与版式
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
    let desc_unlimited = i18n.text("desc_content_width_unlimited");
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
        typo_rows.push(settings_switch_row(
            "settings-content-width-unlimited",
            Some("icon/ui/expand.svg"),
            label_unlimited,
            desc_unlimited,
            unlimited,
            cx.listener(|this, _, _window, cx| {
                this.mutate_preferences(
                    |p| p.editor_content_width_unlimited = !p.editor_content_width_unlimited,
                    cx,
                );
            }),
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

    let label_fmt = i18n.text("label_format_on_save");
    let desc_fmt = i18n.text("desc_format_on_save");
    if matches_query(query, &[&label_fmt, &desc_fmt, "format save 格式化"]) {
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

fn render_default_modes_overview_rows(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let modes = &view.preferences.default_view_modes;
    let mut rows = Vec::new();
    let overview_hit = matches_query(
        query,
        &[
            &i18n.text("group_default_modes_overview"),
            "default view mode open live source split preview 默认打开模式 视图模式",
        ],
    );

    let four_mode_entries: [(&str, &str, &str, &str, &str, &'static str, &'static str); 4] = [
        (
            "markdown",
            "settings-overview-row-mode-markdown",
            "settings-overview-mode-markdown",
            "label_default_mode_markdown",
            "desc_default_mode_markdown",
            "icon/workspace/markdown.svg",
            "markdown md",
        ),
        (
            "json",
            "settings-overview-row-mode-json",
            "settings-overview-mode-json",
            "label_default_mode_json",
            "desc_default_mode_json",
            "icon/ui/code.svg",
            "json",
        ),
        (
            "jsonl",
            "settings-overview-row-mode-jsonl",
            "settings-overview-mode-jsonl",
            "label_default_mode_jsonl",
            "desc_default_mode_jsonl",
            "icon/ui/list.svg",
            "jsonl ndjson",
        ),
        (
            "csv_tsv",
            "settings-overview-row-mode-csv",
            "settings-overview-mode-csv",
            "label_default_mode_csv_tsv",
            "desc_default_mode_csv_tsv",
            "icon/ui/table.svg",
            "csv tsv table",
        ),
    ];

    for (fmt, row_id, prefix, label_key, desc_key, icon, kw) in four_mode_entries {
        let label = i18n.text(label_key);
        let desc = i18n.text(desc_key);
        if overview_hit || matches_query(query, &[&label, &desc, kw]) {
            let current = match fmt {
                "markdown" => modes.markdown.as_str(),
                "json" => modes.json.as_str(),
                "jsonl" => modes.jsonl.as_str(),
                _ => modes.csv_tsv.as_str(),
            };
            let weak = cx.entity().downgrade();
            let control = four_mode_selector(
                prefix,
                current,
                Rc::new(move |next, _window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.set_format_default_mode(fmt, next, cx);
                    });
                }),
                theme,
                visual_prefs,
                i18n,
            );
            rows.push(settings_row(
                row_id,
                Some(icon),
                label,
                Some(desc.into()),
                control,
                theme,
            ));
        }
    }

    let svg_label = i18n.text("label_default_mode_svg");
    let svg_desc = i18n.text("desc_default_mode_svg");
    if overview_hit || matches_query(query, &[&svg_label, &svg_desc, "svg vector 矢量"]) {
        let weak = cx.entity().downgrade();
        let control = svg_mode_selector(
            "settings-overview-mode-svg",
            &modes.svg,
            Rc::new(move |next, _window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.set_format_default_mode("svg", next, cx);
                });
            }),
            theme,
            visual_prefs,
            i18n,
        );
        rows.push(settings_row(
            "settings-overview-row-mode-svg",
            Some("icon/ui/image.svg"),
            svg_label,
            Some(svg_desc.into()),
            control,
            theme,
        ));
    }

    rows
}
