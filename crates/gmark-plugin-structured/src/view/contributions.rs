// @author kongweiguang

//! Session persistence and shell contributions (modes, status bar, outline, accessibility)
//! for [`StructuredSurfaceView`].

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentMode, DocumentModeOption};
use gmark_plugin_sdk::{
    OutlineContribution, OutlineEntryContribution, StatusBarContribution, StatusBarSegment,
};
use gmark_ui::accessibility::{
    AccessibilityMode, PaneAccessibilityAction, PaneAccessibilitySnapshot,
};
use gpui::{App, Context, SharedString, Window};

use crate::i18n;
use crate::json_graph::editing as json_editing;

use super::{StructuredDomain, StructuredSurfaceView, StructuredViewMode};

const MAX_OUTLINE_ENTRIES: usize = 128;

impl StructuredSurfaceView {
    /// Returns the 4 canonical localized mode options (`Live`, `Source`, `Split`, `Preview`).
    #[must_use]
    pub fn available_modes(&self, cx: &App) -> Vec<DocumentModeOption> {
        vec![
            DocumentModeOption::new(DocumentMode::Live, i18n::mode_live(cx).to_string()),
            DocumentModeOption::new(DocumentMode::Source, i18n::mode_source(cx).to_string()),
            DocumentModeOption::new(DocumentMode::Split, i18n::mode_split(cx).to_string()),
            DocumentModeOption::new(DocumentMode::Preview, i18n::mode_preview(cx).to_string()),
        ]
    }

    /// Returns the currently selected text snapshot for `ExportSelection`.
    ///
    /// - `Source` mode: delegates to the embedded `SourceSurfaceView` selection;
    /// - `Split` mode: prefers an active source selection, falling back to the structured selection;
    /// - `Live` / `Preview` modes: returns selected Tabular cell text, selected JSONL record line,
    ///   or selected JSON Graph node/field JSON slice.
    #[must_use]
    pub fn selected_text_snapshot(&self, cx: &App) -> Option<String> {
        let source_selection = self.source_surface.read(cx).selected_text_snapshot(cx);
        match self.mode {
            StructuredViewMode::Source => source_selection,
            StructuredViewMode::Split => {
                source_selection.or_else(|| self.structured_selection_snapshot(cx))
            }
            StructuredViewMode::Live | StructuredViewMode::Preview => {
                self.structured_selection_snapshot(cx)
            }
        }
    }

    pub(crate) fn structured_selection_snapshot(&self, cx: &App) -> Option<String> {
        match &self.domain {
            StructuredDomain::Tabular(tabular) => {
                let coord = tabular.selected_cell?;
                let value = tabular.model.cell_value(coord)?;
                (!value.is_empty()).then_some(value)
            }
            StructuredDomain::JsonLines(jsonl) => {
                let idx = jsonl.selected_record?;
                self.read_jsonl_record_text(idx, cx)
            }
            StructuredDomain::JsonGraph(graph) => {
                let item_id = graph.selected_item.as_ref()?;
                let snap = graph.snapshot.as_ref()?;
                let target = json_editing::resolve_edit_target(snap, item_id)?;
                let doc = self.source_surface.read(cx).document();
                let bytes = doc.read_range(target.range).ok()?;
                Some(String::from_utf8_lossy(&bytes).into_owned())
            }
        }
    }

    /// Serializes strongly typed `WorkspaceSessionPaneViewState` including `view_mode`, `split_ratio`,
    /// `table_layout`, and source selection/scroll state.
    #[must_use]
    pub fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        let mut state = self.source_surface.read(cx).serialize_view_state(cx);
        state.view_mode = Some(self.mode.as_str().to_owned());
        state.split_ratio = Some(self.split_state.ratio());
        if let StructuredDomain::Tabular(tabular) = &self.domain {
            state.table_layout = Some(tabular.model.serialize_layout());
        }
        state
    }

    /// Restores mode, split ratio, table layout, and source cursor/scroll from session state.
    pub fn restore_view_state(
        &mut self,
        state: &WorkspaceSessionPaneViewState,
        cx: &mut Context<Self>,
    ) {
        self.source_surface.update(cx, |source, cx| {
            source.restore_view_state(state, cx);
        });
        if let Some(mode_str) = &state.view_mode
            && let Some(mode) = StructuredViewMode::from_mode_str(mode_str)
        {
            self.mode = mode;
        }
        if let Some(ratio) = state.split_ratio {
            let _ = self.split_state.set_ratio(ratio);
        }
        let mut needs_rebuild = false;
        if let Some(layout) = &state.table_layout
            && let StructuredDomain::Tabular(tabular) = &mut self.domain
        {
            let prev_headers = tabular.model.has_headers;
            tabular.model.restore_layout(layout);
            needs_rebuild = prev_headers != tabular.model.has_headers;
        }
        if needs_rebuild {
            self.rebuild_projection(cx);
        } else {
            self.ensure_projection_current(cx);
        }
        cx.notify();
    }

    /// Contributes localized mode, language (`CSV`/`TSV`/`JSONL`/`JSON`), encoding, read-only status,
    /// and summary metadata to the bottom status bar.
    #[must_use]
    pub fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        let mut status = self.source_surface.read(cx).status_bar_contribution();
        status.mode_label = Some(i18n::status_bar_mode_label(cx, self.mode, &self.domain));
        status.language_label = Some(SharedString::from(i18n::format_language_label(
            &self.format_id,
        )));
        status.read_only = status.read_only || self.mode.is_read_only_projection();
        // 结构化文档格式固定，绝不允许在任何模式下从底栏弹出源码语言选择器。
        status.can_pick_language = false;
        // 非 Source / Split 的纯投影模式隐藏软换行与只读切换等源码专属控件，避免误暴露无效入口。
        if !matches!(
            self.mode,
            StructuredViewMode::Source | StructuredViewMode::Split
        ) {
            status.soft_wrap = None;
            status.can_toggle_soft_wrap = false;
            status.can_toggle_read_only = false;
        }
        let summary_segment = match &self.domain {
            StructuredDomain::JsonGraph(graph) => StatusBarSegment {
                id: "structured-summary".into(),
                label: i18n::json_graph_nodes_count(cx, graph.nodes().len()),
                tooltip: Some(i18n::json_graph_nodes_tooltip(cx)),
            },
            StructuredDomain::Tabular(tabular) => StatusBarSegment {
                id: "structured-summary".into(),
                label: SharedString::from(format!(
                    "{}×{}",
                    tabular.model.total_record_count(),
                    tabular.model.column_count()
                )),
                tooltip: Some(i18n::tabular_rows_cols_tooltip(cx)),
            },
            StructuredDomain::JsonLines(jsonl) => {
                let (valid, invalid, total) = jsonl.validation_counts();
                StatusBarSegment {
                    id: "structured-summary".into(),
                    label: i18n::jsonl_status_summary(cx, valid, total, invalid),
                    tooltip: Some(i18n::jsonl_status_tooltip(cx)),
                }
            }
        };
        status.custom_segments.push(summary_segment);
        status
    }

    /// Contributes structured outline entries (JSON top-level nodes, CSV headers, or JSONL records).
    #[must_use]
    pub fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        let doc = self.source_surface.read(cx).document();
        let mut entries = Vec::new();
        let mut active_entry_id = None;
        match &self.domain {
            StructuredDomain::JsonGraph(graph) => {
                for node in graph.nodes().iter().take(MAX_OUTLINE_ENTRIES) {
                    let source_line = doc
                        .line_for_offset(node.source.range.start)
                        .unwrap_or(0)
                        .min(usize::MAX as u64) as usize;
                    let level = (node.json_path.matches('/').count() as u8).clamp(1, 6);
                    let id = SharedString::from(node.id.as_str().to_owned());
                    if graph.selected_item.as_ref() == Some(&node.id) {
                        active_entry_id = Some(id.clone());
                    }
                    entries.push(OutlineEntryContribution {
                        id,
                        title: SharedString::from(node.label.as_ref().to_owned()),
                        level,
                        source_line,
                    });
                }
            }
            StructuredDomain::Tabular(tabular) => {
                let has_headers = tabular.model.has_headers;
                for (col, header) in tabular
                    .model
                    .headers()
                    .into_iter()
                    .take(MAX_OUTLINE_ENTRIES)
                    .enumerate()
                {
                    let id = SharedString::from(format!("col-{col}"));
                    if tabular.selected_cell.is_some_and(|c| c.column == col) {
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
            }
            StructuredDomain::JsonLines(jsonl) => {
                for (idx, rec) in jsonl.records().iter().take(MAX_OUTLINE_ENTRIES).enumerate() {
                    let id = SharedString::from(format!("jsonl-{idx}"));
                    if jsonl.selected_record == Some(idx) {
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
            }
        }
        OutlineContribution {
            entries,
            active_entry_id,
        }
    }

    /// Builds a bounded accessibility snapshot reflecting the active structured mode.
    #[must_use]
    pub fn accessibility_snapshot(&self, cx: &App) -> PaneAccessibilitySnapshot {
        let mut snapshot = self.source_surface.read(cx).accessibility_snapshot(cx);
        snapshot.mode = match self.mode {
            StructuredViewMode::Source => AccessibilityMode::Source,
            StructuredViewMode::Live => AccessibilityMode::Live,
            StructuredViewMode::Split => AccessibilityMode::Split,
            StructuredViewMode::Preview => AccessibilityMode::Preview,
        };
        match &self.domain {
            StructuredDomain::JsonGraph(g) if g.parse_error.is_some() => {
                snapshot.error = g.parse_error.as_ref().map(|e| e.to_string());
            }
            StructuredDomain::Tabular(t) if t.error.is_some() => {
                snapshot.error = t.error.as_ref().map(|e| e.to_string());
            }
            StructuredDomain::JsonLines(j) if j.error.is_some() => {
                snapshot.error = j.error.as_ref().map(|e| e.to_string());
            }
            _ => {}
        }
        snapshot.bounded()
    }

    /// Routes accessibility actions to either the structured filter or embedded source surface.
    pub fn dispatch_accessibility_action(
        &mut self,
        action: PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if matches!(action, PaneAccessibilityAction::ActivateFind) && self.mode.is_full_structured()
        {
            self.focus_filter_input(window, cx);
            return true;
        }
        self.source_surface.update(cx, |source, cx| {
            source.dispatch_accessibility_action(action, window, cx)
        })
    }
}
