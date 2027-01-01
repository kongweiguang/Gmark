// @author kongweiguang

//! Event subscription wiring between `SourceSurfaceView`, structured `TextInput`s, and
//! [`StructuredSurfaceView`].
//!
//! Handles filter Escape clearing + focus return, inline editor focus-loss auto-commit, and
//! `Tab` / `Shift+Tab` cell/record stepping without keyboard focus deadlocks.

use gmark_plugin_source::{SourceSurfaceEvent, SourceSurfaceView};
use gmark_ui::text::{TextInputEvent, TextInputHostAction};
use gpui::{Context, Entity, Subscription};

use super::{PendingFocusTarget, StructuredDomain, StructuredSurfaceView, StructuredViewMode};

/// Wires change, submit, cancel, focus-loss, and tab-stepping subscriptions for subdomain inputs.
pub(super) fn wire_subscriptions(
    source_surface: &Entity<SourceSurfaceView>,
    domain: &StructuredDomain,
    cx: &mut Context<StructuredSurfaceView>,
) -> Vec<Subscription> {
    let mut subs = vec![
        cx.subscribe(
            source_surface,
            |this, _, event: &SourceSurfaceEvent, cx| match event {
                SourceSurfaceEvent::ContentChanged { revision, .. } => {
                    this.document_epoch = this.document_epoch.wrapping_add(1);
                    this.notify_dirty_if_changed(cx);
                    if this.mode == StructuredViewMode::Source {
                        // Source 模式零解析开销：仅标记投影过期，切回结构化视图时按需构建。
                        this.mark_projection_dirty();
                    } else if this.last_projected_revision != Some(*revision) {
                        this.schedule_background_projection_rebuild(cx);
                    }
                    cx.notify();
                }
                SourceSurfaceEvent::Reloaded
                | SourceSurfaceEvent::Saved(_)
                | SourceSurfaceEvent::EncodingChanged(_) => {
                    this.document_epoch = this.document_epoch.wrapping_add(1);
                    if this.mode == StructuredViewMode::Source {
                        this.mark_projection_dirty();
                    } else {
                        this.rebuild_projection(cx);
                    }
                    // 同步 `last_reported_dirty` 与底层文档真实脏状态，避免宿主 `execute_save` 清脏后
                    // 结构化视图缓存仍停留在 `true` 而吞掉后续编辑的 `DirtyChanged` 通知。
                    this.notify_dirty_if_changed(cx);
                    cx.notify();
                }
                SourceSurfaceEvent::SelectionChanged(_) => cx.notify(),
            },
        ),
        // Sibling views sync via `SourceSurfaceView::sync_from_shared_document` which calls
        // `cx.notify()` without emitting `SourceSurfaceEvent`; observe schedules a background
        // rebuild only when revision actually changed (cursor blinks/moves cost zero parsing).
        cx.observe(source_surface, |this, source, cx| {
            let current_rev = source.read(cx).document().revision();
            if this.last_projected_revision != Some(current_rev) {
                if this.mode == StructuredViewMode::Source {
                    this.mark_projection_dirty();
                } else {
                    this.schedule_background_projection_rebuild(cx);
                }
            }
            cx.notify();
        }),
    ];

    match domain {
        StructuredDomain::JsonGraph(graph) => {
            subs.push(cx.subscribe(
                &graph.filter_input,
                |this, input, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(query) => {
                        if let StructuredDomain::JsonGraph(g) = &mut this.domain {
                            g.set_filter_query(query.to_string());
                            cx.notify();
                        }
                    }
                    TextInputEvent::Submitted(_) => this.json_graph_find_next(cx),
                    TextInputEvent::Cancelled => {
                        input.update(cx, |text_input, cx| {
                            text_input.set_text_silent(String::new(), cx);
                        });
                        if let StructuredDomain::JsonGraph(g) = &mut this.domain {
                            g.set_filter_query(String::new());
                        }
                        this.pending_focus = Some(PendingFocusTarget::Surface);
                        cx.notify();
                    }
                    _ => {}
                },
            ));
            subs.push(
                cx.subscribe(
                    &graph.edit_input,
                    |this, _, event: &TextInputEvent, cx| match event {
                        TextInputEvent::Submitted(_) => this.commit_json_graph_edit(cx),
                        TextInputEvent::Cancelled => this.cancel_json_graph_edit(cx),
                        _ => {}
                    },
                ),
            );
        }
        StructuredDomain::Tabular(tabular) => {
            subs.push(cx.subscribe(
                &tabular.filter_input,
                |this, input, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(query) => {
                        if let StructuredDomain::Tabular(t) = &mut this.domain {
                            t.set_filter_query(query.to_string());
                            cx.notify();
                        }
                    }
                    TextInputEvent::Submitted(_) => {
                        if let StructuredDomain::Tabular(t) = &mut this.domain {
                            t.find_next();
                            cx.notify();
                        }
                    }
                    TextInputEvent::Cancelled => {
                        input.update(cx, |text_input, cx| {
                            text_input.set_text_silent(String::new(), cx);
                        });
                        if let StructuredDomain::Tabular(t) = &mut this.domain {
                            t.set_filter_query(String::new());
                        }
                        this.pending_focus = Some(PendingFocusTarget::Surface);
                        cx.notify();
                    }
                    _ => {}
                },
            ));
            subs.push(cx.subscribe(
                &tabular.cell_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Submitted(_) => {
                        let _ = this.commit_tabular_cell_edit(cx);
                    }
                    TextInputEvent::Cancelled => {
                        if let StructuredDomain::Tabular(t) = &mut this.domain {
                            t.cancel_cell_edit();
                            this.pending_focus = Some(PendingFocusTarget::Surface);
                            cx.notify();
                        }
                    }
                    TextInputEvent::FocusLost => {
                        this.commit_or_cancel_tabular_edit_on_blur(cx);
                    }
                    TextInputEvent::HostAction(TextInputHostAction::Tab) => {
                        this.tabular_step_edit_cell(true, cx);
                    }
                    TextInputEvent::HostAction(TextInputHostAction::BackTab) => {
                        this.tabular_step_edit_cell(false, cx);
                    }
                    _ => {}
                },
            ));
        }
        StructuredDomain::JsonLines(jsonl) => {
            subs.push(cx.subscribe(
                &jsonl.filter_input,
                |this, input, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Changed(query) => {
                        if let StructuredDomain::JsonLines(j) = &mut this.domain {
                            j.set_filter_query(query.to_string());
                            cx.notify();
                        }
                    }
                    TextInputEvent::Submitted(_) => {
                        if let StructuredDomain::JsonLines(j) = &mut this.domain {
                            j.find_next();
                            cx.notify();
                        }
                    }
                    TextInputEvent::Cancelled => {
                        input.update(cx, |text_input, cx| {
                            text_input.set_text_silent(String::new(), cx);
                        });
                        if let StructuredDomain::JsonLines(j) = &mut this.domain {
                            j.set_filter_query(String::new());
                        }
                        this.pending_focus = Some(PendingFocusTarget::Surface);
                        cx.notify();
                    }
                    _ => {}
                },
            ));
            subs.push(
                cx.subscribe(
                    &jsonl.edit_input,
                    |this, _, event: &TextInputEvent, cx| match event {
                        TextInputEvent::Submitted(_) => {
                            let _ = this.commit_jsonl_record_edit(cx);
                        }
                        TextInputEvent::Cancelled => {
                            if let StructuredDomain::JsonLines(j) = &mut this.domain {
                                j.cancel_record_edit();
                                this.pending_focus = Some(PendingFocusTarget::Surface);
                                cx.notify();
                            }
                        }
                        TextInputEvent::FocusLost => {
                            this.commit_or_cancel_jsonl_edit_on_blur(cx);
                        }
                        TextInputEvent::HostAction(TextInputHostAction::Tab) => {
                            this.jsonl_step_edit_record(true, cx);
                        }
                        TextInputEvent::HostAction(TextInputHostAction::BackTab) => {
                            this.jsonl_step_edit_record(false, cx);
                        }
                        _ => {}
                    },
                ),
            );
        }
    }
    subs
}
