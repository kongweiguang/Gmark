// @author kongweiguang

//! 工作区侧栏跨文件替换的内联确认条与结果反馈横幅渲染器。

use gmark_ui::theme::Theme;
use gpui::{prelude::FluentBuilder, *};

use super::paths::relative_display;
use super::replace::{WorkspaceReplaceFileError, WorkspaceReplacePlan, WorkspaceReplaceReport};
use super::view::WorkspaceSidebarView;

const WARNING_ICON: &str = "icon/ui/triangle-alert.svg";
const CLOSE_ICON: &str = "icon/ui/close.svg";

/// 渲染跨文件替换前的内联确认条（精确展示匹配数、文件数与跳过的脏文件提示）。
pub(super) fn render_replace_confirm_bar(
    plan: &WorkspaceReplacePlan,
    theme: &Theme,
    small_text_size: f32,
    zh: bool,
    cx: &Context<WorkspaceSidebarView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let file_count = plan.targets.len();
    let match_count = plan.total_matches;
    let dirty_count = plan.skipped_dirty.len();
    let can_confirm = file_count > 0 && match_count > 0;

    let headline = if !can_confirm && dirty_count > 0 {
        if zh {
            "所有匹配文件均有未保存更改，无法直接替换".to_owned()
        } else {
            "All matched files have unsaved edits".to_owned()
        }
    } else if zh {
        format!("将替换 {file_count} 个文件中的 {match_count} 处匹配？")
    } else {
        let m_word = if match_count == 1 { "match" } else { "matches" };
        let f_word = if file_count == 1 { "file" } else { "files" };
        format!("Replace {match_count} {m_word} in {file_count} {f_word}?")
    };

    let dirty_note = (dirty_count > 0).then(|| {
        if zh {
            format!("将跳过 {dirty_count} 个未保存的打开文件")
        } else {
            let f_word = if dirty_count == 1 { "file" } else { "files" };
            format!("Skipping {dirty_count} unsaved open {f_word}")
        }
    });

    let confirm_label = if zh { "确认替换" } else { "Replace" };
    let cancel_label = if zh { "取消" } else { "Cancel" };

    div()
        .id("wb-search-replace-confirm-bar")
        .debug_selector(|| "wb-search-replace-confirm-bar".to_owned())
        .w_full()
        .p(px(8.0))
        .rounded(px(6.0))
        .border(px(1.0))
        .border_color(wb.border_subtle)
        .bg(wb.control_surface)
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(small_text_size))
                .text_color(wb.text_primary)
                .child(headline),
        )
        .when_some(dirty_note, |box_el, note| {
            box_el.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(small_text_size))
                    .text_color(wb.warning)
                    .child(
                        svg()
                            .path(WARNING_ICON)
                            .size(px(12.0))
                            .flex_shrink_0()
                            .text_color(wb.warning),
                    )
                    .child(div().flex_1().min_w(px(0.0)).truncate().child(note)),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(6.0))
                .child(
                    div()
                        .id("wb-search-replace-cancel")
                        .debug_selector(|| "wb-search-replace-cancel".to_owned())
                        .h(px(24.0))
                        .px(px(8.0))
                        .rounded(px(4.0))
                        .border(px(1.0))
                        .border_color(wb.border_subtle)
                        .bg(wb.solid_surface)
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(wb.control_hover))
                        .text_size(px(small_text_size))
                        .text_color(wb.text_secondary)
                        .child(cancel_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_pending_replace(cx);
                        })),
                )
                .child(
                    div()
                        .id("wb-search-replace-confirm")
                        .debug_selector(|| "wb-search-replace-confirm".to_owned())
                        .h(px(24.0))
                        .px(px(10.0))
                        .rounded(px(4.0))
                        .bg(if can_confirm {
                            wb.accent
                        } else {
                            wb.control_hover
                        })
                        .flex()
                        .items_center()
                        .text_size(px(small_text_size))
                        .text_color(if can_confirm {
                            wb.text_inverse
                        } else {
                            wb.text_tertiary
                        })
                        .when(can_confirm, |btn| {
                            btn.cursor_pointer()
                                .hover(|s| s.bg(wb.accent_hover))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.confirm_pending_replace(window, cx);
                                }))
                        })
                        .child(confirm_label),
                ),
        )
        .into_any_element()
}

/// 渲染替换结果横幅：支持关闭按钮、并发冲突提示及可点击跳转的跳过脏文件列表。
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
            format!("已替换 {file_count} 个文件中的 {count} 处匹配")
        } else {
            let m_word = if count == 1 { "match" } else { "matches" };
            let f_word = if file_count == 1 { "file" } else { "files" };
            format!("Replaced {count} {m_word} in {file_count} {f_word}")
        }
    } else if zh {
        "未写入任何文件".to_owned()
    } else {
        "No files modified".to_owned()
    };

    let conflict_msg = (conflict_count > 0).then(|| {
        if zh {
            format!("{conflict_count} 个文件在磁盘上已变动，已跳过")
        } else {
            let f_word = if conflict_count == 1 { "file" } else { "files" };
            format!("Skipped {conflict_count} {f_word} changed on disk")
        }
    });

    let io_msg = (io_error_count > 0).then(|| {
        if zh {
            format!("{io_error_count} 个文件写入失败")
        } else {
            format!("Failed to update {io_error_count} file(s)")
        }
    });

    let root = view.root.as_deref();
    let dirty_header = (!report.skipped_dirty.is_empty()).then(|| {
        let n = report.skipped_dirty.len();
        if zh {
            format!("已跳过 {n} 个未保存文件（点击打开）：")
        } else {
            let f_word = if n == 1 { "file" } else { "files" };
            format!("Skipped {n} unsaved {f_word} (click to open):")
        }
    });

    div()
        .id("wb-search-replace-report")
        .debug_selector(|| "wb-search-replace-report".to_owned())
        .w_full()
        .p(px(8.0))
        .rounded(px(6.0))
        .border(px(1.0))
        .border_color(wb.border_subtle)
        .bg(wb.control_surface)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(small_text_size))
                        .text_color(if count > 0 {
                            wb.success
                        } else {
                            wb.text_secondary
                        })
                        .child(summary),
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
                        .child(
                            svg()
                                .path(CLOSE_ICON)
                                .size(px(11.0))
                                .text_color(wb.text_tertiary),
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dismiss_replace_report(cx);
                        })),
                ),
        )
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
                    .text_color(wb.warning)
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
