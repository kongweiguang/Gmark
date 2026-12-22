// @author kongweiguang

//! 纯净 `MarkdownView` 视图渲染器（Live / Source / Preview / Split）。
//!
//! 约束：
//! - 零裸色：全部表面背景、分隔线、焦点色与查找高亮消费 `ThemeColors` 与 `WorkbenchThemeTokens::material(...)`；
//! - 零自绘全屏弹窗：所有模态与上下文浮层由 `overlays.rs` 经 `PaneItemEvent::RequestOverlay` 交由 `Workbench` 承载；
//! - 全部 `svg()` 显式 `.text_color(...)`；单行输入全部使用 `gmark_ui::text::TextInput` + `text_input_host`。

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::blocks::render::quote_edges::QuoteGroupEdgeStore;
use crate::find_replace::{FindReplaceBarCallbacks, render_find_replace_bar};
use gmark_plugin_sdk::{NoticeLevel, OverlayRequest};
use gmark_ui::actions::{
    Copy, CopyAsMarkdown, Cut, DismissTransientUi, FocusNext, FocusPrev, IndentBlock, Newline,
    OutdentBlock, SelectAll,
};
use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, Context, Focusable as _, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Styled, Window, div, prelude::*, px, relative,
};

use super::layout_cache_wiring::layout_view_for_mode;
use super::render_virtual::{VirtualRowRenderContext, render_virtual_row};
use super::shared_doc::markdown_encoding_label;
use super::{MarkdownView, MarkdownViewMode};

impl MarkdownView {
    /// 渲染 `MarkdownView` 顶层正文容器，并在渲染入口刷新待投递的 `OverlayStack` 请求队列。
    pub(super) fn render_markdown_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.link_completion.is_some() && self.pending_overlay_requests.is_empty() {
            let stale = self.link_completion.as_ref().is_some_and(|state| {
                if self.view_mode != MarkdownViewMode::Live {
                    return true;
                }
                let Some(block) = self.tree.block_entity_by_id(state.block_id) else {
                    return true;
                };
                if block.read(cx).focus_handle.is_focused(window) {
                    return false;
                }
                // 模态弹窗打开时焦点暂存到弹窗控件，不能因此丢掉未失效的补全会话；
                // 只有焦点切到本视图其它块/表格单元格或视图根时，才按焦点离开原块清理。
                self.focus_handle.is_focused(window)
                    || self
                        .tree
                        .visible_blocks()
                        .iter()
                        .any(|visible| visible.entity.read(cx).focus_handle.is_focused(window))
                    || self
                        .table_cells
                        .values()
                        .any(|binding| binding.cell.read(cx).focus_handle.is_focused(window))
            });
            if stale {
                self.link_completion = None;
                self.queue_overlay_request(OverlayRequest::DismissTransient);
            }
        }
        self.flush_pending_overlay_requests(window, cx);
        if self.source_surface.read(cx).has_pending_pane_events() {
            self.source_surface.update(cx, |source, cx| {
                source.flush_pending_pane_events(window, cx);
            });
        }
        if crate::settings::MarkdownEditorSettings::spell_check(cx) != self.last_spell_check_enabled
        {
            self.sync_spellcheck_state(cx);
        }
        if !matches!(
            self.view_mode,
            MarkdownViewMode::Live | MarkdownViewMode::Preview | MarkdownViewMode::Split
        ) {
            self.suspend_render_assets(cx);
        }
        self.sync_reading_surfaces_before_render(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;

        let banner = self.render_top_banner(cx);
        let find_bar = self.render_find_bar(cx);
        let go_to_bar = self.render_go_to_bar(cx);
        let body = match self.view_mode {
            MarkdownViewMode::Live => {
                self.render_rendered_column("markdown-live-surface", window, cx)
            }
            MarkdownViewMode::Preview => {
                self.render_rendered_column("markdown-preview-surface", window, cx)
            }
            MarkdownViewMode::Source => div()
                .id("markdown-source-surface")
                .debug_selector(|| "markdown-source-surface".to_owned())
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .flex_1()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(self.source_surface.clone())
                .into_any_element(),
            MarkdownViewMode::Split => div()
                .id("markdown-split-surface")
                .debug_selector(|| "markdown-split-surface".to_owned())
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .flex_1()
                .flex()
                .flex_col()
                .overflow_hidden()
                .child(self.split_host.clone())
                .into_any_element(),
        };

        let view_id_key = self.item_id.as_uuid().as_u128() as u64;
        div()
            .id(("markdown-view", view_id_key))
            .debug_selector(|| format!("markdown-view-{}", self.view_mode.as_session_str()))
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &DismissTransientUi, _, cx| {
                if this.pending_context_paste_target.take().is_some() {
                    cx.propagate();
                    return;
                }
                if this.cancel_workspace_link_completion(cx)
                    || crate::blocks::dismiss_all_transient_block_menus(cx)
                {
                    cx.refresh_windows();
                    cx.notify();
                } else {
                    cx.propagate();
                }
            }))
            .capture_action(cx.listener(|this, _: &FocusPrev, window, cx| {
                if this.handle_workspace_link_completion_key("up", window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &FocusNext, window, cx| {
                if this.handle_workspace_link_completion_key("down", window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &Newline, window, cx| {
                if this.handle_workspace_link_completion_key("enter", window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &IndentBlock, window, cx| {
                if this.handle_workspace_link_completion_key("tab", window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &OutdentBlock, window, cx| {
                if this.handle_workspace_link_completion_key("shift-tab", window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                if this.handle_workspace_link_completion_key("escape", window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if modifiers.control || modifiers.platform || modifiers.alt || modifiers.function {
                    return;
                }
                let key = match (event.keystroke.key.as_str(), modifiers.shift) {
                    ("up", false) => "up",
                    ("down", false) => "down",
                    ("enter", false) => "enter",
                    ("tab", false) => "tab",
                    ("tab", true) => "shift-tab",
                    ("escape", _) => "escape",
                    _ => return,
                };
                if this.handle_workspace_link_completion_key(key, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .relative()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(wb.editor_surface)
            .text_color(wb.text_primary)
            .children(banner)
            .child(
                // 保持 Flex 列而非默认 Display::Block：Taffy 0.9.0 在 Block 测宽阶段会缓存
                // `known_dimensions.width = None` 下的布局，导致代码块/公式/Mermaid 塌缩为固有窄宽。
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(body)
                    .children(find_bar)
                    .children(go_to_bar),
            )
            .into_any_element()
    }

    fn render_top_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let ui = crate::i18n::markdown_strings(cx);
        if let Some(pending) = self.pending_live_recovery.as_ref() {
            let detail = pending.reason.clone();
            let title = ui.live_recovery_title;
            let retry_label = ui.live_recovery_retry;
            let copy_label = ui.live_recovery_copy;
            let copy_success = ui.live_recovery_copy_success;
            let copy_failed = ui.live_recovery_copy_failed;
            let retry_failed = ui.live_recovery_retry_failed;
            return Some(
                div()
                    .id("markdown-live-recovery-banner")
                    .debug_selector(|| "markdown-live-recovery-banner".to_owned())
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
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(format!("{title}: {detail}")),
                    )
                    .child(
                        div()
                            .id("markdown-live-recovery-retry")
                            .debug_selector(|| "markdown-live-recovery-retry".to_owned())
                            .flex_none()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .bg(wb.accent)
                            .text_color(wb.text_inverse)
                            .cursor_pointer()
                            .child(retry_label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.retry_pending_recovery_commit(cx) {
                                    this.emit_dirty_changed(window, cx);
                                } else {
                                    this.emit_notice_deferred(
                                        NoticeLevel::Warning,
                                        retry_failed,
                                        window,
                                        cx,
                                    );
                                }
                            })),
                    )
                    .child(
                        div()
                            .id("markdown-live-recovery-copy")
                            .debug_selector(|| "markdown-live-recovery-copy".to_owned())
                            .flex_none()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .bg(wb.solid_surface)
                            .border(px(1.0))
                            .border_color(wb.border_subtle)
                            .text_color(wb.text_primary)
                            .cursor_pointer()
                            .child(copy_label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if this.backup_pending_recovery_to_clipboard(cx) {
                                    this.emit_notice_deferred(
                                        NoticeLevel::Info,
                                        copy_success,
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.emit_notice_deferred(
                                        NoticeLevel::Warning,
                                        copy_failed,
                                        window,
                                        cx,
                                    );
                                }
                            })),
                    )
                    .into_any_element(),
            );
        }
        if self.encoding_read_only_locked {
            let label = markdown_encoding_label(&self.encoding());
            return Some(
                div()
                    .id("markdown-encoding-banner")
                    .debug_selector(|| "markdown-encoding-banner".to_owned())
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
                    .child(ui.format_encoding_banner(&label))
                    .child(
                        div()
                            .id("markdown-convert-utf8-btn")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .bg(wb.accent)
                            .text_color(wb.text_inverse)
                            .cursor_pointer()
                            .child(ui.convert_to_utf8)
                            .on_click(cx.listener(|this, _, window, cx| {
                                match this.unlock_encoding_convert_to_utf8(cx) {
                                    Ok(()) => {
                                        this.emit_pane_event(
                                            gmark_plugin_sdk::PaneItemEvent::DirtyChanged {
                                                item_id: this.item_id,
                                                dirty: this.is_dirty(),
                                            },
                                            window,
                                            cx,
                                        );
                                    }
                                    Err(error) => {
                                        this.error = Some(error.to_string().into());
                                        this.emit_notice_deferred(
                                            NoticeLevel::Error,
                                            error.to_string(),
                                            window,
                                            cx,
                                        );
                                        cx.notify();
                                    }
                                }
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(error) = &self.error {
            return Some(
                div()
                    .id("markdown-error-banner")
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
        None
    }
}

mod controls;
