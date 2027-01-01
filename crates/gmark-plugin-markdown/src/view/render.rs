// @author kongweiguang

//! Pure `MarkdownView` view renderer (Live / Source / Preview / Split).
//!
//! Constraints:
//! - Zero bare colors: all surface backgrounds, separators, focus colors, and find highlights consume `ThemeColors` and `WorkbenchThemeTokens::material(...)`;
//! - Zero self-drawn fullscreen popups: all modals and context overlays are handed to `Workbench` by `overlays.rs` via `PaneItemEvent::RequestOverlay`;
//! - Every `svg()` sets `.text_color(...)` explicitly; all single-line inputs use `gmark_ui::text::TextInput` + `text_input_host`.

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
    /// Render the `MarkdownView` top-level body container and flush the pending `OverlayStack` request queue at the render entry.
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
                // While a modal dialog is open, focus is temporarily parked on dialog controls, which must not discard still-valid completion sessions;
                // only when focus moves to another block/table cell of this view or to the view root is the session cleaned up as focus having left the original block.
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
                // Keep a Flex column instead of the default Display::Block: Taffy 0.9.0 caches layout with
                // `known_dimensions.width = None` during the Block measuring pass, collapsing code blocks/formulas/Mermaid to their intrinsic narrow width.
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

impl MarkdownView {
    /// Compute the safe cursor vertical viewport `(safe_top, safe_bottom)` avoiding the bottom whitespace,
    /// shared by initial reveal decisions and minimal pixel correction as the same boundary definition.
    pub(super) fn rendered_safe_caret_bounds(
        viewport: gpui::Bounds<gpui::Pixels>,
        bottom_padding: f32,
    ) -> (gpui::Pixels, gpui::Pixels) {
        let safe_top = viewport.top();
        let safe_bottom = (viewport.bottom() - gpui::px(bottom_padding.max(0.0))).max(safe_top);
        (safe_top, safe_bottom)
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

    /// Render the virtualized document column of Live / Preview / Split right side.
    ///
    /// The row plan is only rebuilt when structure/folding/focused-empty-paragraph/code-expansion state changes; ordinary scrolling and input only let
    /// `ListState` build rows near the viewport and call `remeasure_items` for the target block's row.
    pub(super) fn render_rendered_column(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.global::<ThemeManager>().current_arc();
        let ms_layout = &theme.markdown_style.layout;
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
        // Test/external entries calling `focus_handle.focus()` directly may not update active_block_id first; fall back to scanning only when
        // focus does not belong to auxiliary inputs like find/jump/source, avoiding a full-text traversal per keystroke in the find input.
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
            let owner_id = cx.entity_id();
            QuoteGroupEdgeStore::replace_for_owner(owner_id, quote_edges, cx);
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
                // User click/focus switching wins over unfinished programmatic row-level settle; otherwise the stale target
                // would clamp scrolling at the temporary height after the focus handle is replaced, dragging the viewport away from the row just edited.
                if self.pending_rendered_scroll_target.is_none() {
                    self.pending_rendered_scroll_line_settle = None;
                }
            }
        }

        // In virtual mode, after the plan is fixed and before elements are actually built, materialize root entities only for viewport rows and bounded prefetch rows, releasing offscreen windows.
        if virtual_mode {
            self.sync_virtual_materialization_for_render(cx);
            // Giant tables lazily create cell entities and subscriptions only for the current viewport slice; undisplayed rows remain logical placeholders.
            self.ensure_visible_virtual_table_cells(cx);
        }

        let scroll_mirror = self.rendered_scroll_handle.clone();
        self.rendered_virtual.sync_scroll_mirror(&scroll_mirror);

        // J: sync typesetting caches and real stable-block-UUID viewport hints only for actually materialized/kept-alive viewport blocks,
        // never scanning offscreen blocks per frame; blocks entering the viewport update their real view in render_virtual.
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
        // After geometry/width changes, clean offscreen stale typesetting keys in small batches counted in processing stats; actual typesetting still
        // happens when rows enter the viewport in BlockTextElement, avoiding rewrapping the whole document in one width drag.
        drop(self.take_deferred_layout_blocks(4, cx));
        // K: bind resource demands on the same materialized viewport set; completion only writes back reverse-index targets and remeasures the target rows.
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
        let editor_font_spec =
            crate::view::layout_cache_wiring::editor_font_spec_for_view(&theme, cx);

        let mut had_explicit_scroll_target = self.pending_rendered_scroll_target.is_some()
            || self.pending_rendered_scroll_line_settle.is_some();
        if let Some(target_entity) = self.pending_rendered_scroll_target.take() {
            self.cancel_pending_sticky_header_jump();
            // A new jump target overrides the previous unfinished row-level settle, preventing the stale target from pulling the viewport back next frame.
            self.pending_rendered_scroll_line_settle = None;
            let target_line = self.pending_rendered_scroll_source_line.take();
            if let Some(line) = target_line {
                self.arm_table_navigation_verify_for_source_line(target_entity, line, cx);
            }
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
        let mut armed_code_reveal_settle = false;
        if let Some(reveal_entity) = self.pending_rendered_reveal_target.take() {
            let reveal_key = if virtual_mode {
                self.tree
                    .block_entity_by_id(reveal_entity)
                    .map(|block| self.row_block_id_for_entity(&block, cx).entity_id)
                    .unwrap_or(reveal_entity.as_u64())
            } else {
                reveal_entity.as_u64()
            };
            let is_code_block = self
                .tree
                .block_entity_by_id(reveal_entity)
                .is_some_and(|block| block.read(cx).kind().is_code_block());
            let reveal_row = if is_code_block {
                self.cursor_aware_virtual_row_for_entity(reveal_entity, cx)
            } else {
                None
            }
            .or_else(|| {
                self.rendered_virtual
                    .plan()
                    .locate_entity_row_with_order(reveal_key, &visible_cache.visible_order)
            })
            .or_else(|| {
                self.focused_virtual_row(self.rendered_virtual.plan(), Some(reveal_entity), cx)
                    .map(|(row, _)| row)
            });
            if let Some(row) = reveal_row {
                let row_visible = self
                    .rendered_virtual
                    .list_state()
                    .bounds_for_item(row)
                    .is_some_and(|bounds| {
                        bounds.bottom() > list_bounds.top() + px(0.5)
                            && bounds.top() < list_bounds.bottom() - px(0.5)
                    });
                let before_offset = self.rendered_virtual.scroll_offset_y();
                let scrolled_row = if is_code_block && row_visible {
                    false
                } else {
                    self.rendered_virtual.reveal_row(row, bottom_padding);
                    self.sync_rendered_scroll_after_programmatic_scroll(cx);
                    true
                };
                let after_offset = self.rendered_virtual.scroll_offset_y();
                let scrolled_this_frame =
                    scrolled_row && (after_offset - before_offset).abs() > 0.5;
                if is_code_block {
                    let viewport = self.rendered_virtual.viewport_bounds();
                    let (safe_top, safe_bottom) =
                        Self::rendered_safe_caret_bounds(viewport, bottom_padding);
                    let caret_bounds = self
                        .tree
                        .block_entity_by_id(reveal_entity)
                        .and_then(|block| block.read(cx).active_range_or_cursor_bounds());
                    if !scrolled_this_frame
                        && f32::from(viewport.size.height) > 1.0
                        && let Some(caret) = caret_bounds
                    {
                        // When the oversized slice is mounted and no row-level jump happened this frame, pull the real cursor into the safe viewport with a minimal pixel delta.
                        let delta = if caret.top() < safe_top {
                            f32::from(caret.top() - safe_top)
                        } else if caret.bottom() > safe_bottom {
                            f32::from(caret.bottom() - safe_bottom)
                        } else {
                            0.0
                        };
                        if delta.abs() > 0.5 {
                            let current_offset = self.rendered_virtual.scroll_offset_y();
                            let max_offset_y = self.rendered_virtual.max_scroll_offset_y().max(0.0);
                            let next_offset = (current_offset - delta).clamp(-max_offset_y, 0.0);
                            self.rendered_virtual
                                .scroll_by_px(current_offset - next_offset);
                            self.sync_rendered_scroll_after_programmatic_scroll(cx);
                        }
                    } else if let Some(code_line) =
                        self.tree.block_entity_by_id(reveal_entity).map(|block| {
                            let blk = block.read(cx);
                            blk.code_line_for_byte_offset(blk.cursor_offset())
                        })
                    {
                        // When the slice is not yet mounted or a row-level scroll just happened this frame making cursor geometry stale, reuse the existing
                        // `pending_rendered_scroll_line_settle` to converge on real row coordinates after next frame's layout.
                        let source_line = self
                            .block_start_line_zero_based(reveal_entity, cx)
                            .saturating_add(1)
                            .saturating_add(code_line);
                        self.pending_rendered_scroll_line_settle =
                            Some((reveal_entity, source_line, 3));
                        armed_code_reveal_settle = true;
                        cx.notify();
                    }
                }
                had_explicit_scroll_target = true;
            }
        }
        if !armed_code_reveal_settle
            && let Some((target_entity, source_line, remaining)) =
                self.pending_rendered_scroll_line_settle.take()
        {
            let target_row =
                self.rendered_slice_row_for_source_line(target_entity, source_line, cx);
            if let Some(target_row) = target_row {
                if self.rendered_row_is_materialized(target_row) {
                    if let Some(slice_target) =
                        self.rendered_slice_target_for_source_line(target_entity, source_line, cx)
                    {
                        let bounds = self.reading_viewport_bounds();
                        let viewport_top = f32::from(bounds.top());
                        let actual_y = self.reading_scroll_offset_y();
                        let max_scroll = self.reading_max_scroll_y().max(0.0);
                        // Body rows yield space based on estimated header height; real occlusion is then rechecked by in-pane validation state.
                        let top_inset = match slice_target.table {
                            Some(table_target) if !table_target.is_header_row => self
                                .predicted_sticky_header_height_for_table(
                                    table_target.table_entity_id,
                                    theme.as_ref(),
                                    window,
                                    cx,
                                ),
                            _ => 0.0,
                        };
                        let desired_y = actual_y + viewport_top + top_inset - slice_target.window_y;
                        // When a focused row re-attaches its focus handle, ListState temporarily clears that row's height, making
                        // max_scroll smaller than the current offset; clamping on that frame must not happen, otherwise the viewport jumps into later slices.
                        if actual_y >= -max_scroll - 0.5 {
                            let new_y = desired_y.clamp(-max_scroll, 0.0);
                            if (new_y - actual_y).abs() > 0.5 {
                                self.set_reading_scroll_y(new_y);
                            }
                            if (new_y - desired_y).abs() > 0.5 && remaining > 1 {
                                // Unmaterialized slices below the list still participate in max_scroll at estimated heights,
                                // so the first correction would clamp at the slice bottom; realign to the target row after new slices are measured next frame.
                                self.pending_rendered_scroll_line_settle =
                                    Some((target_entity, source_line, remaining - 1));
                                cx.notify();
                            }
                        } else if remaining > 1 {
                            // Total height has not recovered on this frame; keep the pending correction request until the next layout pass.
                            self.pending_rendered_scroll_line_settle =
                                Some((target_entity, source_line, remaining - 1));
                            cx.notify();
                        }
                        had_explicit_scroll_target = true;
                    } else if remaining > 1 {
                        self.pending_rendered_scroll_line_settle =
                            Some((target_entity, source_line, remaining - 1));
                        cx.notify();
                    }
                } else if remaining > 1 {
                    self.pending_rendered_scroll_line_settle =
                        Some((target_entity, source_line, remaining - 1));
                    cx.notify();
                }
            } else {
                had_explicit_scroll_target = true;
            }
        }
        had_explicit_scroll_target |= self.pending_rendered_scroll_line_settle.is_some();

        let suppressed_sticky_table = self
            .pending_rendered_scroll_line_settle
            .map(|(table_entity_id, _, _)| table_entity_id);

        let active_table_chunks = self.rendered_virtual.active_table_chunks_handle();
        self.rendered_virtual.prune_table_reading_metrics(cx);
        if self.reveal_pending_table_cell(cx) {
            had_explicit_scroll_target = true;
        }

        // L: restore or correct the reading anchor on the real ListState viewport and the materialized/kept-alive block mapping.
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
        let plan = self.rendered_virtual.plan_arc();
        if virtual_mode {
            // On-demand O(1) readiness queries: pass only the plan and materialization mapping `Rc`, avoiding a per-frame scan of the entire `plan.rows()`.
            self.rendered_virtual
                .set_virtual_readiness(Some((Rc::clone(&plan), Rc::clone(&render_entities))));
        } else {
            self.rendered_virtual.set_virtual_readiness(None);
        }
        let pane_width_probe_cell = Rc::clone(&self.rendered_pane_width);
        let viewport_width_probe = gpui::canvas(
            move |bounds, _window, _cx| {
                let w = f32::from(bounds.size.width);
                if w.is_finite() && w > 1.0 {
                    pane_width_probe_cell.set(Some(w));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

        let render_context = Rc::new(VirtualRowRenderContext {
            theme: Arc::clone(&theme),
            max_width,
            focus_mode: self.focus_mode,
            active_entity_id: active_row_key,
            toolbar_viewport,
            layout_view: layout_view_for_mode(self.view_mode),
            entities: Rc::clone(&render_entities),
            active_table_chunks: Rc::clone(&active_table_chunks),
            pane_width_hint: Rc::clone(&self.rendered_pane_width),
            table_frame_state: Rc::clone(&self.table_frame_state),
        });
        let rendered_rows = self.rendered_virtual.begin_frame();
        let list_state = self.rendered_virtual.list_state().clone();
        let list_state_for_sticky = list_state.clone();
        // The remeasure set is written during List prepaint; it is only cleared at frame boundaries, then drained by the post-List defer.
        self.table_frame_state.borrow_mut().clear();
        let list = gpui::list(list_state, move |row_index, window, cx| {
            rendered_rows.borrow_mut().insert(row_index);
            let Some(row) = plan.as_ref().rows().get(row_index) else {
                return div().w_full().into_any_element();
            };
            render_virtual_row(row_index, row, render_context.as_ref(), window, cx)
        })
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .px(px(40.0))
        .pt(px(top_padding))
        .pb(px(bottom_padding))
        .when_some(editor_font_spec.family, |this, family| {
            this.font_family(family)
        })
        .when_some(editor_font_spec.fallbacks, |this, fallbacks| {
            this.font_fallbacks(fallbacks)
        });

        let sticky_enabled = crate::settings::MarkdownEditorSettings::sticky_table_headers(cx);
        let show_table_headers = crate::settings::MarkdownEditorSettings::show_table_headers(cx);
        let visual_prefs = gmark_ui::visual_preferences::VisualPreferencesManager::resolved_in(cx);
        let click_view = cx.entity().downgrade();
        let on_header_click: crate::view::sticky_table_header::StickyHeaderClickHandler =
            Rc::new(move |table_entity_id, col, focus_for_edit, window, cx| {
                let _ = click_view.update(cx, |this, cx| {
                    this.jump_to_table_header_cell(
                        table_entity_id,
                        col,
                        focus_for_edit,
                        window,
                        cx,
                    );
                });
            });
        let sticky_overlay =
            crate::view::sticky_table_header::render_sticky_table_header_and_hscroll_overlay(
                crate::view::sticky_table_header::StickyTableOverlayArgs {
                    list_state: list_state_for_sticky,
                    table_frame_state: Rc::clone(&self.table_frame_state),
                    entities: Rc::clone(&render_entities),
                    sticky_enabled,
                    show_table_headers,
                    is_read_only: self.is_rendered_read_only(),
                    focus_mode: self.focus_mode,
                    active_entity_id,
                    suppressed_table: suppressed_sticky_table,
                    active_sticky_state: Rc::clone(&self.active_sticky_table),
                    theme: Arc::clone(&theme),
                    visual_prefs,
                    on_header_click,
                },
            );

        let post_list_view = cx.entity().downgrade();
        let post_list_frame_state = Rc::clone(&self.table_frame_state);
        let settle_sticky_jump = self.pending_sticky_header_jump.is_some();
        let settle_table_navigation = self.pending_table_navigation_verify.is_some();
        let post_list_remeasure_probe = gpui::canvas(
            move |_bounds, window, cx| {
                // Drain this pane's requests after List prepaint finishes, and revalidate jumps depending on this frame's real geometry.
                if !settle_sticky_jump
                    && !settle_table_navigation
                    && post_list_frame_state.borrow().pending_remeasure.is_empty()
                {
                    return;
                }
                let view = post_list_view.clone();
                window.defer(cx, move |window, cx| {
                    let _ = view.update(cx, |this, cx| {
                        let pending_remeasure = {
                            let mut frame = this.table_frame_state.borrow_mut();
                            std::mem::take(&mut frame.pending_remeasure)
                        };
                        for table_entity_id in pending_remeasure {
                            this.remeasure_rendered_entity(table_entity_id, cx);
                        }
                        let had_sticky_jump = this.pending_sticky_header_jump.is_some();
                        let had_table_navigation = this.pending_table_navigation_verify.is_some();
                        let sticky_jump_pending =
                            this.settle_pending_sticky_header_jump(window, cx);
                        let table_navigation_pending =
                            this.settle_pending_table_navigation_verify(cx);
                        if (had_sticky_jump && !sticky_jump_pending)
                            || (had_table_navigation && !table_navigation_pending)
                        {
                            cx.notify();
                        }
                    });
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();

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
            .on_key_down(cx.listener(|this, _: &gpui::KeyDownEvent, _, _| {
                this.cancel_pending_sticky_header_jump();
                this.cancel_pending_table_navigation_verify();
            }))
            .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, _, _| {
                let delta = event.delta.pixel_delta(px(1.0));
                if delta.x != px(0.0) || delta.y != px(0.0) {
                    this.cancel_pending_sticky_header_jump();
                    this.cancel_pending_table_navigation_verify();
                }
            }))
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
                // When a context-menu target exists, Escape only collapses the window-level menu while keeping the cross-block selection,
                // letting the event bubble up to Workbench's OverlayStack to perform the close.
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
                    this.cancel_pending_sticky_header_jump();
                    this.cancel_pending_table_navigation_verify();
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
                    this.cancel_pending_sticky_header_jump();
                    this.cancel_pending_table_navigation_verify();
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
            .child(viewport_width_probe)
            .child(list)
            .child(sticky_overlay)
            .child(post_list_remeasure_probe)
            .children(scrollbar)
            .into_any_element()
    }
}
