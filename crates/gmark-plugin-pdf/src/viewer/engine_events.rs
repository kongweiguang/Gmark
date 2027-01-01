// @author kongweiguang

//! PDF engine events, on-demand render requests, and host notifications.

use std::time::Duration;

use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent};
use gpui::*;

use super::{PdfLoadState, PdfViewerView};
use crate::engine::PdfEvent;

const FIND_DEBOUNCE_MS: u64 = 140;

impl PdfViewerView {
    /// When an engine result changes the visible page, synchronously clear search focus that has lost its mount position.
    pub(super) fn apply_engine_events(&mut self, events: Vec<PdfEvent>, cx: &mut Context<Self>) {
        let mut changed = false;
        for event in events {
            match event {
                PdfEvent::Opened(info) if info.id == self.doc_id => {
                    self.layout.set_pages(info.pages.clone());
                    self.load_state = PdfLoadState::Ready(info);
                    self.last_notified_status = None;
                    self.try_apply_pending_restore();
                    self.cache.reset_wanted();
                    self.request_wanted();
                    if self.find.open && !self.find.query.trim().is_empty() {
                        self.find.start_search(
                            &self.engine,
                            self.doc_id,
                            self.layout.current_page(),
                            true,
                        );
                    }
                    changed = true;
                }
                PdfEvent::OpenFailed { doc, error, .. } if doc == self.doc_id => {
                    self.load_state = PdfLoadState::Failed(error);
                    self.last_notified_status = None;
                    self.close_loading_inputs(cx);
                    changed = true;
                }
                PdfEvent::FileChanged { doc, .. } if doc == self.doc_id => {
                    // Preserve the user's viewport target while invalidating stale tiles and layout
                    // before the refreshed `Opened` event arrives with updated page geometry.
                    if self.pending_restore.is_none() && self.load_state.is_ready() {
                        self.pending_restore = Some(super::state_codec::PdfViewState::new(
                            self.layout.current_page(),
                            self.layout.zoom(),
                            self.layout.fit_mode(),
                            self.layout.scroll_x(),
                            self.layout.scroll_y() as f32,
                        ));
                    }
                    self.pointer.selection = None;
                    self.find.clear_results(&self.engine);
                    self.cache.clear();
                    self.layout.set_pages(Vec::new());
                    self.load_state = PdfLoadState::Loading;
                    self.file_meta = super::state_codec::read_file_meta(&self.path);
                    self.last_notified_status = None;
                    changed = true;
                }
                PdfEvent::Tile { doc, key, bitmap } if doc == self.doc_id => {
                    if self.cache.insert_tile(key, bitmap) {
                        self.request_wanted();
                        changed = true;
                    }
                }
                PdfEvent::Thumbnail { doc, page, bitmap } if doc == self.doc_id => {
                    changed |= self.cache.insert_thumbnail(page, bitmap);
                }
                PdfEvent::Text { doc, page, text } if doc == self.doc_id => {
                    self.cache.insert_text(page, text);
                    changed = true;
                }
                PdfEvent::SearchMatches {
                    doc,
                    search_id,
                    matches,
                } if doc == self.doc_id => {
                    if self.find.push_matches(search_id, matches, &mut self.layout) {
                        self.request_wanted();
                        changed = true;
                    }
                }
                PdfEvent::SearchFinished {
                    doc,
                    search_id,
                    truncated,
                } if doc == self.doc_id => {
                    changed |= self.find.mark_finished(search_id, truncated);
                }
                _ => {}
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Do not send tile requests to the engine while pages are not yet ready.
    pub(super) fn request_wanted(&mut self) {
        if !matches!(self.load_state, PdfLoadState::Ready(_)) {
            return;
        }
        let scale = self.layout.render_scale(self.device_scale);
        if let Some(wanted) =
            self.cache
                .build_wanted(&self.layout, scale, self.device_scale, self.scroll_dir_down)
        {
            self.engine.set_wanted(self.doc_id, wanted);
        }
    }

    /// Only the latest query starts after debounce ends, preventing stale input from overwriting search results.
    pub(super) fn schedule_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.find.query = query.clone();
        if query.trim().is_empty() {
            self.find.clear_results(&self.engine);
            cx.notify();
            return;
        }
        self.find.in_progress = true;
        cx.notify();
        self.find.debounce_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(FIND_DEBOUNCE_MS))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.find.query == query {
                    let ready = matches!(this.load_state, PdfLoadState::Ready(_));
                    this.find.start_search(
                        &this.engine,
                        this.doc_id,
                        this.layout.current_page(),
                        ready,
                    );
                    cx.notify();
                }
            });
        }));
    }

    /// Render frames with unchanged state do not re-notify the host, avoiding invalid repaints.
    pub(super) fn notify_status_if_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = (
            self.layout.current_page(),
            self.layout.page_count(),
            (self.layout.zoom() * 100.0).round() as i32,
            self.deleted_from_disk,
        );
        if self.last_notified_status != Some(key) {
            self.last_notified_status = Some(key);
            self.emit_pane_event(
                PaneItemEvent::AccessibilityChanged {
                    item_id: self.item_id,
                },
                window,
                cx,
            );
        }
    }
    /// The host may write back into the entity, so notifications must execute after the current view borrow is released.
    pub(super) fn emit_pane_event(
        &self,
        event: PaneItemEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(sink) = self.hooks.event_sink.clone() {
            window.defer(cx, move |w, cx| sink(event, w, cx));
        }
    }
    /// Hints reuse the same deferred notification channel, keeping entity borrow boundaries consistent.
    pub(super) fn emit_notice(
        &self,
        level: NoticeLevel,
        msg: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.emit_pane_event(
            PaneItemEvent::Notice {
                item_id: self.item_id,
                level,
                message: msg.into(),
            },
            window,
            cx,
        );
    }
}
