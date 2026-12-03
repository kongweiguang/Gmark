// @author kongweiguang

//! Keyboard navigation for JSON Graph, CSV/TSV Tabular, and JSONL subdomains inside
//! [`StructuredSurfaceView`].
//!
//! Guards against stealing keys while an embedded `SourceSurfaceView` or any structured
//! `TextInput` (filter bar, inline cell editor, JSONL line editor, or JSON edit modal) holds focus.

use gpui::{ClipboardItem, Context, Focusable as _, KeyDownEvent, ScrollStrategy, Window};

use crate::json_graph::layout::MIN_ZOOM;
use crate::tabular::TabularCellCoord;

use super::{StructuredDomain, StructuredSurfaceView, StructuredViewMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NavDirection {
    Up,
    Down,
    Left,
    Right,
}

impl StructuredSurfaceView {
    /// Handles structured keyboard navigation (`↑`/`↓`/`←`/`→`, `Enter`, `Escape`, `+`/`-`/`0`)
    /// when this surface (rather than a child `TextInput` or embedded source editor) holds focus.
    pub(super) fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.mode == StructuredViewMode::Source {
            return;
        }
        let key = event.keystroke.key.as_str();
        // Always allow Escape to dismiss an open inline edit or context menu even if focus drifted.
        if key == "escape" && self.try_cancel_active_structured_state(window, cx) {
            cx.stop_propagation();
            return;
        }
        if !self.focus_handle.is_focused(window) {
            return;
        }
        if self.is_any_structured_input_focused(window, cx) {
            return;
        }
        // Allow Ctrl+C / Cmd+C to copy the selected JSON node, table cell, or JSONL record
        // in both Live and read-only Preview modes without requiring context-menu clicks.
        if key.eq_ignore_ascii_case("c")
            && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
            && !event.keystroke.modifiers.alt
        {
            if let Some(selected) = self.structured_selection_snapshot(cx) {
                cx.write_to_clipboard(ClipboardItem::new_string(selected));
                cx.stop_propagation();
            }
            return;
        }

        let handled = match &self.domain {
            StructuredDomain::JsonGraph(_) => self.handle_json_graph_key(key, window, cx),
            StructuredDomain::Tabular(_) => {
                self.handle_tabular_key(key, event.keystroke.modifiers.shift, window, cx)
            }
            StructuredDomain::JsonLines(_) => self.handle_jsonl_key(key, window, cx),
        };
        if handled {
            cx.stop_propagation();
        }
    }

    fn is_any_structured_input_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        match &self.domain {
            StructuredDomain::JsonGraph(graph) => {
                graph.edit_target.is_some()
                    || graph
                        .filter_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                    || graph
                        .edit_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
            }
            StructuredDomain::Tabular(tabular) => {
                tabular.editing_cell.is_some()
                    || tabular
                        .filter_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                    || tabular
                        .cell_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
            }
            StructuredDomain::JsonLines(jsonl) => {
                jsonl.editing_record.is_some()
                    || jsonl
                        .filter_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
                    || jsonl
                        .edit_input
                        .read(cx)
                        .focus_handle(cx)
                        .is_focused(window)
            }
        }
    }

    fn try_cancel_active_structured_state(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match &mut self.domain {
            StructuredDomain::JsonGraph(graph) => {
                if graph.edit_target.is_some() {
                    self.cancel_json_graph_edit(cx);
                    window.focus(&self.focus_handle, cx);
                    return true;
                }
                if graph.context_menu.is_some() {
                    graph.context_menu = None;
                    cx.notify();
                    return true;
                }
                false
            }
            StructuredDomain::Tabular(tabular) => {
                if tabular.editing_cell.is_some() {
                    tabular.cancel_cell_edit();
                    window.focus(&self.focus_handle, cx);
                    cx.notify();
                    return true;
                }
                false
            }
            StructuredDomain::JsonLines(jsonl) => {
                if jsonl.editing_record.is_some() {
                    jsonl.cancel_record_edit();
                    window.focus(&self.focus_handle, cx);
                    cx.notify();
                    return true;
                }
                false
            }
        }
    }

    fn handle_json_graph_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "up" => self.navigate_json_graph(NavDirection::Up, cx),
            "down" => self.navigate_json_graph(NavDirection::Down, cx),
            "left" => self.navigate_json_graph(NavDirection::Left, cx),
            "right" => self.navigate_json_graph(NavDirection::Right, cx),
            "enter" => {
                if self.mode.is_read_only_projection() {
                    return false;
                }
                let selected = match &self.domain {
                    StructuredDomain::JsonGraph(graph) => graph.selected_item.clone(),
                    _ => None,
                };
                if let Some(id) = selected {
                    self.begin_json_graph_edit_for(&id, Some(window), cx);
                    true
                } else {
                    false
                }
            }
            "escape" => {
                if let StructuredDomain::JsonGraph(graph) = &mut self.domain
                    && graph.selected_item.take().is_some()
                {
                    cx.notify();
                    return true;
                }
                false
            }
            "space" | " " => {
                let toggle_id = match &self.domain {
                    StructuredDomain::JsonGraph(graph) => graph
                        .selected_item
                        .as_ref()
                        .and_then(|sel| {
                            graph
                                .nodes()
                                .iter()
                                .find(|node| &node.id == sel && node.child_count > 0)
                        })
                        .map(|node| node.id.as_str().to_owned()),
                    _ => None,
                };
                if let Some(id) = toggle_id {
                    self.toggle_json_graph_collapse(&id, cx);
                    true
                } else {
                    false
                }
            }
            "+" | "=" => {
                self.json_graph_adjust_zoom(0.1, cx);
                true
            }
            "-" => {
                self.json_graph_adjust_zoom(-0.1, cx);
                true
            }
            "0" => {
                self.json_graph_fit(MIN_ZOOM, cx);
                true
            }
            _ => false,
        }
    }

    fn navigate_json_graph(&mut self, dir: NavDirection, cx: &mut Context<Self>) -> bool {
        let StructuredDomain::JsonGraph(graph) = &mut self.domain else {
            return false;
        };
        let Some(layout) = graph.ensure_layout() else {
            return false;
        };
        let Some(snapshot) = graph.snapshot.clone() else {
            return false;
        };
        let nodes = &snapshot.projection().nodes;
        if layout.nodes.is_empty() || nodes.is_empty() {
            return false;
        }

        // Resolve the currently selected node index (falling back to the parent node of a field).
        let current_node_idx = graph.selected_item.as_ref().and_then(|sel| {
            nodes
                .iter()
                .position(|n| n.id == *sel || n.fields.iter().any(|f| f.id == *sel))
        });
        let Some(cur_idx) = current_node_idx else {
            let first = layout.nodes[0].index;
            graph.selected_item = Some(nodes[first].id.clone());
            graph.reveal_node(first);
            cx.notify();
            return true;
        };
        let cur_pos = layout.nodes.iter().find(|n| n.index == cur_idx);
        let next_idx = match dir {
            NavDirection::Left => layout
                .edges
                .iter()
                .find(|edge| edge.to_index == cur_idx)
                .map(|edge| edge.from_index)
                .or_else(|| {
                    cur_pos.and_then(|cur| {
                        layout
                            .nodes
                            .iter()
                            .filter(|n| n.x + 1.0 < cur.x)
                            .min_by(|a, b| {
                                let da = (cur.x - a.x).hypot(cur.y - a.y);
                                let db = (cur.x - b.x).hypot(cur.y - b.y);
                                da.total_cmp(&db)
                            })
                            .map(|n| n.index)
                    })
                }),
            NavDirection::Right => layout
                .edges
                .iter()
                .find(|edge| edge.from_index == cur_idx)
                .map(|edge| edge.to_index)
                .or_else(|| {
                    cur_pos.and_then(|cur| {
                        layout
                            .nodes
                            .iter()
                            .filter(|n| n.x > cur.x + 1.0)
                            .min_by(|a, b| {
                                let da = (a.x - cur.x).hypot(a.y - cur.y);
                                let db = (b.x - cur.x).hypot(b.y - cur.y);
                                da.total_cmp(&db)
                            })
                            .map(|n| n.index)
                    })
                }),
            NavDirection::Down => cur_pos
                .and_then(|cur| {
                    layout
                        .nodes
                        .iter()
                        .filter(|n| (n.x - cur.x).abs() < 40.0 && n.y > cur.y + 1.0)
                        .min_by(|a, b| a.y.total_cmp(&b.y))
                        .map(|n| n.index)
                })
                .or_else(|| {
                    let pos_in_layout = layout.nodes.iter().position(|n| n.index == cur_idx)?;
                    layout
                        .nodes
                        .get((pos_in_layout + 1) % layout.nodes.len())
                        .map(|n| n.index)
                }),
            NavDirection::Up => cur_pos
                .and_then(|cur| {
                    layout
                        .nodes
                        .iter()
                        .filter(|n| (n.x - cur.x).abs() < 40.0 && n.y + 1.0 < cur.y)
                        .max_by(|a, b| a.y.total_cmp(&b.y))
                        .map(|n| n.index)
                })
                .or_else(|| {
                    let pos_in_layout = layout.nodes.iter().position(|n| n.index == cur_idx)?;
                    let prev = if pos_in_layout == 0 {
                        layout.nodes.len().saturating_sub(1)
                    } else {
                        pos_in_layout - 1
                    };
                    layout.nodes.get(prev).map(|n| n.index)
                }),
        };

        if let Some(target_idx) = next_idx
            && let Some(target_node) = nodes.get(target_idx)
        {
            graph.selected_item = Some(target_node.id.clone());
            graph.reveal_node(target_idx);
            cx.notify();
            return true;
        }
        false
    }

    fn handle_tabular_key(
        &mut self,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "up" | "down" | "left" | "right" => {
                let dir = match key {
                    "up" => NavDirection::Up,
                    "down" => NavDirection::Down,
                    "left" => NavDirection::Left,
                    _ => NavDirection::Right,
                };
                self.navigate_tabular(dir, cx)
            }
            "tab" => self.step_tabular_selection(!shift, cx),
            "enter" => {
                if self.mode.is_read_only_projection() {
                    return false;
                }
                let selected = match &self.domain {
                    StructuredDomain::Tabular(tabular) => tabular.selected_cell,
                    _ => None,
                };
                if let Some(coord) = selected {
                    let _ = self.begin_tabular_cell_edit(coord, Some(window), cx);
                    true
                } else {
                    false
                }
            }
            "escape" => {
                if let StructuredDomain::Tabular(tabular) = &mut self.domain
                    && tabular.selected_cell.take().is_some()
                {
                    cx.notify();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn navigate_tabular(&mut self, dir: NavDirection, cx: &mut Context<Self>) -> bool {
        let StructuredDomain::Tabular(tabular) = &mut self.domain else {
            return false;
        };
        let total_cols = tabular.model.column_count();
        let visible_rows = tabular.model.visible_row_count();
        if total_cols == 0 || visible_rows == 0 {
            return false;
        }

        let current = tabular.selected_cell.unwrap_or(TabularCellCoord {
            record: tabular.model.record_at_display_row(0),
            column: 0,
        });
        let cur_display_row = current
            .record
            .and_then(|rec| tabular.model.display_row_for_record(rec));

        let (next_display_row, next_col) = match dir {
            NavDirection::Up => (
                cur_display_row.unwrap_or(0).saturating_sub(1),
                current.column,
            ),
            NavDirection::Down => {
                let next_row = match cur_display_row {
                    Some(row) => row.saturating_add(1).min(visible_rows.saturating_sub(1)),
                    None => 0,
                };
                (next_row, current.column)
            }
            NavDirection::Left => (
                cur_display_row.unwrap_or(0),
                current.column.saturating_sub(1),
            ),
            NavDirection::Right => (
                cur_display_row.unwrap_or(0),
                current
                    .column
                    .saturating_add(1)
                    .min(total_cols.saturating_sub(1)),
            ),
        };

        let next_record = tabular.model.record_at_display_row(next_display_row);
        tabular.selected_cell = Some(TabularCellCoord {
            record: next_record,
            column: next_col,
        });
        tabular.model.ensure_column_visible(next_col);
        tabular
            .scroll_handle
            .scroll_to_item(next_display_row, ScrollStrategy::Nearest);
        cx.notify();
        true
    }

    fn step_tabular_selection(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let StructuredDomain::Tabular(tabular) = &mut self.domain else {
            return false;
        };
        let current = tabular.selected_cell.unwrap_or(TabularCellCoord {
            record: tabular.model.record_at_display_row(0),
            column: 0,
        });
        let Some(next) = tabular.adjacent_cell(current, forward) else {
            return false;
        };
        tabular.reveal_cell(next);
        cx.notify();
        true
    }

    fn handle_jsonl_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match key {
            "up" | "down" => {
                let StructuredDomain::JsonLines(jsonl) = &mut self.domain else {
                    return false;
                };
                let visible = jsonl.visible_count();
                if visible == 0 {
                    return false;
                }
                let cur_display = jsonl
                    .selected_record
                    .and_then(|rec| jsonl.display_row_for_record(rec));
                let next_display = match (key, cur_display) {
                    ("up", Some(row)) => row.saturating_sub(1),
                    ("up", None) => 0,
                    ("down", Some(row)) => row.saturating_add(1).min(visible.saturating_sub(1)),
                    ("down", None) => 0,
                    _ => return false,
                };
                if let Some(rec_idx) = jsonl.record_index_at_display(next_display) {
                    jsonl.selected_record = Some(rec_idx);
                    jsonl
                        .scroll_handle
                        .scroll_to_item(next_display, ScrollStrategy::Nearest);
                    cx.notify();
                    return true;
                }
                false
            }
            "enter" => {
                if self.mode.is_read_only_projection() {
                    return false;
                }
                let selected = match &self.domain {
                    StructuredDomain::JsonLines(jsonl) => jsonl.selected_record,
                    _ => None,
                };
                if let Some(idx) = selected {
                    let _ = self.begin_jsonl_record_edit(idx, Some(window), cx);
                    true
                } else {
                    false
                }
            }
            "escape" => {
                if let StructuredDomain::JsonLines(jsonl) = &mut self.domain
                    && jsonl.selected_record.take().is_some()
                {
                    cx.notify();
                    return true;
                }
                false
            }
            _ => false,
        }
    }
}
