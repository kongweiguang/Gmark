// @author kongweiguang

//! 纯净 `MarkdownView` 视图渲染器（Live / Source / Preview / Split）。
//!
//! 约束：
//! - 零裸色：全部表面背景、分隔线、焦点色与查找高亮消费 `ThemeColors` 与 `WorkbenchThemeTokens::material(...)`；
//! - 零自绘全屏弹窗：所有模态与上下文浮层由 `overlays.rs` 经 `PaneItemEvent::RequestOverlay` 交由 `Workbench` 承载；
//! - 全部 `svg()` 显式 `.text_color(...)`；单行输入全部使用 `gmark_ui::text::TextInput` + `text_input_host`。

use std::rc::Rc;
use std::sync::Arc;

use gmark_ui::text::text_input_host;
use gmark_ui::theme::{SurfaceKind, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString,
    Styled, Window, canvas, div, prelude::*, px, relative, uniform_list,
};

use crate::find_replace::{FindReplaceBarCallbacks, render_find_replace_bar};

use super::mode::clamp_split_ratio;
use super::shared_doc::markdown_encoding_label;
use super::{MarkdownView, MarkdownViewMode};

const SPLIT_DIVIDER_HIT_WIDTH: f32 = 7.0;
const SOURCE_ROW_HEIGHT: f32 = 22.0;

impl MarkdownView {
    /// 渲染 `MarkdownView` 顶层正文容器，并在渲染入口刷新待投递的 `OverlayStack` 请求队列。
    pub(super) fn render_markdown_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.flush_pending_overlay_requests(window, cx);
        if matches!(
            self.view_mode,
            MarkdownViewMode::Live | MarkdownViewMode::Preview | MarkdownViewMode::Split
        ) {
            self.sync_render_asset_lifecycle(window, cx);
        }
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
            MarkdownViewMode::Source => self.render_source_column("markdown-source-surface", cx),
            MarkdownViewMode::Split => self.render_split_surface(window, cx),
        };

        let view_id_key = self.item_id.as_uuid().as_u128() as u64;
        div()
            .id(("markdown-view", view_id_key))
            .debug_selector(|| format!("markdown-view-{}", self.view_mode.as_session_str()))
            .track_focus(&self.focus_handle)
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
                    .child(format!(
                        "Read-only ({label}): convert to UTF-8 to enable Markdown editing."
                    ))
                    .child(
                        div()
                            .id("markdown-convert-utf8-btn")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(4.0))
                            .bg(wb.accent)
                            .text_color(wb.text_inverse)
                            .cursor_pointer()
                            .child("Convert to UTF-8")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.unlock_encoding_convert_to_utf8(cx);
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
        let input_mat = wb.material(SurfaceKind::Solid, visual_prefs);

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
                        .h(px(28.0))
                        .px(px(6.0))
                        .flex()
                        .items_center()
                        .rounded(px(5.0))
                        .bg(input_mat.background)
                        .border(px(1.0))
                        .border_color(input_mat.border)
                        .child(text_input_host(&self.go_to_input)),
                )
                .into_any_element(),
        )
    }

    fn render_rendered_column(
        &self,
        id: &'static str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let visible_blocks = self.visible_blocks_after_folds(cx);
        let max_width = theme.dimensions.centered_max_width.max(360.0);
        let is_preview = self.is_rendered_read_only();
        let focused_entity_id = visible_blocks
            .iter()
            .find(|visible| visible.entity.read(cx).focus_handle.is_focused(window))
            .map(|visible| visible.entity.entity_id());
        let rows = super::render_rows::render_grouped_document_rows(
            &visible_blocks,
            is_preview,
            focused_entity_id,
            &theme,
            cx,
        );

        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.rendered_scroll_handle)
            .px(px(40.0))
            .py(px(24.0))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(max_width))
                    .flex()
                    .flex_col()
                    .gap(px(0.0))
                    .children(rows),
            )
            .into_any_element()
    }

    fn render_source_column(&mut self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let raw_text = self.document.text();
        let lines: Vec<String> = raw_text.split('\n').map(ToOwned::to_owned).collect();
        let line_count = lines.len().max(1);
        let gutter_color = wb.text_tertiary;
        let active_bg = wb.control_hover;
        let active_line = self.active_source_line;

        let list = uniform_list(
            id,
            line_count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let mut rows = Vec::with_capacity(range.len());
                for line_idx in range {
                    let line_text = lines.get(line_idx).map(String::as_str).unwrap_or("");
                    let entity = this.ensure_source_line(line_idx, line_text, cx);
                    let mut row = div()
                        .id(("md-src-row", line_idx))
                        .w_full()
                        .h(px(SOURCE_ROW_HEIGHT))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0));
                    if line_idx == active_line {
                        row = row.bg(active_bg);
                    }
                    row = row
                        .child(
                            div()
                                .w(px(44.0))
                                .flex_shrink_0()
                                .text_right()
                                .text_size(px(12.0))
                                .text_color(gutter_color)
                                .child(SharedString::from(format!("{}", line_idx + 1))),
                        )
                        .child(div().flex_1().min_w(px(0.0)).child(entity));
                    rows.push(row.into_any_element());
                }
                rows
            }),
        )
        .size_full()
        .track_scroll(self.source_scroll_handle.clone());

        let source_id_key = self.item_id.as_uuid().as_u128() as u64;
        div()
            .id(("markdown-source-container", source_id_key))
            .debug_selector(move || id.to_owned())
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .bg(wb.editor_surface)
            .child(list)
            .into_any_element()
    }

    fn render_split_surface(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let wb = &theme.colors.workbench;
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let divider_color = wb.material(SurfaceKind::Solid, visual_prefs).border;
        let left_ratio = self.split_ratio;
        let bounds_slot = Arc::clone(&self.split_bounds);
        let bounds_probe = canvas(
            move |bounds, _, _| {
                if let Ok(mut guard) = bounds_slot.lock() {
                    *guard = Some(bounds);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        let left_source = self.render_source_column("markdown-split-source", cx);
        let right_rendered = self.render_rendered_column("markdown-split-rendered", window, cx);

        let divider = div()
            .id("markdown-split-divider")
            .debug_selector(|| "markdown-split-divider".to_owned())
            .w(px(SPLIT_DIVIDER_HIT_WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .child(div().w(px(1.0)).h_full().bg(divider_color))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                    this.split_dragging = true;
                    cx.notify();
                }),
            );

        div()
            .id("markdown-split-surface")
            .debug_selector(|| "markdown-split-surface".to_owned())
            .relative()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                if !this.split_dragging {
                    return;
                }
                let captured = this.split_bounds.lock().ok().and_then(|slot| *slot);
                let (origin_x, width) = captured
                    .map(|bounds| {
                        (
                            f32::from(bounds.origin.x),
                            f32::from(bounds.size.width).max(1.0),
                        )
                    })
                    .unwrap_or_else(|| (0.0, f32::from(window.viewport_size().width).max(1.0)));
                let ratio = (f32::from(event.position.x) - origin_x) / width;
                this.split_ratio = clamp_split_ratio(ratio);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.split_dragging {
                        this.split_dragging = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseUpEvent, _window, cx| {
                    if this.split_dragging {
                        this.split_dragging = false;
                        cx.notify();
                    }
                }),
            )
            .child(bounds_probe)
            .child(
                div()
                    .w(relative(left_ratio))
                    .h_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(left_source),
            )
            .child(divider)
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(right_rendered),
            )
            .into_any_element()
    }
}
