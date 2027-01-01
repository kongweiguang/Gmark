// @author kongweiguang

//! Markdown floating search and replace bar UI renderer.
//!
//! Restrictions:
//! - Both the query box and the replacement box use `gmark_ui::text::TextInput` + `text_input_host` (with zero `Entity<Block>` used for encapsulation);
//! - All panels and input surfaces have been processed using `WorkbenchThemeTokens::material(...)` technology. There are no visible defects in the materials used.
//! - All `svg()` explicitly invoke `.text_color(...)`.

use std::rc::Rc;

use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{AnyElement, App, SharedString, Styled, Window, div, prelude::*, px, relative, svg};

use super::MarkdownFindState;

const FIND_CASE_ICON: &str = "icon/ui/case-sensitive.svg";
const FIND_WORD_ICON: &str = "icon/ui/whole-word.svg";
const FIND_REGEX_ICON: &str = "icon/ui/regex.svg";
const CHEVRON_UP_ICON: &str = "icon/ui/chevron-up.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CLOSE_ICON: &str = "icon/ui/close.svg";

/// The signature for the shared callback function that is triggered by the Find and Replace button.
pub type FindBarCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// The action callback table for the Find and Replace button allows for decoupling the render layer from specific view entities.
pub struct FindReplaceBarCallbacks {
    pub on_toggle_case: FindBarCallback,
    pub on_toggle_word: FindBarCallback,
    pub on_toggle_regex: FindBarCallback,
    pub on_find_prev: FindBarCallback,
    pub on_find_next: FindBarCallback,
    pub on_replace_one: FindBarCallback,
    pub on_replace_all: FindBarCallback,
    pub on_close: FindBarCallback,
}

/// Render the floating search and replace bar; return `None` when not enabled.
#[must_use]
pub fn render_find_replace_bar(
    state: &MarkdownFindState,
    read_only: bool,
    callbacks: FindReplaceBarCallbacks,
    cx: &App,
) -> Option<AnyElement> {
    if !state.visible {
        return None;
    }

    let theme = cx.global::<ThemeManager>().current_arc();
    let wb = &theme.colors.workbench;
    let ui = crate::i18n::markdown_strings(cx);
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let panel_mat = wb.material(SurfaceKind::Elevated, visual_prefs);
    let input_mat = wb.material(SurfaceKind::Solid, visual_prefs);

    let query_empty = state.query(cx).is_empty();
    let count_text: Option<SharedString> = if let Some(err) = &state.error {
        Some(err.clone())
    } else if query_empty {
        None
    } else if state.matches.is_empty() {
        Some(SharedString::from(ui.find_no_results))
    } else {
        Some(format!("{} / {}", state.active_index + 1, state.matches.len()).into())
    };

    let icon_btn = |id: &'static str, path: &'static str, active: bool| {
        div()
            .id(id)
            .size(px(26.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .border(px(1.0))
            .border_color(if active {
                wb.accent
            } else {
                panel_mat.background
            })
            .bg(if active {
                wb.accent_soft
            } else {
                panel_mat.background
            })
            .hover(|style| style.bg(wb.control_hover))
            .cursor_pointer()
            .child(svg().path(path).size(px(14.0)).text_color(if active {
                wb.text_primary
            } else {
                wb.icon
            }))
    };

    let on_toggle_case = callbacks.on_toggle_case;
    let on_toggle_word = callbacks.on_toggle_word;
    let on_toggle_regex = callbacks.on_toggle_regex;
    let on_find_prev = callbacks.on_find_prev;
    let on_find_next = callbacks.on_find_next;
    let on_close = callbacks.on_close;

    let mut panel = div()
        .id("markdown-find-panel")
        .debug_selector(|| "markdown-find-panel".to_owned())
        .absolute()
        .top(px(8.0))
        .right(px(12.0))
        .w(px(520.0))
        .max_w(relative(0.94))
        .p(px(6.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .occlude()
        .bg(panel_mat.background)
        .border(px(1.0))
        .border_color(panel_mat.border)
        .rounded(px(7.0))
        .shadow_md()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    // `TextInput` has already been painted with a unified border and background. Only the flex placeholder remains on the outer layer to avoid double borders.
                    div()
                        .id("markdown-find-input-shell")
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .child(text_input_host(&state.query_input)),
                )
                .when_some(count_text, |row, count_label| {
                    row.child(
                        div()
                            .id("markdown-find-match-count")
                            .w(px(76.0))
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(11.0))
                            .text_color(if state.error.is_some() {
                                wb.danger
                            } else {
                                wb.text_tertiary
                            })
                            .child(count_label),
                    )
                })
                .child(
                    icon_btn(
                        "markdown-find-case",
                        FIND_CASE_ICON,
                        state.options.case_sensitive,
                    )
                    .on_click(move |_, window, cx| on_toggle_case(window, cx)),
                )
                .child(
                    icon_btn(
                        "markdown-find-word",
                        FIND_WORD_ICON,
                        state.options.whole_word,
                    )
                    .on_click(move |_, window, cx| on_toggle_word(window, cx)),
                )
                .child(
                    icon_btn("markdown-find-regex", FIND_REGEX_ICON, state.options.regex)
                        .on_click(move |_, window, cx| on_toggle_regex(window, cx)),
                )
                .child(
                    icon_btn("markdown-find-prev", CHEVRON_UP_ICON, false)
                        .on_click(move |_, window, cx| on_find_prev(window, cx)),
                )
                .child(
                    icon_btn("markdown-find-next", CHEVRON_DOWN_ICON, false)
                        .on_click(move |_, window, cx| on_find_next(window, cx)),
                )
                .child(
                    icon_btn("markdown-find-close", CLOSE_ICON, false)
                        .on_click(move |_, window, cx| on_close(window, cx)),
                ),
        );

    if state.replace_visible {
        let on_replace_one = callbacks.on_replace_one;
        let on_replace_all = callbacks.on_replace_all;
        let replace_one_label = SharedString::from(ui.replace_one);
        let replace_all_label = SharedString::from(ui.replace_all);
        let action_btn = |id: &'static str, label: SharedString| {
            let mut btn = div()
                .id(id)
                .h(px(26.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .border(px(1.0))
                .border_color(panel_mat.border)
                .bg(input_mat.background)
                .text_size(px(11.0))
                .text_color(if read_only {
                    wb.text_tertiary
                } else {
                    wb.text_primary
                })
                .child(label);
            if !read_only {
                btn = btn
                    .hover(|style| style.bg(wb.control_hover))
                    .cursor_pointer();
            }
            btn
        };
        panel = panel.child(
            div()
                .id("markdown-replace-row")
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .id("markdown-replace-input-shell")
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .child(text_input_host(&state.replace_input)),
                )
                .child(
                    action_btn("markdown-replace-one", replace_one_label).on_click(
                        move |_, window, cx| {
                            if !read_only {
                                on_replace_one(window, cx);
                            }
                        },
                    ),
                )
                .child(
                    action_btn("markdown-replace-all", replace_all_label).on_click(
                        move |_, window, cx| {
                            if !read_only {
                                on_replace_all(window, cx);
                            }
                        },
                    ),
                ),
        );
    }

    Some(panel.into_any_element())
}
