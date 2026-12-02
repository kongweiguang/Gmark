// @author kongweiguang

//! Collapsible Structured Inspector side strip toggled by `DocumentCommand::ShowStructuredInspector`.
//!
//! Displays localized metadata and quick actions for the active JSON Graph item, CSV/TSV cell,
//! or JSONL record using semantic `WorkbenchThemeTokens` with explicit `.text_color(...)` on SVGs.

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::theme::{SurfaceKind, ThemeColors};
use gpui::{AnyElement, App, Context, FontWeight, SharedString, Styled, div, prelude::*, px, svg};

use crate::i18n;
use crate::tabular::TabularCellCoord;

use super::{StructuredDomain, StructuredSurfaceView, StructuredViewMode};

const CLOSE_ICON: &str = "icon/ui/close.svg";
const INSPECTOR_WIDTH: f32 = 264.0;

impl StructuredSurfaceView {
    /// Renders the right-hand structured inspector strip when `self.inspector_open` is `true`.
    pub(super) fn render_inspector_panel(
        &self,
        colors: &ThemeColors,
        prefs: ResolvedVisualPreferences,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.inspector_open {
            return None;
        }
        let wb = &colors.workbench;
        let mat = wb.material(SurfaceKind::Navigation, prefs);

        let body = match &self.domain {
            StructuredDomain::JsonGraph(_) => self.render_json_graph_inspector(colors, cx),
            StructuredDomain::Tabular(_) => self.render_tabular_inspector(colors, cx),
            StructuredDomain::JsonLines(_) => self.render_json_lines_inspector(colors, cx),
        };

        Some(
            div()
                .id("structured-inspector-panel")
                .debug_selector(|| "structured-inspector-panel".to_owned())
                .w(px(INSPECTOR_WIDTH))
                .h_full()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .bg(mat.background)
                .border_l_1()
                .border_color(mat.border)
                .child(
                    div()
                        .h(px(34.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(mat.border)
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(wb.text_primary)
                                .child(i18n::inspector_title(cx)),
                        )
                        .child(
                            div()
                                .id("structured-inspector-close")
                                .size(px(22.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(wb.control_hover))
                                .child(
                                    svg()
                                        .path(CLOSE_ICON)
                                        .size(px(13.0))
                                        .text_color(wb.icon),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_inspector_open(false, cx);
                                })),
                        ),
                )
                .child(
                    div()
                        .id("structured-inspector-body")
                        .flex_1()
                        .min_h(px(0.0))
                        .p(px(10.0))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(body),
                )
                .into_any_element(),
        )
    }

    fn render_json_graph_inspector(
        &self,
        colors: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let wb = &colors.workbench;
        let Some(graph) = self.json_graph_state() else {
            return empty_inspector_hint(colors, cx);
        };
        let nodes = graph.nodes();
        if nodes.is_empty() {
            return empty_inspector_hint(colors, cx);
        }
        let selected = graph.selected_item.as_ref();
        // Match either a node or one of its scalar fields; default to root node.
        let mut detail_rows: Vec<(SharedString, SharedString)> = Vec::new();
        let mut source_offset: Option<u64> = None;
        let mut edit_id = None;

        if let Some(sel_id) = selected {
            if let Some(node) = nodes.iter().find(|n| &n.id == sel_id) {
                detail_rows.push((
                    i18n::inspector_field_label(cx, "path").into(),
                    SharedString::from(node.json_path.as_ref().to_owned()),
                ));
                detail_rows.push((
                    i18n::inspector_field_label(cx, "type").into(),
                    i18n::json_value_kind_label(cx, node.kind),
                ));
                detail_rows.push((
                    i18n::inspector_field_label(cx, "children").into(),
                    SharedString::from(format!(
                        "{}",
                        node.fields.len().saturating_add(node.child_count)
                    )),
                ));
                source_offset = Some(node.source.range.start);
                edit_id = Some(node.id.clone());
            } else if let Some((node, field)) = nodes
                .iter()
                .find_map(|n| n.fields.iter().find(|f| &f.id == sel_id).map(|f| (n, f)))
            {
                detail_rows.push((
                    i18n::inspector_field_label(cx, "path").into(),
                    SharedString::from(format!("{}/{}", node.json_path, field.label)),
                ));
                detail_rows.push((
                    i18n::inspector_field_label(cx, "type").into(),
                    i18n::json_value_kind_label(cx, field.kind),
                ));
                detail_rows.push((
                    i18n::inspector_field_label(cx, "value").into(),
                    SharedString::from(field.display_value.as_ref().to_owned()),
                ));
                source_offset = Some(field.source.range.start);
                edit_id = Some(field.id.clone());
            }
        }
        if detail_rows.is_empty()
            && let Some(root) = nodes.first()
        {
            detail_rows.push((
                i18n::inspector_field_label(cx, "path").into(),
                SharedString::from(root.json_path.as_ref().to_owned()),
            ));
            detail_rows.push((
                i18n::inspector_field_label(cx, "type").into(),
                i18n::json_value_kind_label(cx, root.kind),
            ));
            detail_rows.push((
                i18n::inspector_field_label(cx, "children").into(),
                SharedString::from(format!(
                    "{}",
                    root.fields.len().saturating_add(root.child_count)
                )),
            ));
            source_offset = Some(root.source.range.start);
            edit_id = Some(root.id.clone());
        }

        let mut container = div().flex().flex_col().gap(px(8.0));
        for (label, value) in detail_rows {
            container = container.child(inspector_kv_row(label, value, colors));
        }

        let mut actions = div().flex().items_center().gap(px(6.0)).pt(px(4.0));
        if let Some(offset) = source_offset {
            actions = actions.child(
                div()
                    .id("inspector-json-locate")
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(wb.control_surface)
                    .hover(|s| s.bg(wb.control_hover))
                    .text_size(px(11.0))
                    .text_color(wb.text_primary)
                    .child(i18n::inspector_locate_source(cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.mode == StructuredViewMode::Live {
                            this.set_view_mode(StructuredViewMode::Split, cx);
                        }
                        this.source_surface.update(cx, |src, cx| {
                            src.navigate_to_byte_offset(offset, cx);
                        });
                    })),
            );
        }
        if !self.is_read_only_effective(cx)
            && let Some(target_id) = edit_id
        {
            actions = actions.child(
                div()
                    .id("inspector-json-edit")
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(wb.accent)
                    .hover(|s| s.bg(wb.accent_hover))
                    .text_size(px(11.0))
                    .text_color(wb.text_inverse)
                    .child(i18n::json_graph_menu_edit(cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.begin_json_graph_edit_for(&target_id, Some(window), cx);
                    })),
            );
        }
        container.child(actions).into_any_element()
    }

    fn render_tabular_inspector(
        &self,
        colors: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(tabular) = self.tabular_state() else {
            return empty_inspector_hint(colors, cx);
        };
        let col_count = tabular.model.column_count();
        let row_count = tabular.model.total_record_count();
        if col_count == 0 || (row_count == 0 && !tabular.model.has_headers) {
            return empty_inspector_hint(colors, cx);
        }
        let default_record = if row_count > 0 { Some(0) } else { None };
        let coord = tabular
            .selected_cell
            .filter(|c| {
                c.column < col_count
                    && match c.record {
                        None => tabular.model.has_headers,
                        Some(r) => r < row_count,
                    }
            })
            .unwrap_or(TabularCellCoord {
                record: default_record,
                column: 0,
            });
        let headers = tabular.model.headers();
        let col_name = if !tabular.model.has_headers {
            i18n::tabular_column_fallback(cx, coord.column + 1)
        } else {
            headers
                .get(coord.column)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| i18n::tabular_column_fallback(cx, coord.column + 1))
        };
        let row_label = coord
            .record
            .map_or_else(|| "#".to_owned(), |r| (r + 1).to_string());
        let value = tabular.model.cell_value(coord).unwrap_or_default();
        let line_zero_based = self.tabular_source_line_for_record(coord.record, cx);
        let wb = &colors.workbench;

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(inspector_kv_row(
                i18n::inspector_field_label(cx, "column").into(),
                SharedString::from(format!("{} (#{})", col_name, coord.column + 1)),
                colors,
            ))
            .child(inspector_kv_row(
                i18n::inspector_field_label(cx, "row").into(),
                SharedString::from(row_label),
                colors,
            ))
            .child(inspector_kv_row(
                i18n::inspector_field_label(cx, "value").into(),
                SharedString::from(value),
                colors,
            ))
            .child(
                div()
                    .id("inspector-tabular-locate")
                    .mt(px(4.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(wb.control_surface)
                    .hover(|s| s.bg(wb.control_hover))
                    .text_size(px(11.0))
                    .text_color(wb.text_primary)
                    .child(i18n::inspector_locate_source(cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.mode == StructuredViewMode::Live {
                            this.set_view_mode(StructuredViewMode::Split, cx);
                        }
                        this.source_surface.update(cx, |src, cx| {
                            src.navigate_to_line_and_column(line_zero_based, 0, cx);
                        });
                    })),
            )
            .into_any_element()
    }

    fn render_json_lines_inspector(
        &self,
        colors: &ThemeColors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(jsonl) = self.json_lines_state() else {
            return empty_inspector_hint(colors, cx);
        };
        let idx = jsonl.selected_record.unwrap_or(0);
        let Some(rec) = jsonl.records().get(idx) else {
            return empty_inspector_hint(colors, cx);
        };
        let status_text = match &rec.validation_error {
            Some(err) => SharedString::from(format!(
                "{}: {err}",
                i18n::inspector_field_label(cx, "invalid")
            )),
            None => SharedString::from(i18n::inspector_field_label(cx, "valid")),
        };
        let keys_text = if rec.top_keys.is_empty() {
            SharedString::from("-")
        } else {
            SharedString::from(rec.top_keys.join(", "))
        };
        let line_zero_based = rec.line_number.saturating_sub(1);
        let wb = &colors.workbench;

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(inspector_kv_row(
                i18n::inspector_field_label(cx, "line").into(),
                SharedString::from(format!("L{}", rec.line_number)),
                colors,
            ))
            .child(inspector_kv_row(
                i18n::inspector_field_label(cx, "type").into(),
                SharedString::from(rec.kind.badge()),
                colors,
            ))
            .child(inspector_kv_row(
                i18n::inspector_field_label(cx, "status").into(),
                status_text,
                colors,
            ))
            .child(inspector_kv_row(
                i18n::inspector_field_label(cx, "keys").into(),
                keys_text,
                colors,
            ))
            .child(inspector_kv_row(
                i18n::inspector_field_label(cx, "value").into(),
                SharedString::from(rec.summary.as_ref().to_owned()),
                colors,
            ))
            .child(
                div()
                    .id("inspector-jsonl-locate")
                    .mt(px(4.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .bg(wb.control_surface)
                    .hover(|s| s.bg(wb.control_hover))
                    .text_size(px(11.0))
                    .text_color(wb.text_primary)
                    .child(i18n::inspector_locate_source(cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.mode == StructuredViewMode::Live {
                            this.set_view_mode(StructuredViewMode::Split, cx);
                        }
                        this.source_surface.update(cx, |src, cx| {
                            src.navigate_to_line_and_column(line_zero_based, 0, cx);
                        });
                    })),
            )
            .into_any_element()
    }
}

fn empty_inspector_hint(colors: &ThemeColors, cx: &App) -> AnyElement {
    div()
        .text_size(px(11.5))
        .text_color(colors.workbench.text_tertiary)
        .child(i18n::inspector_empty(cx))
        .into_any_element()
}

fn inspector_kv_row(label: SharedString, value: SharedString, colors: &ThemeColors) -> AnyElement {
    let wb = &colors.workbench;
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(wb.text_tertiary)
                .child(label),
        )
        .child(
            div()
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .bg(wb.solid_surface)
                .text_size(px(11.5))
                .text_color(wb.text_primary)
                .child(value),
        )
        .into_any_element()
}
