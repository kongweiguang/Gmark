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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_typst::{CompiledTypstDoc, TypstDiagnostic, TypstOutlineItem, TypstPreviewTone};
use gmark_ui::theme::{Theme, ThemeManager};
use gpui::*;

use self::cache::{PageCacheKey, TypstPageCache};
use self::diagnostics::count_diagnostics;
use self::interactions::TypstPointerState;
use self::layout::{TypstFitMode, TypstPreviewLayout};
use self::worker::{TYPST_COMPILE_DEBOUNCE_MS, TypstWorker, TypstWorkerEvent};
use crate::hooks::{TypstPreviewAppearancePolicy, TypstRuntimePreferences};
use crate::state_codec::{
    TYPST_STATE_PLUGIN_ID, TypstViewState, decode_view_state, encode_view_state,
};

/// Callback invoked when clicking a preview page or diagnostic row jumps to 1-based `(line, col)`.
pub type SourceJumpCallback = Arc<dyn Fn(usize, usize, &mut Window, &mut App) + Send + Sync>;

/// Callback invoked when the preview toolbar requests an immediate recompile.
pub type RecompileCallback = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

/// Returns the active global `Theme` snapshot, falling back to `gmark_light` in headless tests.
#[must_use]
pub fn current_theme(cx: &App) -> Arc<Theme> {
    cx.try_global::<ThemeManager>()
        .map(ThemeManager::current_arc)
        .unwrap_or_else(|| Arc::new(Theme::gmark_light()))
}

/// Returns `true` when the active theme uses a dark editor surface.
#[must_use]
fn current_theme_is_dark(cx: &App) -> bool {
    current_theme(cx).colors.editor_background.l < 0.5
}

/// Options attached to a single preview compilation request (in-memory shadow overlays and
/// explicit auxiliary cache invalidation).
#[derive(Clone, Debug, Default)]
pub struct TypstCompileOptions {
    pub shadows: HashMap<PathBuf, String>,
    pub force_invalidate: bool,
}

/// Real-time Typst preview view owning a dedicated background worker, virtualized layout, and VRAM cache.
pub struct TypstPreviewView {
    worker: TypstWorker,
    compiled_doc: Option<Arc<CompiledTypstDoc>>,
    outline: Vec<TypstOutlineItem>,
    diagnostics: Vec<TypstDiagnostic>,
    diagnostics_expanded: bool,
    diagnostic_cursor: usize,
    compiling: bool,
    source_empty: bool,
    latest_submitted_revision: Option<u64>,
    last_compiled_revision: Option<u64>,
    active_root_dir: Option<PathBuf>,
    active_main_path: Option<PathBuf>,
    layout: TypstPreviewLayout,
    cache: TypstPageCache,
    device_scale: f32,
    canvas_origin: Point<Pixels>,
    scroll_dir_down: bool,
    pending_restore: Option<TypstViewState>,
    pointer: TypstPointerState,
    embedded_in_split: bool,
    preview_appearance: TypstPreviewAppearancePolicy,
    preview_tone: TypstPreviewTone,
    jump_highlight: Option<(usize, f32)>,
    _highlight_task: Option<Task<()>>,
    on_jump_to_source: Option<SourceJumpCallback>,
    on_jump_to_preview: Option<RecompileCallback>,
    on_recompile: Option<RecompileCallback>,
    focus_handle: FocusHandle,
    toolbar_focus_handles: [FocusHandle; 9],
    diag_header_focus: FocusHandle,
    diag_row_focus_handles: Vec<FocusHandle>,
    _event_task: Task<()>,
    _theme_observer: Subscription,
}

impl TypstPreviewView {
    /// Creates a new `TypstPreviewView` with default runtime preferences.
    pub fn new(
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        on_jump_to_source: Option<SourceJumpCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_config(
            initial_state,
            TypstRuntimePreferences::default(),
            false,
            on_jump_to_source,
            None,
            cx,
        )
    }

    /// Creates a new `TypstPreviewView` with explicit runtime preferences, empty-source flag,
    /// and recompile callback, registering `cx.on_release` cleanup so cached GPU textures and
    /// the worker thread never leak.
    pub fn new_with_config(
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        prefs: TypstRuntimePreferences,
        initial_source_empty: bool,
        on_jump_to_source: Option<SourceJumpCallback>,
        on_recompile: Option<RecompileCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let has_saved_typst_payload = initial_state
            .and_then(|s| s.table_layout.as_ref())
            .and_then(|v| v.get("plugin"))
            .and_then(|v| v.as_str())
            .is_some_and(|p| p == TYPST_STATE_PLUGIN_ID);
        let mut restored = decode_view_state(initial_state);
        if !has_saved_typst_payload {
            let (fit_mode, zoom) = prefs.default_fit.to_fit_and_zoom();
            restored.fit_mode = fit_mode;
            restored.zoom = zoom;
        }

        let mut layout = TypstPreviewLayout::new();
        layout.apply_initial_zoom(restored.fit_mode, restored.zoom);

        let debounce_ms = prefs
            .compile_cadence
            .debounce_ms()
            .unwrap_or(TYPST_COMPILE_DEBOUNCE_MS);
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<TypstWorkerEvent>();
        let worker = TypstWorker::spawn_with_debounce(Duration::from_millis(debounce_ms), move |e| {
            let _ = tx.unbounded_send(e);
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

        let initial_tone = prefs
            .preview_appearance
            .resolve_tone(current_theme_is_dark(cx));
        let theme_observer = cx.observe_global::<ThemeManager>(|this, cx| {
            this.sync_preview_tone_with_theme(cx);
        });

        Self {
            worker,
            compiled_doc: None,
            outline: Vec::new(),
            diagnostics: Vec::new(),
            diagnostics_expanded: false,
            diagnostic_cursor: 0,
            compiling: false,
            source_empty: initial_source_empty,
            latest_submitted_revision: None,
            last_compiled_revision: None,
            active_root_dir: None,
            active_main_path: None,
            layout,
            cache: TypstPageCache::new(),
            device_scale: 1.0,
            canvas_origin: Point::default(),
            scroll_dir_down: true,
            pending_restore: Some(restored),
            pointer: TypstPointerState::default(),
            embedded_in_split: false,
            preview_appearance: prefs.preview_appearance,
            preview_tone: initial_tone,
            jump_highlight: None,
            _highlight_task: None,
            on_jump_to_source,
            on_jump_to_preview: None,
            on_recompile,
            focus_handle: cx.focus_handle(),
            toolbar_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            diag_header_focus: cx.focus_handle(),
            diag_row_focus_handles: Vec::new(),
            _event_task: event_task,
            _theme_observer: theme_observer,
        }
    }

    /// Registers a callback invoked when the preview toolbar's "Jump to Preview" button is clicked.
    pub fn set_on_jump_to_preview(&mut self, callback: Option<RecompileCallback>) {
        self.on_jump_to_preview = callback;
    }

    /// Returns the configured preview paper appearance policy (`FollowTheme` / `OriginalPaper`).
    #[must_use]
    pub const fn preview_appearance(&self) -> TypstPreviewAppearancePolicy {
        self.preview_appearance
    }

    /// Returns the effective resolved preview-only pixel tone (`Paper` / `DarkInvert`).
    #[must_use]
    pub const fn preview_tone(&self) -> TypstPreviewTone {
        self.preview_tone
    }

    /// Updates the preview appearance policy and re-resolves the effective tone against the active
    /// `ThemeManager` without recompiling the Typst document.
    pub fn set_preview_appearance(
        &mut self,
        policy: TypstPreviewAppearancePolicy,
        cx: &mut Context<Self>,
    ) {
        if self.preview_appearance == policy {
            return;
        }
        self.preview_appearance = policy;
        self.sync_preview_tone_with_theme(cx);
    }

    /// Re-resolves the effective preview tone against the current `ThemeManager` dark-mode state,
    /// flushing old-tone GPU textures into `pending_drops` and re-rasterizing only visible pages.
    pub fn sync_preview_tone_with_theme(&mut self, cx: &mut Context<Self>) {
        let next_tone = self
            .preview_appearance
            .resolve_tone(current_theme_is_dark(cx));
        if self.preview_tone == next_tone {
            return;
        }
        self.preview_tone = next_tone;
        self.cache.clear();
        self.request_wanted_pages();
        cx.notify();
    }

    /// Returns the active transient forward-sync highlight target `(page_index, y_pt)` if any.
    #[must_use]
    pub const fn jump_highlight(&self) -> Option<(usize, f32)> {
        self.jump_highlight
    }

    /// Scrolls the preview to the page and vertical position corresponding to a UTF-8 byte offset
    /// in the main `.typ` source buffer and displays a subtle 1.3s accent highlight band.
    pub fn jump_to_source_offset(&mut self, byte_offset: usize, cx: &mut Context<Self>) -> bool {
        let Some(doc) = self.compiled_doc.as_ref() else {
            return false;
        };
        let Some(loc) = gmark_typst::jump_from_cursor(doc, byte_offset) else {
            return false;
        };
        self.go_to_page_offset(loc.page_index, (loc.y_pt - 72.0).max(0.0), cx);
        self.jump_highlight = Some((loc.page_index, loc.y_pt));
        self._highlight_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1300))
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.jump_highlight = None;
                cx.notify();
            });
        }));
        cx.notify();
        true
    }

    /// Invokes the forward-sync callback (toolbar jump-to-preview button).
    pub fn trigger_jump_to_preview(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = self.on_jump_to_preview.clone() {
            window.defer(cx, move |window, cx| {
                cb(window, cx);
            });
        }
    }

    /// Updates the worker's edit debounce window live without restarting the thread.
    pub fn set_debounce(&self, debounce: Duration) {
        self.worker.set_debounce(debounce);
    }

    /// Flushes any evicted `Arc<RenderImage>` handles into `window.drop_image`.
    pub fn flush_pending_drops(&mut self, window: &mut Window) {
        for image in self.cache.take_pending_drops() {
            let _ = window.drop_image(image);
        }
    }

    /// Submits a debounced incremental compile job to the dedicated worker thread.
    pub fn schedule_compile(
        &mut self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.schedule_compile_with_shadows(
            revision,
            source,
            root_dir,
            main_path,
            HashMap::new(),
            cx,
        );
    }

    /// Submits a debounced incremental compile job with unsaved sibling `.typ` shadow overlays.
    pub fn schedule_compile_with_shadows(
        &mut self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
        shadows: HashMap<PathBuf, String>,
        cx: &mut Context<Self>,
    ) {
        self.active_root_dir = root_dir.clone();
        self.active_main_path = main_path.clone();
        self.latest_submitted_revision = Some(revision);
        if source.trim().is_empty() {
            self.enter_empty_source_state(revision, cx);
            return;
        }
        self.source_empty = false;
        self.worker
            .submit_compile_debounced_with_shadows(revision, source, root_dir, main_path, shadows);
    }

    /// Submits an immediate compile job (zero debounce), used on initial open, save, and reload.
    pub fn compile_now(
        &mut self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.compile_now_with_options(
            revision,
            source,
            root_dir,
            main_path,
            TypstCompileOptions::default(),
            cx,
        );
    }

    /// Submits an immediate compile job with unsaved sibling `.typ` shadow overlays and optional
    /// auxiliary disk cache invalidation (used on explicit Recompile / Save / Reload).
    pub fn compile_now_with_options(
        &mut self,
        revision: u64,
        source: String,
        root_dir: Option<PathBuf>,
        main_path: Option<PathBuf>,
        options: TypstCompileOptions,
        cx: &mut Context<Self>,
    ) {
        self.active_root_dir = root_dir.clone();
        self.active_main_path = main_path.clone();
        self.latest_submitted_revision = Some(revision);
        if source.trim().is_empty() {
            self.enter_empty_source_state(revision, cx);
            return;
        }
        self.source_empty = false;
        self.compiling = true;
        self.worker.submit_compile_immediate_with_shadows(
            revision,
            source,
            root_dir,
            main_path,
            options.shadows,
            options.force_invalidate,
        );
        cx.notify();
    }

    fn enter_empty_source_state(&mut self, revision: u64, cx: &mut Context<Self>) {
        self.source_empty = true;
        self.compiling = false;
        self.last_compiled_revision = Some(revision);
        self.compiled_doc = None;
        self.outline.clear();
        self.diagnostics.clear();
        self.diagnostics_expanded = false;
        self.diagnostic_cursor = 0;
        self.diag_row_focus_handles.clear();
        self.layout.set_pages(Vec::new());
        self.cache.clear();
        self.worker.cancel_pending_compile();
        self.worker.set_wanted_pages(Vec::new());
        cx.notify();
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
    pub const fn is_source_empty(&self) -> bool {
        self.source_empty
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

    #[must_use]
    pub fn active_main_path(&self) -> Option<&Path> {
        self.active_main_path.as_deref()
    }

    /// Returns the workspace root directory active for the current compilation session.
    #[must_use]
    pub fn active_root_dir(&self) -> Option<&Path> {
        self.active_root_dir.as_deref()
    }

    /// Formats a diagnostic file path cleanly (relative to `root_dir` when inside workspace).
    #[must_use]
    pub fn format_diagnostic_path(&self, raw_path: Option<&str>) -> Option<String> {
        let raw = raw_path?.trim();
        if raw.is_empty() {
            return None;
        }
        let path = Path::new(raw);
        if let Some(root) = self.active_root_dir.as_deref() {
            if let Ok(rel) = path.strip_prefix(root) {
                return Some(rel.to_string_lossy().replace('\\', "/"));
            }
            if let (Ok(canon_root), Ok(canon_path)) =
                (std::fs::canonicalize(root), std::fs::canonicalize(path))
                && let Ok(rel) = canon_path.strip_prefix(&canon_root)
            {
                return Some(rel.to_string_lossy().replace('\\', "/"));
            }
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && path.is_absolute()
        {
            return Some(name.to_owned());
        }
        Some(raw.replace('\\', "/"))
    }

    /// Toggles the bottom diagnostic drawer between compact summary and expanded list.
    pub fn toggle_diagnostics_expanded(&mut self, cx: &mut Context<Self>) {
        self.diagnostics_expanded = !self.diagnostics_expanded;
        cx.notify();
    }

    /// Opens the bottom diagnostic drawer if diagnostics are present.
    pub fn expand_diagnostics(&mut self, cx: &mut Context<Self>) {
        if !self.diagnostics.is_empty() && !self.diagnostics_expanded {
            self.diagnostics_expanded = true;
            cx.notify();
        }
    }

    /// Advances to the next diagnostic (expanding the bar) and jumps source when it belongs to the main file.
    pub fn jump_next_diagnostic(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.diagnostics.is_empty() {
            return false;
        }
        self.diagnostics_expanded = true;
        let count = self.diagnostics.len();
        let start = self.diagnostic_cursor % count;
        for step in 0..count {
            let idx = (start + step) % count;
            let diag = &self.diagnostics[idx];
            if diag.is_main_file
                && let Some(line) = diag.line
            {
                let col = diag.col.unwrap_or(1);
                self.diagnostic_cursor = (idx + 1) % count;
                self.jump_to_source_location(line, col, window, cx);
                cx.notify();
                return true;
            }
        }
        cx.notify();
        true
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

    /// Invokes the recompile callback (toolbar refresh button).
    pub fn trigger_recompile(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(cb) = self.on_recompile.clone() {
            window.defer(cx, move |window, cx| {
                cb(window, cx);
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
                TypstWorkerEvent::CompileStarted { revision } => {
                    if self.source_empty
                        && self
                            .latest_submitted_revision
                            .is_some_and(|latest| revision < latest)
                    {
                        continue;
                    }
                    self.compiling = true;
                }
                TypstWorkerEvent::Compiled {
                    revision,
                    document,
                    pages,
                    outline,
                    diagnostics,
                } => {
                    if self.source_empty
                        && self
                            .latest_submitted_revision
                            .is_some_and(|latest| revision < latest)
                    {
                        continue;
                    }
                    self.compiling = false;
                    self.last_compiled_revision = Some(revision);
                    self.diagnostics = diagnostics;
                    self.diagnostic_cursor = 0;
                    self.sync_diagnostic_row_focus_handles(cx);
                    if self.diagnostics.is_empty() {
                        self.diagnostics_expanded = false;
                    }
                    // Zero white-screen on syntax errors: ONLY replace active pages & outline when
                    // compilation produced a valid `CompiledTypstDoc`.
                    if let Some(doc) = document {
                        if self.latest_submitted_revision.is_none() && !pages.is_empty() {
                            self.source_empty = false;
                        }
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
                    tone,
                    bitmap,
                } => {
                    if self.source_empty || tone != self.preview_tone {
                        continue;
                    }
                    let key = PageCacheKey::with_tone(page_index, content_hash, scale_milli, tone);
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

    fn sync_diagnostic_row_focus_handles(&mut self, cx: &mut Context<Self>) {
        let needed = self.diagnostics.len();
        if self.diag_row_focus_handles.len() > needed {
            self.diag_row_focus_handles.truncate(needed);
        }
        while self.diag_row_focus_handles.len() < needed {
            self.diag_row_focus_handles.push(cx.focus_handle());
        }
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
