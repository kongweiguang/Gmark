// @author kongweiguang

//! Unified subdomain contract ([`StructuredSubdomain`]) and background projection pipeline.
//!
//! Eliminates repetitive 3-arm `match &self.domain` dispatch across `view/*`, and centralizes
//! debounced background parsing with atomic generation-token cancellation so keystrokes never
//! block the UI thread in `Live`/`Split`/`Preview` or trigger parsing at all in `Source` mode.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::json_graph_model::DEFAULT_JSON_GRAPH_ITEM_LIMIT;
use gmark_document::{
    DerivedProjectionProvider as _, DerivedProjectionRequest, DocumentSnapshot,
    ProjectionCancellation,
};
use gmark_paged_document::{DelimitedIndex, SearchCancellation};
use gmark_plugin_sdk::{OutlineContribution, OutlineEntryContribution, StatusBarSegment};
use gmark_plugin_source::SharedSourceDocument;
use gpui::{App, FocusHandle, Focusable as _, SharedString, Window};

use crate::i18n;
use crate::json_graph::JsonGraphState;
use crate::json_graph::editing as json_editing;
use crate::json_graph::state::{JsonGraphBuildOutcome, build_json_graph_outcome};
use crate::json_lines::JsonLinesState;
use crate::projections::{
    DEFAULT_JSON_LINES_ITEM_LIMIT, JsonFocusedRoots, JsonLinesProjectionProvider,
    JsonLinesProjectionSnapshot,
};
use crate::tabular::TabularState;
use crate::tabular::model::build_delimited_index_cancellable;
use crate::tabular::state::read_bounded_bytes_from_snapshot;

const MAX_OUTLINE_ENTRIES: usize = 128;

/// Input debounce window: coalesces consecutive keystrokes to reduce duplicate full background parses while keeping interactive preview immediately responsive.
pub(super) const PROJECTION_DEBOUNCE_DELAY: Duration = Duration::from_millis(120);

/// Unified interaction and contribution contract shared by the three structured subdomains (JSON Graph / CSV·TSV table / JSON Lines).
pub(crate) trait StructuredSubdomain {
    /// Return the short format mode name displayed in the status bar.
    fn structure_label(&self) -> &'static str;

    /// Return whether any `TextInput` in the current subdomain is in IME composition state.
    fn has_active_ime_composition(&self, cx: &App) -> bool;

    /// Return whether there is currently an uncommitted inline editing session.
    fn has_pending_inline_edit(&self) -> bool;

    /// Return whether a filter box or inline edit box is currently focused.
    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool;

    /// Return the focus handle of the current subdomain's filter input.
    fn filter_focus_handle(&self, cx: &App) -> FocusHandle;

    /// Cancel current inline editing and transient subdomain overlays (e.g., context menus).
    fn cancel_active_edit(&mut self);

    /// Clear the current subdomain's selection; returns `true` if selection was actually cleared.
    fn clear_selection(&mut self) -> bool;

    /// Jump to the next search hit.
    fn find_next(&mut self);

    /// Jump to the previous search hit.
    fn find_previous(&mut self);

    /// Refresh placeholder text of subdomain input boxes when the global language changes.
    fn sync_localized_placeholders(&self, cx: &mut App);

    /// Construct the structured summary segment for the bottom status bar.
    fn status_summary_segment(&self, cx: &App) -> StatusBarSegment;

    /// Construct outline panel entries and the currently active item ID.
    fn outline_contribution(&self, doc: &SharedSourceDocument, cx: &App) -> OutlineContribution;

    /// Return the error message the current subdomain needs to expose to the accessibility layer.
    fn error_message(&self) -> Option<String>;
}

impl StructuredSubdomain for JsonGraphState {
    fn structure_label(&self) -> &'static str {
        "JSON Graph"
    }

    fn has_active_ime_composition(&self, cx: &App) -> bool {
        Self::has_active_ime_composition(self, cx)
    }

    fn has_pending_inline_edit(&self) -> bool {
        self.edit_target.is_some()
    }

    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.edit_target.is_some()
            || self
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.edit_input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn filter_focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter_input.read(cx).focus_handle(cx)
    }

    fn cancel_active_edit(&mut self) {
        json_editing::cancel_edit(self);
        self.context_menu = None;
    }

    fn clear_selection(&mut self) -> bool {
        self.selected_item.take().is_some()
    }

    fn find_next(&mut self) {
        Self::find_next(self);
    }

    fn find_previous(&mut self) {
        Self::find_previous(self);
    }

    fn sync_localized_placeholders(&self, cx: &mut App) {
        Self::sync_localized_placeholders(self, cx);
    }

    fn status_summary_segment(&self, cx: &App) -> StatusBarSegment {
        StatusBarSegment {
            id: "structured-summary".into(),
            label: i18n::json_graph_nodes_count(cx, self.nodes().len()),
            tooltip: Some(i18n::json_graph_nodes_tooltip(cx)),
            ..StatusBarSegment::default()
        }
    }

    fn outline_contribution(&self, doc: &SharedSourceDocument, _cx: &App) -> OutlineContribution {
        let mut entries = Vec::new();
        let mut active_entry_id = None;
        for node in self.nodes().iter().take(MAX_OUTLINE_ENTRIES) {
            let source_line = doc
                .line_for_offset(node.source.range.start)
                .unwrap_or(0)
                .min(usize::MAX as u64) as usize;
            let level = (node.json_path.matches('/').count() as u8).clamp(1, 6);
            let id = SharedString::from(node.id.as_str().to_owned());
            if self.selected_item.as_ref() == Some(&node.id) {
                active_entry_id = Some(id.clone());
            }
            entries.push(OutlineEntryContribution {
                id,
                title: SharedString::from(node.label.as_ref().to_owned()),
                level,
                source_line,
            });
        }
        OutlineContribution {
            entries,
            active_entry_id,
        }
    }

    fn error_message(&self) -> Option<String> {
        self.parse_error.as_ref().map(|e| e.to_string())
    }
}

impl StructuredSubdomain for TabularState {
    fn structure_label(&self) -> &'static str {
        "Table"
    }

    fn has_active_ime_composition(&self, cx: &App) -> bool {
        Self::has_active_ime_composition(self, cx)
    }

    fn has_pending_inline_edit(&self) -> bool {
        self.editing_cell.is_some()
    }

    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.editing_cell.is_some()
            || self
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.cell_input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn filter_focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter_input.read(cx).focus_handle(cx)
    }

    fn cancel_active_edit(&mut self) {
        self.cancel_cell_edit();
    }

    fn clear_selection(&mut self) -> bool {
        self.selected_cell.take().is_some()
    }

    fn find_next(&mut self) {
        Self::find_next(self);
    }

    fn find_previous(&mut self) {
        Self::find_previous(self);
    }

    fn sync_localized_placeholders(&self, cx: &mut App) {
        Self::sync_localized_placeholders(self, cx);
    }

    fn status_summary_segment(&self, cx: &App) -> StatusBarSegment {
        StatusBarSegment {
            id: "structured-summary".into(),
            label: SharedString::from(format!(
                "{}×{}",
                self.model.total_record_count(),
                self.model.column_count()
            )),
            tooltip: Some(i18n::tabular_rows_cols_tooltip(cx)),
            ..StatusBarSegment::default()
        }
    }

    fn outline_contribution(&self, _doc: &SharedSourceDocument, cx: &App) -> OutlineContribution {
        let mut entries = Vec::new();
        let mut active_entry_id = None;
        let has_headers = self.model.has_headers;
        for (col, header) in self
            .model
            .headers()
            .into_iter()
            .take(MAX_OUTLINE_ENTRIES)
            .enumerate()
        {
            let id = SharedString::from(format!("col-{col}"));
            if self.selected_cell.is_some_and(|c| c.column == col) {
                active_entry_id = Some(id.clone());
            }
            let title = if !has_headers || header.trim().is_empty() {
                i18n::tabular_column_fallback(cx, col + 1)
            } else {
                header
            };
            entries.push(OutlineEntryContribution {
                id,
                title: SharedString::from(title),
                level: 1,
                source_line: 0,
            });
        }
        OutlineContribution {
            entries,
            active_entry_id,
        }
    }

    fn error_message(&self) -> Option<String> {
        self.error.as_ref().map(|e| e.to_string())
    }
}

impl StructuredSubdomain for JsonLinesState {
    fn structure_label(&self) -> &'static str {
        "JSONL"
    }

    fn has_active_ime_composition(&self, cx: &App) -> bool {
        Self::has_active_ime_composition(self, cx)
    }

    fn has_pending_inline_edit(&self) -> bool {
        self.editing_record.is_some() || self.edit_session.is_some()
    }

    fn is_any_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.editing_record.is_some()
            || self
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
            || self.edit_input.read(cx).focus_handle(cx).is_focused(window)
    }

    fn filter_focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter_input.read(cx).focus_handle(cx)
    }

    fn cancel_active_edit(&mut self) {
        self.cancel_record_edit();
    }

    fn clear_selection(&mut self) -> bool {
        self.selected_record.take().is_some()
    }

    fn find_next(&mut self) {
        Self::find_next(self);
    }

    fn find_previous(&mut self) {
        Self::find_previous(self);
    }

    fn sync_localized_placeholders(&self, cx: &mut App) {
        Self::sync_localized_placeholders(self, cx);
    }

    fn status_summary_segment(&self, cx: &App) -> StatusBarSegment {
        let (valid, invalid, total) = self.validation_counts();
        StatusBarSegment {
            id: "structured-summary".into(),
            label: i18n::jsonl_status_summary(cx, valid, total, invalid),
            tooltip: Some(i18n::jsonl_status_tooltip(cx)),
            ..StatusBarSegment::default()
        }
    }

    fn outline_contribution(&self, _doc: &SharedSourceDocument, _cx: &App) -> OutlineContribution {
        let mut entries = Vec::new();
        let mut active_entry_id = None;
        for (idx, rec) in self.records().iter().take(MAX_OUTLINE_ENTRIES).enumerate() {
            let id = SharedString::from(format!("jsonl-{idx}"));
            if self.selected_record == Some(idx) {
                active_entry_id = Some(id.clone());
            }
            entries.push(OutlineEntryContribution {
                id,
                title: SharedString::from(format!(
                    "#{} ({}) {}",
                    rec.line_number,
                    rec.kind.badge(),
                    rec.summary
                )),
                level: 1,
                source_line: rec.line_number.saturating_sub(1),
            });
        }
        OutlineContribution {
            entries,
            active_entry_id,
        }
    }

    fn error_message(&self) -> Option<String> {
        self.error.as_ref().map(|e| e.to_string())
    }
}

/// Cooperative cancellation signal based on an atomic generation token; any new edit or switch back to Source mode immediately invalidates old tasks.
pub(super) struct GenerationCancellation {
    active_generation: Arc<AtomicU64>,
    my_generation: u64,
}

impl GenerationCancellation {
    pub(super) fn new(active_generation: Arc<AtomicU64>, my_generation: u64) -> Self {
        Self {
            active_generation,
            my_generation,
        }
    }

    pub(super) fn is_stale(&self) -> bool {
        self.active_generation.load(Ordering::Acquire) != self.my_generation
    }
}

impl ProjectionCancellation for GenerationCancellation {
    fn is_cancelled(&self) -> bool {
        self.is_stale()
    }
}

/// Parameters of an immutable projection parse task submitted to `cx.background_executor()`.
pub(super) enum BackgroundProjectionJob {
    JsonGraph {
        snapshot: Arc<dyn DocumentSnapshot>,
        focused_roots: JsonFocusedRoots,
        document_epoch: u64,
        subdomain_generation: u64,
    },
    Tabular {
        snapshot: Arc<dyn DocumentSnapshot>,
        delimiter: u8,
        has_headers: bool,
        cancel: SearchCancellation,
    },
    JsonLines {
        snapshot: Arc<dyn DocumentSnapshot>,
        document_epoch: u64,
        subdomain_generation: u64,
    },
}

/// Strongly-typed result returned to the main thread for application after background parsing completes.
pub(super) enum BackgroundProjectionResult {
    JsonGraph {
        subdomain_generation: u64,
        outcome: JsonGraphBuildOutcome,
    },
    Tabular(Result<(DelimitedIndex, u64, bool), String>),
    JsonLines {
        subdomain_generation: u64,
        result: Result<Arc<JsonLinesProjectionSnapshot>, String>,
    },
}

/// Execute projection parsing on a background worker thread with zero main-thread blocking.
pub(super) fn run_background_projection_job(
    job: BackgroundProjectionJob,
    active_generation: Arc<AtomicU64>,
    my_generation: u64,
) -> Option<BackgroundProjectionResult> {
    let cancel = GenerationCancellation::new(active_generation, my_generation);
    if cancel.is_stale() {
        return None;
    }
    match job {
        BackgroundProjectionJob::JsonGraph {
            snapshot,
            focused_roots,
            document_epoch,
            subdomain_generation,
        } => {
            let outcome = build_json_graph_outcome(
                snapshot.as_ref(),
                &focused_roots,
                document_epoch,
                subdomain_generation,
                DEFAULT_JSON_GRAPH_ITEM_LIMIT,
                &cancel,
            );
            (!cancel.is_stale()).then_some(BackgroundProjectionResult::JsonGraph {
                subdomain_generation,
                outcome,
            })
        }
        BackgroundProjectionJob::Tabular {
            snapshot,
            delimiter,
            has_headers,
            cancel: tabular_cancel,
        } => {
            let result = read_bounded_bytes_from_snapshot(snapshot.as_ref(), &tabular_cancel)
                .and_then(|(bytes, truncated)| {
                    if cancel.is_stale() {
                        return Err("cancelled".to_owned());
                    }
                    let (index, bom_offset) = build_delimited_index_cancellable(
                        delimiter,
                        has_headers,
                        bytes,
                        &tabular_cancel,
                    )?;
                    Ok((index, bom_offset, truncated))
                });
            (!cancel.is_stale()).then_some(BackgroundProjectionResult::Tabular(result))
        }
        BackgroundProjectionJob::JsonLines {
            snapshot,
            document_epoch,
            subdomain_generation,
        } => {
            let provider = JsonLinesProjectionProvider::new();
            let request = DerivedProjectionRequest {
                document_epoch,
                revision: snapshot.revision().0,
                generation: subdomain_generation,
                root: None,
                item_limit: DEFAULT_JSON_LINES_ITEM_LIMIT,
            };
            let result = provider
                .build(snapshot.as_ref(), &request, &cancel)
                .map_err(|err| err.to_string())
                .and_then(|raw| {
                    raw.as_any()
                        .downcast_ref::<JsonLinesProjectionSnapshot>()
                        .map(|typed| Arc::new(typed.clone()))
                        .ok_or_else(|| "unexpected JSONL projection snapshot type".to_owned())
                });
            (!cancel.is_stale()).then_some(BackgroundProjectionResult::JsonLines {
                subdomain_generation,
                result,
            })
        }
    }
}
