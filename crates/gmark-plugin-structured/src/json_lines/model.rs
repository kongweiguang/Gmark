// @author kongweiguang

//! Interactive JSONL validation, filtering, and record editing state backed by `TextInput`.

use std::sync::Arc;

use gmark_document_core::{
    DerivedProjectionProvider as _, DerivedProjectionRequest, DocumentSnapshot,
    ProjectionCancellation,
};
use gmark_plugin_source::SharedSourceDocument;
use gmark_ui::text::{TextInput, TextInputOptions, TextInputSlot};
use gmark_ui::theme::ThemeManager;
use gpui::{
    App, AppContext as _, Entity, Focusable as _, SharedString, UniformListScrollHandle, Window,
    prelude::*, px, svg,
};

use crate::i18n;
use crate::projections::{
    DEFAULT_JSON_LINES_ITEM_LIMIT, JsonLinesProjectionProvider, JsonLinesProjectionSnapshot,
    JsonLinesRecordProjection,
};

const ICON_SEARCH: &str = "icon/ui/search.svg";

struct NeverCancelled;

impl ProjectionCancellation for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Interactive state container owned by `StructuredSurfaceView` for JSON Lines documents.
pub struct JsonLinesState {
    pub provider: JsonLinesProjectionProvider,
    pub snapshot: Option<Arc<JsonLinesProjectionSnapshot>>,
    pub scroll_handle: UniformListScrollHandle,
    pub filter_input: Entity<TextInput>,
    pub edit_input: Entity<TextInput>,
    pub filter_query: String,
    pub filtered_indices: Option<Vec<usize>>,
    pub selected_record: Option<usize>,
    pub editing_record: Option<usize>,
    pub active_match: usize,
    pub error: Option<SharedString>,
    pub generation: u64,
}

impl JsonLinesState {
    /// Initializes an empty [`JsonLinesState`] with `TextInput` filter and inline record editor.
    pub fn new(cx: &mut App) -> Self {
        let filter_placeholder = i18n::jsonl_filter_placeholder(cx);
        let edit_placeholder = i18n::jsonl_edit_placeholder(cx);
        let filter_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: filter_placeholder,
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
        let edit_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: edit_placeholder,
                    monospace: true,
                    ..TextInputOptions::default()
                },
            )
        });
        Self {
            provider: JsonLinesProjectionProvider::new(),
            snapshot: None,
            scroll_handle: UniformListScrollHandle::new(),
            filter_input,
            edit_input,
            filter_query: String::new(),
            filtered_indices: None,
            selected_record: Some(0),
            editing_record: None,
            active_match: 0,
            error: None,
            generation: 0,
        }
    }

    /// Refreshes locale-sensitive placeholders when the global UI language changes.
    pub fn sync_localized_placeholders(&self, cx: &mut App) {
        let filter_ph = i18n::jsonl_filter_placeholder(cx);
        let edit_ph = i18n::jsonl_edit_placeholder(cx);
        self.filter_input
            .update(cx, |input, cx| input.set_placeholder(filter_ph, cx));
        self.edit_input
            .update(cx, |input, cx| input.set_placeholder(edit_ph, cx));
    }

    /// Rebuilds the streaming JSONL validation snapshot from `document`.
    pub fn rebuild_from_snapshot(&mut self, document: &dyn DocumentSnapshot, document_epoch: u64) {
        self.generation = self.generation.wrapping_add(1);
        let request = DerivedProjectionRequest {
            document_epoch,
            revision: document.revision().0,
            generation: self.generation,
            root: None,
            item_limit: DEFAULT_JSON_LINES_ITEM_LIMIT,
        };
        match self.provider.build(document, &request, &NeverCancelled) {
            Ok(raw) => {
                if let Some(typed) = raw.as_any().downcast_ref::<JsonLinesProjectionSnapshot>() {
                    self.snapshot = Some(Arc::new(typed.clone()));
                    self.error = None;
                    self.recompute_filter();
                }
            }
            Err(err) => {
                self.error = Some(err.to_string().into());
            }
        }
    }

    /// Returns all projected records in source order.
    #[must_use]
    pub fn records(&self) -> &[JsonLinesRecordProjection] {
        self.snapshot.as_ref().map_or(&[], |snap| snap.records())
    }

    /// Returns `(valid_records, invalid_records, total_records)` from the latest streaming scan.
    #[must_use]
    pub fn validation_counts(&self) -> (u64, u64, u64) {
        self.snapshot.as_ref().map_or((0, 0, 0), |snap| {
            (snap.valid_records, snap.invalid_records, snap.total_records)
        })
    }

    /// Returns the number of visible rows after applying `filter_query`.
    #[must_use]
    pub fn visible_count(&self) -> usize {
        match &self.filtered_indices {
            Some(indices) => indices.len(),
            None => self.records().len(),
        }
    }

    /// Resolves a visible row index to its underlying record index in `records()`.
    #[must_use]
    pub fn record_index_at_display(&self, display_row: usize) -> Option<usize> {
        match &self.filtered_indices {
            Some(indices) => indices.get(display_row).copied(),
            None => (display_row < self.records().len()).then_some(display_row),
        }
    }

    /// Resolves an underlying record index to its current visible row index, if not filtered out.
    #[must_use]
    pub fn display_row_for_record(&self, record_idx: usize) -> Option<usize> {
        match &self.filtered_indices {
            Some(indices) => indices.iter().position(|&idx| idx == record_idx),
            None => (record_idx < self.records().len()).then_some(record_idx),
        }
    }

    /// Updates the search/filter query and refreshes visible matches.
    pub fn set_filter_query(&mut self, query: String) {
        self.filter_query = query;
        self.recompute_filter();
    }

    /// Advances active match highlight to the next filtered record.
    pub fn find_next(&mut self) {
        let Some(indices) = &self.filtered_indices else {
            return;
        };
        if indices.is_empty() {
            return;
        }
        self.active_match = (self.active_match + 1) % indices.len();
        self.selected_record = indices.get(self.active_match).copied();
    }

    /// Moves active match highlight to the previous filtered record.
    pub fn find_previous(&mut self) {
        let Some(indices) = &self.filtered_indices else {
            return;
        };
        if indices.is_empty() {
            return;
        }
        self.active_match = if self.active_match == 0 {
            indices.len().saturating_sub(1)
        } else {
            self.active_match - 1
        };
        self.selected_record = indices.get(self.active_match).copied();
    }

    /// Starts inline single-line editing for `record_idx` if writable.
    pub fn begin_record_edit(
        &mut self,
        record_idx: usize,
        document: &SharedSourceDocument,
        read_only: bool,
        window: Option<&mut Window>,
        cx: &mut App,
    ) -> bool {
        if read_only {
            self.error = Some(i18n::jsonl_read_only_error(cx));
            return false;
        }
        let Some(record) = self.records().get(record_idx) else {
            return false;
        };
        let raw = document
            .read_range(record.source.range.clone())
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .unwrap_or_default();
        self.selected_record = Some(record_idx);
        self.editing_record = Some(record_idx);
        self.error = None;
        self.edit_input.update(cx, |input, cx| {
            input.set_text_silent(raw, cx);
        });
        if let Some(window) = window {
            let handle = self.edit_input.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        true
    }

    /// Validates and commits the edited JSONL line through `SharedSourceDocument::replace_range`.
    pub fn commit_record_edit(
        &mut self,
        document: &SharedSourceDocument,
        read_only: bool,
        cx: &App,
    ) -> bool {
        let Some(record_idx) = self.editing_record else {
            return false;
        };
        if read_only {
            self.error = Some(i18n::jsonl_read_only_error(cx));
            self.editing_record = None;
            return false;
        }
        let replacement = self.edit_input.read(cx).text().trim().to_owned();
        if let Err(err) = serde_json::from_str::<serde_json::Value>(&replacement) {
            self.error = Some(i18n::jsonl_invalid_line_error(cx, &err.to_string()));
            return false;
        }
        let Some(range) = self
            .records()
            .get(record_idx)
            .map(|r| r.source.range.clone())
        else {
            self.editing_record = None;
            return false;
        };
        match document.replace_range(range, replacement) {
            Ok(_) => {
                self.editing_record = None;
                self.error = None;
                true
            }
            Err(err) => {
                self.error = Some(err.to_string().into());
                false
            }
        }
    }

    /// Cancels active inline JSONL record editing.
    pub fn cancel_record_edit(&mut self) {
        self.editing_record = None;
    }

    /// Returns whether `record_idx` matches the active filter query (`Some(is_active)`).
    #[must_use]
    pub fn record_match_highlight(&self, record_idx: usize) -> Option<bool> {
        let indices = self.filtered_indices.as_ref()?;
        let active = indices.get(self.active_match).copied();
        indices
            .contains(&record_idx)
            .then(|| active == Some(record_idx))
    }

    /// Returns `true` when any JSONL `TextInput` holds an active IME composition.
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        self.filter_input.read(cx).has_ime_composition()
            || self.edit_input.read(cx).has_ime_composition()
    }

    fn recompute_filter(&mut self) {
        let query = self.filter_query.trim().to_ascii_lowercase();
        self.active_match = 0;
        if query.is_empty() {
            self.filtered_indices = None;
            return;
        }
        let matched: Vec<usize> = self
            .records()
            .iter()
            .enumerate()
            .filter_map(|(idx, rec)| {
                let hits_summary = rec.summary.to_ascii_lowercase().contains(&query);
                let hits_key = rec
                    .top_keys
                    .iter()
                    .any(|k| k.to_ascii_lowercase().contains(&query));
                let hits_err = rec
                    .validation_error
                    .as_ref()
                    .is_some_and(|e| e.to_ascii_lowercase().contains(&query));
                (hits_summary || hits_key || hits_err).then_some(idx)
            })
            .collect();
        self.selected_record = matched.first().copied();
        self.filtered_indices = Some(matched);
    }
}
