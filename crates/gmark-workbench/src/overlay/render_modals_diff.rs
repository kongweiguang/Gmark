// @author kongweiguang

//! 文档差异与手动合并界面：宽窗并排、窄窗行内上下文、逐块选择、预览、降级摘要与双检动作。
//!
//! 渲染只消费 `DiffDialogState` 的不可变快照，不直接执行后台计算或写盘；所有交互统一经
//! `DocumentDiffAction` 回到工作台集中做身份复核与事务/落盘门禁。视觉全部消费 workbench
//! 语义令牌，长块与长预览按字节上限截断，避免大文本把弹窗渲染成本放大到无界。

use std::rc::Rc;
use std::sync::Arc;

use gmark_ui::{
    controls::{ButtonVariant, Dialog, DialogFooter, DialogHeader},
    i18n::I18nStrings,
    theme::Theme,
};
use gpui::prelude::FluentBuilder;
use gpui::*;

use crate::document_diff::{
    BlockChoice, DiffBlock, DiffDialogState, DiffReview, DiffScenario, InlineSpanKind,
};

use super::DocumentDiffAction;
use super::modal_focus::{ModalFocusControl, ModalFocusState, modal_button};
use super::render::OverlayRenderCallbacks;
use super::render_modals::ModalActionCallback;

/// 差异块单侧渲染的最大字节数；超出时截断并显示提示，保证弹窗布局有界。
const MAX_DIFF_RENDER_BYTES: usize = 12_000;
/// 合并结果预览渲染的最大字节数，避免超大预览文本阻塞弹窗首帧。
const MAX_PREVIEW_RENDER_BYTES: usize = 4_000;
/// 宽度低于该阈值时从并排布局切换为单列行内上下文布局。
const INLINE_CONTEXT_BREAKPOINT_PX: f32 = 760.0;

type DiffActionHandler = Rc<dyn Fn(DocumentDiffAction, &mut Window, &mut App)>;

/// 构造差异弹窗统一动作按钮；禁用态仍保留原尺寸，避免状态变化引起布局抖动。
#[allow(clippy::too_many_arguments)]
fn diff_button(
    id: &'static str,
    control: ModalFocusControl,
    label: impl Into<SharedString>,
    variant: ButtonVariant,
    disabled: bool,
    action: DocumentDiffAction,
    handler: &DiffActionHandler,
    focus: Option<&ModalFocusState>,
) -> AnyElement {
    let handler = Rc::clone(handler);
    modal_button(
        id,
        label,
        variant,
        disabled,
        control,
        focus,
        move |window, cx| handler(action, window, cx),
    )
}

/// 将任意场景的差异界面包装为统一模态弹窗；共享冲突与普通文件对比复用同一主体渲染。
pub(super) fn render_document_diff_dialog(
    state: Arc<DiffDialogState>,
    callbacks: &mut OverlayRenderCallbacks,
    dismiss: Option<ModalActionCallback>,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let handler: DiffActionHandler =
        if let Some(action_handler) = callbacks.on_document_diff_action.take() {
            Rc::from(action_handler)
        } else if let Some(dismiss) = dismiss {
            Rc::new(move |_, window, cx| dismiss(window, cx))
        } else {
            Rc::new(|_, _, _| {})
        };
    let focus = callbacks.modal_focus.clone();
    let focus = focus.as_ref();
    let narrow = callbacks
        .window_viewport_size
        .is_some_and(|(width, _)| width < INLINE_CONTEXT_BREAKPOINT_PX);
    let wb = &theme.colors.workbench;
    let body_size = theme.typography.dialog_body_size.clamp(12.0, 15.0);
    let small_size = (body_size * 0.88).max(11.0);
    let title = SharedString::from(crate::i18n::document_diff_title(state.scenario, strings));
    let subtitle = SharedString::from(crate::i18n::document_diff_subtitle(&state, strings));
    let mut body = div().flex().flex_col().gap(px(10.0)).min_w(px(0.0));
    let mut footer = DialogFooter::new();

    if state.loading {
        body = body.child(
            div()
                .py(px(18.0))
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(crate::i18n::document_diff_loading_label(strings)),
        );
        footer = footer.child(diff_button(
            "wb-diff-cancel",
            ModalFocusControl::Cancel,
            strings.external_change_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            DocumentDiffAction::Cancel,
            &handler,
            focus,
        ));
    } else if let Some(error) = &state.error {
        body = body.child(
            div()
                .rounded(px(6.0))
                .border(px(1.0))
                .border_color(wb.danger.opacity(0.55))
                .bg(wb.danger.opacity(0.08))
                .p(px(10.0))
                .text_size(px(body_size))
                .text_color(wb.text_primary)
                .child(error.clone()),
        );
        footer = footer.child(diff_button(
            "wb-diff-cancel",
            ModalFocusControl::Cancel,
            strings.external_change_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            DocumentDiffAction::Cancel,
            &handler,
            focus,
        ));
        if state.scenario != DiffScenario::FileComparison && state.document_id.is_some() {
            footer = footer.child(diff_button(
                "wb-diff-save-as",
                ModalFocusControl::SaveAs,
                strings.external_change_save_as.clone(),
                ButtonVariant::Secondary,
                false,
                DocumentDiffAction::SaveAs,
                &handler,
                focus,
            ));
            if state.scenario == DiffScenario::ExternalConflict {
                footer = footer.child(diff_button(
                    "wb-diff-overwrite",
                    ModalFocusControl::Overwrite,
                    strings.external_change_overwrite.clone(),
                    ButtonVariant::Danger,
                    false,
                    DocumentDiffAction::Overwrite,
                    &handler,
                    focus,
                ));
            }
        }
        footer = footer.child(diff_button(
            "wb-diff-refresh",
            ModalFocusControl::Refresh,
            crate::i18n::document_diff_refresh_label(strings),
            ButtonVariant::Primary,
            false,
            DocumentDiffAction::Refresh,
            &handler,
            focus,
        ));
    } else if let Some(review) = state.review() {
        body = body.child(render_review_body(
            review, narrow, theme, strings, body_size, small_size, &handler, focus,
        ));
        footer = append_review_actions(footer, review, state.scenario, &handler, strings, focus);
    } else {
        body = body.child(
            div()
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(strings.external_change_metadata_only.clone()),
        );
        footer = footer.child(diff_button(
            "wb-diff-cancel",
            ModalFocusControl::Cancel,
            strings.external_change_cancel.clone(),
            ButtonVariant::Secondary,
            false,
            DocumentDiffAction::Cancel,
            &handler,
            focus,
        ));
    }

    Dialog::new("wb-modal-document-diff")
        .width(980.0)
        .child(DialogHeader::new(title).warning(true))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(px(small_size))
                        .text_color(wb.text_tertiary)
                        .truncate()
                        .child(subtitle),
                )
                .when_some(state.status.clone(), |this, status| {
                    this.child(
                        div()
                            .text_size(px(small_size))
                            .text_color(wb.text_secondary)
                            .child(status),
                    )
                }),
        )
        .child(
            div()
                .id("wb-diff-body-scroll")
                .debug_selector(|| "wb-diff-body-scroll".to_owned())
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_y_scroll()
                .child(body),
        )
        .child(footer)
        .into_any_element()
}

/// 渲染就绪审阅主体：摘要、导航/块选择、活动块高亮、预览或降级摘要。
#[allow(clippy::too_many_arguments)]
fn render_review_body(
    review: &DiffReview,
    narrow: bool,
    theme: &Theme,
    strings: &I18nStrings,
    body_size: f32,
    small_size: f32,
    handler: &DiffActionHandler,
    focus: Option<&ModalFocusState>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let summary_text = crate::i18n::document_diff_summary(review.outcome().summary(), strings);
    let mut root = div().flex().flex_col().gap(px(8.0)).min_w(px(0.0)).child(
        div()
            .text_size(px(small_size))
            .text_color(wb.text_secondary)
            .child(summary_text),
    );

    if review.is_readonly() {
        return root
            .child(render_degraded_summary(review, theme, strings, body_size))
            .into_any_element();
    }

    if review.blocks().is_empty() {
        root = root.child(
            div()
                .rounded(px(6.0))
                .border(px(1.0))
                .border_color(wb.border_subtle)
                .bg(wb.solid_surface)
                .p(px(10.0))
                .text_size(px(body_size))
                .text_color(wb.text_secondary)
                .child(crate::i18n::document_diff_identical_label(strings)),
        );
    } else {
        let active_index = review.active_index();
        let total = review.block_count();
        let active_position = active_index.map_or(0, |index| index + 1);
        let nav_label = crate::i18n::document_diff_nav_label(active_position, total, strings);
        let prev_disabled = active_index.is_none_or(|index| index == 0);
        let next_disabled = active_index.is_none_or(|index| index + 1 >= total);
        let choice_disabled =
            review.is_applied() || review.is_invalidated() || active_index.is_none();
        let active_choice = active_index.and_then(|index| review.choice(index));
        let mut controls = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(small_size))
                    .text_color(wb.text_secondary)
                    .child(nav_label),
            )
            .child(diff_button(
                "wb-diff-prev",
                ModalFocusControl::PreviousBlock,
                crate::i18n::document_diff_previous_label(strings),
                ButtonVariant::Secondary,
                prev_disabled,
                DocumentDiffAction::PreviousBlock,
                handler,
                focus,
            ))
            .child(diff_button(
                "wb-diff-next",
                ModalFocusControl::NextBlock,
                crate::i18n::document_diff_next_label(strings),
                ButtonVariant::Secondary,
                next_disabled,
                DocumentDiffAction::NextBlock,
                handler,
                focus,
            ))
            .child(diff_button(
                "wb-diff-keep-local",
                ModalFocusControl::KeepLocal,
                crate::i18n::document_diff_choice_label(BlockChoice::KeepLocal, strings),
                if active_choice == Some(BlockChoice::KeepLocal) {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                },
                choice_disabled,
                DocumentDiffAction::SetChoice(BlockChoice::KeepLocal),
                handler,
                focus,
            ))
            .child(diff_button(
                "wb-diff-keep-incoming",
                ModalFocusControl::KeepIncoming,
                crate::i18n::document_diff_choice_label(BlockChoice::KeepIncoming, strings),
                if active_choice == Some(BlockChoice::KeepIncoming) {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                },
                choice_disabled,
                DocumentDiffAction::SetChoice(BlockChoice::KeepIncoming),
                handler,
                focus,
            ))
            .child(diff_button(
                "wb-diff-keep-both",
                ModalFocusControl::KeepBoth,
                crate::i18n::document_diff_choice_label(BlockChoice::KeepBoth, strings),
                if active_choice == Some(BlockChoice::KeepBoth) {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                },
                choice_disabled,
                DocumentDiffAction::SetChoice(BlockChoice::KeepBoth),
                handler,
                focus,
            ));
        controls = controls.when(review.is_applied(), |this| {
            this.child(
                div()
                    .text_size(px(small_size))
                    .text_color(wb.text_tertiary)
                    .child(crate::i18n::document_diff_choices_locked_label(strings)),
            )
        });
        root = root.child(controls);
        if let Some(block) = review.active_block() {
            root = root.child(render_active_block(
                block, review, narrow, theme, strings, small_size, focus,
            ));
        }
    }

    if review.is_preview_pending() {
        root = root.child(
            div()
                .text_size(px(small_size))
                .text_color(wb.text_secondary)
                .child(crate::i18n::document_diff_preview_pending_label(strings)),
        );
    } else if let Some(error) = review.draft_error() {
        root = root.child(
            div()
                .text_size(px(small_size))
                .text_color(wb.danger)
                .child(crate::i18n::document_diff_merge_error(error, strings)),
        );
    } else if let Some(preview) = review.preview_text() {
        root = root.child(render_preview_panel(
            review,
            preview,
            theme,
            strings,
            small_size,
            focus
                .map(ModalFocusState::diff_preview_scroll)
                .unwrap_or_default(),
        ));
    } else if !review.is_applied() {
        root = root.child(
            div()
                .text_size(px(small_size))
                .text_color(wb.text_tertiary)
                .child(crate::i18n::document_diff_choice_prompt_label(strings)),
        );
    }
    if review.is_applied() {
        root = root.child(
            div()
                .rounded(px(6.0))
                .border(px(1.0))
                .border_color(wb.warning.opacity(0.55))
                .bg(wb.warning.opacity(0.08))
                .p(px(8.0))
                .text_size(px(small_size))
                .text_color(wb.text_primary)
                .child(crate::i18n::document_diff_applied_pending_label(strings)),
        );
    }
    if review.is_invalidated() {
        root = root.child(
            div()
                .text_size(px(small_size))
                .text_color(wb.warning)
                .child(crate::i18n::document_diff_stale_label(strings)),
        );
    }
    root.into_any_element()
}

/// 渲染活动差异块：宽窗并排双栏，窄窗单列行内上下文；两侧保留原始行尾后的显示行。
#[allow(clippy::too_many_arguments)]
fn render_active_block(
    block: &DiffBlock,
    review: &DiffReview,
    narrow: bool,
    theme: &Theme,
    strings: &I18nStrings,
    small_size: f32,
    focus: Option<&ModalFocusState>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let capture = review.capture();
    let old_text: &str = &capture.old.text;
    let new_text: &str = &capture.new.text;
    let old_rows = styled_rows(old_text, block, true, MAX_DIFF_RENDER_BYTES, strings);
    let new_rows = styled_rows(new_text, block, false, MAX_DIFF_RENDER_BYTES, strings);
    let old_panel = render_side_panel(
        crate::i18n::document_diff_side_label(capture, true, strings),
        &old_rows,
        wb.danger,
        wb.editor_surface,
        wb.border_subtle,
        wb.text_primary,
        small_size,
        "wb-diff-side-old-scroll",
        focus
            .map(|focus| focus.diff_side_scroll(true))
            .unwrap_or_default(),
    );
    let new_panel = render_side_panel(
        crate::i18n::document_diff_side_label(capture, false, strings),
        &new_rows,
        wb.success,
        wb.editor_surface,
        wb.border_subtle,
        wb.text_primary,
        small_size,
        "wb-diff-side-new-scroll",
        focus
            .map(|focus| focus.diff_side_scroll(false))
            .unwrap_or_default(),
    );
    if narrow {
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .min_w(px(0.0))
            .child(old_panel)
            .child(new_panel)
            .into_any_element()
    } else {
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(8.0))
            .min_w(px(0.0))
            .child(div().flex_1().min_w(px(0.0)).child(old_panel))
            .child(div().flex_1().min_w(px(0.0)).child(new_panel))
            .into_any_element()
    }
}

/// 将一侧块文本按原始字节范围和安全边界切成渲染行，并标记差异高亮片段。
fn styled_rows(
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
fn truncate_to_char_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("")
}

/// 嵌套纵向滚动隔离：内层在事件方向上仍有可滚动余量时消费滚轮，阻止外层 modal body
/// 同步移动；无溢出或到达上/下边界时放行给外层自然接力。自定义 `on_scroll` 在 GPUI
/// 内置滚动后运行，因此用应用后的偏移减本次 delta 还原滚动前位置判断真实边界与剩余量。
fn claim_nested_vertical_scroll(
    scroll: &ScrollHandle,
    event: &ScrollEvent,
    line_height: Pixels,
    cx: &mut App,
) -> bool {
    let pixel_delta = event.delta.pixel_delta(line_height);
    // 内层仅纵向滚动，与 GPUI 内置处理一致：纵向分量优先，纯横向分量映射到纵向。
    let applied_delta_y = if !pixel_delta.y.is_zero() {
        pixel_delta.y
    } else {
        pixel_delta.x
    };
    let delta_y = f32::from(applied_delta_y);
    if delta_y == 0.0 {
        return false;
    }
    let max_y = f32::from(scroll.max_offset().y).max(0.0);
    if max_y <= 0.0 {
        return false;
    }
    let after_y = f32::from(scroll.offset().y);
    let before_y = (after_y - delta_y).clamp(-max_y, 0.0);
    let next_y = (before_y + delta_y).clamp(-max_y, 0.0);
    let consumed = (next_y - before_y).abs() > f32::EPSILON;
    if consumed {
        cx.stop_propagation();
    }
    consumed
}

/// 渲染差异块单侧面板，超长文本在有限高度内滚动并保留高亮背景。
#[allow(clippy::too_many_arguments)]
fn render_side_panel(
    label: SharedString,
    rows: &[Vec<(String, bool)>],
    highlight: Hsla,
    background: Hsla,
    border: Hsla,
    text_color: Hsla,
    small_size: f32,
    scroll_id: &'static str,
    scroll_handle: ScrollHandle,
) -> AnyElement {
    let rows = rows.to_vec();
    let nested_scroll = scroll_handle.clone();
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
                    claim_nested_vertical_scroll(&nested_scroll, event, window.line_height(), cx);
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
fn render_preview_panel(
    review: &DiffReview,
    preview: &str,
    theme: &Theme,
    strings: &I18nStrings,
    small_size: f32,
    scroll_handle: ScrollHandle,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let bounded = truncate_to_char_boundary(preview, MAX_PREVIEW_RENDER_BYTES);
    let truncated = bounded.len() < preview.len();
    let nested_scroll = scroll_handle.clone();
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
                    claim_nested_vertical_scroll(&nested_scroll, event, window.line_height(), cx);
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
fn render_degraded_summary(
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
fn append_review_actions(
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
