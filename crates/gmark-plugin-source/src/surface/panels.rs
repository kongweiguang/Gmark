// @author kongweiguang

//! Floating Find/Replace bar, Go-To-Line/Byte bar, external-conflict banner, and encoding banner
//! for `SourceSurfaceView`.

use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_plugin_sdk::{DocumentCommand, NoticeLevel};
use gpui::{AnyElement, Context, SharedString, Styled, div, prelude::*, px, relative, svg};

use crate::i18n;
use crate::window::text_encoding_label;

use super::commands::{OVERWRITE_DISK_COMMAND, RELOAD_FROM_DISK_COMMAND};
use super::SourceSurfaceView;

const FIND_CASE_ICON: &str = "icon/ui/case-sensitive.svg";
const FIND_WORD_ICON: &str = "icon/ui/whole-word.svg";
const FIND_REGEX_ICON: &str = "icon/ui/regex.svg";
const CHEVRON_UP_ICON: &str = "icon/ui/chevron-up.svg";
const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
const CLOSE_ICON: &str = "icon/ui/close.svg";

impl SourceSurfaceView {
    pub(super) fn render_top_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        if self.encoding_read_only_locked {
            let label = text_encoding_label(&self.encoding());
            return Some(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .bg(wb.elevated_surface)
                    .border_b(px(1.0))
                    .border_color(wb.warning)
                    .text_size(px(12.0))
                    .text_color(wb.text_primary)
                    .child(i18n::read_only_encoding_banner(cx, &label))
                    .child(
                        div()
                            .id("source-convert-utf8-btn")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .bg(wb.accent)
                            .hover(|s| s.bg(wb.accent_hover))
                            .text_color(wb.text_inverse)
                            .cursor_pointer()
                            .child(i18n::convert_to_utf8_button(cx))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Err(error) = this.unlock_encoding_convert_to_utf8(cx) {
                                    let message =
                                        i18n::convert_utf8_failed_message(cx, &error.to_string());
                                    this.error = Some(message.clone());
                                    this.emit_notice_deferred(
                                        NoticeLevel::Error,
                                        message,
                                        window,
                                        cx,
                                    );
                                    cx.notify();
                                }
                            })),
                    )
                    .into_any_element(),
            );
        }
        if self.has_external_conflict {
            return Some(
                div()
                    .id("source-external-conflict-banner")
                    .w_full()
                    .px(px(12.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .bg(wb.elevated_surface)
                    .border_b(px(1.0))
                    .border_color(wb.warning)
                    .text_size(px(12.0))
                    .text_color(wb.text_primary)
                    .child(i18n::external_conflict_banner(cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("source-conflict-reload-btn")
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .bg(wb.accent)
                                    .hover(|s| s.bg(wb.accent_hover))
                                    .text_color(wb.text_inverse)
                                    .cursor_pointer()
                                    .child(i18n::reload_from_disk_button(cx))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let _ = this.dispatch_document_command(
                                            DocumentCommand::Custom(
                                                RELOAD_FROM_DISK_COMMAND.to_owned(),
                                            ),
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                div()
                                    .id("source-conflict-overwrite-btn")
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .bg(wb.control_surface)
                                    .hover(|s| s.bg(wb.control_hover))
                                    .text_color(wb.text_primary)
                                    .cursor_pointer()
                                    .child(i18n::overwrite_disk_button(cx))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let _ = this.dispatch_document_command(
                                            DocumentCommand::Custom(
                                                OVERWRITE_DISK_COMMAND.to_owned(),
                                            ),
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }
        if let Some(error) = &self.error {
            return Some(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(5.0))
                    .bg(wb.elevated_surface)
                    .border_b(px(1.0))
                    .border_color(wb.danger)
                    .text_size(px(12.0))
                    .text_color(wb.danger)
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        if self.is_paged() {
            return Some(
                div()
                    .id("source-paged-mode-banner")
                    .debug_selector(|| "source-paged-mode-banner".to_owned())
                    .w_full()
                    .px(px(12.0))
                    .py(px(5.0))
                    .bg(wb.elevated_surface)
                    .border_b(px(1.0))
                    .border_color(wb.border_subtle)
                    .text_size(px(12.0))
                    .text_color(wb.text_secondary)
                    .child(i18n::paged_mode_banner(cx))
                    .into_any_element(),
            );
        }
        None
    }

    pub(super) fn render_find_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.search_visible {
            return None;
        }
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let visual_prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let panel_mat = wb.material(SurfaceKind::Elevated, visual_prefs);
        let query_empty = self.search_input.read(cx).text().is_empty();

        let count_text: SharedString = if let Some(err) = &self.search_error {
            err.clone()
        } else if self.search_running {
            i18n::searching_label(cx)
        } else if query_empty {
            SharedString::from("")
        } else if self.search_results.is_empty() {
            i18n::no_results_label(cx)
        } else {
            format!(
                "{} / {}",
                self.search_selected + 1,
                self.search_results.len()
            )
            .into()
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
                .hover(|s| s.bg(wb.control_hover))
                .cursor_pointer()
                .child(svg().path(path).size(px(14.0)).text_color(if active {
                    wb.text_primary
                } else {
                    wb.icon
                }))
        };

        let mut panel =
            div()
                .id("source-find-panel")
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
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(text_input_host(&self.search_input)),
                        )
                        .children((!count_text.is_empty()).then(|| {
                            div()
                                .min_w(px(48.0))
                                .max_w(px(88.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(11.0))
                                .text_color(wb.text_tertiary)
                                .child(count_text)
                        }))
                        .child(
                            icon_btn(
                                "source-find-case",
                                FIND_CASE_ICON,
                                self.search_options.case_sensitive,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_search_option(
                                    |opts| opts.case_sensitive = !opts.case_sensitive,
                                    cx,
                                );
                            })),
                        )
                        .child(
                            icon_btn(
                                "source-find-word",
                                FIND_WORD_ICON,
                                self.search_options.whole_word,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_search_option(
                                    |opts| opts.whole_word = !opts.whole_word,
                                    cx,
                                );
                            })),
                        )
                        .child(
                            icon_btn(
                                "source-find-regex",
                                FIND_REGEX_ICON,
                                self.search_options.regex,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_search_option(|opts| opts.regex = !opts.regex, cx);
                            })),
                        )
                        .child(
                            icon_btn("source-find-prev", CHEVRON_UP_ICON, false)
                                .on_click(cx.listener(|this, _, _, cx| this.find_previous(cx))),
                        )
                        .child(
                            icon_btn("source-find-next", CHEVRON_DOWN_ICON, false)
                                .on_click(cx.listener(|this, _, _, cx| this.find_next(cx))),
                        )
                        .child(icon_btn("source-find-close", CLOSE_ICON, false).on_click(
                            cx.listener(|this, _, window, cx| this.close_find(window, cx)),
                        )),
                );

        if self.replace_visible && !self.is_read_only() {
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(text_input_host(&self.replace_input)),
                    )
                    .child(
                        div()
                            .id("source-replace-one")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .bg(wb.control_surface)
                            .hover(|s| s.bg(wb.control_hover))
                            .text_size(px(12.0))
                            .text_color(wb.text_primary)
                            .cursor_pointer()
                            .child(i18n::replace_button(cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.replace_current(cx);
                            })),
                    )
                    .child(
                        div()
                            .id("source-replace-all")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .bg(wb.control_surface)
                            .hover(|s| s.bg(wb.control_hover))
                            .text_size(px(12.0))
                            .text_color(wb.text_primary)
                            .cursor_pointer()
                            .child(i18n::replace_all_button(cx))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.replace_all(cx);
                            })),
                    ),
            );
        }

        Some(panel.into_any_element())
    }

    pub(super) fn render_go_to_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.go_to_visible {
            return None;
        }
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let visual_prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let panel_mat = wb.material(SurfaceKind::Elevated, visual_prefs);

        Some(
            div()
                .id("source-goto-panel")
                .absolute()
                .top(px(8.0))
                .right(px(12.0))
                .w(px(340.0))
                .max_w(relative(0.9))
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .occlude()
                .bg(panel_mat.background)
                .border(px(1.0))
                .border_color(panel_mat.border)
                .rounded(px(7.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("source-goto-mode")
                                .px(px(6.0))
                                .py(px(3.0))
                                .rounded(px(4.0))
                                .bg(wb.control_surface)
                                .hover(|s| s.bg(wb.control_hover))
                                .text_size(px(11.0))
                                .text_color(wb.text_secondary)
                                .cursor_pointer()
                                .child(i18n::go_to_mode_label(cx, self.go_to_is_byte))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.go_to_is_byte = !this.go_to_is_byte;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(text_input_host(&self.go_to_input)),
                        )
                        .child(
                            div()
                                .id("source-goto-close")
                                .size(px(24.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .hover(|s| s.bg(wb.control_hover))
                                .cursor_pointer()
                                .child(svg().path(CLOSE_ICON).size(px(14.0)).text_color(wb.icon))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_go_to_line(window, cx);
                                })),
                        ),
                )
                .children(self.go_to_error.as_ref().map(|err| {
                    div()
                        .id("source-goto-error")
                        .px(px(4.0))
                        .text_size(px(11.0))
                        .text_color(wb.danger)
                        .child(err.clone())
                }))
                .into_any_element(),
        )
    }
}
