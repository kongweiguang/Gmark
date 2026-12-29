// @author kongweiguang

use super::*;

impl ConflictDiffTabView {
    /// 处理编辑器委托给宿主的操作（撤销/重做/Enter/剪贴板/行操作）：统一走模型编辑管线并
    /// 在完成后一次性回写文本与选区，避免 `Entity` 订阅回调重入或手改漏记。
    pub(super) fn handle_editor_host_action(
        &mut self,
        action: SourceLineHostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.can_edit_draft() {
            return;
        }
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let (selection, reversed) = {
            let line = editor.read(cx);
            (line.selected_range(), line.selection_reversed())
        };
        match action {
            SourceLineHostAction::Undo | SourceLineHostAction::Redo => {
                if editor.read(cx).has_ime_composition() {
                    editor.update(cx, |line, cx| {
                        let _ = line.finish_ime_composition(window, cx);
                    });
                    return;
                }
                let result = if matches!(action, SourceLineHostAction::Undo) {
                    self.model.undo()
                } else {
                    self.model.redo()
                };
                if let Some(result) = result {
                    let caret = clamp_caret(self.model.draft_text(), result.range.end);
                    self.sync_editor_after_model(Some(caret..caret), cx);
                    self.report_dirty_if_changed(cx);
                    cx.notify();
                }
            }
            SourceLineHostAction::InsertNewline => {
                self.apply_editor_edit(selection, "\n", None, cx);
            }
            SourceLineHostAction::Copy => {
                self.copy_editor_selection(&editor, &selection, cx);
            }
            SourceLineHostAction::Cut => {
                if self.copy_editor_selection(&editor, &selection, cx) {
                    self.apply_editor_edit(
                        selection.clone(),
                        "",
                        Some(selection.start..selection.start),
                        cx,
                    );
                }
            }
            SourceLineHostAction::Paste => {
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(text) = item.text()
                {
                    let normalized = normalize_pasted_newlines(&text);
                    self.apply_editor_edit(selection, &normalized, None, cx);
                }
            }
            SourceLineHostAction::SelectAll => {
                editor.update(cx, |line, cx| {
                    let len = line.text().len();
                    line.set_selection(0..len, false, cx);
                });
            }
            SourceLineHostAction::LineOperation(operation) => {
                // 编辑器的 Tab/Shift+Tab 在 BlockEditor 上下文中先绑定为缩进动作；
                // 在 Diff 结果编辑区把它们转为工具条焦点循环，避免用户被困在编辑器或误改缩进。
                match operation {
                    LineOperation::Indent => self.cycle_tab_focus(false, window, cx),
                    LineOperation::Outdent => self.cycle_tab_focus(true, window, cx),
                    _ => {
                        let text = self.model.draft_text().to_owned();
                        if let Some(edit) =
                            plan_line_operation(&text, selection.clone(), reversed, operation)
                        {
                            self.apply_editor_edit(
                                edit.range,
                                &edit.replacement,
                                Some(edit.selection),
                                cx,
                            );
                        }
                    }
                }
            }
            SourceLineHostAction::MoveToDocumentStart { .. } => {
                self.sync_editor_after_model(Some(0..0), cx);
                cx.notify();
            }
            SourceLineHostAction::MoveToDocumentEnd { .. } => {
                let caret = clamp_caret(self.model.draft_text(), self.model.draft_text().len());
                self.sync_editor_after_model(Some(caret..caret), cx);
                cx.notify();
            }
            // 单个 SourceLine 已含全部硬行；剩余边界/翻页动作不改变草稿，保持 no-op。
            SourceLineHostAction::MoveUp { .. }
            | SourceLineHostAction::MoveDown { .. }
            | SourceLineHostAction::MoveLeftBoundary { .. }
            | SourceLineHostAction::MoveRightBoundary { .. }
            | SourceLineHostAction::PageUp { .. }
            | SourceLineHostAction::PageDown { .. }
            | SourceLineHostAction::BackspaceAtStart
            | SourceLineHostAction::DeleteAtEnd => {}
        }
    }

    /// 通过模型执行一次来自编辑器的显式编辑并同步回编辑器与选区，失败时回滚到权威文本。
    pub(super) fn apply_editor_edit(
        &mut self,
        range: Range<usize>,
        replacement: &str,
        preferred_selection: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        let Some(result) = self.model.apply_user_edit(range, replacement) else {
            self.sync_editor_after_model(None, cx);
            cx.notify();
            return;
        };
        let selection = match preferred_selection {
            Some(selection) => clamp_selection(self.model.draft_text(), selection),
            None => {
                let caret = clamp_caret(self.model.draft_text(), result.range.end);
                caret..caret
            }
        };
        self.sync_editor_after_model(Some(selection), cx);
        self.report_dirty_if_changed(cx);
        cx.notify();
    }

    /// 复制编辑器当前选区到剪贴板；空选区不覆盖剪贴板并返回 false。
    pub(super) fn copy_editor_selection(
        &self,
        editor: &Entity<SourceLine>,
        selection: &Range<usize>,
        cx: &mut Context<Self>,
    ) -> bool {
        if selection.is_empty() {
            return false;
        }
        let Some(selected) = editor
            .read(cx)
            .text()
            .get(selection.clone())
            .map(ToOwned::to_owned)
        else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(selected));
        true
    }

    /// 触发“合并并保存”：模型通过门禁后冻结绑定与草稿，后台调用端口；结果按保存代次
    /// 安装，成功自动关闭 Diff 标签并回焦原文档，失败/过期保留草稿与错误。
    pub(super) fn request_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(request) = self.model.begin_save() else {
            return;
        };
        self.save_generation = self.save_generation.wrapping_add(1);
        let generation = self.save_generation;
        let port = Arc::clone(&self.port);
        self.sync_editor_after_model(None, cx);
        cx.notify();
        let task: Task<()> = cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move { port.save_resolved(request) })
                .await;
            let _ = weak.update_in(cx, |view, window, cx| {
                view.finish_save(generation, result, window, cx);
            });
        });
        task.detach();
    }

    /// 安装保存结果：成功回执刷新为已保存并关闭标签；失败分类记录可重试或过期状态，
    /// 任何失败都只更新状态和提示，绝不丢弃草稿或自动重排比较。
    pub(super) fn finish_save(
        &mut self,
        generation: u64,
        result: Result<ConflictSaveOutcome, ConflictSaveError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if generation != self.save_generation {
            return;
        }
        match result {
            Ok(outcome) => {
                self.model.finish_save_ok(outcome);
                self.report_dirty_if_changed(cx);
                self.sync_editor_after_model(None, cx);
                self.close_tab_and_focus_origin(window, cx);
            }
            Err(error) => {
                self.model.finish_save_error(error);
                self.report_dirty_if_changed(cx);
                self.sync_editor_after_model(None, cx);
                cx.notify();
            }
        }
    }

    /// 保存成功后延后一拍关闭自己并切回仍挂载的原文档标签：当前仍处于视图更新回调内，
    /// 若立即走 Workbench 关闭路径会再次读取自身 `can_detach` 造成重入 panic，因此先通过
    /// `window.defer` 退出更新栈，再按正常关闭路径卸载并恢复原稿焦点。
    pub(super) fn close_tab_and_focus_origin(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak_workbench = self.workbench.clone();
        let pane_id = self.pane_id;
        let tab_id = self.tab_id;
        let document_id = self.model.request().document_id;
        window.defer(cx, move |window, cx| {
            let Some(workbench_entity) = weak_workbench.upgrade() else {
                return;
            };
            workbench_entity.update(cx, |workbench, workbench_cx| {
                let origin = {
                    let focused = workbench.focused_pane_id();
                    let mut fallback = None;
                    for (pane, entry) in workbench.pane_tree().all_tabs() {
                        if entry.item.shared_document_id(workbench_cx) == Some(document_id) {
                            if pane == focused {
                                fallback = Some((pane, entry.tab_id));
                                break;
                            }
                            if fallback.is_none() {
                                fallback = Some((pane, entry.tab_id));
                            }
                        }
                    }
                    fallback
                };
                let _ = workbench.request_close_tab(pane_id, tab_id, window, workbench_cx);
                if let Some((pane, tab)) = origin {
                    let _ = workbench.set_active_tab(pane, tab, window, workbench_cx);
                }
            });
        });
    }

    /// 对当前活动块应用逐块选择，更新编辑器高亮/光标并同步标签脏点；被拒绝时回滚到权威草稿。
    pub(super) fn apply_block_choice(
        &mut self,
        index: usize,
        choice: BlockChoice,
        cx: &mut Context<Self>,
    ) {
        match self.model.apply_block_choice(index, choice) {
            Ok(result) => {
                let caret = clamp_caret(self.model.draft_text(), result.range.end);
                self.sync_editor_after_model(Some(caret..caret), cx);
                self.report_dirty_if_changed(cx);
            }
            Err(_) => {
                self.sync_editor_after_model(None, cx);
            }
        }
        cx.notify();
    }

    /// 上下跳转差异块：不循环；窄窗滚动行内差异，宽窗同步把磁盘行与结果编辑器的
    /// 对应位置滚入视口，避免长文档只移动活动块却看不到任一侧目标。
    pub(super) fn navigate_block(
        &mut self,
        next: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = if next {
            self.model.next_block()
        } else {
            self.model.previous_block()
        };
        if let Some(index) = target {
            self.inline_scroll.scroll_to_item(index);
            if let Some(block) = self.model.block(index).cloned() {
                let disk_line = block
                    .new_lines
                    .start
                    .min(MAX_DISK_RENDER_LINES.saturating_sub(1));
                self.disk_scroll.scroll_to_item(disk_line);
                let draft_text = self.model.draft_text().to_owned();
                let target_line = match block.draft_range.as_ref() {
                    Some(range) => line_index_at_offset(&draft_text, range.start),
                    None => block
                        .old_lines
                        .start
                        .min(display_source_lines(&draft_text).len().saturating_sub(1)),
                };
                self.scroll_editor_to_line(&draft_text, target_line, window, cx);
            }
            cx.notify();
        }
    }

    /// 把结果编辑器滚动到指定硬行附近；只在目标当前不在视口时移动，避免短文档
    /// 导航时无谓跳动，长文档则以 1/4 视口留白定位，保证软折行后的目标行仍可见。
    pub(super) fn scroll_editor_to_line(
        &mut self,
        text: &str,
        line_index: usize,
        window: &mut Window,
        cx: &App,
    ) {
        let small_size = self.last_small_size;
        let row_height = diff_row_height(small_size);
        let row_height_px = px(row_height);
        let editor_width = self.editor_width_slot.get();
        let hard_line_count = display_source_lines(text).len().max(1);
        let font_size_px = px(small_size);
        let gutter_width = source_line_number_gutter_width(hard_line_count, font_size_px);
        let target_y = if editor_width > 1.0 && !text.is_empty() {
            let wrap_width = (editor_width - f32::from(gutter_width)).max(1.0);
            let font_spec = diff_editor_font_spec(cx);
            let default_font = window.text_style().font();
            let style_font = Font {
                family: font_spec.family.unwrap_or(default_font.family),
                fallbacks: font_spec.fallbacks.or(default_font.fallbacks),
                ..default_font
            };
            let run = TextRun {
                len: text.len(),
                font: style_font,
                color: Hsla {
                    h: 0.0,
                    s: 0.0,
                    l: 0.0,
                    a: 1.0,
                },
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_text(
                    SharedString::from(text.to_owned()),
                    font_size_px,
                    &[run],
                    Some(px(wrap_width)),
                    None,
                )
                .ok()
                .and_then(|lines| {
                    let line_count = lines.len();
                    let clamped = line_index.min(line_count.saturating_sub(1));
                    lines.iter().take(clamped).try_fold(0.0_f32, |top, line| {
                        let height = f32::from(line.size(row_height_px).height);
                        (height > 0.0).then_some(top + height)
                    })
                })
                .unwrap_or(line_index as f32 * row_height)
        } else {
            line_index as f32 * row_height
        };
        let offset_top = -f32::from(self.draft_scroll.offset().y);
        let viewport_height =
            f32::from(self.draft_scroll.bounds().size.height).max(row_height * 6.0);
        if target_y >= offset_top && target_y + row_height <= offset_top + viewport_height {
            return;
        }
        let max_scroll = (-f32::from(self.draft_scroll.max_offset().y)).max(0.0);
        let desired = (target_y - viewport_height * 0.25).clamp(0.0, max_scroll);
        self.draft_scroll
            .set_offset(gpui::point(px(0.0), px(-desired)));
    }

    /// 从结果编辑器出发按视觉顺序循环 Tab 焦点：编辑器 → 导航/块动作 → 重新比较 → 合并保存；
    /// 只把当前可用控件放进循环，禁用或不可见的动作自动跳过，避免焦点卡在不存在按钮上。
    pub(super) fn cycle_tab_focus(
        &mut self,
        backwards: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let handles = self.tab_focus_cycle_handles(cx);
        if handles.is_empty() {
            return;
        }
        let current = handles.iter().position(|handle| handle.is_focused(window));
        let next = match (current, backwards) {
            (Some(index), false) => (index + 1) % handles.len(),
            (Some(index), true) => (index + handles.len() - 1) % handles.len(),
            (None, false) => 0,
            (None, true) => handles.len() - 1,
        };
        window.focus(&handles[next], cx);
        cx.notify();
    }

    /// 按当前可见/可用状态构建焦点顺序；编辑器始终在首位，便于从工具栏循环回编辑。
    pub(super) fn tab_focus_cycle_handles(&self, cx: &App) -> Vec<FocusHandle> {
        let mut handles = Vec::new();
        let editor_handle = self
            .editor
            .as_ref()
            .map(|editor| editor.read(cx).focus_handle(cx));
        handles.push(editor_handle.unwrap_or_else(|| self.focus_handle.clone()));
        let comparison_ready = self
            .model
            .comparison()
            .is_some_and(|comparison| comparison.result().is_some());
        let total = self.model.blocks().len();
        if comparison_ready {
            let active = self.model.active_block_index();
            if active.is_some_and(|index| index > 0) {
                handles.push(self.action_focus.prev.clone());
            }
            if active.is_some_and(|index| index + 1 < total) {
                handles.push(self.action_focus.next.clone());
            }
            if let Some(index) = active
                && self.model.can_apply_block(index)
            {
                handles.push(self.action_focus.use_disk.clone());
                handles.push(self.action_focus.keep_current.clone());
                handles.push(self.action_focus.keep_both.clone());
            }
            if self.can_recompare() {
                handles.push(self.action_focus.recompare.clone());
            }
        } else if matches!(
            self.model.load_state(),
            ConflictDiffLoadState::Failed { .. }
        ) && !self.model.capture_pending()
        {
            handles.push(self.action_focus.retry_capture.clone());
        }
        if self.model.has_rebase_conflict() && !self.model.capture_pending() {
            if self.confirm_discard {
                handles.push(self.action_focus.cancel_discard.clone());
                handles.push(self.action_focus.confirm_discard.clone());
            } else {
                handles.push(self.action_focus.discard_draft.clone());
            }
        }
        if self.model.can_save() {
            handles.push(self.action_focus.save.clone());
        }
        handles
    }

    /// 重新比较按钮与顶部工具条的启用条件；捕获中与保存中/已保存阶段都不可重复发起。
    pub(super) fn can_recompare(&self) -> bool {
        !self.model.capture_pending()
            && !matches!(
                self.model.save_state(),
                ConflictDiffSaveState::Saving | ConflictDiffSaveState::Saved { .. }
            )
    }

    /// 判断当前窗格实际宽度是否采用窄窗行内布局；未预绘制前默认宽布局，首帧后按探针修正。
    pub(super) fn use_inline_layout(&self) -> bool {
        conflict_diff_uses_inline_layout(self.width_slot.get())
    }

    /// 关闭/分离门禁：保存中禁止关闭避免写盘结果迟到丢失；编辑器存在活动 IME 组合时先完成组合。
    pub(super) fn detach_guard(&self, cx: &App) -> DetachGuard {
        if matches!(self.model.save_state(), ConflictDiffSaveState::Saving) {
            return DetachGuard::Saving;
        }
        if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.read(cx).has_ime_composition())
        {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// 脏点变化时才通知 Workbench 重绘，既保持标签脏点及时更新，也避免每次键入重绘整窗壳层。
    pub(super) fn report_dirty_if_changed(&mut self, cx: &mut Context<Self>) {
        let dirty = self.model.has_unsaved_draft();
        if dirty == self.last_reported_dirty {
            return;
        }
        self.last_reported_dirty = dirty;
        if let Some(workbench) = self.workbench.upgrade() {
            workbench.update(cx, |_workbench, cx| cx.notify());
        }
    }
}

impl Focusable for ConflictDiffTabView {
    /// 标签根焦点句柄供 Workbench 切换标签时聚焦；实际文本输入可点击进入结果编辑器。
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for ConflictDiffTabView {
    /// 释放时同步清理本窗口登记项，避免已关闭标签继续接收陈旧标记或占用弱引用槽位。
    fn drop(&mut self) {
        let window_id = self.window_id;
        let document_id = self.model.request().document_id;
        CONFLICT_DIFF_TABS.with(|tabs| {
            let mut tabs = tabs.borrow_mut();
            tabs.retain(|(_, entry)| {
                entry.view.upgrade().is_some()
                    && !(entry.window_id == window_id && entry.document_id == document_id)
            });
        });
    }
}

/// `PaneItemHandle` 包装：只暴露工具标签契约，不参与共享文档租约/会话/路径路由。
pub(super) struct ConflictDiffPaneItem {
    pub(super) item_id: PaneItemId,
    pub(super) view: Entity<ConflictDiffTabView>,
}
