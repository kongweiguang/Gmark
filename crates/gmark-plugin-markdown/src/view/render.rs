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
                .child(self.source_surface.clone())
                .into_any_element(),
            MarkdownViewMode::Split => div()
                .id("markdown-split-surface")
                .debug_selector(|| "markdown-split-surface".to_owned())
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .flex_1()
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

    fn render_find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let weak = cx.entity().downgrade();
        let callbacks = FindReplaceBarCallbacks {
            on_toggle_case: {
                let weak = weak.clone();
                Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.toggle_find_option(
                            |opts| opts.case_sensitive = !opts.case_sensitive,
                            cx,
                        );
                    });
                })
            },
            on_toggle_word: {
                let weak = weak.clone();
                Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.toggle_find_option(|opts| opts.whole_word = !opts.whole_word, cx);
                    });
                })
            },
            on_toggle_regex: {
                let weak = weak.clone();
                Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.toggle_find_option(|opts| opts.regex = !opts.regex, cx);
                    });
                })
            },
            on_find_prev: {
                let weak = weak.clone();
                Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        let _ = this.step_find(false, cx);
                    });
                })
            },
            on_find_next: {
                let weak = weak.clone();
                Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        let _ = this.step_find(true, cx);
                    });
                })
            },
            on_replace_one: {
                let weak = weak.clone();
                Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        let _ = this.replace_current_match(cx);
                    });
                })
            },
            on_replace_all: {
                let weak = weak.clone();
                Rc::new(move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        let _ = this.replace_all_matches(cx);
                    });
                })
            },
            on_close: Rc::new(move |window, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.close_find(window, cx);
                });
            }),
        };
        render_find_replace_bar(&self.find_state, self.is_editing_blocked(), callbacks, cx)
    }

    fn render_go_to_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.go_to_visible {
            return None;
        }
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let panel_mat = wb.material(SurfaceKind::Elevated, visual_prefs);

        Some(
            div()
                .id("markdown-goto-panel")
                .debug_selector(|| "markdown-goto-panel".to_owned())
                .absolute()
                .top(px(8.0))
                .right(px(12.0))
                .w(px(260.0))
                .max_w(relative(0.9))
                .p(px(6.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .occlude()
                .bg(panel_mat.background)
                .border(px(1.0))
                .border_color(panel_mat.border)
                .rounded(px(7.0))
                .shadow_md()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .child(text_input_host(&self.go_to_input)),
                )
                .into_any_element(),
        )
    }

    /// 渲染 Live / Preview / Split 右侧的虚拟化文档列。
    ///
    /// 行计划只在结构/折叠/聚焦空段落/代码展开状态变化时重建；普通滚动和输入只让
    /// `ListState` 构建视口附近行，并对目标块所在行调用 `remeasure_items`。
    pub(super) fn render_rendered_column(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let ms_layout = &theme.markdown_style.layout;
        let ms_typo = &theme.markdown_style.typography;
        let visible_cache = self.cached_visible_render_cache(cx);
        let virtual_mode = self.tree.is_virtual();
        let visible_blocks = &visible_cache.blocks;
        let is_preview = self.is_rendered_read_only();
        let focused_entity_id = self.active_block_id.filter(|id| {
            self.tree
                .block_entity_by_id(*id)
                .is_some_and(|block| block.read(cx).focus_handle.is_focused(window))
                || self
                    .table_cells
                    .get(id)
                    .is_some_and(|binding| binding.cell.read(cx).focus_handle.is_focused(window))
        });
        // 直接 `focus_handle.focus()` 的测试/外部入口不一定先更新 active_block_id；只在
        // 焦点不属于查找/跳转/源码等辅助输入时才回退扫描，避免查找输入每个按键都遍历全文。
        let focused_entity_id = focused_entity_id.or_else(|| {
            let auxiliary_focus = self
                .find_state
                .query_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
                || self
                    .find_state
                    .replace_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                || self
                    .go_to_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                || self
                    .source_surface
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window);
            if auxiliary_focus {
                return None;
            }
            let materialized = self.rendered_materialized_blocks(cx);
            materialized.iter().find_map(|visible| {
                visible
                    .entity
                    .read(cx)
                    .focus_handle
                    .is_focused(window)
                    .then_some(visible.entity.entity_id())
            })
        });
        let active_entity_id = focused_entity_id.or(self.active_block_id);
        let focused_key = focused_entity_id
            .and_then(|id| self.tree.block_entity_by_id(id))
            .map(|block| self.row_block_id_for_entity(&block, cx));
        let expanded_code = None;
        if self.virtual_plan_needs_rebuild(
            focused_key,
            expanded_code,
            is_preview,
            visible_cache.logical_block_count,
        ) {
            let plan = if let Some(metas) = visible_cache.logical_metas.as_ref() {
                self.build_virtual_row_plan_from_metas(
                    metas.as_ref(),
                    focused_key,
                    expanded_code,
                    is_preview,
                    cx,
                )
            } else {
                self.build_virtual_row_plan(
                    visible_blocks,
                    focused_key,
                    expanded_code,
                    is_preview,
                    cx,
                )
            };
            let quote_edges: HashMap<uuid::Uuid, (bool, bool)> = plan
                .quote_edges()
                .iter()
                .map(|(record_id, edges)| (uuid::Uuid::from_u128(*record_id), *edges))
                .collect();
            QuoteGroupEdgeStore::replace_all(quote_edges, cx);
            let focused_row = self.focused_virtual_row(&plan, focused_entity_id, cx);
            let focused_handle = focused_row.and_then(|(row, _)| {
                self.focused_virtual_row_handle(&plan, row, focused_entity_id, cx)
            });
            self.rendered_virtual
                .reconcile(plan, focused_row, |_| focused_handle.clone());
        } else {
            let focused_row =
                self.focused_virtual_row(self.rendered_virtual.plan(), focused_entity_id, cx);
            if focused_row != self.rendered_virtual.focused() {
                let focused_handle = focused_row.and_then(|(row, _)| {
                    self.focused_virtual_row_handle(
                        self.rendered_virtual.plan(),
                        row,
                        focused_entity_id,
                        cx,
                    )
                });
                self.rendered_virtual
                    .update_focused_row(focused_row, |_| focused_handle.clone());
                // 用户点击/聚焦切换优先于尚未完成的程序化行级 settle；否则旧目标
                // 会在焦点句柄替换后的临时高度上夹取滚动，把视口拖离刚编辑的行。
                if self.pending_rendered_scroll_target.is_none() {
                    self.pending_rendered_scroll_line_settle = None;
                }
            }
        }

        // 虚拟模式在计划确定后、真正构建元素前，仅为视口行与有限预取行物化根实体并释放离屏窗口。
        if virtual_mode {
            self.sync_virtual_materialization_for_render(cx);
            // 巨型表格仅为当前视口切片延迟创建单元格实体与订阅，未显示行保持逻辑占位。
            self.ensure_visible_virtual_table_cells(cx);
        }

        let scroll_mirror = self.rendered_scroll_handle.clone();
        self.rendered_virtual.sync_scroll_mirror(&scroll_mirror);

        // J：仅对视口实际物化/保活块同步排版缓存与真实稳定块 UUID 视口提示，
        // 不把离屏块作为每帧扫描对象；新进入视口的块在 render_virtual 中更新真实视图。
        let materialized = self.rendered_materialized_blocks(cx);
        let materialized_ids: Vec<u128> = materialized
            .iter()
            .map(|visible| visible.entity.read(cx).record.id.as_u128())
            .collect();
        self.sync_layout_cache_frame_with_viewport(
            &materialized,
            (!materialized_ids.is_empty()).then_some(materialized_ids.as_slice()),
            window,
            cx,
        );
        // 几何/宽度整体变化后按小批次清理离屏旧排版键并计入处理统计；真正排版仍在
        // 行进入视口时由 BlockTextElement 完成，避免一次拖拽宽度重排全文。
        drop(self.take_deferred_layout_blocks(4, cx));
        // K：在同一已物化视口集合上绑定资源需求，完成只回写反向索引目标并重测目标行。
        self.sync_render_asset_lifecycle(window, cx);

        let list_bounds = self.rendered_virtual.viewport_bounds();
        let toolbar_viewport = (f32::from(list_bounds.size.width) > 1.0
            && f32::from(list_bounds.size.height) > 1.0)
            .then_some(list_bounds);
        let viewport_height = if f32::from(list_bounds.size.height) > 1.0 {
            f32::from(list_bounds.size.height)
        } else {
            f32::from(window.viewport_size().height)
        };
        let (top_padding, bottom_padding) =
            self.rendered_vertical_padding_px(viewport_height, ms_layout.editor_padding);
        let _ = self.ensure_typewriter_caret_centered(window, cx);
        let editor_font =
            crate::settings::MarkdownEditorSettings::editor_font_family(cx).or_else(|| {
                ms_typo
                    .body_font_family
                    .as_deref()
                    .map(str::trim)
                    .filter(|family| !family.is_empty())
                    .map(|family| gpui::SharedString::from(family.to_owned()))
            });

        let mut had_explicit_scroll_target = self.pending_rendered_scroll_target.is_some()
            || self.pending_rendered_scroll_line_settle.is_some();
        if let Some(target_entity) = self.pending_rendered_scroll_target.take() {
            // 新跳转目标覆盖上一轮尚未完成的行级 settle，避免旧目标在下一帧把视口拉回。
            self.pending_rendered_scroll_line_settle = None;
            let target_line = self.pending_rendered_scroll_source_line.take();
            let target_key = if virtual_mode {
                self.tree
                    .block_entity_by_id(target_entity)
                    .map(|block| self.row_block_id_for_entity(&block, cx).entity_id)
                    .unwrap_or(target_entity.as_u64())
            } else {
                target_entity.as_u64()
            };
            let target_row = target_line
                .and_then(|line| self.rendered_slice_row_for_source_line(target_entity, line, cx))
                .or_else(|| {
                    self.rendered_virtual
                        .plan()
                        .locate_entity_row_with_order(target_key, &visible_cache.visible_order)
                })
                .or_else(|| {
                    self.focused_virtual_row(self.rendered_virtual.plan(), Some(target_entity), cx)
                        .map(|(row, _)| row)
                });
            if let Some(target_row) = target_row {
                self.rendered_virtual.scroll_to_row(target_row);
                self.sync_rendered_scroll_after_programmatic_scroll(cx);
            }
            if let Some(line) = target_line {
                let settle_entity = self.rendered_slice_target_entity(target_entity, line, cx);
                self.pending_rendered_scroll_line_settle = Some((settle_entity, line, 3));
            }
        }
        if let Some((target_entity, source_line, remaining)) =
            self.pending_rendered_scroll_line_settle.take()
        {
            let target_row =
                self.rendered_slice_row_for_source_line(target_entity, source_line, cx);
            if let Some(target_row) = target_row {
                if self.rendered_row_is_materialized(target_row) {
                    if let Some(target_y) =
                        self.rendered_slice_y_for_source_line(target_entity, source_line, cx)
                    {
                        let bounds = self.reading_viewport_bounds();
                        let viewport_top = f32::from(bounds.top());
                        let actual_y = self.reading_scroll_offset_y();
                        let max_scroll = self.reading_max_scroll_y().max(0.0);
                        let desired_y = actual_y + viewport_top - target_y;
                        // 聚焦行重挂焦点句柄时 ListState 会暂时清掉该行高度，使
                        // max_scroll 小于当前偏移；该帧不能据此夹取，否则会跳到后续切片。
                        if actual_y >= -max_scroll - 0.5 {
                            let new_y = desired_y.clamp(-max_scroll, 0.0);
                            if (new_y - actual_y).abs() > 0.5 {
                                self.set_reading_scroll_y(new_y);
                            }
                            if (new_y - desired_y).abs() > 0.5 && remaining > 1 {
                                // 列表下方未物化切片尚按估算高度参与 max_scroll，
                                // 首次校正会被夹在切片底部；下一帧新切片测量后再对齐目标行。
                                self.pending_rendered_scroll_line_settle =
                                    Some((target_entity, source_line, remaining - 1));
                                cx.notify();
                            }
                        } else if remaining > 1 {
                            // 该帧总高尚未恢复，保留待校正请求等下一次布局后再计算。
                            self.pending_rendered_scroll_line_settle =
                                Some((target_entity, source_line, remaining - 1));
                            cx.notify();
                        }
                        had_explicit_scroll_target = true;
                    } else if remaining > 1 {
                        self.pending_rendered_scroll_line_settle =
                            Some((target_entity, source_line, remaining - 1));
                    }
                } else if remaining > 1 {
                    self.pending_rendered_scroll_line_settle =
                        Some((target_entity, source_line, remaining - 1));
                }
            } else {
                had_explicit_scroll_target = true;
            }
        }
        had_explicit_scroll_target |= self.pending_rendered_scroll_line_settle.is_some();

        let active_table_chunks = self.rendered_virtual.active_table_chunks_handle();
        self.rendered_virtual.prune_table_reading_metrics(cx);
        if self.reveal_pending_table_cell(cx) {
            had_explicit_scroll_target = true;
        }

        // L：在真实 ListState 视口与已物化/保活块映射上恢复或校正阅读锚点。
        let reading_blocks = self.rendered_reading_blocks(cx);
        let reading_row_map = self.rendered_reading_row_map();
        self.finish_rendered_reading_layout(
            &reading_blocks,
            &reading_row_map,
            had_explicit_scroll_target,
            cx,
        );

        let max_width = (!theme.dimensions.content_width_unlimited)
            .then(|| ms_layout.content_max_width.max(360.0));
        let active_row_key = active_entity_id.map(|id| {
            if virtual_mode {
                self.tree
                    .block_entity_by_id(id)
                    .map(|block| crate::tree::virtual_row_key(block.read(cx).record.id.as_u128()))
                    .unwrap_or(id.as_u64())
            } else {
                id.as_u64()
            }
        });
        let render_entities = if virtual_mode {
            Rc::new(self.virtual_row_entities_for_render(cx))
        } else {
            Rc::clone(&visible_cache.entities)
        };
        let render_context = Rc::new(VirtualRowRenderContext {
            theme: Arc::clone(&theme),
            max_width,
            focus_mode: self.focus_mode,
            active_entity_id: active_row_key,
            toolbar_viewport,
            layout_view: layout_view_for_mode(self.view_mode),
            entities: render_entities,
            active_table_chunks: Rc::clone(&active_table_chunks),
        });
        let plan = self.rendered_virtual.plan_arc();
        let rendered_rows = self.rendered_virtual.begin_frame();
        let list_state = self.rendered_virtual.list_state().clone();
        let list = gpui::list(list_state, move |row_index, window, cx| {
            rendered_rows.borrow_mut().insert(row_index);
            let Some(row) = plan.as_ref().rows().get(row_index) else {
                return div().w_full().into_any_element();
            };
            render_virtual_row(row, render_context.as_ref(), window, cx)
        })
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .px(px(40.0))
        .pt(px(top_padding))
        .pb(px(bottom_padding))
        .when_some(editor_font, |this, family| this.font_family(family));

        let scrollbar = self.render_rendered_scrollbar(cx);

        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(0.0))
            .on_action(cx.listener(|this, _: &Copy, _, cx| {
                if this.cross_block_selection.is_some() {
                    let _ = this.execute_context_copy(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &CopyAsMarkdown, _, cx| {
                if this.cross_block_selection.is_some() {
                    let _ = this.execute_context_copy_markdown(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &Cut, window, cx| {
                if this.cross_block_selection.is_some() {
                    let _ = this.execute_context_cut(window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                if !this.select_all_rendered_blocks(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &DismissTransientUi, _, cx| {
                // 右键菜单目标存在时 Escape 只收起窗口级菜单并保留跨块选区，
                // 让事件继续冒泡到 Workbench 的 OverlayStack 执行关闭。
                if this.pending_context_paste_target.take().is_some() {
                    cx.propagate();
                    return;
                }
                let closed_menus = crate::blocks::dismiss_all_transient_block_menus(cx);
                if closed_menus {
                    cx.refresh_windows();
                }
                if this.cross_block_selection.is_some() {
                    this.clear_cross_block_selection(cx);
                } else if closed_menus {
                    cx.notify();
                } else {
                    cx.notify();
                    cx.propagate();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if crate::blocks::dismiss_all_transient_block_menus(cx) {
                        cx.refresh_windows();
                    }
                    this.handle_rendered_pointer_down(event, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.handle_rendered_pointer_move(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.handle_rendered_pointer_up();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.handle_rendered_pointer_up();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    if crate::blocks::dismiss_all_transient_block_menus(cx) {
                        cx.refresh_windows();
                    }
                    cx.stop_propagation();
                    this.open_blank_editor_context_menu(
                        f32::from(event.position.x),
                        f32::from(event.position.y),
                        window,
                        cx,
                    );
                }),
            )
            .child(list)
            .children(scrollbar)
            .into_any_element()
    }
}
