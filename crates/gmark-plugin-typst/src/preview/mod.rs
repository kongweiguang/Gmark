// @author kongweiguang

//! Native Typst paged preview view (`TypstPreviewView`).
//!
//! Coordinates the dedicated incremental compilation worker (`TypstWorker`), continuous
//! virtualized page layout (`TypstPreviewLayout`), content-hash VRAM-safe texture cache
//! (`TypstPageCache`), click-to-source reverse sync, floating pill toolbar, and bottom
//! collapsible diagnostic bar.

pub mod cache;
pub mod canvas;
pub mod diagnostics;
mod interactions;
pub mod layout;
mod layout_geometry;
mod render;
pub mod toolbar;
pub mod worker;

use std::path::PathBuf;
use std::sync::Arc;

use futures::StreamExt as _;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_typst::{CompiledTypstDoc, TypstDiagnostic, TypstOutlineItem, TypstPageMeta};
use gmark_ui::theme::{Theme, ThemeManager};
use gpui::*;

use self::cache::{PageCacheKey, TypstPageCache};
use self::diagnostics::count_diagnostics;
use self::interactions::TypstPointerState;
use self::layout::{TypstFitMode, TypstPreviewLayout};
use self::worker::{TypstWorker, TypstWorkerEvent};
use crate::state_codec::{TypstViewState, decode_view_state, encode_view_state};

/// Callback invoked when clicking a preview page or diagnostic row jumps to 1-based `(line, col)`.
pub type SourceJumpCallback = Arc<dyn Fn(usize, usize, &mut Window, &mut App) + Send + Sync>;

/// Returns the active global `Theme` snapshot, falling back to `gmark_light` in headless tests.
#[must_use]
pub fn current_theme(cx: &App) -> Arc<Theme> {
    cx.try_global::<ThemeManager>()
        .map(ThemeManager::current_arc)
        .unwrap_or_else(|| Arc::new(Theme::gmark_light()))
}

/// Real-time Typst preview view owning a dedicated background worker, virtualized layout, and VRAM cache.
pub struct TypstPreviewView {
    worker: TypstWorker,
    compiled_doc: Option<Arc<CompiledTypstDoc>>,
    outline: Vec<TypstOutlineItem>,
    diagnostics: Vec<TypstDiagnostic>,
    diagnostics_expanded: bool,
    compiling: bool,
    last_compiled_revision: Option<u64>,
    layout: TypstPreviewLayout,
    cache: TypstPageCache,
    device_scale: f32,
    canvas_origin: Point<Pixels>,
    scroll_dir_down: bool,
    pending_restore: Option<TypstViewState>,
    pointer: TypstPointerState,
    embedded_in_split: bool,
    on_jump_to_source: Option<SourceJumpCallback>,
    focus_handle: FocusHandle,
    toolbar_focus_handles: [FocusHandle; 7],
    _event_task: Task<()>,
}

impl TypstPreviewView {
    /// Creates a new `TypstPreviewView`, spawns its dedicated worker thread, and registers
    /// `cx.on_release` cleanup so cached GPU textures and the worker thread never leak.
    pub fn new(
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        on_jump_to_source: Option<SourceJumpCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let restored = decode_view_state(initial_state);
        let mut layout = TypstPreviewLayout::new();
        layout.apply_initial_zoom(restored.fit_mode, restored.zoom);

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<TypstWorkerEvent>();
        let worker = TypstWorker::spawn(move |event| {
            let _ = tx.unbounded_send(event);
        });

        let event_task = cx.spawn(async move |weak, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                if weak
                    .update(cx, |this, cx| this.apply_worker_events(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        cx.on_release(|this: &mut Self, cx: &mut App| {
            this.worker.shutdown();
            this.cache.clear();
            for image in this.cache.take_pending_drops() {
                cx.drop_image(image, None);
            }
        })
        .detach();

        Self {
            worker,
            compiled_doc: None,
            outline: Vec::new(),
            diagnostics: Vec::new(),
            diagnostics_expanded: false,
            compiling: false,
            last_compiled_revision: None,
            layout,
            cache: TypstPageCache::new(),
            device_scale: 1.0,
            canvas_origin: Point::default(),
            scroll_dir_down: true,
            pending_restore: Some(restored),
            pointer: TypstPointerState::default(),
            embedded_in_split: false,
            on_jump_to_source,
            focus_handle: cx.focus_handle(),
            toolbar_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            _event_task: event_task,
        }
    }

    /// Submits a debounced (120ms) incremental compile job to the dedicated worker thread.
    pub fn schedule_compile(
        &mut self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
    ) {
        self.worker
            .submit_compile_debounced(revision, source, root_dir, main_path);
    }

    /// Submits an immediate compile job (zero debounce), used on initial open and reload.
    pub fn compile_now(
        &mut self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
    ) {
        self.compiling = true;
        self.worker
            .submit_compile_immediate(revision, source, root_dir, main_path);
    }

    /// Marks whether this preview is hosted inside a `SplitViewHost`.
    pub fn set_embedded_in_split(&mut self, embedded: bool, cx: &mut Context<Self>) {
        if self.embedded_in_split != embedded {
            self.embedded_in_split = embedded;
            cx.notify();
        }
    }

    #[must_use]
    pub const fn layout(&self) -> &TypstPreviewLayout {
        &self.layout
    }

    #[must_use]
    pub const fn cache(&self) -> &TypstPageCache {
        &self.cache
    }

    pub fn cache_mut(&mut self) -> &mut TypstPageCache {
        &mut self.cache
    }

    #[must_use]
    pub fn outline(&self) -> &[TypstOutlineItem] {
        &self.outline
    }

    #[must_use]
    pub fn diagnostics(&self) -> &[TypstDiagnostic] {
        &self.diagnostics
    }

    #[must_use]
    pub fn diagnostic_counts(&self) -> (usize, usize) {
        count_diagnostics(&self.diagnostics)
    }

    #[must_use]
    pub const fn is_compiling(&self) -> bool {
        self.compiling
    }

    #[must_use]
    pub const fn is_diagnostics_expanded(&self) -> bool {
        self.diagnostics_expanded
    }

    #[must_use]
    pub fn compiled_document(&self) -> Option<&Arc<CompiledTypstDoc>> {
        self.compiled_doc.as_ref()
    }

    #[must_use]
    pub const fn last_compiled_revision(&self) -> Option<u64> {
        self.last_compiled_revision
    }

    #[must_use]
    pub const fn is_scrollbar_active(&self) -> bool {
        self.pointer.scrollbar_active()
    }

    /// Toggles the bottom diagnostic drawer between compact summary and expanded list.
    pub fn toggle_diagnostics_expanded(&mut self, cx: &mut Context<Self>) {
        self.diagnostics_expanded = !self.diagnostics_expanded;
        cx.notify();
    }

    /// Invokes the source-jump callback for 1-based `(line, col)`.
    pub fn jump_to_source_location(
        &self,
        line: usize,
        col: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(cb) = self.on_jump_to_source.clone() {
            window.defer(cx, move |window, cx| {
                cb(line, col, window, cx);
            });
        }
    }

    /// Serializes preview zoom, fit mode, current page, and scroll offsets.
    #[must_use]
    pub fn serialize_view_state(&self) -> WorkspaceSessionPaneViewState {
        if let Some(state) = &self.pending_restore {
            return encode_view_state(state);
        }
        encode_view_state(&TypstViewState::new(
            self.layout.current_page(),
            self.layout.zoom(),
            self.layout.fit_mode(),
            self.layout.scroll_x(),
            self.layout.scroll_y() as f32,
        ))
    }

    /// Synchronizes canvas bounds and display scale during `prepaint` without notify loops.
    pub fn sync_canvas_bounds(&mut self, bounds: Bounds<Pixels>, device_scale: f32) {
        self.canvas_origin = bounds.origin;
        let dpr = if device_scale.is_finite() && device_scale > 0.25 {
            device_scale
        } else {
            1.0
        };
        let dpr_changed = (self.device_scale - dpr).abs() > 0.01;
        self.device_scale = dpr;
        let geom_changed = self
            .layout
            .set_viewport(f32::from(bounds.size.width), f32::from(bounds.size.height));
        let restore_applied = self.try_apply_pending_restore();
        if geom_changed || dpr_changed || restore_applied {
            self.request_wanted_pages();
        }
    }

    pub fn go_to_page(&mut self, page_index: usize, cx: &mut Context<Self>) {
        self.go_to_page_offset(page_index, 0.0, cx);
    }

    pub fn go_to_page_offset(&mut self, page_index: usize, y_pt: f32, cx: &mut Context<Self>) {
        if let Some(restored) = &mut self.pending_restore {
            restored.page = page_index;
            restored.scroll_x = 0.0;
            restored.scroll_y = 0.0;
        }
        self.layout.scroll_to_page_offset(page_index, y_pt);
        self.request_wanted_pages();
        cx.notify();
    }

    pub fn prev_page(&mut self, cx: &mut Context<Self>) {
        let current = self
            .pending_restore
            .as_ref()
            .map_or_else(|| self.layout.current_page(), |r| r.page);
        self.go_to_page(current.saturating_sub(1), cx);
    }

    pub fn next_page(&mut self, cx: &mut Context<Self>) {
        let current = self
            .pending_restore
            .as_ref()
            .map_or_else(|| self.layout.current_page(), |r| r.page);
        let next = current.saturating_add(1);
        let count = self.layout.page_count();
        let target = if count == 0 {
            next
        } else {
            next.min(count.saturating_sub(1))
        };
        self.go_to_page(target, cx);
    }

    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.layout.step_zoom_in();
        self.remember_pending_zoom();
        self.request_wanted_pages();
        cx.notify();
    }

    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.layout.step_zoom_out();
        self.remember_pending_zoom();
        self.request_wanted_pages();
        cx.notify();
    }

    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.layout.set_manual_zoom(1.0);
        self.remember_pending_zoom();
        self.request_wanted_pages();
        cx.notify();
    }

    pub fn set_fit_mode(&mut self, mode: TypstFitMode, cx: &mut Context<Self>) {
        self.layout.set_fit_mode(mode);
        self.remember_pending_zoom();
        self.request_wanted_pages();
        cx.notify();
    }

    pub(super) fn remember_pending_zoom(&mut self) {
        if let Some(restored) = &mut self.pending_restore {
            restored.fit_mode = self.layout.fit_mode();
            restored.zoom = self.layout.zoom();
        }
    }

    /// Applies a batch of worker events directly (also usable in tests for deterministic verification).
    pub fn apply_worker_events(&mut self, events: Vec<TypstWorkerEvent>, cx: &mut Context<Self>) {
        let mut need_render_queue = false;
        for event in events {
            match event {
                TypstWorkerEvent::CompileStarted { .. } => {
                    self.compiling = true;
                }
                TypstWorkerEvent::Compiled {
                    revision,
                    document,
                    pages,
                    outline,
                    diagnostics,
                } => {
                    self.compiling = false;
                    self.last_compiled_revision = Some(revision);
                    self.diagnostics = diagnostics;
                    if self.diagnostics.is_empty() {
                        self.diagnostics_expanded = false;
                    }
                    // Zero white-screen on syntax errors: ONLY replace active pages & outline when
                    // compilation produced a valid `CompiledTypstDoc`.
                    if let Some(doc) = document {
                        self.compiled_doc = Some(doc);
                        self.outline = outline;
                        self.cache.sync_pages(&pages);
                        self.layout.set_pages(pages);
                        self.try_apply_pending_restore();
                        need_render_queue = true;
                    }
                }
                TypstWorkerEvent::PageRendered {
                    page_index,
                    content_hash,
                    scale_milli,
                    bitmap,
                } => {
                    let key = PageCacheKey::new(page_index, content_hash, scale_milli);
                    self.cache.insert_page(key, bitmap);
                    need_render_queue = true;
                }
            }
        }
        if need_render_queue {
            self.request_wanted_pages();
        }
        cx.notify();
    }

    fn try_apply_pending_restore(&mut self) -> bool {
        let (vw, vh) = self.layout.viewport_size();
        if self.layout.page_count() > 0
            && vw > 1.0
            && vh > 1.0
            && let Some(restored) = self.pending_restore.take()
        {
            self.layout.apply_initial_zoom(restored.fit_mode, restored.zoom);
            if restored.fit_mode == TypstFitMode::Page {
                self.layout.scroll_to_page(restored.page);
            }
            if restored.scroll_y > 1.0 || restored.scroll_x > 1.0 {
                self.layout
                    .set_scroll(restored.scroll_x, f64::from(restored.scroll_y));
            } else if restored.page > 0 {
                self.layout.scroll_to_page(restored.page);
            }
            return true;
        }
        false
    }
}

impl Focusable for TypstPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Convenience helper for converting compiled page metadata slice into page count.
#[must_use]
pub fn page_count_of(pages: &[TypstPageMeta]) -> usize {
    pages.len()
}
