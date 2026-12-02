// @author kongweiguang

//! Right-click context menu builders, overlay emission, and command handlers for
//! CSV/TSV Tabular and JSONL subdomains inside [`StructuredSurfaceView`].

use gmark_json_graph::JsonGraphItemId;
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, OverlayMenuEntry, OverlayRequest, PaneItemEvent,
};
use gpui::{App, ClipboardItem, Context, Pixels, Point, SharedString, Window};

use crate::i18n;
use crate::json_graph::editing as json_editing;
use crate::tabular::{SortDirection, TabularCellCoord};

use super::{StructuredDomain, StructuredSurfaceView, StructuredViewMode};

const TABULAR_EDIT_PREFIX: &str = "structured:tabular:edit_cell:";
const TABULAR_COPY_PREFIX: &str = "structured:tabular:copy_cell:";
const TABULAR_SORT_ASC_PREFIX: &str = "structured:tabular:sort_asc:";
const TABULAR_SORT_DESC_PREFIX: &str = "structured:tabular:sort_desc:";
const TABULAR_JUMP_PREFIX: &str = "structured:tabular:jump_source:";

const JSONL_EDIT_PREFIX: &str = "structured:jsonl:edit_record:";
const JSONL_COPY_PREFIX: &str = "structured:jsonl:copy_json:";
const JSONL_JUMP_PREFIX: &str = "structured:jsonl:jump_source:";

impl StructuredSurfaceView {
    /// Copies the raw JSON slice for `item_id` to the clipboard (enabled in both `Live` and `Preview`).
    pub fn copy_json_graph_item(
        &mut self,
        item_id: &JsonGraphItemId,
        cx: &mut Context<Self>,
    ) -> bool {
        let range = match &self.domain {
            StructuredDomain::JsonGraph(graph) => graph
                .snapshot
                .as_ref()
                .and_then(|snap| json_editing::resolve_edit_target(snap, item_id))
                .map(|target| target.range),
            _ => None,
        };
        let Some(range) = range else {
            return false;
        };
        let doc = self.source_surface.read(cx).document();
        let Ok(bytes) = doc.read_range(range) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(
            String::from_utf8_lossy(&bytes).into_owned(),
        ));
        self.dismiss_json_context_menu(cx);
        true
    }

    /// Emits a `PaneItemEvent` asynchronously to the host workbench via `window.defer`.
    pub(super) fn emit_pane_event(
        &self,
        event: PaneItemEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(sink) = self.event_sink.clone() {
            window.defer(cx, move |window, cx| {
                sink(event, window, cx);
            });
        }
    }

    /// Builds localized right-click context menu entries for a CSV/TSV cell or column header.
    #[must_use]
    pub fn build_tabular_context_menu_entries(
        &self,
        coord: TabularCellCoord,
        cx: &App,
    ) -> Vec<OverlayMenuEntry> {
        let zh = i18n::is_chinese(cx);
        let has_headers = matches!(
            &self.domain,
            StructuredDomain::Tabular(t) if t.model.has_headers
        );
        let edit_disabled = self.is_read_only_effective(cx) || (coord.record.is_none() && !has_headers);
        let row_token = encode_tabular_row(coord.record);
        let col = coord.column;
        let edit_label = match (zh, coord.record.is_none()) {
            (true, true) => "编辑列名",
            (true, false) => "编辑单元格",
            (false, true) => "Edit Column Header",
            (false, false) => "Edit Cell",
        };
        let copy_label = match (zh, coord.record.is_none()) {
            (true, true) => "复制列名",
            (true, false) => "复制单元格",
            (false, true) => "Copy Column Header",
            (false, false) => "Copy Cell",
        };
        vec![
            OverlayMenuEntry {
                id: "tabular-ctx-edit".into(),
                label: SharedString::from(edit_label),
                shortcut: Some("Enter".into()),
                disabled: edit_disabled,
                danger: false,
                command: Some(DocumentCommand::Custom(format!(
                    "{TABULAR_EDIT_PREFIX}{row_token}:{col}"
                ))),
            },
            OverlayMenuEntry {
                id: "tabular-ctx-copy".into(),
                label: SharedString::from(copy_label),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Custom(format!(
                    "{TABULAR_COPY_PREFIX}{row_token}:{col}"
                ))),
            },
            OverlayMenuEntry {
                id: "tabular-ctx-sort-asc".into(),
                label: SharedString::from(if zh {
                    "按此列升序排序"
                } else {
                    "Sort Column Ascending"
                }),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Custom(format!(
                    "{TABULAR_SORT_ASC_PREFIX}{col}"
                ))),
            },
            OverlayMenuEntry {
                id: "tabular-ctx-sort-desc".into(),
                label: SharedString::from(if zh {
                    "按此列降序排序"
                } else {
                    "Sort Column Descending"
                }),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Custom(format!(
                    "{TABULAR_SORT_DESC_PREFIX}{col}"
                ))),
            },
            OverlayMenuEntry {
                id: "tabular-ctx-jump-source".into(),
                label: SharedString::from(if zh {
                    "跳至对应源码行"
                } else {
                    "Jump to Source Line"
                }),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Custom(format!(
                    "{TABULAR_JUMP_PREFIX}{row_token}"
                ))),
            },
        ]
    }

    /// Selects `coord` and emits `OverlayRequest::OpenContextMenu` for a CSV/TSV cell or header.
    pub fn open_tabular_context_menu(
        &mut self,
        coord: TabularCellCoord,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let StructuredDomain::Tabular(tabular) = &mut self.domain {
            tabular.selected_cell = Some(coord);
        }
        let items = self.build_tabular_context_menu_entries(coord, cx);
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenContextMenu {
                    title: None,
                    anchor_x: f32::from(position.x),
                    anchor_y: f32::from(position.y),
                    items,
                },
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// Builds localized right-click context menu entries for a JSONL record row.
    #[must_use]
    pub fn build_jsonl_context_menu_entries(
        &self,
        record_idx: usize,
        cx: &App,
    ) -> Vec<OverlayMenuEntry> {
        let zh = i18n::is_chinese(cx);
        let read_only = self.is_read_only_effective(cx);
        vec![
            OverlayMenuEntry {
                id: "jsonl-ctx-edit".into(),
                label: SharedString::from(if zh { "编辑记录" } else { "Edit Record" }),
                shortcut: Some("Enter".into()),
                disabled: read_only,
                danger: false,
                command: Some(DocumentCommand::Custom(format!(
                    "{JSONL_EDIT_PREFIX}{record_idx}"
                ))),
            },
            OverlayMenuEntry {
                id: "jsonl-ctx-copy".into(),
                label: SharedString::from(if zh { "复制 JSON" } else { "Copy JSON" }),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Custom(format!(
                    "{JSONL_COPY_PREFIX}{record_idx}"
                ))),
            },
            OverlayMenuEntry {
                id: "jsonl-ctx-jump-source".into(),
                label: SharedString::from(if zh {
                    "跳至对应源码行"
                } else {
                    "Jump to Source Line"
                }),
                shortcut: None,
                disabled: false,
                danger: false,
                command: Some(DocumentCommand::Custom(format!(
                    "{JSONL_JUMP_PREFIX}{record_idx}"
                ))),
            },
        ]
    }

    /// Selects `record_idx` and emits `OverlayRequest::OpenContextMenu` for a JSONL record.
    pub fn open_jsonl_context_menu(
        &mut self,
        record_idx: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let StructuredDomain::JsonLines(jsonl) = &mut self.domain {
            jsonl.selected_record = Some(record_idx);
        }
        let items = self.build_jsonl_context_menu_entries(record_idx, cx);
        self.emit_pane_event(
            PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request: OverlayRequest::OpenContextMenu {
                    title: None,
                    anchor_x: f32::from(position.x),
                    anchor_y: f32::from(position.y),
                    items,
                },
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// Dispatches structured context menu custom commands; returns `None` if unrecognized.
    pub(super) fn try_dispatch_context_menu_command(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<CommandDispatchResult> {
        if let Some(rest) = raw.strip_prefix(TABULAR_EDIT_PREFIX)
            && let Some(coord) = parse_tabular_coord(rest)
        {
            if self.mode.is_read_only_projection() {
                return Some(CommandDispatchResult::Ignored);
            }
            let _ = self.begin_tabular_cell_edit(coord, Some(window), cx);
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(rest) = raw.strip_prefix(TABULAR_COPY_PREFIX)
            && let Some(coord) = parse_tabular_coord(rest)
        {
            if let StructuredDomain::Tabular(tabular) = &self.domain
                && let Some(value) = tabular.model.cell_value(coord)
            {
                cx.write_to_clipboard(ClipboardItem::new_string(value));
            }
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(col_str) = raw.strip_prefix(TABULAR_SORT_ASC_PREFIX)
            && let Ok(col) = col_str.parse::<usize>()
        {
            self.tabular_set_sort(col, SortDirection::Ascending, cx);
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(col_str) = raw.strip_prefix(TABULAR_SORT_DESC_PREFIX)
            && let Ok(col) = col_str.parse::<usize>()
        {
            self.tabular_set_sort(col, SortDirection::Descending, cx);
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(row_str) = raw.strip_prefix(TABULAR_JUMP_PREFIX)
            && let Some(record) = parse_tabular_row(row_str)
        {
            let zero_based_line = self.tabular_source_line_for_record(record, cx);
            self.reveal_source_line_from_structure(zero_based_line, window, cx);
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(idx_str) = raw.strip_prefix(JSONL_EDIT_PREFIX)
            && let Ok(idx) = idx_str.parse::<usize>()
        {
            if self.mode.is_read_only_projection() {
                return Some(CommandDispatchResult::Ignored);
            }
            let _ = self.begin_jsonl_record_edit(idx, Some(window), cx);
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(idx_str) = raw.strip_prefix(JSONL_COPY_PREFIX)
            && let Ok(idx) = idx_str.parse::<usize>()
        {
            if let Some(text) = self.read_jsonl_record_text(idx, cx) {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            return Some(CommandDispatchResult::Handled);
        }
        if let Some(idx_str) = raw.strip_prefix(JSONL_JUMP_PREFIX)
            && let Ok(idx) = idx_str.parse::<usize>()
        {
            let zero_based_line = match &self.domain {
                StructuredDomain::JsonLines(jsonl) => jsonl
                    .records()
                    .get(idx)
                    .map(|rec| rec.line_number.saturating_sub(1)),
                _ => None,
            };
            if let Some(line) = zero_based_line {
                self.reveal_source_line_from_structure(line, window, cx);
            }
            return Some(CommandDispatchResult::Handled);
        }
        None
    }

    pub(super) fn read_jsonl_record_text(&self, idx: usize, cx: &App) -> Option<String> {
        let StructuredDomain::JsonLines(jsonl) = &self.domain else {
            return None;
        };
        let record = jsonl.records().get(idx)?;
        let doc = self.source_surface.read(cx).document();
        match doc.read_range(record.source.range.clone()) {
            Ok(bytes) => Some(String::from_utf8_lossy(&bytes).into_owned()),
            Err(_) => Some(record.summary.as_ref().to_owned()),
        }
    }

    pub(super) fn tabular_source_line_for_record(&self, record: Option<u64>, cx: &App) -> usize {
        let Some(rec) = record else {
            return 0;
        };
        if let StructuredDomain::Tabular(tabular) = &self.domain
            && let Some(index) = &tabular.model.index
            && let Ok(mut rows) = index.read_records(rec, 1)
            && let Some(row) = rows.pop()
        {
            let range = tabular.model.current_record_range(&row.byte_range);
            if let Some(line) = self
                .source_surface
                .read(cx)
                .document()
                .line_for_offset(range.start)
            {
                return line.min(usize::MAX as u64) as usize;
            }
        }
        rec.saturating_add(1).min(usize::MAX as u64) as usize
    }

    fn reveal_source_line_from_structure(
        &mut self,
        zero_based_line: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode == StructuredViewMode::Preview {
            // Preserve read-only Preview boundary: sync underlying source cursor without switching
            // into writable Split mode.
            self.source_surface.update(cx, |source, cx| {
                source.navigate_to_line_and_column(zero_based_line, 0, cx);
            });
            cx.notify();
            return;
        }
        if self.mode == StructuredViewMode::Live {
            self.set_view_mode(StructuredViewMode::Split, cx);
        }
        self.source_surface.update(cx, |source, cx| {
            source.focus_line_at(zero_based_line, 0, window, cx);
        });
        cx.notify();
    }
}

fn encode_tabular_row(record: Option<u64>) -> String {
    match record {
        Some(rec) => rec.to_string(),
        None => "header".to_owned(),
    }
}

fn parse_tabular_row(token: &str) -> Option<Option<u64>> {
    if token == "header" {
        Some(None)
    } else {
        token.parse::<u64>().ok().map(Some)
    }
}

fn parse_tabular_coord(raw: &str) -> Option<TabularCellCoord> {
    let (row_str, col_str) = raw.split_once(':')?;
    let record = parse_tabular_row(row_str)?;
    let column = col_str.parse::<usize>().ok()?;
    Some(TabularCellCoord { record, column })
}
