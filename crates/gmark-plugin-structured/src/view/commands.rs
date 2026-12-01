// @author kongweiguang

//! Command dispatch, detach guards, session persistence, outline/status-bar/toolbar/a11y
//! contributions for [`StructuredSurfaceView`].

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::DocumentCapabilities;
use gmark_ui::accessibility::{
    AccessibilityMode, PaneAccessibilityAction, PaneAccessibilitySnapshot,
};
use gmark_workbench::{
    CommandDispatchResult, DetachGuard, DocumentCommand, OutlineContribution,
    OutlineEntryContribution, StatusBarContribution, StatusBarSegment, ToolbarContribution,
    ToolbarItemContribution,
};
use gpui::{App, Context, Focusable as _, SharedString, Window};

use super::{
    MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, StructuredDomain, StructuredSurfaceView, StructuredViewMode,
};

const MAX_OUTLINE_ENTRIES: usize = 128;

impl StructuredSurfaceView {
    /// Strict detach guard checking embedded `SourceSurfaceView` (`saving || reloading || ime`)
    /// plus all structured `TextInput` entities (filter, JSON value edit, table cell edit, JSONL edit).
    #[must_use]
    pub fn can_detach(&self, cx: &App) -> DetachGuard {
        let source_guard = self.source_surface.read(cx).can_detach(cx);
        if !source_guard.is_allowed() {
            return source_guard;
        }
        if self.domain.has_active_ime_composition(cx) {
            return DetachGuard::ActiveIme;
        }
        DetachGuard::Allowed
    }

    /// Computes live capabilities combining structured capabilities with read-only/encoding gates.
    #[must_use]
    pub fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        let mut caps = DocumentCapabilities::structured();
        let src_caps = self.source_surface.read(cx).capabilities();
        caps.supports_folding = src_caps.supports_folding;
        caps.supports_formatting = src_caps.supports_formatting;
        if src_caps.read_only_forced || !src_caps.editable {
            caps.editable = false;
            caps.replaceable = false;
            caps.read_only_forced = true;
        }
        caps
    }

    /// Routes semantic `DocumentCommand` values delivered by `Workbench`.
    pub fn dispatch_document_command(
        &mut self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CommandDispatchResult {
        match cmd {
            DocumentCommand::ToggleViewMode => {
                self.set_view_mode(self.mode.next_cycle(), cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::SetViewMode(ref mode_str) => {
                if let Some(target) = StructuredViewMode::from_mode_str(mode_str) {
                    self.set_view_mode(target, cx);
                    CommandDispatchResult::Handled
                } else {
                    CommandDispatchResult::Unsupported(format!(
                        "structured plugin does not support view mode '{mode_str}'"
                    ))
                }
            }
            DocumentCommand::ShowStructureView => {
                self.set_view_mode(StructuredViewMode::Structure, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FocusStructuredFilter => {
                if self.mode == StructuredViewMode::Source {
                    self.set_view_mode(StructuredViewMode::Structure, cx);
                }
                self.focus_filter_input(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::Find if self.mode == StructuredViewMode::Structure => {
                self.focus_filter_input(window, cx);
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindNext if self.mode == StructuredViewMode::Structure => {
                match &mut self.domain {
                    StructuredDomain::JsonGraph(g) => g.find_next(),
                    StructuredDomain::Tabular(t) => t.find_next(),
                    StructuredDomain::JsonLines(j) => j.find_next(),
                }
                cx.notify();
                CommandDispatchResult::Handled
            }
            DocumentCommand::FindPrevious if self.mode == StructuredViewMode::Structure => {
                match &mut self.domain {
                    StructuredDomain::JsonGraph(g) => g.find_previous(),
                    StructuredDomain::Tabular(t) => t.find_previous(),
                    StructuredDomain::JsonLines(j) => j.find_previous(),
                }
                cx.notify();
                CommandDispatchResult::Handled
            }
            DocumentCommand::Undo | DocumentCommand::Redo => {
                let res = self.source_surface.update(cx, |source, cx| {
                    source.dispatch_document_command(cmd, window, cx)
                });
                self.rebuild_projection(cx);
                cx.notify();
                res
            }
            other => {
                let res = self.source_surface.update(cx, |source, cx| {
                    source.dispatch_document_command(other, window, cx)
                });
                self.ensure_projection_current(cx);
                res
            }
        }
    }

    /// Focuses the active subdomain's filter `TextInput`.
    pub fn focus_filter_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match &self.domain {
            StructuredDomain::JsonGraph(g) => g.filter_input.read(cx).focus_handle(cx),
            StructuredDomain::Tabular(t) => t.filter_input.read(cx).focus_handle(cx),
            StructuredDomain::JsonLines(j) => j.filter_input.read(cx).focus_handle(cx),
        };
        window.focus(&handle, cx);
        cx.notify();
    }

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

    /// Contributes mode, encoding, read-only status, and structured summary to the status bar.
    #[must_use]
    pub fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        let mut status = self.source_surface.read(cx).status_bar_contribution();
        let mode_label = match self.mode {
            StructuredViewMode::Source => "Source".to_owned(),
            StructuredViewMode::Structure => self.domain.structure_label().to_owned(),
            StructuredViewMode::Split => format!("Split · {}", self.domain.structure_label()),
        };
        status.mode_label = Some(SharedString::from(mode_label));
        let summary_segment = match &self.domain {
            StructuredDomain::JsonGraph(graph) => StatusBarSegment {
                id: "structured-summary".into(),
                label: SharedString::from(format!("{} nodes", graph.nodes().len())),
                tooltip: Some("JSON Graph projected nodes".into()),
            },
            StructuredDomain::Tabular(tabular) => StatusBarSegment {
                id: "structured-summary".into(),
                label: SharedString::from(format!(
                    "{}×{}",
                    tabular.model.total_record_count(),
                    tabular.model.column_count()
                )),
                tooltip: Some("Rows × Columns".into()),
            },
            StructuredDomain::JsonLines(jsonl) => {
                let (valid, invalid, total) = jsonl.validation_counts();
                StatusBarSegment {
                    id: "structured-summary".into(),
                    label: SharedString::from(format!("{valid}/{total} ok ({invalid} err)")),
                    tooltip: Some("JSONL streaming validation summary".into()),
                }
            }
        };
        status.custom_segments.push(summary_segment);
        status
    }

    /// Contributes declarative Source / Structure / Split toggle actions to the workbench toolbar.
    #[must_use]
    pub fn toolbar_contribution(&self) -> ToolbarContribution {
        ToolbarContribution {
            items: vec![
                ToolbarItemContribution {
                    id: "structured-mode-source".into(),
                    label: "Source".into(),
                    icon: Some("icon/ui/code.svg".into()),
                    command: DocumentCommand::SetViewMode("source".to_owned()),
                    active: self.mode == StructuredViewMode::Source,
                    disabled: false,
                },
                ToolbarItemContribution {
                    id: "structured-mode-structure".into(),
                    label: SharedString::from(self.domain.structure_label()),
                    icon: Some("icon/ui/table.svg".into()),
                    command: DocumentCommand::SetViewMode("structure".to_owned()),
                    active: self.mode == StructuredViewMode::Structure,
                    disabled: false,
                },
                ToolbarItemContribution {
                    id: "structured-mode-split".into(),
                    label: "Split".into(),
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
