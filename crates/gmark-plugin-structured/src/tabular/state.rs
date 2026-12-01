// @author kongweiguang

//! Interactive UI state for the CSV/TSV virtualized table subdomain.
//!
//! Uses `gmark_ui::text::TextInput` for the filter bar and inline cell editor (zero `Entity<Block>`),
//! ensuring anti-collapse flex sizing and IME-safe detach guarding.

use std::sync::{Arc, Mutex};

use gmark_plugin_source::SharedSourceDocument;
use gmark_ui::text::{TextInput, TextInputOptions, TextInputSlot};
use gmark_ui::theme::ThemeManager;
use gpui::{
    App, AppContext as _, Bounds, Entity, Focusable as _, Pixels, SharedString,
    UniformListScrollHandle, Window, prelude::*, px, svg,
};

use crate::i18n;

use super::model::{ColumnSort, TabularCellCoord, TabularModel};

const ICON_SEARCH: &str = "icon/ui/search.svg";

/// Interactive state container owned by `StructuredSurfaceView` for CSV/TSV documents.
pub struct TabularState {
    pub model: TabularModel,
    pub scroll_handle: UniformListScrollHandle,
    pub filter_input: Entity<TextInput>,
    pub cell_input: Entity<TextInput>,
    pub selected_cell: Option<TabularCellCoord>,
    pub editing_cell: Option<TabularCellCoord>,
    pub last_header_click_prev_sort: Option<(usize, Option<ColumnSort>)>,
    pub active_match: usize,
    pub error: Option<SharedString>,
    pub viewport_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
}

impl TabularState {
    /// Initializes a new [`TabularState`] for `delimiter` (`b','` or `b'\t'`).
    pub fn new(delimiter: u8, cx: &mut App) -> Self {
        let placeholder = i18n::tabular_filter_placeholder(cx);
        let filter_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder,
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            );
            input.set_prefix_slot(
                Some(TextInputSlot::Element(Arc::new(|_window, cx| {
                    let icon_color = cx.global::<ThemeManager>().current_arc().colors.workbench.icon;
                    svg()
                        .path(ICON_SEARCH)
                        .size(px(13.0))
                        .text_color(icon_color)
                        .into_any_element()
                }))),
                cx,
            );
            input
        });
        let cell_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: "".into(),
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });
        Self {
            model: TabularModel::new(delimiter),
            scroll_handle: UniformListScrollHandle::new(),
            filter_input,
            cell_input,
            selected_cell: Some(TabularCellCoord {
                record: Some(0),
                column: 0,
            }),
            editing_cell: None,
            last_header_click_prev_sort: None,
            active_match: 0,
            error: None,
            viewport_bounds: Arc::new(Mutex::new(None)),
        }
    }

    /// Refreshes locale-sensitive placeholders when the global UI language changes.
    pub fn sync_localized_placeholders(&self, cx: &mut App) {
        let placeholder = i18n::tabular_filter_placeholder(cx);
        self.filter_input
            .update(cx, |input, cx| input.set_placeholder(placeholder, cx));
    }

    /// Synchronizes the visible column window width against the latest measured panel bounds.
    pub fn sync_viewport_column_window(&mut self) -> bool {
        let width = self
            .viewport_bounds
            .lock()
            .ok()
            .and_then(|b| *b)
            .map(|b| f32::from(b.size.width));
        if let Some(width) = width
            && width > 1.0
        {
            return self.model.sync_viewport_width(width);
        }
        false
    }

    /// Rebuilds the underlying `DelimitedIndex` from the shared document's current bytes.
    pub fn rebuild_from_document(&mut self, document: &SharedSourceDocument) {
        let len = document.len();
        match document.read_range(0..len) {
            Ok(bytes) => {
                let arc: Arc<[u8]> = bytes.into();
                match self.model.rebuild_from_bytes(arc) {
                    Ok(()) => self.error = None,
                    Err(err) => self.error = Some(err.into()),
                }
            }
            Err(err) => self.error = Some(err.to_string().into()),
        }
    }

    /// Starts inline editing on `target` cell if the document is writable.
    pub fn begin_cell_edit(
        &mut self,
        target: TabularCellCoord,
        read_only: bool,
        window: Option<&mut Window>,
        cx: &mut App,
    ) -> bool {
        if read_only {
            self.error = Some(i18n::tabular_read_only_error(cx));
            return false;
        }
        let initial = self.model.cell_value(target).unwrap_or_default();
        self.selected_cell = Some(target);
        self.editing_cell = Some(target);
        self.error = None;
        self.cell_input.update(cx, |input, cx| {
            input.set_text_silent(initial, cx);
        });
        if let Some(window) = window {
            let handle = self.cell_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        true
    }

    /// Commits the currently active inline cell edit to `document` via source `Transaction`.
    pub fn commit_cell_edit(
        &mut self,
        document: &SharedSourceDocument,
        read_only: bool,
        cx: &App,
    ) -> bool {
        let Some(target) = self.editing_cell else {
            return false;
        };
        if read_only {
            self.error = Some(i18n::tabular_read_only_error(cx));
            self.editing_cell = None;
            return false;
        }
        let value = self.cell_input.read(cx).text().to_owned();
        match self.model.commit_cell_edit(document, target, value) {
            Ok(changed) => {
                self.editing_cell = None;
                self.error = None;
                changed
            }
            Err(err) => {
                self.error = Some(err.into());
                false
            }
        }
    }

    /// Cancels inline cell editing without modifying the document.
    pub fn cancel_cell_edit(&mut self) {
        self.editing_cell = None;
    }

    /// Applies a filter query and resets the active match index.
    pub fn set_filter_query(&mut self, query: String) {
        let col = self.model.filter_column;
        self.model.set_filter(query, col);
        self.active_match = 0;
        if let Some(first) = self.model.search_matches.first().copied() {
            self.selected_cell = Some(first);
        }
    }

    /// Advances to the next matching cell in the table.
    pub fn find_next(&mut self) {
        if self.model.search_matches.is_empty() {
            return;
        }
        self.active_match = (self.active_match + 1) % self.model.search_matches.len();
        if let Some(coord) = self.model.search_matches.get(self.active_match).copied() {
            self.selected_cell = Some(coord);
            self.model.ensure_column_visible(coord.column);
        }
    }

    /// Moves to the previous matching cell in the table.
    pub fn find_previous(&mut self) {
        if self.model.search_matches.is_empty() {
            return;
        }
        self.active_match = if self.active_match == 0 {
            self.model.search_matches.len().saturating_sub(1)
        } else {
            self.active_match - 1
        };
        if let Some(coord) = self.model.search_matches.get(self.active_match).copied() {
            self.selected_cell = Some(coord);
            self.model.ensure_column_visible(coord.column);
        }
    }

    /// Returns whether `coord` is highlighted by the current filter/find query (`Some(is_active)`).
    #[must_use]
    pub fn cell_match_highlight(&self, coord: TabularCellCoord) -> Option<bool> {
        let active = self.model.search_matches.get(self.active_match).copied();
        self.model
            .search_matches
            .contains(&coord)
            .then(|| active == Some(coord))
    }

    /// Returns `true` when either the filter input or inline cell input has an active IME session.
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        self.filter_input.read(cx).has_ime_composition()
            || self.cell_input.read(cx).has_ime_composition()
    }
}
