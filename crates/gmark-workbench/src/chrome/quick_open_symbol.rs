// @author kongweiguang

//! Outline-symbol mode for Quick Open, including non-recording live preview and Esc restore.

use gpui::{Context, Window};

use crate::chrome::quick_open_query::filter_symbol_entries;
use crate::navigation::NavigationSpot;

use super::quick_open::QuickOpenView;
use super::quick_open_query::QuickOpenMode;

impl QuickOpenView {
    /// Opens Quick Open pre-filled with `@`, using the focused pane's outline contribution.
    pub fn open_symbol_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let has_focused_item = self
            .workbench
            .upgrade()
            .is_some_and(|wb| wb.read(cx).focused_item().is_some());
        if !has_focused_item || !self.open_with_candidates(Vec::new(), window, cx) {
            return false;
        }
        self.set_query_in_window("@", window, cx);
        true
    }

    /// Clears symbol-only state without changing the active file/line mode.
    pub(super) fn reset_symbol_state(&mut self) {
        self.symbol_entries.clear();
        self.symbol_filtered.clear();
        self.symbol_query.clear();
        self.preview_origin = None;
        self.preview_dirty = false;
    }

    /// Loads outline entries once, then applies document-order or fuzzy filtered rows.
    pub(super) fn apply_symbol_filter(
        &mut self,
        query: &str,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.preview_origin.is_none() {
            let captured = self.workbench.upgrade().and_then(|wb| {
                let wb_ref = wb.read(cx);
                let item = wb_ref.focused_item()?;
                let entries = item.outline_contribution(cx).entries;
                let origin = wb_ref.capture_current_navigation_spot(cx)?;
                Some((entries, origin))
            });
            if let Some((entries, origin)) = captured {
                self.symbol_entries = entries;
                self.preview_origin = Some(origin);
            }
        }
        self.symbol_query = query.trim().to_owned();
        self.symbol_filtered = filter_symbol_entries(&self.symbol_entries, &self.symbol_query);
        if self.preview_dirty
            && let Some(window) = window
        {
            self.preview_selected_symbol(window, cx);
        }
    }

    /// Restores a preview before leaving `@` mode for file or line input.
    pub(super) fn leave_symbol_mode(
        &mut self,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if self.mode != QuickOpenMode::Symbols && self.preview_origin.is_none() {
            return;
        }
        if let Some(window) = window {
            self.restore_symbol_preview(window, cx);
        }
        self.reset_symbol_state();
    }

    /// Scrolls the focused pane to the selected symbol without creating history entries.
    pub(super) fn preview_selected_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode != QuickOpenMode::Symbols {
            return;
        }
        let Some(entry) = self
            .symbol_filtered
            .get(self.selected)
            .and_then(|index| self.symbol_entries.get(*index))
            .cloned()
        else {
            return;
        };
        let Some(wb) = self.workbench.upgrade() else {
            return;
        };
        let path = wb
            .read(cx)
            .focused_item()
            .and_then(|item| item.file_path(cx));
        let target = NavigationSpot {
            path,
            line: entry.source_line,
            column: 0,
        };
        let jumped = self
            .workbench
            .update(cx, |wb, cx| wb.open_and_jump(target, false, window, cx))
            .unwrap_or(false);
        if jumped {
            self.preview_dirty = true;
        }
    }

    /// Restores the exact pre-`@` spot after a preview; cancellation never records history.
    pub(super) fn restore_symbol_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.preview_dirty {
            return;
        }
        if let Some(origin) = self.preview_origin.clone() {
            let _ = self
                .workbench
                .update(cx, |wb, cx| wb.open_and_jump(origin, false, window, cx));
        }
        self.preview_dirty = false;
    }

    /// Commits a symbol from the saved pre-preview origin, not from the temporary preview row.
    pub(super) fn confirm_symbol_index(
        &mut self,
        entry_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<std::path::PathBuf> {
        let entry = self.symbol_entries.get(entry_index)?.clone();
        let origin = self.preview_origin.clone();
        let path = self.workbench.upgrade().and_then(|wb| {
            wb.read(cx)
                .focused_item()
                .and_then(|item| item.file_path(cx))
        });
        let target = NavigationSpot {
            path: path.clone(),
            line: entry.source_line,
            column: 0,
        };
        let _ = self.close(window, cx);
        let _ = self.workbench.update(cx, |wb, cx| {
            wb.open_and_jump_from(origin, target, true, window, cx)
        });
        path
    }
}
