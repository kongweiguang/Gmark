// @author kongweiguang

//! The workspace sidebar's full-text search and cross-file replacement panel features renderers in the Paper & Ink / Zed minimalist style.
//!
//! Visual and interactive constraints:
//! - Top retains a minimal fold arrow + search for `TextInput` (retain the `wb-workspace-search-input` selector);
//! - The input rows can be replaced, and the Include/Exclude/`.gitignore` filtering areas can be collapsed by default and expanded as needed. This eliminates any visual noise associated with resident elements.
//! - Before replacing the existing write operations, it is necessary to display an inline confirmation message, indicating the exact number of matches, the number of files involved, as well as the number of files that were skipped due to being not saved or open at the time of the operation.
//! - Zero nude colors: All surfaces, text, borders, and highlights follow the `ThemeColors` /
//!   `WorkbenchThemeTokens` pattern. Every `svg()` is explicitly set to `.text_color(...)`.

use gmark_ui::{controls::ui_tooltip, text::text_input_host, theme::Theme};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::{current_i18n, is_chinese_strings};

use super::render_search_banners::render_replace_report_banner;
use super::render_search_results::render_search_results_body;
use super::search::WorkspaceSearchOptions;
use super::view::WorkspaceSidebarView;

const CHEVRON_RIGHT_ICON: &str = "icon/ui/chevron-right.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CASE_ICON: &str = "icon/ui/case-sensitive.svg";
const WORD_ICON: &str = "icon/ui/whole-word.svg";
const REGEX_ICON: &str = "icon/ui/regex.svg";
const SLIDERS_ICON: &str = "icon/ui/sliders.svg";
const REPLACE_ALL_ICON: &str = "icon/ui/list-checks.svg";

/// The render workspace sidebar includes full-text search and cross-file replacement panels.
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
        let replace_all_tip: SharedString = if zh {
            "全部替换（Enter）"
        } else {
            "Replace All (Enter)"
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
                    .w(px(26.0))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .rounded(px(5.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(transparent)
                    .tooltip(move |_window, cx| ui_tooltip(replace_all_tip.clone(), cx))
                    .when(can_replace, |btn| {
                        btn.cursor_pointer()
                            .hover(|s| s.bg(wb.control_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.request_replace_all(cx);
                            }))
                    })
                    .child(svg().path(REPLACE_ALL_ICON).size(px(14.0)).text_color(
                        if can_replace {
                            wb.text_primary
                        } else {
                            wb.text_tertiary
                        },
                    )),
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
    let transparent = wb.control_surface.opacity(0.0);
    let panel = &view.search_panel;
    let gitignore_on = panel.options.respect_gitignore;
    let gitignore_tip: SharedString = if gitignore_on {
        if zh {
            "已遵循 .gitignore（点击关闭）"
        } else {
            "Respecting .gitignore (click to disable)"
        }
    } else if zh {
        "未遵循 .gitignore（点击开启）"
    } else {
        "Ignoring .gitignore (click to enable)"
    }
    .into();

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
                .w_full()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .id("wb-search-exclude-input")
                        .debug_selector(|| "wb-search-exclude-input".to_owned())
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .child(text_input_host(&panel.exclude_input)),
                )
                .child(
                    div()
                        .id("wb-search-gitignore-toggle")
                        .debug_selector(|| "wb-search-gitignore-toggle".to_owned())
                        .h(px(26.0))
                        .px(px(6.0))
                        .flex_shrink_0()
                        .rounded(px(5.0))
                        .bg(if gitignore_on {
                            wb.selection
                        } else {
                            transparent
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(wb.control_hover))
                        .tooltip(move |_window, cx| ui_tooltip(gitignore_tip.clone(), cx))
                        .text_size(px((small_text_size - 0.5).clamp(10.5, 11.5)))
                        .text_color(if gitignore_on {
                            wb.text_primary
                        } else {
                            wb.text_tertiary
                        })
                        .child(".gitignore")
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
