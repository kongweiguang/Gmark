// @author kongweiguang

use super::*;

impl PaneItemHandle for ConflictDiffPaneItem {
    fn item_id(&self) -> PaneItemId {
        self.item_id
    }

    /// Borrows an existing non-document tool-page format so the top bar automatically hides format menus
    /// unrelated to Diff; item identification is handled by the registry in `is_conflict_diff_item`, not by this format value.
    fn format_id(&self) -> FormatId {
        FormatId::SETTINGS
    }

    /// Returns no target path, preventing workspace "open by path" from misrouting original-document requests to the Diff tab.
    fn file_path(&self, _cx: &App) -> Option<PathBuf> {
        None
    }

    /// The standalone Diff tab is not a shared-document view: it holds no lease and takes no part in multi-view counting or restore cleanup.
    fn shared_document_id(&self, _cx: &App) -> Option<DocumentId> {
        None
    }

    fn title(&self, cx: &App) -> SharedString {
        let strings = current_i18n(cx);
        SharedString::from(self.view.read(cx).model.title(is_chinese_strings(&strings)))
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.view.read(cx).model.has_unsaved_draft()
    }

    fn capabilities(&self, _cx: &App) -> DocumentCapabilities {
        DocumentCapabilities {
            selectable_text: true,
            ..DocumentCapabilities::default()
        }
    }

    fn persistence_policy(&self) -> PanePersistencePolicy {
        PanePersistencePolicy::Ephemeral
    }

    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        match cmd {
            DocumentCommand::Save => {
                let view = self.view.clone();
                view.update(cx, |view, cx| view.request_save(window, cx));
                CommandDispatchResult::Handled
            }
            DocumentCommand::Undo => {
                let changed = self.view.update(cx, |view, cx| {
                    if !view.model.can_edit_draft() {
                        return false;
                    }
                    let Some(result) = view.model.undo() else {
                        return false;
                    };
                    let caret = clamp_caret(view.model.draft_text(), result.range.end);
                    view.sync_editor_after_model(Some(caret..caret), cx);
                    view.report_dirty_if_changed(cx);
                    cx.notify();
                    true
                });
                if changed {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            DocumentCommand::Redo => {
                let changed = self.view.update(cx, |view, cx| {
                    if !view.model.can_edit_draft() {
                        return false;
                    }
                    let Some(result) = view.model.redo() else {
                        return false;
                    };
                    let caret = clamp_caret(view.model.draft_text(), result.range.end);
                    view.sync_editor_after_model(Some(caret..caret), cx);
                    view.report_dirty_if_changed(cx);
                    cx.notify();
                    true
                });
                if changed {
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Ignored
                }
            }
            _ => CommandDispatchResult::Unsupported(
                "conflict diff tab only handles save/undo/redo directly".to_owned(),
            ),
        }
    }

    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.view.read(cx).detach_guard(cx)
    }

    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        DetachedPaneState {
            item_id: self.item_id,
            format_id: self.format_id(),
            file_path: None,
            shared_document_id: None,
            dirty: self.view.read(cx).model.has_unsaved_draft(),
            view_state: WorkspaceSessionPaneViewState::default(),
        }
    }

    fn fork_view(&self, _window: &mut Window, _cx: &mut App) -> anyhow::Result<AnyPaneItem> {
        anyhow::bail!("conflict diff tab is window-scoped ephemeral and cannot be forked")
    }

    fn prepare_save(
        &self,
        _mode: SaveMode,
        _window: &mut Window,
        _cx: &mut App,
    ) -> anyhow::Result<PreparedSave> {
        Ok(PreparedSave::Unsupported(
            "conflict diff tab saves through the merge-and-save port".to_owned(),
        ))
    }

    fn discard_unsaved(
        &self,
        _expected_owned_leases: usize,
        _cx: &mut App,
    ) -> anyhow::Result<DiscardOutcome> {
        Ok(DiscardOutcome::NotDirty)
    }

    fn checkpoint_discarded_recovery(&self, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }

    fn reload_from_disk(&self, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }

    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        StatusBarContribution {
            mode_label: Some(SharedString::from(if zh { "差异" } else { "Diff" })),
            read_only: self.view.read(cx).model.is_readonly(),
            ..StatusBarContribution::default()
        }
    }

    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        OutlineContribution::default()
    }

    fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        let view = self.view.read(cx);
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        let title = view.model.title(zh);
        let blocks = view.model.blocks().len();
        let active = view.model.active_block_index().map_or(0, |index| index + 1);
        let status = if blocks == 0 {
            if zh {
                "无差异".to_owned()
            } else {
                "No differences".to_owned()
            }
        } else if zh {
            format!("差异 {active} / {blocks}")
        } else {
            format!("Change {active} / {blocks}")
        };
        let error = match view.model.save_state() {
            ConflictDiffSaveState::Failed { message, .. } => Some(message.clone()),
            _ => view.model.capture_error().map(str::to_owned),
        };
        PaneAccessibilitySnapshot {
            title,
            dirty: view.model.has_unsaved_draft(),
            status,
            error,
            busy: view.model.capture_pending()
                || matches!(view.model.save_state(), ConflictDiffSaveState::Saving),
            ..PaneAccessibilitySnapshot::default()
        }
    }

    fn dispatch_accessibility_action(
        &self,
        _action: PaneAccessibilityAction,
        _window: &mut Window,
        _cx: &mut App,
    ) -> bool {
        false
    }

    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        WorkspaceSessionPaneViewState::default()
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let (editor, fallback) = {
            let view = self.view.read(cx);
            (view.editor.clone(), view.focus_handle.clone())
        };
        match editor {
            Some(editor) => editor.read(cx).focus_handle(cx),
            None => fallback,
        }
    }

    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn icon_path(&self, _cx: &App) -> Option<SharedString> {
        Some(SharedString::from("icon/ui/files.svg"))
    }
}

impl Render for ConflictDiffTabView {
    /// Renders the full Diff tab: a single lightweight toolbar at the top (single-row left/right groups in wide
    /// windows, sensible wrapping in narrow ones), with the body switching between side-by-side comparison and
    /// inline add/delete by measured pane width; all colors and font sizes come from existing theme tokens.
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        let body_size = theme.typography.dialog_body_size.clamp(12.0, 14.0);
        let small_size = (body_size * 0.86).max(11.0);
        self.last_small_size = small_size;
        let visual_preferences = VisualPreferencesManager::resolved_in(cx);
        let width_slot = Rc::clone(&self.width_slot);
        let weak_view = cx.weak_entity();
        let bounds_probe = canvas(
            move |bounds, window, cx| {
                let width = f32::from(bounds.size.width);
                let previous = width_slot.get();
                width_slot.set(width);
                if conflict_diff_uses_inline_layout(previous)
                    != conflict_diff_uses_inline_layout(width)
                {
                    let weak = weak_view.clone();
                    window.defer(cx, move |_window, cx| {
                        let _ = weak.update(cx, |_view, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let inline = self.use_inline_layout();
        let toolbar = self.render_toolbar(&theme, visual_preferences, zh, inline, small_size, cx);
        let status_line = self.render_status_line(&theme, visual_preferences, zh, small_size, cx);
        let body = self.render_body(&theme, &strings, zh, body_size, small_size, cx);

        div()
            .id("conflict-diff-tab-root")
            .debug_selector(|| "conflict-diff-tab-root".to_owned())
            .key_context("ConflictDiffTab")
            .track_focus(&self.focus_handle)
            .when(self.confirm_discard, |root| {
                root.on_action(cx.listener(
                    |this, _: &gmark_ui::actions::DismissTransientUi, window, cx| {
                        this.confirm_discard = false;
                        if let Some(editor) = &this.editor {
                            window.focus(&editor.read(cx).focus_handle(cx), cx);
                        }
                        cx.notify();
                    },
                ))
            })
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.confirm_discard {
                    this.confirm_discard = false;
                    if let Some(editor) = &this.editor {
                        window.focus(&editor.read(cx).focus_handle(cx), cx);
                    }
                    cx.notify();
                    window.prevent_default();
                    cx.stop_propagation();
                } else if event.keystroke.key == "tab" {
                    this.cycle_tab_focus(event.keystroke.modifiers.shift, window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .text_color(wb.text_primary)
            .text_size(px(body_size))
            .child(bounds_probe)
            .child(toolbar)
            .when_some(status_line, |this, line| this.child(line))
            .child(body)
    }
}

impl ConflictDiffTabView {
    /// Top toolbar: drops the duplicate file name, groups left/right in a single wide row (navigation/block actions
    /// on the left, re-compare and the sole primary save on the right), and splits into two wrapping rows in narrow
    /// windows; status badges stay small and restrained, with only one primary action at all times.
    // Reason: the call boundary needs state and context passed separately; remove once the parameters converge into a stable context object.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_toolbar(
        &self,
        theme: &Theme,
        visual_preferences: ResolvedVisualPreferences,
        zh: bool,
        inline: bool,
        small_size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let entity = cx.entity();
        let comparison_ready = self
            .model
            .comparison()
            .is_some_and(|comparison| comparison.result().is_some());
        let total = self.model.blocks().len();
        let active = self.model.active_block_index();
        let mut left = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .min_w(px(0.0))
            .flex_wrap();
        if comparison_ready {
            let prev_disabled = active.is_none_or(|index| index == 0);
            let next_disabled = active.is_none_or(|index| index + 1 >= total);
            let prev_entity = entity.clone();
            let prev_activate: TabAction = Rc::new(move |window, cx| {
                prev_entity.update(cx, |this, cx| {
                    this.navigate_block(false, window, cx);
                });
            });
            let next_entity = entity.clone();
            let next_activate: TabAction = Rc::new(move |window, cx| {
                next_entity.update(cx, |this, cx| {
                    this.navigate_block(true, window, cx);
                });
            });
            left = left
                .child(tab_button(
                    theme,
                    visual_preferences,
                    "conflict-diff-prev",
                    None,
                    Some("icon/ui/chevron-up.svg"),
                    ButtonVariant::Ghost,
                    prev_disabled,
                    &self.action_focus.prev,
                    Some(pick(zh, "上一处", "Previous")),
                    false,
                    prev_activate,
                ))
                .child(tab_button(
                    theme,
                    visual_preferences,
                    "conflict-diff-next",
                    None,
                    Some("icon/ui/chevron-down.svg"),
                    ButtonVariant::Ghost,
                    next_disabled,
                    &self.action_focus.next,
                    Some(pick(zh, "下一处", "Next")),
                    false,
                    next_activate,
                ));
            let active_position = active.map_or(0, |index| index + 1);
            let count_label = if total == 0 {
                pick(zh, "无差异", "No differences")
            } else {
                SharedString::from(crate::i18n::document_diff_nav_label(
                    active_position,
                    total,
                    &current_i18n(cx),
                ))
            };
            left = left.child(
                div()
                    .debug_selector(|| "conflict-diff-count".to_owned())
                    .px(px(4.0))
                    .flex_shrink_0()
                    .text_size(px(small_size))
                    .text_color(wb.text_secondary)
                    .child(count_label),
            );
        }
        // Draft dirty state is shown directly by the tab's blue dot and the result editor; the toolbar no longer
        // inserts "draft changed" text, avoiding a badge widening the left group on first selection/typing and
        // shifting buttons and mouse hit positions horizontally.
        if self.model.is_stale() {
            left = left.child(
                div()
                    .debug_selector(|| "conflict-diff-stale-badge".to_owned())
                    .flex_shrink_0()
                    .text_size(px(small_size))
                    .text_color(wb.warning)
                    .child(pick(zh, "已过期", "Stale")),
            );
        }
        let inline_choices = if inline {
            active.map(|index| self.render_choice_buttons(theme, visual_preferences, zh, index, cx))
        } else {
            None
        };
        if !inline
            && comparison_ready
            && let Some(index) = active
        {
            left = left
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(16.0))
                        .mx(px(4.0))
                        .flex_shrink_0()
                        .bg(wb.border_subtle),
                )
                .child(self.render_choice_buttons(theme, visual_preferences, zh, index, cx));
        }
        let saving = matches!(self.model.save_state(), ConflictDiffSaveState::Saving);
        let save_label = pick(
            zh,
            if saving {
                "正在保存…"
            } else {
                "合并并保存"
            },
            if saving { "Saving…" } else { "Merge & Save" },
        );
        let recompare_entity = entity.clone();
        let recompare_activate: TabAction = Rc::new(move |window, cx| {
            recompare_entity.update(cx, |this, cx| {
                this.start_capture(window, cx);
            });
        });
        let save_entity = entity.clone();
        let save_activate: TabAction = Rc::new(move |window, cx| {
            save_entity.update(cx, |this, cx| {
                this.request_save(window, cx);
            });
        });
        let right = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .child(tab_button(
                theme,
                visual_preferences,
                "conflict-diff-recompare",
                Some(pick(zh, "重新比较", "Recompare")),
                Some("icon/ui/refresh.svg"),
                ButtonVariant::Ghost,
                !self.can_recompare(),
                &self.action_focus.recompare,
                None,
                false,
                recompare_activate,
            ))
            .child(tab_button(
                theme,
                visual_preferences,
                "conflict-diff-save",
                Some(save_label),
                None,
                ButtonVariant::Primary,
                !self.model.can_save(),
                &self.action_focus.save,
                None,
                false,
                save_activate,
            ));
        if inline {
            let top_row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .flex_wrap()
                .min_w(px(0.0))
                .child(left)
                .child(right);
            let mut column = div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .min_w(px(0.0))
                .px(px(DIFF_COLUMN_PAD_X))
                .pt(px(8.0))
                .pb(px(6.0))
                .child(top_row);
            if let Some(choices) = inline_choices {
                column = column.child(choices);
            }
            return column.into_any_element();
        }
        div()
            .debug_selector(|| "conflict-diff-toolbar".to_owned())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .min_w(px(0.0))
            .px(px(DIFF_COLUMN_PAD_X))
            .pt(px(8.0))
            .pb(px(6.0))
            .child(left)
            .child(right)
            .into_any_element()
    }

    /// Per-block choice button group: selected items use a secondary outline and check icon, unselected items stay
    /// ghost-styled, and disabled items are grayed out and excluded from the Tab cycle; all actions only update
    /// the draft and never write to disk directly.
    pub(super) fn render_choice_buttons(
        &self,
        theme: &Theme,
        visual_preferences: ResolvedVisualPreferences,
        zh: bool,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_choice = self.model.block(index).and_then(|block| block.choice);
        let action_enabled = self.model.can_apply_block(index);
        let entity = cx.entity();
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .flex_wrap()
            .min_w(px(0.0));
        let choices = [
            (
                "conflict-diff-use-disk",
                BlockChoice::KeepIncoming,
                "采用磁盘",
                "Use Disk",
                &self.action_focus.use_disk,
            ),
            (
                "conflict-diff-keep-current",
                BlockChoice::KeepLocal,
                "保留当前",
                "Keep Current",
                &self.action_focus.keep_current,
            ),
            (
                "conflict-diff-keep-both",
                BlockChoice::KeepBoth,
                "两者保留",
                "Keep Both",
                &self.action_focus.keep_both,
            ),
        ];
        for (id, choice, zh_label, en_label, focus) in choices {
            let selected = active_choice == Some(choice);
            let choice_entity = entity.clone();
            let activate: TabAction = Rc::new(move |_window, cx| {
                choice_entity.update(cx, |this, cx| {
                    this.apply_block_choice(index, choice, cx);
                });
            });
            row = row.child(tab_button(
                theme,
                visual_preferences,
                id,
                Some(pick(zh, zh_label, en_label)),
                selected.then_some("icon/ui/check.svg"),
                if selected {
                    ButtonVariant::Secondary
                } else {
                    ButtonVariant::Ghost
                },
                !action_enabled,
                focus,
                None,
                true,
                activate,
            ));
        }
        row.into_any_element()
    }
}
