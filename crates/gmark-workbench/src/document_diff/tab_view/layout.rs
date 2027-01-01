// @author kongweiguang

use super::*;

impl ConflictDiffTabView {
    /// Places recovery actions for unsafe merges in the status line; the default focus is cancel, and failures never lose the draft.
    pub(super) fn render_status_line(
        &self,
        theme: &Theme,
        visual_preferences: ResolvedVisualPreferences,
        zh: bool,
        small_size: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let wb = &theme.colors.workbench;
        let (color, message) = if self.model.has_rebase_conflict() && self.confirm_discard {
            (
                wb.warning,
                pick(
                    zh,
                    "放弃比较草稿并从最新原稿重新比较？此操作不可撤销。",
                    "Discard the comparison draft and recompare from the latest original? This cannot be undone.",
                ),
            )
        } else if let Some(error) = self
            .model
            .capture_error()
            .filter(|_| self.model.has_rebase_conflict())
        {
            let message = if zh {
                SharedString::from(format!(
                    "原稿与草稿无法安全合并；草稿已保留。重比详情：{error}"
                ))
            } else {
                SharedString::from(format!(
                    "The original and draft cannot be safely merged; draft kept. Recompare details: {error}"
                ))
            };
            (wb.warning, message)
        } else if let Some(error) = self.model.capture_error() {
            (wb.warning, SharedString::from(error.to_owned()))
        } else if self.model.capture_pending() && self.model.comparison().is_some() {
            (wb.text_secondary, pick(zh, "正在重新比较…", "Recomparing…"))
        } else if self.model.is_stale() {
            let message = self.model.stale_notice().map_or_else(
                || {
                    pick(
                        zh,
                        "文件或磁盘已变化，草稿已保留；请重新比较。",
                        "File or disk changed; draft kept. Recompare to continue.",
                    )
                },
                SharedString::from,
            );
            (wb.warning, message)
        } else if let ConflictDiffSaveState::Failed { message, .. } = self.model.save_state() {
            let text = if zh {
                format!("保存失败，草稿已保留：{message}")
            } else {
                format!("Save failed; draft kept: {message}")
            };
            (wb.danger, SharedString::from(text))
        } else if self
            .model
            .blocks()
            .iter()
            .any(|block| block.draft_range.is_none())
        {
            (
                wb.warning,
                pick(
                    zh,
                    "已保留手改草稿，逐块操作已暂停；可继续编辑或重新比较。",
                    "Edited draft kept; block actions paused. Continue editing or recompare.",
                ),
            )
        } else if self
            .model
            .blocks()
            .iter()
            .any(|block| block.manually_edited)
        {
            (
                wb.warning,
                pick(
                    zh,
                    "已保留手改；已改动部分的逐块操作已暂停，可继续编辑或重新比较。",
                    "Hand edit kept; block actions paused for edited parts. Continue editing or recompare.",
                ),
            )
        } else {
            return None;
        };
        let mut row = div()
            .debug_selector(|| "conflict-diff-status-line".to_owned())
            .px(px(14.0))
            .pb(px(4.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .text_size(px(small_size))
            .text_color(color)
            .child(message);
        if self.model.has_rebase_conflict() && !self.model.capture_pending() {
            if self.confirm_discard {
                let cancel_entity = cx.entity();
                let cancel: TabAction = Rc::new(move |window, cx| {
                    cancel_entity.update(cx, |this, cx| {
                        this.confirm_discard = false;
                        if let Some(editor) = &this.editor {
                            window.focus(&editor.read(cx).focus_handle(cx), cx);
                        }
                        cx.notify();
                    });
                });
                let confirm_entity = cx.entity();
                let confirm: TabAction = Rc::new(move |window, cx| {
                    confirm_entity.update(cx, |this, cx| {
                        if this.confirm_discard {
                            this.start_capture_with_mode(true, window, cx);
                        }
                    });
                });
                row = row
                    .child(tab_button(
                        theme,
                        visual_preferences,
                        "conflict-diff-cancel-discard",
                        Some(pick(zh, "取消", "Cancel")),
                        None,
                        ButtonVariant::Ghost,
                        false,
                        &self.action_focus.cancel_discard,
                        None,
                        false,
                        cancel,
                    ))
                    .child(tab_button(
                        theme,
                        visual_preferences,
                        "conflict-diff-confirm-discard",
                        Some(pick(zh, "确认放弃并重比", "Discard and recompare")),
                        None,
                        ButtonVariant::Secondary,
                        false,
                        &self.action_focus.confirm_discard,
                        None,
                        false,
                        confirm,
                    ));
            } else {
                let entity = cx.entity();
                let ask: TabAction = Rc::new(move |window, cx| {
                    entity.update(cx, |this, cx| {
                        this.confirm_discard = true;
                        window.focus(&this.action_focus.cancel_discard, cx);
                        cx.notify();
                    });
                });
                row = row.child(tab_button(
                    theme,
                    visual_preferences,
                    "conflict-diff-discard-draft",
                    Some(pick(zh, "放弃草稿并重比…", "Discard draft and recompare…")),
                    None,
                    ButtonVariant::Ghost,
                    false,
                    &self.action_focus.discard_draft,
                    None,
                    false,
                    ask,
                ));
            }
        }
        Some(row.into_any_element())
    }

    /// Main body rendering branches: loading/failure/read-only degradation/wide-narrow comparison; the body always fills remaining height with content first.
    // Reason: the call boundary needs state and context passed separately; remove once the parameters converge into a stable context object.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_body(
        &mut self,
        theme: &Theme,
        strings: &gmark_ui::i18n::I18nStrings,
        zh: bool,
        body_size: f32,
        small_size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        match self.model.load_state() {
            ConflictDiffLoadState::Loading => {
                return div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(20.0))
                    .text_size(px(body_size))
                    .text_color(wb.text_secondary)
                    .child(pick(zh, "正在读取差异…", "Loading comparison…"))
                    .into_any_element();
            }
            ConflictDiffLoadState::Failed { message } => {
                let message = message.clone();
                let retry_disabled = self.model.capture_pending();
                let entity = cx.entity();
                let retry_activate: TabAction = Rc::new(move |window, cx| {
                    entity.update(cx, |this, cx| {
                        this.start_capture(window, cx);
                    });
                });
                let preferences = VisualPreferencesManager::resolved_in(cx);
                return div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .px(px(24.0))
                    .text_size(px(body_size))
                    .text_color(wb.text_secondary)
                    .child(div().text_center().child(message))
                    .child(tab_button(
                        theme,
                        preferences,
                        "conflict-diff-retry-capture",
                        Some(pick(zh, "重试", "Retry")),
                        None,
                        ButtonVariant::Secondary,
                        retry_disabled,
                        &self.action_focus.retry_capture,
                        None,
                        false,
                        retry_activate,
                    ))
                    .into_any_element();
            }
            ConflictDiffLoadState::Ready => {}
        }
        let Some(comparison) = self.model.comparison().cloned() else {
            return div().flex_1().min_h(px(0.0)).into_any_element();
        };
        if comparison.is_readonly() {
            let detail = comparison
                .outcome()
                .degraded()
                .map(|degraded| crate::i18n::document_diff_degraded_text(degraded, strings))
                .unwrap_or_default();
            return div()
                .id("conflict-diff-degraded-scroll")
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .px(px(14.0))
                .py(px(10.0))
                .overflow_y_scroll()
                .child(
                    div()
                        .text_size(px(body_size))
                        .text_color(wb.warning)
                        .child(crate::i18n::document_diff_readonly_label(strings)),
                )
                .child(
                    div()
                        .text_size(px(small_size))
                        .text_color(wb.text_secondary)
                        .child(detail),
                )
                .into_any_element();
        }
        if self.model.draft().is_none() {
            return div().flex_1().min_h(px(0.0)).into_any_element();
        }
        // Ensure the editor entity is mounted; the diff backdrop is drawn by the render layer reading the model
        // directly, without backwards-notifying child entities inside the render frame, avoiding repaint loops.
        let editor = self.ensure_editor(cx);
        if self.use_inline_layout() {
            self.render_inline_layout(theme, zh, small_size, editor, cx)
        } else {
            self.render_wide_layout(theme, zh, small_size, editor, cx)
        }
    }

    /// Narrow layout: the upper diff area shrinks naturally with content up to a maximum height, then scrolls
    /// internally; the lower result editing area takes the remaining height; clear `- Disk` / `+ Current`
    /// semantics without stacked cards.
    pub(super) fn render_inline_layout(
        &mut self,
        theme: &Theme,
        zh: bool,
        small_size: f32,
        editor: Entity<SourceLine>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let font_spec = diff_editor_font_spec(cx);
        let active = self.model.active_block_index();
        let blocks = self.model.blocks();
        let inline_scroll = self.inline_scroll.clone();
        let inline_children: Vec<AnyElement> = blocks
            .iter()
            .map(|block| {
                render_inline_block(
                    wb,
                    block,
                    active == Some(block.index),
                    small_size,
                    &font_spec,
                )
            })
            .collect();
        let legend = div()
            .px(px(DIFF_COLUMN_PAD_X))
            .pt(px(6.0))
            .pb(px(2.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            .text_size(px(small_size))
            .text_color(wb.text_tertiary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .when_some(font_spec.family.clone(), |el, f| el.font_family(f))
                            .when_some(font_spec.fallbacks.clone(), |el, fb| el.font_fallbacks(fb))
                            .text_color(wb.danger)
                            .child("-"),
                    )
                    .child(
                        div()
                            .text_color(wb.text_secondary)
                            .child(pick(zh, "磁盘", "Disk")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .when_some(font_spec.family.clone(), |el, f| el.font_family(f))
                            .when_some(font_spec.fallbacks.clone(), |el, fb| el.font_fallbacks(fb))
                            .text_color(wb.success)
                            .child("+"),
                    )
                    .child(
                        div()
                            .text_color(wb.text_secondary)
                            .child(pick(zh, "当前", "Current")),
                    ),
            );
        let inline_scroll_pane = div()
            .id("conflict-diff-inline-scroll")
            .debug_selector(|| "conflict-diff-inline-scroll".to_owned())
            .track_scroll(&inline_scroll)
            .flex()
            .flex_col()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_shrink(1.0)
            .overflow_y_scroll()
            .px(px(8.0))
            .py(px(4.0))
            .children(inline_children);
        let inline_section = div()
            .debug_selector(|| "conflict-diff-inline-layout".to_owned())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .min_w(px(0.0))
            .max_h(relative(INLINE_DIFF_MAX_HEIGHT_RATIO))
            .overflow_hidden()
            .child(legend)
            .child(inline_scroll_pane);
        let editor_scroll = self.draft_scroll.clone();
        let editor_host = render_editor_host(
            theme,
            small_size,
            editor,
            Rc::clone(&self.editor_width_slot),
            None,
            &font_spec,
        );
        let editor_pane = div()
            .debug_selector(|| "conflict-diff-editor-pane".to_owned())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_col()
            .border_t_1()
            .border_color(wb.border_subtle)
            .child(
                div()
                    .px(px(DIFF_COLUMN_PAD_X))
                    .pt(px(6.0))
                    .pb(px(4.0))
                    .text_size(px(small_size))
                    .text_color(wb.text_tertiary)
                    .child(pick(
                        zh,
                        "合并结果 · 可直接编辑",
                        "Merged result · editable",
                    )),
            )
            .child(
                div()
                    .id("conflict-diff-editor-scroll-inline")
                    .debug_selector(|| "conflict-diff-editor-scroll-inline".to_owned())
                    .track_scroll(&editor_scroll)
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex_col()
                    .overflow_y_scroll()
                    .px(px(DIFF_COLUMN_PAD_X))
                    .pt(px(DIFF_CONTENT_PAD_TOP))
                    .pb(px(DIFF_CONTENT_PAD_BOTTOM))
                    .child(editor_host),
            );
        div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_col()
            .overflow_hidden()
            .child(inline_section)
            .child(editor_pane)
            .into_any_element()
    }

    /// Wide layout keeps the real disk content and the editable result side by side; matching diff lines only
    /// pad visual height on the left, avoiding changes to the editor's text, selection, or hit coordinates.
    pub(super) fn render_wide_layout(
        &mut self,
        theme: &Theme,
        zh: bool,
        small_size: f32,
        editor: Entity<SourceLine>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let font_spec = diff_editor_font_spec(cx);
        let disk_scroll = self.disk_scroll.clone();
        let editor_scroll = self.draft_scroll.clone();
        let min_heights = disk_row_min_heights(
            &self.model,
            &self.backdrop_cache.borrow(),
            self.editor_width_slot.get(),
            small_size,
            &font_spec,
        );
        let disk_pane = render_disk_column(
            wb,
            zh,
            &self.model,
            small_size,
            disk_scroll,
            &min_heights,
            &font_spec,
        );
        let backdrop = render_editor_backdrop(
            theme,
            &self.model,
            small_size,
            Rc::clone(&self.backdrop_cache),
            cx.weak_entity(),
            font_spec.clone(),
        );
        let editor_host = render_editor_host(
            theme,
            small_size,
            editor,
            Rc::clone(&self.editor_width_slot),
            Some(backdrop),
            &font_spec,
        );
        let editor_pane = div()
            .debug_selector(|| "conflict-diff-editor-pane".to_owned())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .px(px(DIFF_COLUMN_PAD_X))
                    .pt(px(6.0))
                    .pb(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(small_size))
                    .text_color(wb.text_tertiary)
                    .child(
                        div()
                            .when_some(font_spec.family.clone(), |el, f| el.font_family(f))
                            .when_some(font_spec.fallbacks.clone(), |el, fb| el.font_fallbacks(fb))
                            .text_color(wb.success)
                            .child("+"),
                    )
                    .child(pick(
                        zh,
                        "当前编辑 · 可直接修改结果",
                        "Current edit · editable result",
                    )),
            )
            .child(
                div()
                    .id("conflict-diff-editor-scroll")
                    .debug_selector(|| "conflict-diff-editor-scroll".to_owned())
                    .track_scroll(&editor_scroll)
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex_col()
                    .overflow_y_scroll()
                    .px(px(DIFF_COLUMN_PAD_X))
                    .pt(px(DIFF_CONTENT_PAD_TOP))
                    .pb(px(DIFF_CONTENT_PAD_BOTTOM))
                    .child(editor_host),
            );
        div()
            .debug_selector(|| "conflict-diff-wide-layout".to_owned())
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex_row()
            .overflow_hidden()
            .child(disk_pane)
            .child(
                div()
                    .w(px(1.0))
                    .flex_shrink_0()
                    .h_full()
                    .bg(wb.border_subtle),
            )
            .child(editor_pane)
            .into_any_element()
    }
}

/// Renders a narrow-window inline diff block: `-` disk lines in Danger semantic color, `+` current-result lines
/// in Success semantic color, each row starting with a line number and marker; the active block uses only a
/// light background and a thin left bar, never cards or heavy full-block borders.
pub(super) fn render_inline_block(
    wb: &gmark_ui::theme::workbench::WorkbenchThemeTokens,
    block: &ConflictDiffBlockState,
    active: bool,
    small_size: f32,
    font_spec: &gmark_ui::text::ResolvedGpuiFont,
) -> AnyElement {
    let mut children: Vec<AnyElement> = Vec::new();
    let max_line = block.new_lines.end.max(block.old_lines.end).max(99);
    let number_width = source_line_number_digits_width(max_line, px(small_size));
    let (disk_text, disk_truncated) = truncate_preview(&block.disk_text, MAX_BLOCK_RENDER_BYTES);
    if !block.disk_text.is_empty() {
        for (offset, line) in split_render_lines(disk_text).into_iter().enumerate() {
            children.push(render_diff_line(
                wb,
                Some('-'),
                Some(block.new_lines.start + 1 + offset),
                number_width,
                line,
                Some(DiffLineTone::Danger),
                active,
                small_size,
                font_spec,
            ));
        }
        if disk_truncated {
            children.push(render_truncated_note(wb, small_size));
        }
    }
    let (local_text, local_truncated) = truncate_preview(&block.old_text, MAX_BLOCK_RENDER_BYTES);
    if !block.old_text.is_empty() {
        for (offset, line) in split_render_lines(local_text).into_iter().enumerate() {
            children.push(render_diff_line(
                wb,
                Some('+'),
                Some(block.old_lines.start + 1 + offset),
                number_width,
                line,
                Some(DiffLineTone::Success),
                active,
                small_size,
                font_spec,
            ));
        }
        if local_truncated {
            children.push(render_truncated_note(wb, small_size));
        }
    }
    if children.is_empty() {
        children.push(render_diff_line(
            wb,
            None,
            None,
            number_width,
            " ",
            None,
            active,
            small_size,
            font_spec,
        ));
    }
    div()
        .id(("conflict-diff-block", block.index))
        .debug_selector({
            let index = block.index;
            move || format!("conflict-diff-block-{index}")
        })
        .relative()
        .flex_shrink_0()
        .w_full()
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .py(px(4.0))
        .px(px(8.0))
        .rounded(px(4.0))
        .when(active, |this| this.bg(wb.accent_soft.opacity(0.35)))
        .when(active, |this| {
            this.child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .top(px(4.0))
                    .bottom(px(4.0))
                    .w(px(2.0))
                    .rounded(px(1.0))
                    .bg(wb.accent),
            )
        })
        .children(children)
        .into_any_element()
}

/// Fixed row height shared by narrow and wide comparison: a 20px floor decoupled from the theme body font size
/// guarantees both columns' `SourceLine` and read-only rows share the same baseline, avoiding per-row default
/// line-height differences accumulating into whole-line misalignment.
pub(super) fn diff_row_height(small_size: f32) -> f32 {
    (small_size.max(11.0) * 1.5).max(20.0)
}
