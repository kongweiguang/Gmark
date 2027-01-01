// @author kongweiguang

//! Native GPUI PDF reader view (`PdfViewerView`) bridging `PdfEngine` events,
//! continuous page layout, VRAM-safe tile cache, pointer/keyboard interactions,
//! debounced search, floating chrome, and graceful error recovery.

pub mod cache;
pub mod canvas;
mod engine_events;
pub mod find_bar;
mod interactions;
pub mod layout;
pub mod state_codec;
pub mod toolbar;

#[cfg(test)]
#[path = "../../tests/unit/viewer_review_regressions.rs"]
mod review_regressions;
#[cfg(test)]
#[path = "../../tests/unit/viewer_tests.rs"]
mod tests;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use futures::StreamExt as _;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_plugin_sdk::{NoticeLevel, PaneItemEvent, PaneItemId};
use gmark_ui::{
    TextInput, TextInputEvent, TextInputOptions,
    theme::{Theme, ThemeManager},
};
use gpui::*;

use self::cache::PdfTileCache;
use self::canvas::{
    PdfCanvasElement, PdfFailureAction, render_pdf_failure_card, render_pdf_message_surface,
};
use self::find_bar::PdfFindState;
use self::layout::{FitMode, PdfLayout};
use self::state_codec::{
    PdfLoadState, PdfPointerState, PdfSelectionState, PdfViewState, apply_restored_layout,
    decode_view_state, encode_view_state, pdf_file_title, read_file_meta,
};
use self::toolbar::render_pdf_toolbar_for_view;
use crate::actions::{PdfHostHooks, localize_load_error};
use crate::engine::text::{PageRect, SearchMatch};
use crate::engine::{PdfDocInfo, PdfEngine, PdfEvent, PdfLoadError};
use crate::i18n::PdfStrings;

/// Returns the active global `Theme` snapshot, falling back to `gmark_light` in headless tests.
#[must_use]
pub fn current_theme(cx: &App) -> Arc<Theme> {
    cx.try_global::<ThemeManager>()
        .map(ThemeManager::current_arc)
        .unwrap_or_else(|| Arc::new(Theme::gmark_light()))
}

/// Read-only GPUI PDF reader view owning an isolated `PdfEngine`, layout, tile cache, and chrome.
pub struct PdfViewerView {
    item_id: PaneItemId,
    path: PathBuf,
    hooks: PdfHostHooks,
    engine: PdfEngine,
    engine_events: futures::channel::mpsc::UnboundedSender<PdfEvent>,
    doc_id: u64,
    load_state: PdfLoadState,
    file_meta: Option<(Option<SystemTime>, u64)>,
    deleted_from_disk: bool,
    layout: PdfLayout,
    cache: PdfTileCache,
    device_scale: f32,
    canvas_origin: Point<Pixels>,
    scroll_dir_down: bool,
    pending_restore: Option<PdfViewState>,
    pointer: PdfPointerState,
    find: PdfFindState,
    page_jump_open: bool,
    page_jump_input: Entity<TextInput>,
    pending_focus_canvas: bool,
    pending_focus_from: Vec<FocusHandle>,
    focus_handle: FocusHandle,
    toolbar_focus_handles: [FocusHandle; 8],
    failure_focus_handles: [FocusHandle; 3],
    last_notified_status: Option<(u32, u32, i32, bool)>,
    _subscriptions: Vec<Subscription>,
    _event_task: Task<()>,
}

impl PdfViewerView {
    /// Creates a `PdfViewerView` for `path` using default host hooks.
    pub fn new(
        path: PathBuf,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_hooks(
            PaneItemId::new(),
            path,
            initial_state,
            PdfHostHooks::default(),
            cx,
        )
    }

    /// Creates a `PdfViewerView` bound to `item_id`, `path`, optional session state, and host hooks.
    pub fn with_hooks(
        item_id: PaneItemId,
        path: PathBuf,
        initial_state: Option<&WorkspaceSessionPaneViewState>,
        hooks: PdfHostHooks,
        cx: &mut Context<Self>,
    ) -> Self {
        let restored = decode_view_state(initial_state);
        let mut layout = PdfLayout::new();
        layout.apply_initial_zoom(restored.fit_mode, restored.zoom);

        let (tx, mut rx) = futures::channel::mpsc::unbounded::<PdfEvent>();
        let engine = Self::create_engine(tx.clone());
        let (doc_id, load_state) = Self::open_engine(&engine, &path);
        let file_meta = read_file_meta(&path);

        let event_task = cx.spawn(async move |weak, cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                if weak
                    .update(cx, |this, cx| this.apply_engine_events(batch, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        let placeholder = PdfStrings::for_app(cx).find_placeholder();
        let find_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder,
                    ..TextInputOptions::default()
                },
            )
        });
        let find_sub = cx.subscribe(
            &find_input,
            |this, _, event: &TextInputEvent, cx| match event {
                TextInputEvent::Changed(text) => this.schedule_search(text.to_string(), cx),
                TextInputEvent::Submitted(_) => this.find_next(cx),
                TextInputEvent::Cancelled => {
                    this.find.close(&this.engine);
                    this.pending_focus_canvas = true;
                    cx.notify();
                }
                _ => {}
            },
        );
        let page_jump_input = cx.new(|cx| TextInput::new(cx, TextInputOptions::default()));
        let jump_sub =
            cx.subscribe(
                &page_jump_input,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Submitted(raw) => this.commit_page_jump(raw.as_ref(), cx),
                    TextInputEvent::Cancelled => {
                        this.page_jump_open = false;
                        this.pending_focus_canvas = true;
                        cx.notify();
                    }
                    _ => {}
                },
            );
        cx.on_release(|this: &mut Self, cx: &mut App| {
            this.engine.close();
            this.cache.clear();
            for image in this.cache.take_pending_drops() {
                cx.drop_image(image, None);
            }
        })
        .detach();

        Self {
            item_id,
            path,
            hooks,
            engine,
            engine_events: tx,
            doc_id,
            load_state,
            file_meta,
            deleted_from_disk: false,
            layout,
            cache: PdfTileCache::new(),
            device_scale: 1.0,
            canvas_origin: Point::default(),
            scroll_dir_down: true,
            pending_restore: Some(restored),
            pointer: PdfPointerState::default(),
            find: PdfFindState::new(find_input, std::array::from_fn(|_| cx.focus_handle())),
            page_jump_open: false,
            page_jump_input,
            pending_focus_canvas: false,
            pending_focus_from: Vec::new(),
            focus_handle: cx.focus_handle(),
            toolbar_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            failure_focus_handles: std::array::from_fn(|_| cx.focus_handle()),
            last_notified_status: None,
            _subscriptions: vec![find_sub, jump_sub],
            _event_task: event_task,
        }
    }

    /// Startup failure enters the error state directly; open requests must not be queued to an already closed worker.
    fn open_engine(engine: &PdfEngine, path: &Path) -> (u64, PdfLoadState) {
        if let Some(detail) = engine.startup_error() {
            return (
                0,
                PdfLoadState::Failed(PdfLoadError::Io {
                    detail: detail.to_owned(),
                }),
            );
        }
        (engine.open(path.to_path_buf()), PdfLoadState::Loading)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
    #[must_use]
    pub fn hooks(&self) -> PdfHostHooks {
        self.hooks.clone()
    }
    #[must_use]
    pub fn title(&self) -> SharedString {
        pdf_file_title(&self.path)
    }
    #[must_use]
    pub const fn is_deleted_from_disk(&self) -> bool {
        self.deleted_from_disk
    }
    #[must_use]
    pub const fn layout(&self) -> &PdfLayout {
        &self.layout
    }
    #[must_use]
    pub const fn cache(&self) -> &PdfTileCache {
        &self.cache
    }
    pub fn cache_mut(&mut self) -> &mut PdfTileCache {
        &mut self.cache
    }
    #[must_use]
    pub fn search_matches(&self) -> &[SearchMatch] {
        &self.find.matches
    }
    #[must_use]
    pub const fn active_match_index(&self) -> Option<usize> {
        self.find.active_match
    }
    #[must_use]
    pub const fn is_find_open(&self) -> bool {
        self.find.open
    }
    /// The search box is only mounted in the reading canvas of a non-empty document; other states must not receive focus.
    #[must_use]
    pub fn can_find(&self) -> bool {
        self.doc_info().is_some_and(|info| !info.pages.is_empty())
    }
    #[must_use]
    pub const fn is_page_jump_open(&self) -> bool {
        self.page_jump_open
    }
    #[must_use]
    pub const fn is_scrollbar_active(&self) -> bool {
        self.pointer.scrollbar_active()
    }
    #[must_use]
    pub fn doc_info(&self) -> Option<&PdfDocInfo> {
        self.load_state.doc_info()
    }
    #[must_use]
    pub fn load_error(&self) -> Option<&PdfLoadError> {
        self.load_state.load_error()
    }
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        self.pointer
            .selection
            .and_then(|s| s.selected_text(&self.cache))
    }
    #[must_use]
    pub fn selection_rects_for_page(&self, page: u32) -> Vec<PageRect> {
        self.pointer
            .selection
            .map(|s| s.rects_for_page(page, &self.cache))
            .unwrap_or_default()
    }

    #[must_use]
    pub fn file_len(&self) -> Option<u64> {
        self.load_state
            .doc_info()
            .and_then(|i| (i.file_size > 0).then_some(i.file_size))
            .or_else(|| self.file_meta.map(|(_, len)| len))
    }

    /// The not-yet-applied session snapshot is the source of truth for position; split panes and saving must not fall back to an empty layout.
    #[must_use]
    pub fn serialize_view_state(&self) -> WorkspaceSessionPaneViewState {
        if let Some(state) = &self.pending_restore {
            return encode_view_state(state);
        }
        encode_view_state(&PdfViewState::new(
            self.layout.current_page(),
            self.layout.zoom(),
            self.layout.fit_mode(),
            self.layout.scroll_x(),
            self.layout.scroll_y() as f32,
        ))
    }

    /// Synchronizes canvas bounds and display scale factor during `prepaint` without notify loops.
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
        self.try_apply_pending_restore();
        if geom_changed || dpr_changed || self.load_state.is_ready() {
            self.request_wanted();
        }
    }

    fn try_apply_pending_restore(&mut self) {
        let (vw, vh) = self.layout.viewport_size();
        if self.load_state.is_ready()
            && vw > 1.0
            && vh > 1.0
            && let Some(restored) = self.pending_restore.take()
        {
            apply_restored_layout(&mut self.layout, &restored);
        }
    }

    /// Keyboard entry may also appear on loading or failure screens, so the not-yet-mounted search input must not be focused.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_find() {
            return;
        }
        self.find.open = true;
        let input_focus = self.find.input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);
        self.find.input.update(cx, |input, cx| input.select_all(cx));
        cx.notify();
    }

    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find.close(&self.engine);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn find_next(&mut self, cx: &mut Context<Self>) {
        if self.find.step(true, &mut self.layout) {
            self.request_wanted();
            cx.notify();
        }
    }
    pub fn find_previous(&mut self, cx: &mut Context<Self>) {
        if self.find.step(false, &mut self.layout) {
            self.request_wanted();
            cx.notify();
        }
    }
    /// Preserve the user's request while restoration is incomplete, avoiding the old session position overwriting the new operation after page data arrives.
    pub fn go_to_page(&mut self, page: u32, cx: &mut Context<Self>) {
        if let Some(restored) = &mut self.pending_restore {
            restored.page = page;
            restored.scroll_x = 0.0;
            restored.scroll_y = 0.0;
        }
        self.layout.scroll_to_page(page);
        self.request_wanted();
        cx.notify();
    }
    /// During loading, use the page pending restoration as the baseline, so continuous page turning is not lost before the page table arrives.
    pub fn prev_page(&mut self, cx: &mut Context<Self>) {
        let page = self
            .pending_restore
            .as_ref()
            .map_or_else(|| self.layout.current_page(), |restored| restored.page);
        self.go_to_page(page.saturating_sub(1), cx);
    }
    /// When the page count is unknown, keep the target page and let the layout clamp it to the actual page count during restoration.
    pub fn next_page(&mut self, cx: &mut Context<Self>) {
        let page = self
            .pending_restore
            .as_ref()
            .map_or_else(|| self.layout.current_page(), |restored| restored.page);
        let next = page.saturating_add(1);
        let count = if self.load_state.is_ready() {
            self.layout.page_count()
        } else {
            0
        };
        self.go_to_page(
            if count == 0 {
                next
            } else {
                next.min(count - 1)
            },
            cx,
        );
    }
    /// Menu and toolbar share zoom state, synchronized with session restoration values that are still pending application.
    pub fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.layout.step_zoom_in();
        self.remember_pending_zoom();
        self.request_wanted();
        cx.notify();
    }
    /// Synchronize the pending restoration value, avoiding undoing the user's zoom-out operation when loading completes.
    pub fn zoom_out(&mut self, cx: &mut Context<Self>) {
        self.layout.step_zoom_out();
        self.remember_pending_zoom();
        self.request_wanted();
        cx.notify();
    }
    /// Actual size is an explicit user choice and should take priority over zoom values from the old session.
    pub fn zoom_reset(&mut self, cx: &mut Context<Self>) {
        self.layout.set_manual_zoom(1.0);
        self.remember_pending_zoom();
        self.request_wanted();
        cx.notify();
    }
    /// Record the user-selected fit mode even if the page size or viewport is only ready later.
    pub fn set_fit_mode(&mut self, mode: FitMode, cx: &mut Context<Self>) {
        self.layout.set_fit_mode(mode);
        self.remember_pending_zoom();
        self.request_wanted();
        cx.notify();
    }

    /// Only update the pending-restoration zoom field, preserving the old session's page and scroll position.
    fn remember_pending_zoom(&mut self) {
        if let Some(restored) = &mut self.pending_restore {
            restored.fit_mode = self.layout.fit_mode();
            restored.zoom = self.layout.zoom();
        }
    }
    pub fn focus_failure_primary(&self, window: &mut Window, cx: &mut App) {
        self.failure_focus_handles[0].focus(window, cx);
    }

    pub fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.selected_text() else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        true
    }

    pub fn select_current_page_text(&mut self, cx: &mut Context<Self>) {
        let page = self.layout.current_page();
        if let Some(&size) = self.layout.pages().get(page as usize) {
            self.pointer.selection =
                Some(PdfSelectionState::whole_page(page, size.width, size.height));
            cx.notify();
        }
    }

    pub fn open_with_system(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = self.hooks.system_actions.open_with_system(&self.path) {
            self.emit_notice(NoticeLevel::Error, err.to_string(), window, cx);
        }
    }
    pub fn reveal_in_file_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = self.hooks.system_actions.reveal_in_file_manager(&self.path) {
            self.emit_notice(NoticeLevel::Error, err.to_string(), window, cx);
        }
    }
    /// When retrying a document that failed to load, preserve the user's already queued view selections.
    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        if self.pending_restore.is_none() {
            self.pending_restore = Some(PdfViewState::new(
                self.layout.current_page(),
                self.layout.zoom(),
                self.layout.fit_mode(),
                self.layout.scroll_x(),
                self.layout.scroll_y() as f32,
            ));
        }
        self.deleted_from_disk = false;
        self.pointer.selection = None;
        self.close_loading_inputs(cx);
        self.cache.clear();
        self.file_meta = read_file_meta(&self.path);
        if self.engine.startup_error().is_some() {
            self.engine = Self::create_engine(self.engine_events.clone());
        }
        (self.doc_id, self.load_state) = Self::open_engine(&self.engine, &self.path);
        self.last_notified_status = None;
        cx.notify();
    }

    /// Unit tests drive the view through controlled events, while production keeps an independent PDFium worker thread.
    fn create_engine(tx: futures::channel::mpsc::UnboundedSender<PdfEvent>) -> PdfEngine {
        #[cfg(test)]
        {
            let _ = tx;
            PdfEngine::idle_for_test()
        }
        #[cfg(not(test))]
        {
            PdfEngine::spawn(move |event| {
                let _ = tx.unbounded_send(event);
            })
        }
    }

    /// Wait one frame to confirm focus still belongs to the control about to disappear, avoiding a background reload stealing focus from other panes.
    fn close_loading_inputs(&mut self, cx: &mut Context<Self>) {
        if self.find.open {
            self.pending_focus_from
                .push(self.find.input.read(cx).focus_handle(cx));
            self.pending_focus_from
                .extend(self.find.button_focus_handles.iter().cloned());
            self.find.close(&self.engine);
        } else {
            self.find.clear_results(&self.engine);
        }
        if self.page_jump_open {
            self.pending_focus_from
                .push(self.page_jump_input.read(cx).focus_handle(cx));
            self.page_jump_open = false;
        }
    }
    pub fn handle_path_renamed(
        &mut self,
        new_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.path = new_path;
        self.deleted_from_disk = false;
        self.file_meta = read_file_meta(&self.path);
        let title = self.title();
        self.emit_pane_event(
            PaneItemEvent::TitleChanged {
                item_id: self.item_id,
                title,
            },
            window,
            cx,
        );
        self.reload_from_disk(cx);
    }
    pub fn handle_path_deleted(
        &mut self,
        deleted_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.deleted_from_disk = true;
        let msg = PdfStrings::for_app(cx).file_deleted_notice(deleted_path);
        self.emit_notice(NoticeLevel::Warning, msg, window, cx);
        cx.notify();
    }

    fn render_ready_canvas(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let weak = cx.entity().downgrade();
        let jump_input = self.page_jump_open.then_some(&self.page_jump_input);
        let toolbar = render_pdf_toolbar_for_view(
            &self.layout,
            self.find.open,
            jump_input,
            &self.toolbar_focus_handles,
            weak.clone(),
            theme,
            cx,
        );
        let find_bar = self.find.render_overlay(weak, theme, cx);
        div()
            .id("pdf-canvas-host")
            .relative()
            .size_full()
            .overflow_hidden()
            .cursor(self.pointer.cursor_style())
            .on_scroll(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(Self::on_pinch))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_left_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_middle_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_mouse_up_out))
            .child(PdfCanvasElement::new(cx.entity()))
            .children(find_bar)
            .child(toolbar)
            .into_any_element()
    }
}

impl Focusable for PdfViewerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PdfViewerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self
            .pending_focus_from
            .drain(..)
            .any(|focus| focus.is_focused(window))
        {
            window.focus(&self.focus_handle, cx);
        }
        if self.pending_focus_canvas {
            self.pending_focus_canvas = false;
            window.focus(&self.focus_handle, cx);
        }
        let theme = current_theme(cx);
        let strings = PdfStrings::for_app(cx);
        self.notify_status_if_changed(window, cx);
        let body: AnyElement = match &self.load_state {
            PdfLoadState::Loading => {
                render_pdf_message_surface("pdf-viewer-loading", strings.loading_message(), &theme)
            }
            PdfLoadState::Failed(err) => {
                let weak = cx.entity().downgrade();
                let on_action =
                    Arc::new(move |act: PdfFailureAction, w: &mut Window, cx: &mut App| {
                        let _ = weak.update(cx, |this, cx| match act {
                            PdfFailureAction::Retry => {
                                if let Some(cb) = this.hooks.on_retry.clone() {
                                    let (id, p) = (this.item_id, this.path.clone());
                                    w.defer(cx, move |w, cx| {
                                        let _ = cb(id, p, w, cx);
                                    });
                                } else {
                                    this.reload_from_disk(cx);
                                }
                            }
                            PdfFailureAction::OpenWithSystem => this.open_with_system(w, cx),
                            PdfFailureAction::RevealInManager => this.reveal_in_file_manager(w, cx),
                        });
                    });
                render_pdf_failure_card(
                    self.title(),
                    localize_load_error(err, &strings),
                    &self.failure_focus_handles,
                    &theme,
                    on_action,
                    cx,
                )
            }
            PdfLoadState::Ready(info) if info.pages.is_empty() => render_pdf_message_surface(
                "pdf-viewer-empty",
                strings.empty_document_message(),
                &theme,
            ),
            PdfLoadState::Ready(_) => self.render_ready_canvas(&theme, cx),
        };
        div()
            .id("pdf-viewer")
            .debug_selector(|| "pdf-viewer".to_owned())
            .size_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .bg(theme.colors.editor_background)
            .tab_index(0)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_dismiss_transient_ui))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .child(body)
    }
}
