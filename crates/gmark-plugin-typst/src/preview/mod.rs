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
mod events;
mod interactions;
pub mod layout;
mod layout_geometry;
mod navigation;
mod render;
pub mod toolbar;
pub mod worker;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_typst::{
    CompiledTypstDoc, TypstDiagnostic, TypstOutlineItem, TypstPreviewLocation, TypstPreviewTone,
};
use gmark_ui::theme::{Theme, ThemeManager};
use gpui::*;

use self::cache::TypstPageCache;
use self::diagnostics::count_diagnostics;
use self::interactions::TypstPointerState;
use self::layout::TypstPreviewLayout;
use self::worker::{TYPST_COMPILE_DEBOUNCE_MS, TypstWorker, TypstWorkerEvent};
use crate::hooks::{TypstPreviewAppearancePolicy, TypstRuntimePreferences};
use crate::state_codec::{TYPST_STATE_PLUGIN_ID, TypstViewState, decode_view_state};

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

/// Summary of state changes performed by [`TypstPreviewView::sync_canvas_bounds`] during
/// `prepaint`, allowing the canvas element to defer a single chrome refresh or highlight timer
/// restart without triggering synchronous notify loops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CanvasSyncOutcome {
    /// `true` when a queued forward-sync jump was replayed into newly measured viewport bounds.
    pub replayed_jump: bool,
    /// `true` when the displayed page index, rounded zoom %, or responsive toolbar tier changed.
    pub chrome_changed: bool,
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
    last_compiled_doc_revision: Option<u64>,
    active_root_dir: Option<PathBuf>,
    active_main_path: Option<PathBuf>,
    layout: TypstPreviewLayout,
    cache: TypstPageCache,
    device_scale: f32,
    canvas_origin: Point<Pixels>,
    scroll_dir_down: bool,
    pending_restore: Option<TypstViewState>,
    pending_jump_y_pt: Option<f32>,
    pending_source_jump: Option<(u64, usize)>,
    pending_page_jump: Option<TypstPreviewLocation>,
    viewport_needs_measure: bool,
    last_toolbar_chrome: Option<(usize, i32, toolbar::TypstToolbarTier)>,
    pointer: TypstPointerState,
    embedded_in_split: bool,
    preview_visible: bool,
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
    /// When the sandbox is tightened, any old previews are removed to prevent the continued display of content that has been marked as inaccessible.
    pub(crate) fn clear_previous_document(&mut self, cx: &mut Context<Self>) {
        self.compiled_doc = None;
        self.last_compiled_doc_revision = None;
        self.outline.clear();
        self.diagnostics.clear();
        self.layout.set_pages(Vec::new());
        self.cache.clear();
        self.jump_highlight = None;
        self._highlight_task = None;
        self.pending_source_jump = None;
        self.pending_page_jump = None;
        self.worker.set_wanted_pages(Vec::new());
        cx.notify();
    }
    /// The download permissions are transferred along with the task. After changing the settings, the old compilation session will not be reused.
    pub fn set_allow_package_downloads(&self, allow: bool) {
        self.worker.set_allow_package_downloads(allow);
    }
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
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<(u64, TypstWorkerEvent)>();
        let worker = TypstWorker::spawn_with_tagged_events(
            Duration::from_millis(debounce_ms),
            move |generation, event| {
                let _ = tx.unbounded_send((generation, event));
            },
        );

        let event_task = cx.spawn(async move |weak, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                if weak
                    .update(cx, |this, cx| {
                        let generation = this.worker.generation();
                        let events = batch
                            .into_iter()
                            .filter_map(|(event_generation, event)| {
                                (event_generation == generation).then_some(event)
                            })
                            .collect();
                        this.apply_worker_events(events, cx);
                    })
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
            last_compiled_doc_revision: None,
            active_root_dir: None,
            active_main_path: None,
            layout,
            cache: TypstPageCache::new(),
            device_scale: 1.0,
            canvas_origin: Point::default(),
            scroll_dir_down: true,
            pending_restore: Some(restored),
            pending_jump_y_pt: None,
            pending_source_jump: None,
            pending_page_jump: None,
            viewport_needs_measure: true,
            last_toolbar_chrome: None,
            pointer: TypstPointerState::default(),
            embedded_in_split: false,
            preview_visible: true,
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

    /// Marks whether the preview surface is currently visible in the owning document view
    /// (`Split` / `Preview` vs hidden in `Source` mode) so theme changes avoid eager background
    /// rasterization for hidden previews.
    pub fn set_preview_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.preview_visible == visible {
            return;
        }
        self.preview_visible = visible;
        if visible {
            self.viewport_needs_measure = true;
            self.request_wanted_pages();
            cx.notify();
        }
    }

    /// Re-resolves the effective preview tone against the current `ThemeManager` dark-mode state,
    /// flushing old-tone GPU textures into `pending_drops` and re-rasterizing only when visible.
    pub fn sync_preview_tone_with_theme(&mut self, cx: &mut Context<Self>) {
        let next_tone = self
            .preview_appearance
            .resolve_tone(current_theme_is_dark(cx));
        if self.preview_tone == next_tone {
            return;
        }
        self.preview_tone = next_tone;
        self.cache.clear();
        if self.preview_visible {
            self.request_wanted_pages();
        }
        cx.notify();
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
        self.last_compiled_doc_revision = None;
        self.compiled_doc = None;
        self.outline.clear();
        self.diagnostics.clear();
        self.diagnostics_expanded = false;
        self.diagnostic_cursor = 0;
        self.diag_row_focus_handles.clear();
        self.layout.set_pages(Vec::new());
        self.cache.clear();
        self.jump_highlight = None;
        self._highlight_task = None;
        self.pending_source_jump = None;
        self.pending_page_jump = None;
        self.worker.cancel_pending_compile();
        self.worker.set_wanted_pages(Vec::new());
        cx.notify();
    }

    /// Marks whether this preview is hosted inside a `SplitViewHost`.
    pub fn set_embedded_in_split(&mut self, embedded: bool, cx: &mut Context<Self>) {
        if self.embedded_in_split != embedded {
            self.embedded_in_split = embedded;
            self.viewport_needs_measure = true;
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

    /// Returns `true` when this preview is hosted inside a `SplitViewHost`.
    #[must_use]
    pub const fn is_embedded_in_split(&self) -> bool {
        self.embedded_in_split
    }

    #[must_use]
    pub const fn last_compiled_revision(&self) -> Option<u64> {
        self.last_compiled_revision
    }

    /// Returns the source revision that produced the currently retained compiled document, if any.
    #[must_use]
    pub const fn last_compiled_doc_revision(&self) -> Option<u64> {
        self.last_compiled_doc_revision
    }

    /// Returns the latest source revision submitted to the compilation worker, if any.
    #[must_use]
    pub const fn latest_submitted_revision(&self) -> Option<u64> {
        self.latest_submitted_revision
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
}

impl Focusable for TypstPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
