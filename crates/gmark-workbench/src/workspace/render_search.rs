// @author kongweiguang

//! 工作区侧栏全文搜索与跨文件替换面板头部渲染器（Paper & Ink / Zed 极简克制风格）。
//!
//! 视觉与交互约束：
//! - 顶部保留极简折叠箭头 + 搜索 `TextInput`（保留 `wb-workspace-search-input` 选择器）；
//! - 替换输入行与 Include/Exclude/`.gitignore` 过滤区默认收起，按需展开，零常驻视觉噪音；
//! - 替换写盘前必须展示内联确认条（精确统计匹配数、文件数与跳过的未保存打开文件数）；
//! - 零裸色：所有表面、文字、边框与高亮统一走 `ThemeColors` / `WorkbenchThemeTokens`，
//!   每个 `svg()` 均显式设置 `.text_color(...)`。

use gmark_ui::{controls::ui_tooltip, text::text_input_host, theme::Theme};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::{current_i18n, is_chinese_strings};

use super::render_search_banners::{render_replace_confirm_bar, render_replace_report_banner};
use super::render_search_results::render_search_results_body;
use super::search::WorkspaceSearchOptions;
use super::view::WorkspaceSidebarView;

const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CASE_ICON: &str = "icon/ui/case-sensitive.svg";
const WORD_ICON: &str = "icon/ui/whole-word.svg";
const REGEX_ICON: &str = "icon/ui/regex.svg";
const SLIDERS_ICON: &str = "icon/ui/sliders.svg";
const CHECK_ICON: &str = "icon/ui/check.svg";

/// 渲染工作区侧栏全文搜索与跨文件替换面板。
pub(super) fn render_search_body(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    content_bg: Hsla,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let t = &theme.typography;
    let strings = current_i18n(cx);
    let zh = is_chinese_strings(&strings);
    let panel = &view.search_panel;
    let transparent = wb.control_surface.opacity(0.0);
    let shell_text_size = t.dialog_body_size.clamp(12.0, 13.5);
    let small_text_size = (shell_text_size - 1.5).clamp(11.0, 12.0);

    let replace_chevron = if panel.replace_expanded {
        CHEVRON_DOWN_ICON
    } else {
        CHEVRON_RIGHT_ICON
    };

    let replace_toggle_tip: SharedString = if panel.replace_expanded {
        if zh {
            "收起替换栏"
        } else {
            "Hide Replace"
        }
    } else if zh {
        "展开跨文件替换"
    } else {
        "Show Replace"
    }
    .into();

    let search_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            div()
                .id("wb-search-replace-toggle")
                .debug_selector(|| "wb-search-replace-toggle".to_owned())
                .w(px(20.0))
                .h(px(26.0))
                .flex_shrink_0()
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(transparent)
                .hover(|s| s.bg(wb.control_hover))
                .tooltip(move |_window, cx| ui_tooltip(replace_toggle_tip.clone(), cx))
                .child(
                    svg()
                        .path(replace_chevron)
                        .size(px(13.0))
                        .text_color(wb.text_secondary),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_replace_expanded_in_window(window, cx);
                })),
        )
        .child(
            div()
                .id("wb-workspace-search-input")
                .debug_selector(|| "wb-workspace-search-input".to_owned())
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .child(text_input_host(&panel.search_input)),
        );

    let can_replace = !panel.running
        && !panel.replace_running
        && !panel.outcome.groups.is_empty()
        && !panel.search_input.read(cx).text().is_empty();

    let replace_row = panel.replace_expanded.then(|| {
        let replace_all_label = if zh { "全部替换" } else { "Replace" };
        let replace_all_tip: SharedString = if zh {
            "替换全部命中文件（先预览确认）"
        } else {
            "Replace in all matched files (confirm first)"
        }
        .into();
        div()
            .id("wb-search-replace-row")
            .debug_selector(|| "wb-search-replace-row".to_owned())
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.0))
            .pl(px(24.0))
            .child(
                div()
                    .id("wb-workspace-replace-input")
                    .debug_selector(|| "wb-workspace-replace-input".to_owned())
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .child(text_input_host(&panel.replace_input)),
            )
            .child(
                div()
                    .id("wb-search-replace-all")
                    .debug_selector(|| "wb-search-replace-all".to_owned())
                    .h(px(26.0))
                    .px(px(8.0))
                    .flex_shrink_0()
                    .rounded(px(5.0))
                    .border(px(1.0))
                    .border_color(if can_replace {
                        wb.border_subtle
                    } else {
                        transparent
                    })
                    .bg(if can_replace {
                        wb.control_surface
                    } else {
                        transparent
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(small_text_size))
                    .text_color(if can_replace {
                        wb.text_primary
                    } else {
                        wb.text_tertiary
                    })
                    .tooltip(move |_window, cx| ui_tooltip(replace_all_tip.clone(), cx))
                    .when(can_replace, |btn| {
                        btn.cursor_pointer()
                            .hover(|s| s.bg(wb.control_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_replace_all(cx);
                            }))
                    })
                    .child(
                        svg()
                            .path(CHECK_ICON)
                            .size(px(12.0))
                            .text_color(if can_replace {
                                wb.text_primary
                            } else {
                                wb.text_tertiary
                            }),
                    )
                    .child(replace_all_label),
            )
    });

    let filters_active = panel.filters_expanded
        || !panel.options.include_glob.trim().is_empty()
        || !panel.options.exclude_glob.trim().is_empty()
        || !panel.options.respect_gitignore;
    let filters_tip: SharedString = if zh {
        "文件路径与 .gitignore 过滤"
    } else {
        "Files & .gitignore Filters"
    }
    .into();

    let options_row = div()
        .w_full()
        .pl(px(24.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(3.0))
                .child(render_option_button(
                    "wb-search-case",
                    CASE_ICON,
                    if zh { "区分大小写" } else { "Match Case" },
                    panel.options.case_sensitive,
                    theme,
                    |o| o.case_sensitive = !o.case_sensitive,
                    cx,
                ))
                .child(render_option_button(
                    "wb-search-word",
                    WORD_ICON,
                    if zh {
                        "全词匹配"
                    } else {
                        "Match Whole Word"
                    },
                    panel.options.whole_word,
                    theme,
                    |o| o.whole_word = !o.whole_word,
                    cx,
                ))
                .child(render_option_button(
                    "wb-search-regex",
                    REGEX_ICON,
                    if zh {
                        "使用正则表达式"
                    } else {
                        "Use Regular Expression"
                    },
                    panel.options.regex,
                    theme,
                    |o| o.regex = !o.regex,
                    cx,
                )),
        )
        .child(
            div()
                .id("wb-search-filters-toggle")
                .debug_selector(|| "wb-search-filters-toggle".to_owned())
                .w(px(26.0))
                .h(px(24.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .bg(if filters_active {
                    wb.selection
                } else {
                    transparent
                })
                .hover(|s| s.bg(wb.control_hover))
                .tooltip(move |_window, cx| ui_tooltip(filters_tip.clone(), cx))
                .child(
                    svg()
                        .path(SLIDERS_ICON)
                        .size(px(13.0))
                        .text_color(if filters_active {
                            wb.text_primary
                        } else {
                            wb.text_secondary
                        }),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_filters_expanded_in_window(window, cx);
                })),
        );

    let filters_row = panel
        .filters_expanded
        .then(|| render_filters_section(view, theme, small_text_size, zh, cx));

    let confirm_bar = panel
        .pending_replace
        .as_ref()
        .map(|plan| render_replace_confirm_bar(plan, theme, small_text_size, zh, cx));

    let report_banner = panel
        .last_replace_report
        .as_ref()
        .map(|report| render_replace_report_banner(view, report, theme, small_text_size, zh, cx));

    let summary_bar =
        (!panel.running && panel.error.is_none() && !panel.outcome.matches.is_empty()).then(|| {
            let summary = format_search_summary(
                panel.outcome.total_matches,
                panel.outcome.groups.len(),
                panel.outcome.truncated,
                zh,
            );
            div()
                .id("wb-search-summary")
                .debug_selector(|| "wb-search-summary".to_owned())
                .w_full()
                .px(px(4.0))
                .text_size(px(small_text_size))
                .text_color(wb.text_tertiary)
                .truncate()
                .child(summary)
        });

    let results_view =
        render_search_results_body(view, theme, shell_text_size, small_text_size, cx);

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .bg(content_bg)
        .p(px(8.0))
        .gap(px(6.0))
        .child(search_row)
        .when_some(replace_row, |this, row| this.child(row))
        .child(options_row)
        .when_some(filters_row, |this, row| this.child(row))
        .when_some(confirm_bar, |this, bar| this.child(bar))
        .when_some(report_banner, |this, banner| this.child(banner))
        .when_some(summary_bar, |this, bar| this.child(bar))
        .child(
            div()
                .id("wb-workspace-search-results")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .child(results_view),
        )
        .into_any_element()
}

fn render_option_button(
    id: &'static str,
    icon: &'static str,
    tooltip: &'static str,
    active: bool,
    theme: &Theme,
    mutate: fn(&mut WorkspaceSearchOptions),
    cx: &Context<WorkspaceSidebarView>,
) -> impl IntoElement {
    let wb = &theme.colors.workbench;
    let transparent = wb.control_surface.opacity(0.0);
    let tip = SharedString::from(tooltip);
    let color = if active {
        wb.text_primary
    } else {
        wb.text_secondary
    };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w(px(26.0))
        .h(px(24.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(if active { wb.selection } else { transparent })
        .hover(|s| s.bg(wb.control_hover))
        .tooltip(move |_window, cx| ui_tooltip(tip.clone(), cx))
        .child(svg().path(icon).size(px(14.0)).text_color(color))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_search_option(mutate, cx);
        }))
}

fn render_filters_section(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    small_text_size: f32,
    zh: bool,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let panel = &view.search_panel;
    let gitignore_on = panel.options.respect_gitignore;
    let gitignore_label = if zh {
        "遵循 .gitignore"
    } else {
        "Use .gitignore"
    };

    div()
        .id("wb-search-filters-row")
        .debug_selector(|| "wb-search-filters-row".to_owned())
        .w_full()
        .pl(px(24.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .id("wb-search-include-input")
                .debug_selector(|| "wb-search-include-input".to_owned())
                .w_full()
                .flex()
                .items_center()
                .child(text_input_host(&panel.include_input)),
        )
        .child(
            div()
                .id("wb-search-exclude-input")
                .debug_selector(|| "wb-search-exclude-input".to_owned())
                .w_full()
                .flex()
                .items_center()
                .child(text_input_host(&panel.exclude_input)),
        )
        .child(
            div().w_full().flex().items_center().child(
                div()
                    .id("wb-search-gitignore-toggle")
                    .debug_selector(|| "wb-search-gitignore-toggle".to_owned())
                    .h(px(22.0))
                    .px(px(8.0))
                    .rounded(px(999.0))
                    .border(px(1.0))
                    .border_color(if gitignore_on {
                        wb.accent
                    } else {
                        wb.border_subtle
                    })
                    .bg(if gitignore_on {
                        wb.accent_soft
                    } else {
                        wb.control_surface
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(wb.control_hover))
                    .text_size(px(small_text_size))
                    .text_color(if gitignore_on {
                        wb.text_primary
                    } else {
                        wb.text_secondary
                    })
                    .when(gitignore_on, |pill| {
                        pill.child(svg().path(CHECK_ICON).size(px(11.0)).text_color(wb.accent))
                    })
                    .child(gitignore_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_search_option(
                            |o| o.respect_gitignore = !o.respect_gitignore,
                            cx,
                        );
                    })),
            ),
        )
        .into_any_element()
}

fn format_search_summary(matches: usize, files: usize, truncated: bool, zh: bool) -> String {
    if zh {
        if truncated {
            format!("{files} 个文件中共 {matches}+ 处结果（已截断）")
        } else {
            format!("{files} 个文件中共 {matches} 处结果")
        }
    } else {
        let res_word = if matches == 1 && !truncated {
            "result"
        } else {
            "results"
        };
        let file_word = if files == 1 { "file" } else { "files" };
        if truncated {
            format!("{matches}+ {res_word} in {files} {file_word} (truncated)")
        } else {
            format!("{matches} {res_word} in {files} {file_word}")
        }
    }
}
