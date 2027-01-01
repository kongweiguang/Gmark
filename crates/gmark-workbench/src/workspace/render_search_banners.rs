// @author kongweiguang

//! The workspace sidebar provides a centered confirmation window for cross-file replacement, along with a minimalistic inline result prompt renderer.
//!
//! Visual and interactive constraints (alignment with VS Code/Zed, as well as native deletion confirmation dialogs for GMark):
//! - Before replacement, confirm to use the `gmark-ui` standard for centered placement, and
//!   `Dialog` (with `deferred` excluded from the 256px sidebar clipping layer). This prevents heavy
//!   cards from being placed in narrow sidebars and squeezing out search results. Support for `Enter`
//!   confirmation, `Esc` mask-based cancellation, and cancellation by clicking.
//! - After the replacement is completed, a simple alert will appear indicating that the operation was successful. Additionally, a detailed left-hand menu will be displayed only in cases where any dirty files or errors were encountered during the process.

use gmark_ui::{
    controls::{
        Button, ButtonVariant, Dialog, DialogFooter, DialogHeader, modal_overlay, ui_tooltip,
    },
    theme::Theme,
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::current_i18n;

use super::paths::relative_display;
use super::replace::{WorkspaceReplaceFileError, WorkspaceReplacePlan, WorkspaceReplaceReport};
use super::view::WorkspaceSidebarView;

const CHECK_ICON: &str = "icon/ui/check.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";
const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";
const CLOSE_ICON: &str = "icon/ui/close.svg";

const DIALOG_SNIPPET_MAX_CHARS: usize = 26;

/// Confirm centering the entire window before rendering across files `Dialog` (reusing the GMark standard pop-up system, with zero sidebar layout jitter).
pub(super) fn render_replace_confirm_dialog_layer(
    view: &WorkspaceSidebarView,
    theme: &Theme,
    window: &Window,
    cx: &Context<WorkspaceSidebarView>,
) -> Option<AnyElement> {
    let plan = view.search_panel.pending_replace.as_ref()?;
    let viewport = window.viewport_size();
    let strings = current_i18n(cx);
    let zh = crate::i18n::is_chinese_strings(&strings);
    let wb = &theme.colors.workbench;
    let t = &theme.typography;
    let body_size = t.dialog_body_size.clamp(12.5, 14.0);
    let note_size = (body_size - 1.0).clamp(11.5, 13.0);

    let file_count = plan.targets.len();
    let match_count = plan.total_matches;
    let dirty_count = plan.skipped_dirty.len();
    let can_confirm = file_count > 0 && match_count > 0;

    let title: SharedString = if !can_confirm && dirty_count > 0 {
        if zh {
            "无法直接替换"
        } else {
            "Cannot Replace Directly"
        }
    } else if zh {
        "确认替换"
    } else {
        "Replace in Files"
    }
    .into();

    let message = build_confirm_message(plan, zh);

    let dirty_note = (can_confirm && dirty_count > 0).then(|| {
        if zh {
            format!("将自动跳过 {dirty_count} 个未保存的打开文件，不会覆盖未保存修改。")
        } else {
            let f_word = if dirty_count == 1 { "file" } else { "files" };
            format!("Skipping {dirty_count} unsaved open {f_word}; unsaved edits stay intact.")
        }
    });

    let cancel_label: SharedString = strings.preferences_cancel.clone().into();
    let confirm_label: SharedString = if zh { "确认替换" } else { "Replace" }.into();
    let weak_cancel = cx.entity().downgrade();
    let weak_confirm = cx.entity().downgrade();

    let body = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(message),
        )
        .when_some(dirty_note, |box_el, note| {
            box_el.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(note_size))
                    .text_color(wb.warning)
                    .child(
                        svg()
                            .path(WARNING_ICON)
                            .size(px(13.0))
                            .flex_shrink_0()
                            .text_color(wb.warning),
                    )
                    .child(div().flex_1().min_w(px(0.0)).child(note)),
            )
        });

    let footer = DialogFooter::new()
        .child(
            Button::new("wb-search-replace-cancel")
                .debug_selector("wb-search-replace-cancel")
                .label(cancel_label)
                .variant(ButtonVariant::Secondary)
                .on_click(move |_, _window, cx| {
                    let _ = weak_cancel.update(cx, |this, cx| {
                        this.cancel_pending_replace(cx);
                    });
                }),
        )
        .child(
            Button::new("wb-search-replace-confirm")
                .debug_selector("wb-search-replace-confirm")
                .label(confirm_label)
                .variant(ButtonVariant::Primary)
                .disabled(!can_confirm)
                .on_click(move |_, window, cx| {
                    let _ = weak_confirm.update(cx, |this, cx| {
                        this.confirm_pending_replace(window, cx);
                    });
                }),
        );

    let header_icon = if dirty_count > 0 {
        WARNING_ICON
    } else {
        SEARCH_ICON
    };

    let overlay = anchored()
        .position(point(px(0.0), px(0.0)))
        .snap_to_window()
        .child(
            div()
                .id("wb-search-replace-dialog-viewport")
                .debug_selector(|| "wb-search-replace-dialog-viewport".to_owned())
                .relative()
                .w(viewport.width)
                .h(viewport.height)
                .child(
                    modal_overlay("wb-search-replace-dialog-overlay", theme)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.cancel_pending_replace(cx);
                                cx.stop_propagation();
                            }),
                        )
                        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Dialog::new("wb-search-replace-confirm-dialog")
                                        .without_backdrop()
                                        .width(400.0)
                                        .child(
                                            DialogHeader::new(title)
                                                .icon(header_icon)
                                                .warning(dirty_count > 0),
                                        )
                                        .child(body)
                                        .child(footer),
                                ),
                        ),
                ),
        );

    Some(deferred(overlay).with_priority(60).into_any_element())
}

/// After the render replacement is completed, there is no additional border. Only a thin left guide line is displayed when there are issues with skipping dirty files or conflicts/errors.
pub(super) fn render_replace_report_banner(
    view: &WorkspaceSidebarView,
    report: &WorkspaceReplaceReport,
    theme: &Theme,
    small_text_size: f32,
    zh: bool,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let file_count = report.replaced_files.len();
    let count = report.total_replacements;
    let conflict_count = report.conflicts.len();
    let io_error_count = report
        .errors
        .iter()
        .filter(|err| {
            !matches!(
                err,
                WorkspaceReplaceFileError::ConcurrentModification { .. }
            )
        })
        .count();

    let summary = if count > 0 {
        if zh {
            format!("已替换 {file_count} 个文件 · {count} 处")
        } else {
            let m_word = if count == 1 { "match" } else { "matches" };
            let f_word = if file_count == 1 { "file" } else { "files" };
            format!("Replaced {count} {m_word} in {file_count} {f_word}")
        }
    } else if zh {
        "未修改任何文件".to_owned()
    } else {
        "No files modified".to_owned()
    };

    let has_warnings = conflict_count > 0 || io_error_count > 0 || !report.skipped_dirty.is_empty();

    let conflict_msg = (conflict_count > 0).then(|| {
        if zh {
            format!("{conflict_count} 个文件磁盘已变更，已跳过")
        } else {
            format!("Skipped {conflict_count} changed on disk")
        }
    });

    let io_msg = (io_error_count > 0).then(|| {
        if zh {
            format!("{io_error_count} 个文件写入失败")
        } else {
            format!("Failed to write {io_error_count} file(s)")
        }
    });

    let root = view.root.as_deref();
    let dirty_header = (!report.skipped_dirty.is_empty()).then(|| {
        let n = report.skipped_dirty.len();
        if zh {
            format!("跳过 {n} 个未保存文件（点击打开）")
        } else {
            format!("Skipped {n} unsaved (click to open)")
        }
    });
    let dismiss_tip: SharedString = if zh { "关闭提示" } else { "Dismiss" }.into();

    let status_icon = if count > 0 && !has_warnings {
        CHECK_ICON
    } else {
        WARNING_ICON
    };
    let status_color = if io_error_count > 0 {
        wb.danger
    } else if has_warnings {
        wb.warning
    } else if count > 0 {
        wb.success
    } else {
        wb.text_secondary
    };

    let header_row = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(4.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(
                    svg()
                        .path(status_icon)
                        .size(px(12.0))
                        .flex_shrink_0()
                        .text_color(status_color),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(small_text_size))
                        .text_color(status_color)
                        .child(summary),
                ),
        )
        .child(
            div()
                .id("wb-search-replace-report-dismiss")
                .debug_selector(|| "wb-search-replace-report-dismiss".to_owned())
                .w(px(18.0))
                .h(px(18.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(wb.control_hover))
                .tooltip(move |_window, cx| ui_tooltip(dismiss_tip.clone(), cx))
                .child(
                    svg()
                        .path(CLOSE_ICON)
                        .size(px(11.0))
                        .text_color(wb.text_tertiary),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dismiss_replace_report(cx);
                })),
        );

    div()
        .id("wb-search-replace-report")
        .debug_selector(|| "wb-search-replace-report".to_owned())
        .w_full()
        .px(px(4.0))
        .py(px(2.0))
        .when(has_warnings, |el| {
            el.pl(px(8.0)).border_l_2().border_color(wb.warning)
        })
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(header_row)
        .when_some(conflict_msg, |el, msg| {
            el.child(
                div()
                    .text_size(px(small_text_size))
                    .text_color(wb.warning)
                    .child(msg),
            )
        })
        .when_some(io_msg, |el, msg| {
            el.child(
                div()
                    .text_size(px(small_text_size))
                    .text_color(wb.danger)
                    .child(msg),
            )
        })
        .when_some(dirty_header, |mut el, header| {
            el = el.child(
                div()
                    .text_size(px(small_text_size))
                    .text_color(wb.text_secondary)
                    .child(header),
            );
            for (idx, dirty_path) in report.skipped_dirty.iter().enumerate() {
                let display = root
                    .map(|r| relative_display(r, dirty_path))
                    .unwrap_or_else(|| dirty_path.display().to_string());
                let jump_path = dirty_path.clone();
                el = el.child(
                    div()
                        .id(("wb-search-dirty-skip", idx))
                        .w_full()
                        .px(px(4.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(wb.control_hover))
                        .text_size(px(small_text_size))
                        .text_color(wb.accent)
                        .truncate()
                        .child(display)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_skipped_dirty_path(&jump_path, window, cx);
                        })),
                );
            }
            el
        })
        .into_any_element()
}

fn truncate_preview(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn build_confirm_message(plan: &WorkspaceReplacePlan, zh: bool) -> String {
    let file_count = plan.targets.len();
    let match_count = plan.total_matches;
    let dirty_count = plan.skipped_dirty.len();
    let can_confirm = file_count > 0 && match_count > 0;
    let query_preview = truncate_preview(&plan.query, DIALOG_SNIPPET_MAX_CHARS);
    let replace_preview = truncate_preview(&plan.replacement, DIALOG_SNIPPET_MAX_CHARS);

    if !can_confirm && dirty_count > 0 {
        return if zh {
            format!("匹配的 {dirty_count} 个打开文件均有未保存更改，请先保存后再替换。")
        } else {
            let f_word = if dirty_count == 1 {
                "file has"
            } else {
                "files have"
            };
            format!("All {dirty_count} matched open {f_word} unsaved edits. Save before replacing.")
        };
    }
    if plan.replacement.is_empty() {
        return if zh {
            format!("将删除 {file_count} 个文件中的 {match_count} 处 “{query_preview}”？")
        } else {
            let m_word = if match_count == 1 {
                "occurrence"
            } else {
                "occurrences"
            };
            let f_word = if file_count == 1 { "file" } else { "files" };
            format!("Delete {match_count} {m_word} of “{query_preview}” in {file_count} {f_word}?")
        };
    }
    if zh {
        format!(
            "将 {file_count} 个文件中的 {match_count} 处 “{query_preview}” 替换为 “{replace_preview}”？"
        )
    } else {
        let m_word = if match_count == 1 {
            "occurrence"
        } else {
            "occurrences"
        };
        let f_word = if file_count == 1 { "file" } else { "files" };
        format!(
            "Replace {match_count} {m_word} of “{query_preview}” with “{replace_preview}” across {file_count} {f_word}?"
        )
    }
}
