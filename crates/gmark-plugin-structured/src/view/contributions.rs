// @author kongweiguang

//! Session persistence and shell contributions (status bar, toolbar, outline, accessibility)
//! for [`StructuredSurfaceView`].

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_ui::accessibility::{
    AccessibilityMode, PaneAccessibilityAction, PaneAccessibilitySnapshot,
};
use gmark_workbench::{
    DocumentCommand, OutlineContribution, OutlineEntryContribution, StatusBarContribution,
    StatusBarSegment, ToolbarContribution, ToolbarItemContribution,
};
use gpui::{App, Context, SharedString, Window};

use crate::i18n;

use super::{
    MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, StructuredDomain, StructuredSurfaceView, StructuredViewMode,
};

const MAX_OUTLINE_ENTRIES: usize = 128;

impl StructuredSurfaceView {
    /// Serializes strongly typed `WorkspaceSessionPaneViewState` including `view_mode`, `split_ratio`,
    /// `table_layout`, and source selection/scroll state.
    #[must_use]
    pub fn serialize_view_state(&self, cx: &App) -> WorkspaceSessionPaneViewState {
        let mut state = self.source_surface.read(cx).serialize_view_state(cx);
        state.view_mode = Some(self.mode.as_str().to_owned());
        state.split_ratio = Some(self.split_ratio);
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
            self.split_ratio = ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
        }
        if let Some(layout) = &state.table_layout
            && let StructuredDomain::Tabular(tabular) = &mut self.domain
        {
            tabular.model.restore_layout(layout);
        }
        self.ensure_projection_current(cx);
        cx.notify();
    }

    /// Contributes localized mode, language (`CSV`/`TSV`/`JSONL`/`JSON`), encoding, and summary
    /// metadata to the bottom status bar.
    #[must_use]
    pub fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        let mut status = self.source_surface.read(cx).status_bar_contribution();
        status.mode_label = Some(i18n::status_bar_mode_label(cx, self.mode, &self.domain));
        status.language_label = Some(SharedString::from(i18n::format_language_label(
            self.format_id,
        )));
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

    /// Contributes localized declarative Source / Structure / Split toggle actions to the toolbar.
    #[must_use]
    pub fn toolbar_contribution(&self, cx: &App) -> ToolbarContribution {
        ToolbarContribution {
            items: vec![
                ToolbarItemContribution {
                    id: "structured-mode-source".into(),
                    label: i18n::mode_source(cx),
                    icon: Some("icon/ui/code.svg".into()),
                    command: DocumentCommand::SetViewMode("source".to_owned()),
                    active: self.mode == StructuredViewMode::Source,
                    disabled: false,
                },
                ToolbarItemContribution {
                    id: "structured-mode-structure".into(),
                    label: i18n::domain_structure_label(cx, &self.domain),
                    icon: Some("icon/ui/table.svg".into()),
                    command: DocumentCommand::SetViewMode("structure".to_owned()),
                    active: self.mode == StructuredViewMode::Structure,
                    disabled: false,
                },
                ToolbarItemContribution {
                    id: "structured-mode-split".into(),
                    label: i18n::mode_split(cx),
                    icon: Some("icon/ui/columns.svg".into()),
                    command: DocumentCommand::SetViewMode("split".to_owned()),
                    active: self.mode == StructuredViewMode::Split,
                    disabled: false,
                },
            ],
        }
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
                    entries.push(OutlineEntryContribution {
                        id,
                        title: SharedString::from(header),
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
            StructuredViewMode::Structure => AccessibilityMode::Live,
            StructuredViewMode::Split => AccessibilityMode::Split,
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
        if matches!(action, PaneAccessibilityAction::ActivateFind)
            && self.mode == StructuredViewMode::Structure
        {
            self.focus_filter_input(window, cx);
            return true;
        }
        self.source_surface.update(cx, |source, cx| {
            source.dispatch_accessibility_action(action, window, cx)
        })
    }
}
