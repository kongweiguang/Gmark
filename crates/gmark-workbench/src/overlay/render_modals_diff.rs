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
use super::modal_focus::{ModalFocusControl, ModalFocusState, ModalScroll, modal_button};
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
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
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
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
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
// 原因：调用边界需分别传递状态与上下文；参数收敛为稳定上下文对象后移除。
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

mod panels;
use panels::*;
