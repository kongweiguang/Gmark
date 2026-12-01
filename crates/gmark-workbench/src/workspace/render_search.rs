// @author kongweiguang

//! 工作区侧栏全文搜索标签页渲染器（基于 `gmark-ui::text::TextInput`）。

use gmark_ui::{text::text_input_host, theme::Theme};
use gpui::*;

use crate::i18n::current_i18n;

use super::search::WorkspaceSearchOptions;
use super::view::WorkspaceSidebarView;

const SEARCH_TAB_ICON: &str = "icon/ui/search.svg";
const REFRESH_ICON: &str = "icon/ui/refresh.svg";
const CASE_ICON: &str = "icon/ui/case-sensitive.svg";
const WORD_ICON: &str = "icon/ui/whole-word.svg";
const REGEX_ICON: &str = "icon/ui/regex.svg";
const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";

/// 渲染工作区侧栏全文搜索面板。
pub(super) fn render_search_body(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    content_bg: Hsla,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let t = &theme.typography;
    let strings = current_i18n(cx);
    let transparent = wb.control_surface.opacity(0.0);

    let opt_btn = |id: &'static str,
                   icon: &'static str,
                   active: bool,
                   mutate: fn(&mut WorkspaceSearchOptions)| {
        let color = if active {
            wb.text_primary
        } else {
            wb.text_secondary
        };
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .w(px(28.0))
            .h(px(24.0))
            .rounded(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(if active { wb.selection } else { transparent })
            .hover(|s| s.bg(wb.control_hover))
            .child(svg().path(icon).size(px(14.0)).text_color(color))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_search_option(mutate, cx);
            }))
    };

    let results_view: AnyElement = if view.search_running {
        render_search_status(
            "wb-search-running",
            REFRESH_ICON,
            &strings.workspace_search_running,
            wb.accent,
            t.text_size * 0.88,
        )
    } else if let Some(error) = view.search_error.as_ref() {
        render_search_status(
            "wb-search-error",
            WARNING_ICON,
            error,
            wb.danger,
            t.text_size * 0.88,
        )
    } else if view.search_results.is_empty() {
        let msg = if view.search_input.read(cx).text().is_empty() {
            strings.workspace_search_prompt.as_str()
        } else {
            strings.workspace_search_no_results.as_str()
        };
        render_search_status(
            "wb-search-empty",
            SEARCH_TAB_ICON,
            msg,
            wb.text_tertiary,
            t.text_size * 0.88,
        )
    } else {
        let mut list = div().w_full().flex().flex_col().gap(px(4.0));
        for (idx, item) in view.search_results.iter().enumerate() {
            let matched = item.clone();
            list = list.child(
                div()
                    .id(("wb-search-hit", idx))
                    .w_full()
                    .px(px(6.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(wb.control_hover))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(4.0))
                            .text_size(px(t.text_size * 0.78))
                            .text_color(wb.text_secondary)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .child(item.relative_path.clone()),
                            )
                            .child(format!(":{}:{}", item.line, item.column)),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(t.text_size * 0.85))
                            .text_color(wb.text_primary)
                            .child(item.preview.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_search_match(&matched, window, cx);
                    })),
            );
        }
        list.into_any_element()
    };

    div()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .flex()
        .flex_col()
        .bg(content_bg)
        .p(px(8.0))
        .gap(px(8.0))
        .child(
            div()
                .id("wb-workspace-search-input")
                .debug_selector(|| "wb-workspace-search-input".to_owned())
                .min_h(px(32.0))
                .w_full()
                .px(px(8.0))
                .rounded(px(8.0))
                .border(px(1.0))
                .border_color(wb.border_subtle)
                .bg(wb.input_surface)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    svg()
                        .path(SEARCH_TAB_ICON)
                        .size(px(14.0))
                        .flex_shrink_0()
                        .text_color(wb.text_secondary),
                )
                .child(text_input_host(&view.search_input)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(opt_btn(
                    "wb-search-case",
                    CASE_ICON,
                    view.search_options.case_sensitive,
                    |o| o.case_sensitive = !o.case_sensitive,
                ))
                .child(opt_btn(
                    "wb-search-word",
                    WORD_ICON,
                    view.search_options.whole_word,
                    |o| o.whole_word = !o.whole_word,
                ))
                .child(opt_btn(
                    "wb-search-wildcard",
                    REGEX_ICON,
                    view.search_options.wildcard,
                    |o| o.wildcard = !o.wildcard,
                )),
        )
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

fn render_search_status(
    id: &'static str,
    icon: &'static str,
    message: &str,
    color: Hsla,
    font_size: f32,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .py(px(12.0))
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(font_size))
        .text_color(color)
        .child(
            svg()
                .path(icon)
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(color),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .child(message.to_owned()),
        )
        .into_any_element()
}
