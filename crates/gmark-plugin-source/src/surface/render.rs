// @author kongweiguang

//! GPUI rendering for `SourceSurfaceView`, with uniform unwrapped and variable-height wrapped lists.
//!
//! Uses only semantic theme tokens. Every `svg()` lives in `render_rows.rs` and sets text color.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use gmark_plugin_sdk::DocumentCommand;
use gmark_ui::actions::{
    CODE_READING_SOURCE_LINE_KEY_CONTEXT, CancelFormatting, ChangeLanguage, CollapseAllFolds,
    CollapseFold, Copy, Cut, DismissTransientUi, ExpandAllFolds, ExpandFold, FindInDocument,
    FindNext, FindPrevious, FindUsages as FindUsagesAction, FormatDocument, FormatSelection,
    GoToDefinition as GoToDefinitionAction, GoToLine, GoToSymbol,
    NavigateBack as NavigateBackAction, NavigateForward as NavigateForwardAction, Paste, Redo,
    ReplaceInDocument, SaveDocument, SelectAll, ToggleReadOnly as ToggleReadOnlyAction,
    ToggleSoftWrap as ToggleSoftWrapAction, Undo,
};
use gmark_ui::theme::{SurfaceKind, ThemeManager};
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gpui::{
    AnyElement, Context, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Render, ScrollEvent, ScrollStrategy, Styled, Window, div, point, prelude::*, px, uniform_list,
};

use crate::window::{SOURCE_LIST_WINDOW_ROWS, source_list_origin_for_target, source_row_height_px};

use super::SourceSurfaceView;
use super::render_rows::{
    SourceListMetrics, SourceRowStyle, source_gutter_extra_gap, source_row_style,
};
use super::scroll_metrics::{MIN_EXPLICIT_SOFT_WRAP_WIDTH, compute_soft_wrap_text_width};
use super::scrollbars::source_list_bottom_padding;

const SOURCE_FOLD_LANE_WIDTH: f32 = 18.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct WrappedLayoutKey {
    width_bits: u32,
    row_height_bits: u32,
    fold_generation: u64,
}

impl Render for SourceSurfaceView {
    /// Coordinates banners, overlays, code reading actions, and the appropriate virtual list.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reconcile_symbol_hover(window, cx);
        self.flush_pending_pane_events(window, cx);
        self.maybe_schedule_fold_refresh(cx);
        self.maybe_schedule_symbol_refresh(cx);
        let theme = cx.global::<ThemeManager>().current_arc();
        let colors = &theme.colors;
        let wb = &colors.workbench;
        let visual_prefs = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let editor_material = wb.material(SurfaceKind::Editor, visual_prefs);

        let line_count = self.line_count().max(1);
        self.fold_projection.set_real_line_count(line_count);
        let visible_total = self.fold_projection.visible_line_count().max(1);
        let row_height = source_row_height_px(
            theme.typography.text_size,
            theme.typography.text_line_height,
        );
        self.source_row_height = row_height;
        let soft_wrap = self.soft_wrap_enabled();
        if soft_wrap {
            // GPUI's variable-height List owns a SumTree, so wrapped mode needs no 50k sliding origin.
            self.source_list_origin = 0;
        } else {
            self.rebalance_source_list_window(visible_total, row_height);
            self.source_list_origin = self
                .source_list_origin
                .min(visible_total.saturating_sub(SOURCE_LIST_WINDOW_ROWS));
            if let Some(anchor) = self.pending_soft_wrap_anchor.take() {
                let target = self
                    .fold_projection
                    .visible_line_for_real(anchor)
                    .min(visible_total.saturating_sub(1));
                self.source_list_origin = source_list_origin_for_target(visible_total, target);
                let local_index = target.saturating_sub(self.source_list_origin);
                self.scroll_handle
                    .scroll_to_item_strict(local_index, ScrollStrategy::Top);
            }
        }
        let list_len = if soft_wrap {
            visible_total
        } else {
            visible_total
                .saturating_sub(self.source_list_origin)
                .clamp(1, SOURCE_LIST_WINDOW_ROWS)
        };
        self.refresh_horizontal_content_width(
            window,
            theme.typography.text_size,
            colors.text_default,
        );
        let number_text_size = theme.typography.text_size * 0.85;
        let number_width = self.measured_gutter_number_width(
            window,
            line_count,
            number_text_size,
            colors.text_default,
        );
        let fold_lane_width = if self.folding_enabled && self.source_language.supports_folding() {
            SOURCE_FOLD_LANE_WIDTH
        } else {
            0.0
        };
        let separator_gap = f32::from(gmark_ui::text::source_line_separator_text_gap(px(theme
            .typography
            .text_size)));
        let base_gutter_width = number_width + fold_lane_width;
        let extra_gap = source_gutter_extra_gap(separator_gap, fold_lane_width, number_width);
        let gutter_width = base_gutter_width + extra_gap;
        self.scrollbars.last_gutter_width_px = gutter_width;
        let metrics = SourceListMetrics {
            list_len,
            row_height,
            gutter_width,
            number_width,
            fold_lane_width,
            number_text_size,
            wrap_text_w: 0.0,
        };

        let banner = self.render_top_banner(cx);
        let find_panel = self.render_find_panel(cx);
        let go_to_panel = self.render_go_to_panel(cx);
        let h_scrollbar = self.render_horizontal_scrollbar(metrics.gutter_width, cx);
        let has_h_scrollbar = h_scrollbar.is_some();
        self.scrollbars.last_bottom_padding_px = source_list_bottom_padding(has_h_scrollbar);
        let v_scrollbar =
            self.render_vertical_scrollbar(row_height, visible_total, has_h_scrollbar, cx);
        let row_style = source_row_style(metrics, soft_wrap, cx);
        let sticky = self.render_sticky_scroll(metrics, row_style, cx);
        let list = self.render_source_list(metrics, row_style, has_h_scrollbar, cx);
        let gutter_w_for_wheel = metrics.gutter_width;
        // Passive capture-phase overlay placed after `list` and before `.occlude()` panels so
        // unwrapped horizontal pans and Shift+wheel never leak into `UniformList`'s vertical Y,
        // even when `max_scroll == 0` or the offset is already clamped at an edge.
        let horizontal_wheel_guard = (!soft_wrap).then(|| {
            let weak_self = cx.weak_entity();
            gpui::canvas(
                move |bounds, window, _cx| {
                    window.insert_hitbox(bounds, gpui::HitboxBehavior::default())
                },
                move |_bounds, hitbox, window, _cx| {
                    let weak_self = weak_self.clone();
                    window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                        if phase != gpui::DispatchPhase::Capture
                            || !hitbox.should_handle_scroll(window)
                        {
                            return;
                        }
                        let delta = event.delta.pixel_delta(px(row_height));
                        let dx = f32::from(delta.x);
                        let dy = f32::from(delta.y);
                        let is_horizontal_gesture = (event.modifiers.shift && dy.abs() > 0.1)
                            || (dx.abs() > 0.1 && dx.abs() >= dy.abs());
                        if !is_horizontal_gesture {
                            return;
                        }
                        let consumed = weak_self
                            .update(cx, |view, cx| {
                                if view.soft_wrap_enabled() {
                                    return false;
                                }
                                view.handle_scroll_wheel(
                                    event,
                                    row_height,
                                    gutter_w_for_wheel,
                                    visible_total,
                                    cx,
                                );
                                true
                            })
                            .unwrap_or(false);
                        if consumed {
                            cx.stop_propagation();
                        }
                    });
                },
            )
            .absolute()
            .inset_0()
        });

        let root = div()
            .id(("gmark-source-surface", cx.entity().entity_id()))
            .key_context(CODE_READING_SOURCE_LINE_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, window, cx| {
                    this.handle_modifiers_changed(event, window, cx);
                },
            ))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(editor_material.background)
            .text_color(colors.text_default);

        Self::attach_selection_action_handlers(root, cx)
            .on_action(cx.listener(|this, _: &FindInDocument, window, cx| {
                this.open_find(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ReplaceInDocument, window, cx| {
                this.open_replace(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindNext, _window, cx| {
                this.find_next(cx);
            }))
            .on_action(cx.listener(|this, _: &FindPrevious, _window, cx| {
                this.find_previous(cx);
            }))
            .on_action(
                cx.listener(|this, _: &GoToLine, window, cx| this.open_go_to_line(window, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleReadOnlyAction, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::ToggleReadOnly, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSoftWrapAction, window, cx| {
                let _ = this.dispatch_document_command(DocumentCommand::ToggleSoftWrap, window, cx);
            }))
            .on_action(cx.listener(|this, _: &GoToDefinitionAction, window, cx| {
                let _ = this.handle_go_to_definition(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FindUsagesAction, window, cx| {
                let _ = this.handle_find_usages(window, cx);
            }))
            .on_action(cx.listener(|_this, _: &NavigateBackAction, _window, cx| {
                cx.propagate();
            }))
            .on_action(
                cx.listener(|_this, _: &NavigateForwardAction, _window, cx| {
                    cx.propagate();
                }),
            )
            .on_action(cx.listener(|_this, _: &GoToSymbol, _window, cx| {
                cx.propagate();
            }))
            .on_action(cx.listener(|_this, _: &ChangeLanguage, _window, cx| {
                cx.propagate();
            }))
            .on_action(cx.listener(|this, _: &SaveDocument, window, cx| {
                if this.embedded_in_split {
                    cx.propagate();
                } else {
                    this.handle_save_command(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Undo, _window, cx| {
                let _ = this.perform_undo(cx);
            }))
            .on_action(cx.listener(|this, _: &Redo, _window, cx| {
                let _ = this.perform_redo(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _window, cx| this.select_all_document(cx)))
            .on_action(cx.listener(|this, _: &Copy, _window, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &Cut, _window, cx| this.cut_selection(cx)))
            .on_action(
                cx.listener(|this, _: &Paste, window, cx| this.paste_from_clipboard(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FormatDocument, _window, cx| {
                    this.start_formatting(false, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &FormatSelection, _window, cx| {
                    this.start_formatting(true, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &CancelFormatting, _window, cx| this.cancel_formatting(cx)),
            )
            .on_action(cx.listener(|this, _: &CollapseFold, _window, cx| {
                this.set_fold_at_line(this.active_line, true, cx)
            }))
            .on_action(cx.listener(|this, _: &ExpandFold, _window, cx| {
                this.set_fold_at_line(this.active_line, false, cx)
            }))
            .on_action(
                cx.listener(|this, _: &CollapseAllFolds, _window, cx| this.collapse_all_folds(cx)),
            )
            .on_action(
                cx.listener(|this, _: &ExpandAllFolds, _window, cx| this.expand_all_folds(cx)),
            )
            .on_action(cx.listener(|this, _: &DismissTransientUi, window, cx| {
                if this.go_to_visible {
                    this.close_go_to_line(window, cx);
                } else if this.search_visible {
                    this.close_find(window, cx);
                } else if this.has_cross_line_selection()
                    || this.is_pointer_drag_active()
                    || !this.document.selection().range().is_empty()
                {
                    this.dismiss_active_selection(window, cx);
                }
            }))
            .children(banner)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .on_scroll(cx.listener(move |this, event: &ScrollEvent, _window, cx| {
                        let delta = event.delta.pixel_delta(px(row_height));
                        let is_horizontal_shift = !this.soft_wrap_enabled()
                            && event.modifiers.shift
                            && delta.y.abs() > px(0.1);
                        if delta.y != px(0.0) && !is_horizontal_shift {
                            this.note_vertical_user_scroll();
                        }
                        this.handle_viewport_scroll(cx);
                        this.handle_scroll_wheel(
                            event,
                            row_height,
                            gutter_w_for_wheel,
                            visible_total,
                            cx,
                        );
                    }))
                    .on_mouse_exit(cx.listener(
                        |this, event: &gpui::MouseExitEvent, _window, cx| {
                            this.handle_symbol_hover_mouse_exit(event, cx);
                        },
                    ))
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        this.handle_vertical_scrollbar_drag(event, window, cx);
                        this.handle_horizontal_scrollbar_drag(event, cx);
                        this.handle_container_mouse_move(event, window, cx);
                        this.handle_symbol_hover_mouse_move(event, window, cx);
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, window, cx| {
                            this.handle_symbol_hover_mouse_up();
                            this.end_all_pointer_drags(window, cx);
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, window, cx| {
                            this.handle_symbol_hover_mouse_up();
                            this.end_all_pointer_drags(window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.open_context_menu_at(None, event.position, window, cx);
                        }),
                    )
                    .child(list)
                    .children(horizontal_wheel_guard)
                    .children(sticky)
                    .children(v_scrollbar)
                    .children(h_scrollbar)
                    .children(find_panel)
                    .children(go_to_panel),
            )
    }
}

impl SourceSurfaceView {
    /// Returns the latest usable wrapped-text width, or zero before layout/when wrap is disabled.
    ///
    /// Values at or below 24px remain flexible rather than forcing a misleading tiny text slot.
    #[must_use]
    pub fn soft_wrap_text_width(&self) -> f32 {
        if !self.soft_wrap_enabled() {
            return 0.0;
        }
        self.wrapped_layout_key
            .map_or(0.0, |key| f32::from_bits(key.width_bits))
    }

    /// Returns whether layout has converged enough to trust wrapped scroll offsets.
    ///
    /// Unwrapped surfaces are always ready; wrapped surfaces wait until the measured viewport
    /// yields a text width strictly above [`MIN_EXPLICIT_SOFT_WRAP_WIDTH`].
    #[must_use]
    pub fn is_wrapped_layout_ready(&self) -> bool {
        !self.soft_wrap_enabled() || self.soft_wrap_text_width() > MIN_EXPLICIT_SOFT_WRAP_WIDTH
    }

    /// Selects the variable-height list only for effective Resident soft wrap.
    fn render_source_list(
        &mut self,
        metrics: SourceListMetrics,
        style: SourceRowStyle,
        has_h_scrollbar: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let soft_wrap = self.soft_wrap_enabled();
        if soft_wrap {
            self.render_wrapped_source_list(metrics, has_h_scrollbar, style, cx)
        } else {
            self.render_unwrapped_source_list(metrics, has_h_scrollbar, style, cx)
        }
    }

    /// Preserves the original fixed-height virtualization and measurement-probe guard.
    fn render_unwrapped_source_list(
        &mut self,
        metrics: SourceListMetrics,
        _has_h_scrollbar: bool,
        style: SourceRowStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let font_spec = self.resolved_font_spec();
        let deferred_autoscroll = Rc::new(Cell::new(false));
        let weak_self = cx.weak_entity();
        let mut list = uniform_list(
            ("gmark-source-lines", cx.entity().entity_id()),
            metrics.list_len,
            cx.processor(
                move |this, local_range: std::ops::Range<usize>, window, cx| {
                    let origin = this.source_list_origin;
                    let is_measure_probe = local_range == (0..1) && metrics.list_len > 1;
                    let real_lines: Vec<usize> = local_range
                        .map(|index| this.fold_projection.real_line_for_visible(origin + index))
                        .collect();
                    if !is_measure_probe
                        && let (Some(&first), Some(&last)) = (real_lines.first(), real_lines.last())
                    {
                        let visible = first..last.saturating_add(1);
                        if visible != this.last_visible_lines {
                            this.prune_distant_row_lines(visible.clone(), cx);
                            this.clear_stale_symbol_hover(cx);
                        }
                        this.last_visible_lines = visible.clone();
                        this.schedule_highlight_for_visible(visible, cx);
                    }

                    let rows = real_lines
                        .into_iter()
                        .map(|line| this.render_source_row(line, metrics, style, cx))
                        .collect::<Vec<_>>();
                    this.apply_search_highlights_to_mounted_lines(cx);
                    this.sync_projected_selections(cx);
                    this.refresh_reading_aids(cx);
                    if !is_measure_probe
                        && this.scrollbars.pending_drag_autoscroll_pointer.is_some()
                        && !deferred_autoscroll.replace(true)
                    {
                        let weak_self = weak_self.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = weak_self.update(cx, |view, cx| {
                                view.resolve_pending_drag_autoscroll(window, cx);
                            });
                        });
                    }
                    rows
                },
            ),
        )
        .track_scroll(&self.scroll_handle)
        .when_some(font_spec.family, |el, family| el.font_family(family))
        .when_some(font_spec.fallbacks, |el, fallbacks| {
            el.font_fallbacks(fallbacks)
        })
        .size_full()
        .pb(px(self.scrollbars.last_bottom_padding_px))
        .bg(style.source_bg);
        // Prevent GPUI's bubble scroll listener from remapping `delta.x` into vertical `delta_y`.
        list.interactivity().base_style.restrict_scroll_to_axis = Some(true);
        list.into_any_element()
    }

    /// Uses measured variable heights and coalesces each mount batch into one deferred sync.
    fn render_wrapped_source_list(
        &mut self,
        metrics: SourceListMetrics,
        _has_h_scrollbar: bool,
        style: SourceRowStyle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bounds = self.wrapped_list_state.viewport_bounds();
        let viewport_text_w =
            compute_soft_wrap_text_width(f32::from(bounds.size.width), metrics.gutter_width);
        let metrics = SourceListMetrics {
            wrap_text_w: viewport_text_w,
            ..metrics
        };
        let layout_key = WrappedLayoutKey {
            width_bits: viewport_text_w.to_bits(),
            row_height_bits: metrics.row_height.to_bits(),
            // Key on effective collapsed-interval topology so ordinary edits do not wipe measured heights.
            fold_generation: self.fold_projection.topology_generation(),
        };
        let revision = self.document.revision();
        let width_changed = self
            .wrapped_layout_key
            .is_some_and(|previous| previous.width_bits != layout_key.width_bits);
        // Pixel offsets refer to old continuation heights after a resize. Capture the real line,
        // EOF state, and intra-paragraph fraction before reset so narrow panes retain position.
        let resize_anchor = width_changed.then(|| self.capture_soft_wrap_anchor());
        let resize_at_end = width_changed && self.scrollbars.pending_soft_wrap_at_end;
        let resize_intra_fraction = if width_changed {
            self.scrollbars.pending_soft_wrap_intra_fraction.take()
        } else {
            None
        };
        let is_initial_layout = self.wrapped_layout_key.is_none();
        let dirty = std::mem::take(&mut self.scrollbars.wrapped_dirty);
        if self.wrapped_layout_key != Some(layout_key) {
            let offset = self.wrapped_list_state.scroll_px_offset_for_scrollbar();
            self.wrapped_list_state
                .reset_with_uniform_height(metrics.list_len, px(metrics.row_height));
            if !width_changed && !self.scrollbars.pending_soft_wrap_at_end {
                self.wrapped_list_state.set_offset_from_scrollbar(offset);
            }
            self.wrapped_layout_key = Some(layout_key);
            self.wrapped_list_len = metrics.list_len;
            self.wrapped_list_revision = revision;
        } else if dirty.needs_full_remeasure {
            if self.wrapped_list_len != metrics.list_len {
                let offset = self.wrapped_list_state.scroll_px_offset_for_scrollbar();
                self.wrapped_list_state
                    .reset_with_uniform_height(metrics.list_len, px(metrics.row_height));
                self.wrapped_list_state.set_offset_from_scrollbar(offset);
            } else {
                self.wrapped_list_state.remeasure();
            }
            self.wrapped_list_len = metrics.list_len;
            self.wrapped_list_revision = revision;
        } else if let Some((start, old_end, new_end)) = dirty.pending_splice {
            // Splice only the exact edited visible-row span and remeasure the split/merged parent
            // line so tall wrapped rows elsewhere keep their cached pixel heights.
            let old_len = self.wrapped_list_len;
            let old_count = old_end.saturating_sub(start);
            let new_count = new_end.saturating_sub(start);
            if start <= old_end
                && old_end <= old_len
                && old_len.saturating_sub(old_count).saturating_add(new_count) == metrics.list_len
            {
                if old_count != new_count {
                    self.wrapped_list_state.splice(start..old_end, new_count);
                }
                let rem_end = start.saturating_add(new_count).min(metrics.list_len);
                if start < rem_end {
                    self.wrapped_list_state.remeasure_items(start..rem_end);
                }
            } else if old_len != metrics.list_len {
                let offset = self.wrapped_list_state.scroll_px_offset_for_scrollbar();
                self.wrapped_list_state
                    .reset_with_uniform_height(metrics.list_len, px(metrics.row_height));
                self.wrapped_list_state.set_offset_from_scrollbar(offset);
            } else {
                self.wrapped_list_state.remeasure();
            }
            self.wrapped_list_len = metrics.list_len;
            self.wrapped_list_revision = revision;
        } else if self.wrapped_list_len != metrics.list_len {
            let offset = self.wrapped_list_state.scroll_px_offset_for_scrollbar();
            self.wrapped_list_state
                .reset_with_uniform_height(metrics.list_len, px(metrics.row_height));
            self.wrapped_list_state.set_offset_from_scrollbar(offset);
            self.wrapped_list_len = metrics.list_len;
            self.wrapped_list_revision = revision;
        } else if self.wrapped_list_revision != revision {
            self.wrapped_list_state.remeasure();
            self.wrapped_list_revision = revision;
        }
        let viewport_ready = bounds.size.height > px(1.0) && bounds.size.width > px(1.0);
        let pending_scroll_px = if viewport_ready {
            self.scrollbars.pending_soft_wrap_scroll_px.take()
        } else {
            None
        };
        let pending_anchor = if viewport_ready {
            self.pending_soft_wrap_anchor.take()
        } else {
            None
        };
        if let Some(scroll_px) = pending_scroll_px {
            self.clear_pending_soft_wrap_scroll_intent();
            self.wrapped_list_state
                .set_offset_from_scrollbar(point(px(0.0), px(scroll_px)));
        } else if (width_changed && resize_at_end)
            || (is_initial_layout && self.scrollbars.pending_soft_wrap_at_end)
        {
            if bounds.size.width > px(1.0) {
                self.clear_pending_soft_wrap_scroll_intent();
            }
            self.wrapped_list_state.scroll_to_end();
        } else if let Some(anchor) = pending_anchor.or(resize_anchor) {
            self.scroll_wrapped_to_real_anchor(anchor, metrics.list_len);
            if width_changed && let Some(frac) = resize_intra_fraction {
                self.scrollbars.pending_soft_wrap_reflow_apply = Some((anchor, frac));
            }
        }

        // Aggregate one variable-list mount batch, then prune/highlight/sync once after the frame.
        let rendered = Rc::new(RefCell::new(BTreeSet::new()));
        let deferred = Rc::new(Cell::new(false));
        let weak_self = cx.weak_entity();
        let font_spec = self.resolved_font_spec();
        gpui::list(
            self.wrapped_list_state.clone(),
            cx.processor(move |this, index: usize, window, cx| {
                if index >= metrics.list_len {
                    return div().into_any_element();
                }
                let line = this
                    .fold_projection
                    .real_line_for_visible(this.source_list_origin.saturating_add(index));
                rendered.borrow_mut().insert(line);
                if !deferred.replace(true) {
                    let rendered = Rc::clone(&rendered);
                    let weak_self = weak_self.clone();
                    window.defer(cx, move |window, cx| {
                        let _ = weak_self.update(cx, |view, cx| {
                            let viewport_w =
                                f32::from(view.wrapped_list_state.viewport_bounds().size.width);
                            let next_width = compute_soft_wrap_text_width(
                                viewport_w,
                                view.scrollbars.last_gutter_width_px,
                            );
                            let width_needs_convergence = view.soft_wrap_enabled()
                                && viewport_w > 1.0
                                && view.wrapped_layout_key.map(|k| k.width_bits)
                                    != Some(next_width.to_bits());
                            if width_needs_convergence {
                                // Trigger one convergence frame so initial/background tabs re-wrap
                                // immediately once GPUI finishes measuring viewport bounds.
                                cx.notify();
                            } else if viewport_w > 1.0 || !view.soft_wrap_enabled() {
                                // Consume one-shot EOF intent once layout converges so later
                                // resizes only stay pinned when `is_scrolled_to_end()` still holds.
                                view.scrollbars.pending_soft_wrap_at_end = false;
                            }
                            let lines = std::mem::take(&mut *rendered.borrow_mut());
                            if let (Some(&first), Some(&last)) = (lines.first(), lines.last()) {
                                let visible = first..last.saturating_add(1);
                                if visible != view.last_visible_lines {
                                    view.prune_distant_row_lines(visible.clone(), cx);
                                    view.clear_stale_symbol_hover(cx);
                                }
                                view.last_visible_lines = visible.clone();
                                view.schedule_highlight_for_visible(visible, cx);
                            }
                            view.apply_pending_soft_wrap_reflow(cx);
                            view.resolve_pending_drag_autoscroll(window, cx);
                            view.apply_search_highlights_to_mounted_lines(cx);
                            view.sync_projected_selections(cx);
                            view.refresh_reading_aids(cx);
                        });
                    });
                }
                this.render_source_row(line, metrics, style, cx)
            }),
        )
        .when_some(font_spec.family, |el, family| el.font_family(family))
        .when_some(font_spec.fallbacks, |el, fallbacks| {
            el.font_fallbacks(fallbacks)
        })
        .size_full()
        .pb(px(self.scrollbars.last_bottom_padding_px))
        .bg(style.source_bg)
        .into_any_element()
    }
}
