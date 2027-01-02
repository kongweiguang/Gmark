// @author kongweiguang

//! QuickOpen file, line/column, and symbol picker built on `gmark-ui::text::TextInput`.
//!
//! File opens retain the unified callback/OpenRouter path. All jumps use Workbench's
//! navigation runtime so coordinate conversion, history recording, and feedback suppression
//! remain identical across Quick Open, outline/search, F12, and Alt+Left/Right.

use std::path::PathBuf;

use gmark_plugin_sdk::OutlineEntryContribution;
use gmark_session::OpenEntryPoint;
use gmark_ui::text::{TextInput, TextInputEvent, TextInputHostAction, TextInputOptions};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, SharedString, Subscription, WeakEntity, Window,
    prelude::*,
};

use crate::chrome::quick_open_file::{CandidateSearchKey, filter_quick_open_candidates_with_keys};
use crate::chrome::quick_open_query::{
    LineColTarget, ParsedQuickOpenQuery, QuickOpenMode, QuickOpenRow, parse_quick_open_query,
};
use crate::i18n::current_i18n;
use crate::navigation::NavigationSpot;
use crate::overlay::{QuickOpenOverlay, TransientOverlayState};
use crate::workbench::Workbench;

pub use crate::chrome::quick_open_file::{
    QuickOpenCallback, QuickOpenCandidate, filter_quick_open_candidates, route_quick_open_file,
};
pub use crate::chrome::quick_open_render::{QuickOpenSurfaceStyle, quick_open_surface_style};

/// Window-level Quick Open view with file, line, and outline-symbol row models.
pub struct QuickOpenView {
    pub(super) workbench: WeakEntity<Workbench>,
    pub(super) input: Entity<TextInput>,
    pub(super) focus_handle: FocusHandle,
    pub(super) candidates: Vec<QuickOpenCandidate>,
    candidate_keys: Vec<CandidateSearchKey>,
    last_file_query: Option<String>,
    pub(super) filtered: Vec<usize>,
    pub(super) selected: usize,
    pub(super) open: bool,
    pub(super) mode: QuickOpenMode,
    pub(super) file_target: Option<LineColTarget>,
    pub(super) symbol_entries: Vec<OutlineEntryContribution>,
    pub(super) symbol_filtered: Vec<usize>,
    pub(super) symbol_query: String,
    pub(super) preview_origin: Option<NavigationSpot>,
    pub(super) preview_dirty: bool,
    restore_focus: Option<FocusHandle>,
    on_open_file: Option<QuickOpenCallback>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for QuickOpenView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl QuickOpenView {
    /// Creates the view and subscribes to text input and Workbench overlay lifetime events.
    pub fn new(
        workbench: WeakEntity<Workbench>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompt: SharedString = current_i18n(cx).quick_open_prompt.clone().into();
        let input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: prompt,
                    ..TextInputOptions::default()
                },
            )
        });
        let input_sub = cx.subscribe_in(&input, window, Self::on_input_event);
        let mut subscriptions = vec![input_sub];
        if let Some(wb) = workbench.upgrade() {
            subscriptions.push(cx.observe(&wb, Self::sync_open_state_from_workbench));
        }
        Self {
            workbench,
            input,
            focus_handle: cx.focus_handle(),
            candidates: Vec::new(),
            candidate_keys: Vec::new(),
            last_file_query: None,
            filtered: Vec::new(),
            selected: 0,
            open: false,
            mode: QuickOpenMode::Files,
            file_target: None,
            symbol_entries: Vec::new(),
            symbol_filtered: Vec::new(),
            symbol_query: String::new(),
            preview_origin: None,
            preview_dirty: false,
            restore_focus: None,
            on_open_file: None,
            _subscriptions: subscriptions,
        }
    }

    /// Registers the unified file-open callback used by the desktop composition root.
    pub fn set_on_open_file(&mut self, callback: QuickOpenCallback) {
        self.on_open_file = Some(callback);
    }

    #[must_use]
    pub fn input(&self) -> &Entity<TextInput> {
        &self.input
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.open
    }

    #[must_use]
    pub const fn mode(&self) -> &QuickOpenMode {
        &self.mode
    }

    #[must_use]
    pub const fn file_target(&self) -> Option<LineColTarget> {
        self.file_target
    }

    #[must_use]
    pub fn filtered_candidates(&self) -> Vec<&QuickOpenCandidate> {
        self.filtered
            .iter()
            .filter_map(|idx| self.candidates.get(*idx))
            .collect()
    }

    /// Returns filtered outline entries in display order (document order for an empty query).
    #[must_use]
    pub fn filtered_symbol_entries(&self) -> Vec<&OutlineEntryContribution> {
        self.symbol_filtered
            .iter()
            .filter_map(|index| self.symbol_entries.get(*index))
            .collect()
    }

    #[must_use]
    pub const fn selected_row(&self) -> usize {
        self.selected
    }

    /// Returns the active file/symbol/line rows used by rendering and keyboard navigation.
    #[must_use]
    pub fn rows(&self) -> Vec<QuickOpenRow> {
        match &self.mode {
            QuickOpenMode::Files => self
                .filtered
                .iter()
                .copied()
                .map(QuickOpenRow::File)
                .collect(),
            QuickOpenMode::Line(Some(target)) => vec![QuickOpenRow::Line(*target)],
            QuickOpenMode::Line(None) => Vec::new(),
            QuickOpenMode::Symbols => self
                .symbol_filtered
                .iter()
                .copied()
                .map(QuickOpenRow::Symbol)
                .collect(),
        }
    }

    /// Opens the file picker with a fresh query and no symbol-preview state.
    pub fn open_with_candidates(
        &mut self,
        candidates: Vec<QuickOpenCandidate>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let restore_focus = self.workbench.upgrade().and_then(|wb| {
            let wb_ref = wb.read(cx);
            wb_ref
                .focused_item()
                .map(|item| item.focus_handle(cx))
                .or_else(|| Some(wb_ref.focus_handle(cx)))
        });

        self.reset_symbol_state();
        self.mode = QuickOpenMode::Files;
        self.file_target = None;
        self.candidates = candidates;
        self.candidate_keys = self
            .candidates
            .iter()
            .map(CandidateSearchKey::from_candidate)
            .collect();
        self.last_file_query = Some(String::new());
        let prompt: SharedString = current_i18n(cx).quick_open_prompt.clone().into();
        self.input.update(cx, |input, cx| {
            input.set_placeholder(prompt, cx);
            input.set_text_silent("", cx);
        });
        self.filtered =
            filter_quick_open_candidates_with_keys(&self.candidates, &self.candidate_keys, "");
        self.selected = 0;

        let overlay = self.build_overlay_snapshot(cx);
        let accepted = self
            .workbench
            .update(cx, |wb, cx| {
                wb.open_transient(TransientOverlayState::QuickOpen(overlay), cx)
            })
            .unwrap_or(false);
        if !accepted {
            return false;
        }

        self.open = true;
        self.restore_focus = restore_focus;
        let input_focus = self.input.focus_handle(cx);
        window.focus(&input_focus, cx);
        cx.notify();
        true
    }

    /// Updates filtering without a window; real keyboard input uses `set_query_in_window`.
    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_text_silent(query, cx));
        self.apply_filter(query, None, cx);
    }

    /// Updates filtering and restores/previews symbol scroll state when a window is available.
    pub fn set_query_in_window(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input
            .update(cx, |input, cx| input.set_text_silent(query, cx));
        self.apply_filter(query, Some(window), cx);
    }

    pub fn select_prev(&mut self, cx: &mut Context<Self>) {
        self.select_prev_inner(None, cx);
    }

    pub fn select_prev_in_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_prev_inner(Some(window), cx);
    }

    pub fn select_next(&mut self, cx: &mut Context<Self>) {
        self.select_next_inner(None, cx);
    }

    pub fn select_next_in_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select_next_inner(Some(window), cx);
    }

    /// Live-refreshes file candidates when background scanning finishes (e.g. Stage 1 → Stage 2) while Quick Open is already open.
    pub fn update_candidates(
        &mut self,
        candidates: Vec<QuickOpenCandidate>,
        cx: &mut Context<Self>,
    ) {
        if !self.open {
            return;
        }
        self.candidates = candidates;
        self.candidate_keys = self
            .candidates
            .iter()
            .map(CandidateSearchKey::from_candidate)
            .collect();
        if self.mode == QuickOpenMode::Files {
            let query = self.input.read(cx).text().to_owned();
            let trimmed = match parse_quick_open_query(&query) {
                ParsedQuickOpenQuery::Files { query, .. } => query,
                _ => query,
            };
            let trimmed = trimmed.trim();
            self.filtered = filter_quick_open_candidates_with_keys(
                &self.candidates,
                &self.candidate_keys,
                trimmed,
            );
            self.last_file_query = Some(trimmed.to_owned());
            if self.filtered.is_empty() {
                self.selected = 0;
            } else {
                self.selected = self.selected.min(self.filtered.len() - 1);
            }
            self.sync_overlay_snapshot(cx);
            cx.notify();
        }
    }

    /// Closes Quick Open, restores any live symbol preview, then restores the original focus.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let owns_overlay = self.owns_active_overlay(cx);
        if !self.open && !owns_overlay {
            return false;
        }
        self.restore_symbol_preview(window, cx);
        self.open = false;
        let fallback_focus = self.restore_focus.take();
        if owns_overlay {
            let _ = self.workbench.update(cx, |wb, cx| {
                let _ = wb.dismiss_escape(window, cx);
            });
            if let Some(handle) = fallback_focus
                && !handle.is_focused(window)
            {
                window.focus(&handle, cx);
            }
        }
        cx.notify();
        owns_overlay
    }

    pub(super) fn owns_active_overlay(&self, cx: &App) -> bool {
        self.workbench.upgrade().is_some_and(|wb| {
            let overlays = wb.read(cx).overlays();
            overlays.modal().is_none()
                && matches!(
                    overlays.transient(),
                    Some(TransientOverlayState::QuickOpen(_))
                )
        })
    }

    fn sync_open_state_from_workbench(&mut self, wb: Entity<Workbench>, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let overlays = wb.read(cx).overlays();
        let still_owner = overlays.modal().is_none()
            && matches!(
                overlays.transient(),
                Some(TransientOverlayState::QuickOpen(_))
            );
        if !still_owner {
            self.open = false;
            self.restore_focus = None;
            self.reset_symbol_state();
            cx.notify();
        }
    }

    /// Commits the selected row and returns its file path when the row has one.
    pub fn confirm_selected(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        let row = *self.rows().get(self.selected)?;
        self.confirm_row(row, window, cx)
    }

    /// Commits an explicit row, shared by mouse rendering and keyboard Enter.
    pub(super) fn confirm_row(
        &mut self,
        row: QuickOpenRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        match row {
            QuickOpenRow::File(index) => self.confirm_candidate_index(index, window, cx),
            QuickOpenRow::Symbol(index) => self.confirm_symbol_index(index, window, cx),
            QuickOpenRow::Line(target) => self.confirm_line_target(target, window, cx),
        }
    }

    pub(super) fn confirm_candidate_index(
        &mut self,
        candidate_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        let path = self.candidates.get(candidate_index)?.path.clone();
        let target = self.file_target;
        let origin = self
            .workbench
            .upgrade()
            .and_then(|wb| wb.read(cx).capture_current_navigation_spot(cx));
        let can_open = target.is_some_and(|_| {
            self.workbench
                .upgrade()
                .is_some_and(|wb| wb.read(cx).can_open_navigation_path(&path, cx))
        });
        let _ = self.close(window, cx);

        if let Some(target) = target {
            let spot = NavigationSpot {
                path: Some(path.clone()),
                line: target.line.saturating_sub(1),
                column: target.column.saturating_sub(1),
            };
            if can_open {
                let _ = self.workbench.update(cx, |wb, cx| {
                    wb.open_and_jump_from(origin, spot, true, window, cx)
                });
                return Some(path);
            }
        }

        if let Some(callback) = self.on_open_file.as_ref() {
            callback(path.clone(), OpenEntryPoint::WorkspaceTree, window, cx);
        }
        if let Some(target) = target {
            // Legacy callback fallback: the desktop path uses the router branch above. Queue the
            // jump after the callback so callback-deferred opens run first.
            let spot = NavigationSpot {
                path: Some(path.clone()),
                line: target.line.saturating_sub(1),
                column: target.column.saturating_sub(1),
            };
            let weak = self.workbench.clone();
            window.defer(cx, move |window, cx| {
                let _ = weak.update(cx, |wb, cx| {
                    wb.open_and_jump_from(origin, spot, true, window, cx);
                });
            });
        }
        Some(path)
    }

    fn confirm_line_target(
        &mut self,
        target: LineColTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        let wb = self.workbench.upgrade()?;
        let path = wb.read(cx).focused_item()?.file_path(cx);
        let _ = self.close(window, cx);
        let _ = self.workbench.update(cx, |wb, cx| {
            wb.jump_to_line_column(target.line, target.column, true, window, cx)
        });
        path
    }

    fn apply_filter(&mut self, query: &str, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let parsed = parse_quick_open_query(query);
        if let ParsedQuickOpenQuery::Symbol(symbol_query) = parsed {
            self.filtered.clear();
            self.file_target = None;
            self.last_file_query = None;
            self.mode = QuickOpenMode::Symbols;
            self.apply_symbol_filter(&symbol_query, window, cx);
            self.selected = 0;
            self.sync_overlay_snapshot(cx);
            cx.notify();
            return;
        }

        self.leave_symbol_mode(window, cx);
        match parsed {
            ParsedQuickOpenQuery::Files {
                query: file_query,
                target,
            } => {
                let query_changed = self.mode != QuickOpenMode::Files
                    || self.last_file_query.as_deref() != Some(file_query.trim());
                self.mode = QuickOpenMode::Files;
                self.file_target = target;
                if query_changed {
                    let trimmed = file_query.trim();
                    self.filtered = filter_quick_open_candidates_with_keys(
                        &self.candidates,
                        &self.candidate_keys,
                        trimmed,
                    );
                    self.last_file_query = Some(trimmed.to_owned());
                }
            }
            ParsedQuickOpenQuery::Line(target) => {
                self.mode = QuickOpenMode::Line(target);
                self.file_target = None;
                self.last_file_query = None;
                self.filtered.clear();
            }
            ParsedQuickOpenQuery::Symbol(_) => {}
        }
        self.selected = 0;
        self.sync_overlay_snapshot(cx);
        cx.notify();
    }

    fn select_prev_inner(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.selected = self.selected.saturating_sub(1);
        self.after_selection_changed(window, cx);
    }

    fn select_next_inner(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.selected = (self.selected + 1).min(self.rows().len().saturating_sub(1));
        self.after_selection_changed(window, cx);
    }

    fn after_selection_changed(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(window) = window {
            self.preview_selected_symbol(window, cx);
        }
        self.sync_overlay_snapshot(cx);
        cx.notify();
    }

    fn build_overlay_snapshot(&self, cx: &App) -> QuickOpenOverlay {
        QuickOpenOverlay {
            query: self.input.read(cx).text().to_owned().into(),
            selected_index: self.selected,
            candidates: if self.mode == QuickOpenMode::Files {
                self.filtered
                    .iter()
                    .filter_map(|idx| self.candidates.get(*idx).map(|item| item.path.clone()))
                    .collect()
            } else {
                Vec::new()
            },
        }
    }

    fn sync_overlay_snapshot(&self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let overlay = self.build_overlay_snapshot(cx);
        let _ = self.workbench.update(cx, |wb, cx| {
            let _ = wb.open_transient(TransientOverlayState::QuickOpen(overlay), cx);
        });
    }

    fn on_input_event(
        &mut self,
        _input: &Entity<TextInput>,
        event: &TextInputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.open {
            return;
        }
        match event {
            TextInputEvent::Changed(text) => self.apply_filter(text.as_ref(), Some(window), cx),
            TextInputEvent::Submitted(_) => {
                let _ = self.confirm_selected(window, cx);
            }
            TextInputEvent::Cancelled => {
                let _ = self.close(window, cx);
            }
            TextInputEvent::HostAction(TextInputHostAction::FocusPrev) => {
                self.select_prev_in_window(window, cx);
            }
            TextInputEvent::HostAction(TextInputHostAction::FocusNext) => {
                self.select_next_in_window(window, cx);
            }
            TextInputEvent::HostAction(TextInputHostAction::Tab | TextInputHostAction::BackTab)
            | TextInputEvent::FocusLost
            | TextInputEvent::ImeCompositionEnded { .. }
            | TextInputEvent::ImeCompositionFinishFailed => {}
        }
    }
}
