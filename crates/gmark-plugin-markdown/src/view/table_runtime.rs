// @author kongweiguang

//! The `TableRuntime` of the native GFM table features assembly, table cell binding, editing and overwriting, row and column addition, as well as axis highlighting synchronization.
//!
//! Key design considerations:
//! - `Block::with_record` does not hold table cell entities during the construction period. This
//!   module is responsible for creating table headers and table bodies for each `BlockKind::Table`
//!   after the `DocumentTree` is mounted, and registering them in `MarkdownView::table_cells`.
//! - The assembly must be performed before `build_footnote_registry` and
//!   `set_runtime_context_with_probe`. Ensure that the reference citations, linked references, and
//!   relative path images within the table cells are present in the first frame for proper parsing.
//! - When editing a table cell or changing the structure of rows and columns, first write back
//!   `table_block.record.table`, and then submit the shared document through the unified path. This
//!   ensures that the Live / Preview / Split functions are synchronized with the sibling panes, and
//!   the column width session state is not lost.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use gmark_document::Revision;
use gpui::{AppContext as _, Context, Entity, EntityId};

use crate::blocks::{Block, BlockKind, BlockRecord};
use crate::find_replace::{MarkdownFindOptions, compute_find_matches};
use crate::markdown::footnote::FootnoteRegistry;
use crate::markdown::image::{ImageReferenceDefinition, parse_image_reference_definitions};
use crate::markdown::inline::InlineTextTree;
use crate::markdown::link::{LinkReferenceDefinition, parse_link_reference_definitions};
use crate::markdown::table::{
    TableAxisHighlight, TableAxisKind, TableAxisMarker, TableCellPosition, TableColumnAlignment,
    TableData, TableRuntime,
};
use crate::table::TableCellBinding;

use super::MarkdownView;

/// Indicates the hover preview/selection status of individual table rows or columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TableAxisSelection {
    pub(super) table_block_id: EntityId,
    pub(super) kind: TableAxisKind,
    pub(super) index: usize,
}

impl TableAxisSelection {
    fn matches_cell(self, position: TableCellPosition) -> bool {
        match self.kind {
            TableAxisKind::Row => position.row == self.index,
            TableAxisKind::Column => position.column == self.index,
        }
    }

    fn as_marker(self) -> TableAxisMarker {
        TableAxisMarker {
            kind: self.kind,
            index: self.index,
        }
    }
}

/// Synchronize the read-only context snapshot required for running the table cell environment.
pub(super) struct TableCellRuntimeContext<'a> {
    pub(super) base_dir: Option<&'a PathBuf>,
    pub(super) image_defs: &'a Arc<HashMap<String, ImageReferenceDefinition>>,
    pub(super) link_defs: &'a Arc<HashMap<String, LinkReferenceDefinition>>,
    pub(super) footnote_registry: &'a Arc<FootnoteRegistry>,
    pub(super) read_only: bool,
    pub(super) revision: Revision,
}

type TableRuntimeCellSpec = (InlineTextTree, TableColumnAlignment);

struct TableRuntimeSpec {
    header: Vec<TableRuntimeCellSpec>,
    rows: Vec<Vec<TableRuntimeCellSpec>>,
}

impl TableRuntimeSpec {
    /// Only copy the fields required to create the table cell, avoiding deep copying of the entire table and then copying each cell individually.
    fn from_table(table: &TableData) -> Self {
        let alignment_at = |column| {
            table
                .alignments
                .get(column)
                .copied()
                .unwrap_or(TableColumnAlignment::Default)
        };
        let header = table
            .header
            .iter()
            .enumerate()
            .map(|(column, title)| (title.clone(), alignment_at(column)))
            .collect();
        let rows = table
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .enumerate()
                    .map(|(column, title)| (title.clone(), alignment_at(column)))
                    .collect()
            })
            .collect();
        Self { header, rows }
    }
}

impl MarkdownView {
    /// Scan all `BlockKind::Table`s within the current `DocumentTree` (including those with
    /// reference/Callout embedded tables). Only copy the content required for each cell during
    /// runtime to avoid unnecessary deep copying of the entire `TableData`.
    pub(super) fn rebuild_table_runtimes(&mut self, cx: &mut Context<Self>) {
        self.table_cells.clear();
        self.table_axis_preview = None;
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let visible = self.tree.visible_blocks().to_vec();

        for item in &visible {
            item.entity
                .update(cx, |block, _cx| block.clear_table_runtime());
        }
        for item in visible {
            let table_spec = {
                let block = item.entity.read(cx);
                if block.kind() == BlockKind::Table {
                    block
                        .record
                        .table
                        .as_ref()
                        .map(TableRuntimeSpec::from_table)
                } else {
                    None
                }
            };
            if let Some(table_spec) = table_spec {
                self.install_table_runtime_for_block(
                    &item.entity,
                    table_spec,
                    read_only,
                    revision,
                    cx,
                );
            }
        }
        self.sync_table_axis_visuals(cx);
    }

    /// Instantiate the table header and table body for a single table block, bind the alignment and position, and inject `TableRuntime` into them.
    fn install_table_runtime_for_block(
        &mut self,
        table_block: &Entity<Block>,
        table: TableRuntimeSpec,
        read_only: bool,
        revision: Revision,
        cx: &mut Context<Self>,
    ) {
        let header = table
            .header
            .into_iter()
            .enumerate()
            .map(|(column, (title, alignment))| {
                let position = TableCellPosition { row: 0, column };
                let cell =
                    new_table_cell_block(title, position, alignment, read_only, revision, cx);
                self.table_cells.insert(
                    cell.entity_id(),
                    TableCellBinding {
                        table_block: table_block.clone(),
                        cell: cell.clone(),
                        position,
                    },
                );
                cell
            })
            .collect::<Vec<_>>();

        let rows = table
            .rows
            .into_iter()
            .enumerate()
            .map(|(body_row_index, row)| {
                row.into_iter()
                    .enumerate()
                    .map(|(column, (title, alignment))| {
                        let position = TableCellPosition {
                            row: body_row_index + 1,
                            column,
                        };
                        let cell = new_table_cell_block(
                            title, position, alignment, read_only, revision, cx,
                        );
                        self.table_cells.insert(
                            cell.entity_id(),
                            TableCellBinding {
                                table_block: table_block.clone(),
                                cell: cell.clone(),
                                position,
                            },
                        );
                        cell
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();

        let runtime = TableRuntime { header, rows };
        table_block.update(cx, |block, _cx| {
            block.set_table_runtime(runtime);
        });
    }

    /// Synchronize the relative resource directory, reference links/pictures defined in the current document with the footnote registry across all table cells.
    pub(super) fn sync_table_cell_runtime_contexts(
        &self,
        context: TableCellRuntimeContext<'_>,
        cx: &mut Context<Self>,
    ) {
        for binding in self.table_cells.values() {
            binding.cell.update(cx, |block, cx| {
                block.set_read_only(context.read_only);
                block.set_document_revision(context.revision);
                block.set_runtime_context_with_probe(
                    context.base_dir.cloned(),
                    Arc::clone(context.image_defs),
                    Arc::clone(context.link_defs),
                    Arc::clone(context.footnote_registry),
                    cx,
                );
            });
        }
    }

    /// Synchronize the read-only markers of all visible blocks and all table cells (used to switch between Live/Preview mode, restore the session, and unlock the code).
    pub(super) fn set_all_blocks_read_only(&self, read_only: bool, cx: &mut Context<Self>) {
        for visible in self.tree.visible_blocks() {
            visible.entity.update(cx, |block, cx| {
                block.set_read_only(read_only);
                cx.notify();
            });
        }
        for binding in self.table_cells.values() {
            binding.cell.update(cx, |block, cx| {
                block.set_read_only(read_only);
                cx.notify();
            });
        }
    }

    /// Write the content of the `TableRuntime` table cell of the specified table block back to `record.table`; synchronize the display of keys during changes in the table header.
    pub(super) fn sync_table_record_from_runtime(
        &mut self,
        table_block: &Entity<Block>,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        let targeted_cell = self
            .active_block_id
            .and_then(|entity_id| self.table_cells.get(&entity_id))
            .filter(|binding| binding.table_block.entity_id() == table_block.entity_id())
            .map(|binding| (binding.position, binding.cell.clone()));
        if let Some((position, cell)) = targeted_cell {
            let title = cell.read(cx).record.title.clone();
            let (synchronized, header_changed) = table_block.update(cx, move |block, _cx| {
                let Some(table) = block.record.table.as_mut() else {
                    return (false, false);
                };
                let target = if position.is_header() {
                    table.header.get_mut(position.column)
                } else {
                    table
                        .rows
                        .get_mut(position.row - 1)
                        .and_then(|row| row.get_mut(position.column))
                };
                let Some(target) = target else {
                    return (false, false);
                };
                if target == &title {
                    return (true, false);
                }
                *target = title;
                block.invalidate_table_column_measure(position.column);
                let header_changed = position.is_header();
                if header_changed {
                    block.bump_table_header_generation();
                }
                (true, header_changed)
            });
            if synchronized {
                if header_changed {
                    if position.is_header() {
                        let (record_id, new_header_cells) = {
                            let block = table_block.read(cx);
                            let header_cells = block
                                .record
                                .table
                                .as_ref()
                                .map(|table| {
                                    table
                                        .header
                                        .iter()
                                        .map(|cell| cell.visible_text().to_owned())
                                        .collect()
                                })
                                .unwrap_or_default();
                            (block.record.id, header_cells)
                        };
                        let migrations = self
                            .projection_runtime
                            .virtual_table_index
                            .as_mut()
                            .map(|index| {
                                index.update_table_header_and_collect_migrations(
                                    record_id,
                                    new_header_cells,
                                )
                            })
                            .unwrap_or_default();
                        self.migrate_table_column_width_keys(&migrations, cx);
                    }
                    self.apply_presentation_state_to_blocks(cx);
                }
                return;
            }
        }
        let Some(runtime) = table_block.read(cx).shared_table_runtime() else {
            return;
        };
        let original_table = table_block.read(cx).record.table.clone();
        let alignments = original_table
            .as_ref()
            .map(|table| table.alignments.clone())
            .unwrap_or_default();
        let header = if runtime.header.is_empty() {
            original_table
                .as_ref()
                .map(|table| table.header.clone())
                .unwrap_or_default()
        } else {
            runtime
                .header
                .iter()
                .map(|cell| cell.read(cx).record.title.clone())
                .collect::<Vec<_>>()
        };
        // The placeholder rows of the virtual table remain empty during rendering. When overwriting, the uncreated areas from the original records are retained to avoid erasing the table body when editing visible cells.
        let row_count = runtime.rows.len().max(
            original_table
                .as_ref()
                .map(|table| table.rows.len())
                .unwrap_or(0),
        );
        let rows = (0..row_count)
            .map(|row_index| {
                runtime
                    .rows
                    .get(row_index)
                    .filter(|row| !row.is_empty())
                    .map(|row| {
                        row.iter()
                            .map(|cell| cell.read(cx).record.title.clone())
                            .collect::<Vec<_>>()
                    })
                    .or_else(|| {
                        original_table
                            .as_ref()
                            .and_then(|table| table.rows.get(row_index).cloned())
                    })
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>();
        let new_table = TableData {
            header,
            rows,
            alignments,
        };
        let header_changed = original_table
            .as_ref()
            .map_or(!new_table.header.is_empty(), |table| {
                table.header != new_table.header
            });
        let invalidation = diff_table_measure_invalidation(original_table.as_ref(), &new_table);
        table_block.update(cx, move |block, _cx| {
            block.record.table = Some(new_table);
            match invalidation {
                TableMeasureInvalidation::None => {}
                TableMeasureInvalidation::Columns(columns) => {
                    for column in columns {
                        block.invalidate_table_column_measure(column);
                    }
                }
                TableMeasureInvalidation::Full => {
                    block.invalidate_table_measure_cache();
                }
            }
        });
        if header_changed {
            self.apply_presentation_state_to_blocks(cx);
        }
    }

    /// In the editable state, add one empty row of data to the specified table block. This will also synchronize the changes made in the runtime with those in the shared document.
    pub(super) fn append_table_row(&mut self, table_block: &Entity<Block>, cx: &mut Context<Self>) {
        if self.is_rendered_read_only() {
            return;
        }
        self.sync_table_record_from_runtime(table_block, cx);
        let Some(mut table) = table_block.read(cx).record.table.clone() else {
            return;
        };
        table.append_row();
        self.apply_table_structure_mutation(table_block, table, cx);
    }

    /// In the editable state, add one more column to the specified table block (the last column will inherit the previous alignment setting). Also, rebuild the runtime configuration and the shared document accordingly.
    pub(super) fn append_table_column(
        &mut self,
        table_block: &Entity<Block>,
        cx: &mut Context<Self>,
    ) {
        if self.is_rendered_read_only() {
            return;
        }
        self.sync_table_record_from_runtime(table_block, cx);
        let Some(mut table) = table_block.read(cx).record.table.clone() else {
            return;
        };
        let alignment = table
            .alignments
            .last()
            .copied()
            .unwrap_or(TableColumnAlignment::Default);
        table.append_column(alignment);
        self.apply_table_structure_mutation(table_block, table, cx);
    }

    pub(super) fn apply_table_structure_mutation(
        &mut self,
        table_block: &Entity<Block>,
        table: TableData,
        cx: &mut Context<Self>,
    ) {
        table_block.update(cx, |block, _cx| {
            block.record.table = Some(table);
        });
        self.rebuild_table_runtimes(cx);
        let raw_text = self.document.text();
        let image_defs = Arc::new(parse_image_reference_definitions(&raw_text));
        let link_defs = Arc::new(parse_link_reference_definitions(&raw_text));
        let base_dir = self
            .file_path
            .as_ref()
            .and_then(|path| path.parent())
            .map(std::path::Path::to_path_buf);
        let footnote_registry = super::footnote_sync::build_footnote_registry(&self.tree, cx);
        self.footnote_registry = Arc::clone(&footnote_registry);
        self.sync_table_cell_runtime_contexts(
            TableCellRuntimeContext {
                base_dir: base_dir.as_ref(),
                image_defs: &image_defs,
                link_defs: &link_defs,
                footnote_registry: &footnote_registry,
                read_only: self.is_rendered_read_only(),
                revision: Revision::from_u64(self.document.revision()),
            },
            cx,
        );
        self.apply_presentation_state_to_blocks(cx);
        self.resubscribe_blocks(cx);
        self.commit_tree_to_shared_document(cx);
    }

    /// Update the preview of the table row/column axis when hovering over it, and highlight it synchronously with the corresponding table block and table cell.
    pub(super) fn preview_table_axis(
        &mut self,
        table_block_id: EntityId,
        kind: TableAxisKind,
        index: usize,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        let marker = TableAxisSelection {
            table_block_id,
            kind,
            index,
        };
        if hovered {
            self.table_axis_preview = Some(marker);
        } else if self.table_axis_preview == Some(marker) {
            self.table_axis_preview = None;
        }
        self.sync_table_axis_visuals(cx);
        cx.notify();
    }

    /// Select the table row/column axis and synchronize the visual emphasis settings.
    pub(super) fn select_table_axis(
        &mut self,
        table_block_id: EntityId,
        kind: TableAxisKind,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let selection = TableAxisSelection {
            table_block_id,
            kind,
            index,
        };
        self.table_axis_preview = Some(selection);
        self.table_axis_selection = Some(selection);
        self.sync_table_axis_visuals(cx);
        cx.notify();
    }

    /// Hold the current axis in a highlighted state and project it onto each `BlockKind::Table` and its corresponding table cell.
    pub(super) fn sync_table_axis_visuals(&self, cx: &mut Context<Self>) {
        let preview = self.table_axis_preview;
        let selection = self.table_axis_selection;
        for visible in self.tree.visible_blocks() {
            let table_id = visible.entity.entity_id();
            let runtime = {
                let block = visible.entity.read(cx);
                if block.kind() != BlockKind::Table {
                    continue;
                }
                block.shared_table_runtime()
            };
            let table_preview = preview
                .filter(|item| item.table_block_id == table_id)
                .map(TableAxisSelection::as_marker);
            let table_selection = selection
                .filter(|item| item.table_block_id == table_id)
                .map(TableAxisSelection::as_marker);
            visible.entity.update(cx, |block, cx| {
                block.set_table_axis_visual_state(table_preview, table_selection);
                cx.notify();
            });
            let Some(runtime) = runtime else {
                continue;
            };
            for (column, cell) in runtime.header.iter().enumerate() {
                let pos = TableCellPosition { row: 0, column };
                let highlight = resolve_cell_axis_highlight(table_id, pos, preview, selection);
                cell.update(cx, |block, cx| {
                    block.set_table_axis_highlight(highlight);
                    cx.notify();
                });
            }
            for (body_row_index, row) in runtime.rows.iter().enumerate() {
                for (column, cell) in row.iter().enumerate() {
                    let pos = TableCellPosition {
                        row: body_row_index + 1,
                        column,
                    };
                    let highlight = resolve_cell_axis_highlight(table_id, pos, preview, selection);
                    cell.update(cx, |block, cx| {
                        block.set_table_axis_highlight(highlight);
                        cx.notify();
                    });
                }
            }
        }
    }

    /// Clear the highlighted search areas from all table cells.
    pub(super) fn clear_table_cell_find_highlights(&self, cx: &mut Context<Self>) {
        for binding in self.table_cells.values() {
            binding.cell.update(cx, |block, cx| {
                if !block.find_match_ranges.is_empty() {
                    block.find_match_ranges.clear();
                    cx.notify();
                }
            });
        }
    }

    /// Project the currently found results in the order of rows and columns to the specified table cell.
    pub(super) fn sync_table_find_highlights_for_block(
        &self,
        table_block: &Entity<Block>,
        query: &str,
        options: MarkdownFindOptions,
        active_target_global: usize,
        seen_block_hits: &mut usize,
        cx: &mut Context<Self>,
    ) {
        let Some(runtime) = table_block.read(cx).shared_table_runtime() else {
            return;
        };
        for cell in runtime
            .header
            .iter()
            .cloned()
            .chain(runtime.rows.iter().flatten().cloned())
        {
            let display_text = cell.read(cx).display_text().to_owned();
            let cell_matches =
                compute_find_matches(&display_text, query, options).unwrap_or_default();
            let mut ranges = Vec::with_capacity(cell_matches.len());
            for hit in cell_matches {
                let is_active = *seen_block_hits == active_target_global;
                *seen_block_hits += 1;
                ranges.push((hit.byte_range, is_active));
            }
            cell.update(cx, |block, cx| {
                if block.find_match_ranges != ranges {
                    block.find_match_ranges = ranges;
                    cx.notify();
                }
            });
        }
    }
}

fn new_table_cell_block(
    title: InlineTextTree,
    position: TableCellPosition,
    alignment: TableColumnAlignment,
    read_only: bool,
    revision: Revision,
    cx: &mut Context<MarkdownView>,
) -> Entity<Block> {
    cx.new(|cx| {
        let mut block = Block::with_record(cx, BlockRecord::new(BlockKind::Paragraph, title));
        block.set_table_cell_mode(position, alignment);
        block.set_read_only(read_only);
        block.set_document_revision(revision);
        block
    })
}

enum TableMeasureInvalidation {
    None,
    Columns(Vec<usize>),
    Full,
}

/// Compare the `TableData` before and after writing to distinguish between single-cell edits and
/// structural/alignment changes. This helps prevent clearing the semantic preference width cache
/// for other columns when editing a single cell.
fn diff_table_measure_invalidation(
    old: Option<&TableData>,
    new: &TableData,
) -> TableMeasureInvalidation {
    let Some(old) = old else {
        return TableMeasureInvalidation::Full;
    };
    if old.header.len() != new.header.len()
        || old.rows.len() != new.rows.len()
        || old.alignments != new.alignments
    {
        return TableMeasureInvalidation::Full;
    }
    let column_count = new.header.len();
    let mut dirty = vec![false; column_count];
    for (col, flag) in dirty.iter_mut().enumerate().take(column_count) {
        if old.header[col] != new.header[col] {
            *flag = true;
        }
    }
    for (old_row, new_row) in old.rows.iter().zip(new.rows.iter()) {
        if old_row.len() != new_row.len() || new_row.len() > column_count {
            return TableMeasureInvalidation::Full;
        }
        for (col, (old_cell, new_cell)) in old_row.iter().zip(new_row.iter()).enumerate() {
            if old_cell != new_cell {
                dirty[col] = true;
            }
        }
    }
    let dirty_columns: Vec<usize> = dirty
        .into_iter()
        .enumerate()
        .filter_map(|(col, is_dirty)| is_dirty.then_some(col))
        .collect();
    if dirty_columns.is_empty() {
        TableMeasureInvalidation::None
    } else {
        TableMeasureInvalidation::Columns(dirty_columns)
    }
}

fn resolve_cell_axis_highlight(
    table_id: EntityId,
    position: TableCellPosition,
    preview: Option<TableAxisSelection>,
    selection: Option<TableAxisSelection>,
) -> TableAxisHighlight {
    if selection.is_some_and(|item| item.table_block_id == table_id && item.matches_cell(position))
    {
        TableAxisHighlight::Selected
    } else if preview
        .is_some_and(|item| item.table_block_id == table_id && item.matches_cell(position))
    {
        TableAxisHighlight::Preview
    } else {
        TableAxisHighlight::None
    }
}
