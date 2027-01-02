// @author kongweiguang

//! Filtering, navigation, overlay snapshot sync, and input-event routing for `QuickOpenView`.

use std::path::PathBuf;

use gmark_ui::text::{TextInput, TextInputEvent, TextInputHostAction};
use gpui::{App, Context, Entity, Window};

use crate::chrome::quick_open::QuickOpenView;
use crate::chrome::quick_open_file::filter_quick_open_candidates_with_keys;
use crate::chrome::quick_open_query::{
    LineColTarget, ParsedQuickOpenQuery, QuickOpenMode, parse_quick_open_query,
};
use crate::overlay::{QuickOpenOverlay, TransientOverlayState};

impl QuickOpenView {
    pub(super) fn confirm_line_target(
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

    pub(super) fn apply_filter(
        &mut self,
        query: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn select_prev_inner(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.selected = self.selected.saturating_sub(1);
        self.after_selection_changed(window, cx);
    }

    pub(super) fn select_next_inner(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.selected = (self.selected + 1).min(self.rows().len().saturating_sub(1));
        self.after_selection_changed(window, cx);
    }

    pub(super) fn after_selection_changed(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        self.scroll_handle.scroll_to_item(self.selected);
        if let Some(window) = window {
            self.preview_selected_symbol(window, cx);
        }
        self.sync_overlay_snapshot(cx);
        cx.notify();
    }

    pub(super) fn build_overlay_snapshot(&self, cx: &App) -> QuickOpenOverlay {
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

    pub(super) fn sync_overlay_snapshot(&self, cx: &mut Context<Self>) {
        if !self.open {
            return;
        }
        let overlay = self.build_overlay_snapshot(cx);
        let _ = self.workbench.update(cx, |wb, cx| {
            let _ = wb.open_transient(TransientOverlayState::QuickOpen(overlay), cx);
        });
    }

    pub(super) fn on_input_event(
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
