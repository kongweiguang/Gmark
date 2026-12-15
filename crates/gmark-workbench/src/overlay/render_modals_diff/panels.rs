// @author kongweiguang

use super::*;

/// 将一侧块文本按原始字节范围和安全边界切成渲染行，并标记差异高亮片段。
pub(super) fn styled_rows(
    text: &str,
    block: &DiffBlock,
    old_side: bool,
    max_bytes: usize,
    strings: &I18nStrings,
) -> Vec<Vec<(String, bool)>> {
    let side_range = if old_side {
        &block.old_range
    } else {
        &block.new_range
    };
    let Ok(range_start) = usize::try_from(side_range.start) else {
        return Vec::new();
    };
    let Ok(range_end) = usize::try_from(side_range.end) else {
        return Vec::new();
    };
    if text.get(range_start..range_end).is_none() {
        return Vec::new();
    }
    let mut rows: Vec<Vec<(String, bool)>> = Vec::new();
    let mut current_row: Vec<(String, bool)> = Vec::new();
    let mut used_bytes = 0usize;
    let mut truncated = false;
    for span in &block.inline {
        let span_range = if old_side {
            &span.old_range
        } else {
            &span.new_range
        };
        let Ok(span_start) = usize::try_from(span_range.start) else {
            continue;
        };
        let Ok(span_end) = usize::try_from(span_range.end) else {
            continue;
        };
        if span_start >= span_end {
            continue;
        }
        let Some(piece) = text.get(span_start..span_end) else {
            continue;
        };
        let highlighted = match span.kind {
            InlineSpanKind::Equal => false,
            InlineSpanKind::Delete => old_side,
            InlineSpanKind::Insert => !old_side,
            InlineSpanKind::Replace => true,
        };
        let remaining = max_bytes.saturating_sub(used_bytes);
        if remaining == 0 {
            truncated = true;
            break;
        }
        let bounded = truncate_to_char_boundary(piece, remaining);
        if bounded.is_empty() {
            truncated = true;
            break;
        }
        used_bytes = used_bytes.saturating_add(bounded.len());
        for part in bounded.split_inclusive('\n') {
            let content = part.trim_end_matches('\n').trim_end_matches('\r');
            if !content.is_empty() {
                current_row.push((content.to_owned(), highlighted));
            }
            if part.ends_with('\n') {
                rows.push(std::mem::take(&mut current_row));
            }
        }
        if bounded.len() < piece.len() {
            truncated = true;
            break;
        }
    }
    if !current_row.is_empty() || rows.is_empty() {
        rows.push(current_row);
    }
    if truncated {
        rows.push(vec![(
            crate::i18n::document_diff_truncated_label(strings).to_string(),
            false,
        )]);
    }
    rows
}

/// 按 UTF-8 字符边界截断字符串到不超过 `max_bytes`，避免截断多字节中文或 Emoji。
pub(super) fn truncate_to_char_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("")
}

/// 渲染差异块单侧面板，超长文本在有限高度内滚动并保留高亮背景。
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
#[allow(clippy::too_many_arguments)]
pub(super) fn render_side_panel(
    label: SharedString,
    rows: &[Vec<(String, bool)>],
    highlight: Hsla,
    background: Hsla,
    border: Hsla,
    text_color: Hsla,
    small_size: f32,
    scroll_id: &'static str,
    scroll: ModalScroll,
) -> AnyElement {
    let rows = rows.to_vec();
    scroll.sync_render_offset();
    let scroll_handle = scroll.handle();
    let nested_scroll = scroll;
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .min_w(px(0.0))
        .child(
            div()
                .text_size(px(small_size))
                .text_color(text_color.opacity(0.72))
                .child(label),
        )
        .child(
            div()
                .id(scroll_id)
                .debug_selector(move || scroll_id.to_owned())
                .track_scroll(&scroll_handle)
                .max_h(px(240.0))
                .overflow_y_scroll()
                .on_scroll(move |event, window, cx| {
                    nested_scroll.claim_vertical_scroll(event, window.line_height(), cx);
                })
                .rounded(px(5.0))
                .border(px(1.0))
                .border_color(border)
                .bg(background)
                .p(px(8.0))
                .children(rows.into_iter().enumerate().map(move |(row_index, row)| {
                    let pieces = if row.is_empty() {
                        vec![(" ".to_owned(), false)]
                    } else {
                        row
                    };
                    div()
                        .id(("wb-diff-row", row_index))
                        .flex_shrink_0()
                        .min_h(px(16.0))
                        .line_height(relative(1.35))
                        .flex()
                        .flex_wrap()
                        .children(pieces.into_iter().map(move |(content, highlighted)| {
                            div()
                                .when(highlighted, |this| {
                                    this.bg(highlight.opacity(0.20)).rounded(px(2.0))
                                })
                                .text_size(px(small_size))
                                .text_color(text_color)
                                .child(content)
                        }))
                })),
        )
        .into_any_element()
}

/// 渲染合并结果预览面板；预览先于应用展示，超长时截断但保留当前选择结果。
pub(super) fn render_preview_panel(
    review: &DiffReview,
    preview: &str,
    theme: &Theme,
    strings: &I18nStrings,
    small_size: f32,
    scroll: ModalScroll,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let bounded = truncate_to_char_boundary(preview, MAX_PREVIEW_RENDER_BYTES);
    let truncated = bounded.len() < preview.len();
    scroll.sync_render_offset();
    let scroll_handle = scroll.handle();
    let nested_scroll = scroll;
    let mut panel = div()
        .flex()
        .flex_col()
        .gap(px(5.0))
        .min_w(px(0.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(small_size))
                        .text_color(wb.text_secondary)
                        .child(crate::i18n::document_diff_preview_label(strings)),
                )
                .when(review.has_changes(), |this| {
                    this.child(
                        div()
                            .text_size(px(small_size))
                            .text_color(wb.accent)
                            .child(crate::i18n::document_diff_changes_pending_label(strings)),
                    )
                }),
        )
        .child(
            div()
                .id("wb-diff-preview-scroll")
                .debug_selector(|| "wb-diff-preview-scroll".to_owned())
                .track_scroll(&scroll_handle)
                .on_scroll(move |event, window, cx| {
                    nested_scroll.claim_vertical_scroll(event, window.line_height(), cx);
                })
                .flex_shrink_0()
                .max_h(px(140.0))
                .overflow_y_scroll()
                .rounded(px(5.0))
                .border(px(1.0))
                .border_color(wb.border_subtle)
                .bg(wb.editor_surface)
                .p(px(8.0))
                .flex()
                .flex_col()
                .children(bounded.split('\n').enumerate().map(|(line_index, line)| {
                    div()
                        .id(("wb-diff-preview-line", line_index))
                        .debug_selector(move || format!("wb-diff-preview-line-{line_index}"))
                        .flex_shrink_0()
                        .min_h(px(15.0))
                        .line_height(relative(1.35))
                        .text_size(px(small_size))
                        .text_color(wb.text_primary)
                        .child(line.trim_end_matches('\r').to_owned())
                })),
        );
    if truncated {
        panel = panel.child(
            div()
                .text_size(px(small_size))
                .text_color(wb.text_tertiary)
                .child(crate::i18n::document_diff_preview_truncated_label(strings)),
        );
    }
    panel.into_any_element()
}

/// 渲染超预算只读降级摘要：仅展示原因、统计和被截断的首个差异摘录，禁止合并/选择。
pub(super) fn render_degraded_summary(
    review: &DiffReview,
    theme: &Theme,
    strings: &I18nStrings,
    body_size: f32,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let detail = review
        .outcome()
        .degraded()
        .map(|degraded| crate::i18n::document_diff_degraded_text(degraded, strings))
        .unwrap_or_default();
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .rounded(px(6.0))
        .border(px(1.0))
        .border_color(wb.warning.opacity(0.5))
        .bg(wb.warning.opacity(0.08))
        .p(px(10.0))
        .child(
            div()
                .text_size(px(body_size * 0.92))
                .text_color(wb.text_primary)
                .child(crate::i18n::document_diff_readonly_label(strings)),
        )
        .child(
            div()
                .text_size(px(body_size * 0.88))
                .text_color(wb.text_secondary)
                .child(detail),
        )
        .into_any_element()
}

/// 按审阅状态追加底部动作：取消、刷新、另存为、重新加载、显式覆盖、应用合并与写入磁盘。
pub(super) fn append_review_actions(
    mut footer: DialogFooter,
    review: &DiffReview,
    scenario: DiffScenario,
    handler: &DiffActionHandler,
    strings: &I18nStrings,
    focus: Option<&ModalFocusState>,
) -> DialogFooter {
    let readonly = review.is_readonly();
    let applied = review.is_applied();
    footer = footer.child(diff_button(
        "wb-diff-cancel",
        ModalFocusControl::Cancel,
        strings.external_change_cancel.clone(),
        ButtonVariant::Secondary,
        false,
        DocumentDiffAction::Cancel,
        handler,
        focus,
    ));
    if scenario == DiffScenario::FileComparison {
        let can_save = !readonly
            && !review.is_invalidated()
            && !review.is_preview_pending()
            && review.draft().is_some()
            && review.draft_error().is_none()
            && review.has_changes();
        footer = footer.child(diff_button(
            "wb-diff-save-as",
            ModalFocusControl::SaveAs,
            strings.external_change_save_as.clone(),
            ButtonVariant::Primary,
            !can_save,
            DocumentDiffAction::SaveAs,
            handler,
            focus,
        ));
    } else {
        if !applied {
            footer = footer.child(diff_button(
                "wb-diff-reload",
                ModalFocusControl::Reload,
                strings.external_change_reload.clone(),
                ButtonVariant::Secondary,
                false,
                DocumentDiffAction::Reload,
                handler,
                focus,
            ));
        }
        footer = footer.child(diff_button(
            "wb-diff-save-as",
            ModalFocusControl::SaveAs,
            strings.external_change_save_as.clone(),
            ButtonVariant::Secondary,
            false,
            DocumentDiffAction::SaveAs,
            handler,
            focus,
        ));
        if !applied {
            footer = footer.child(diff_button(
                "wb-diff-overwrite",
                ModalFocusControl::Overwrite,
                strings.external_change_overwrite.clone(),
                ButtonVariant::Danger,
                false,
                DocumentDiffAction::Overwrite,
                handler,
                focus,
            ));
        }
        if !readonly && !applied {
            let can_apply = !review.is_invalidated()
                && !review.is_preview_pending()
                && review.draft().is_some()
                && review.draft_error().is_none()
                && review.has_changes();
            footer = footer.child(diff_button(
                "wb-diff-apply",
                ModalFocusControl::ApplyMerge,
                crate::i18n::document_diff_apply_merge_label(strings),
                ButtonVariant::Primary,
                !can_apply,
                DocumentDiffAction::ApplyMerge,
                handler,
                focus,
            ));
        }
        if applied {
            footer = footer.child(diff_button(
                "wb-diff-write",
                ModalFocusControl::WriteDisk,
                crate::i18n::document_diff_write_disk_label(strings),
                ButtonVariant::Primary,
                false,
                DocumentDiffAction::WriteDisk,
                handler,
                focus,
            ));
        }
    }
    if review.is_invalidated() || review.draft_error().is_some() {
        footer = footer.child(diff_button(
            "wb-diff-refresh",
            ModalFocusControl::Refresh,
            crate::i18n::document_diff_refresh_label(strings),
            ButtonVariant::Secondary,
            false,
            DocumentDiffAction::Refresh,
            handler,
            focus,
        ));
    }
    footer
}
