// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Materialize cells only for the requested table body row range; returns the number of newly created cells, shared by render slicing and table navigation.
    pub(in super::super) fn ensure_virtual_table_rows_materialized(
        &mut self,
        table_block: &Entity<Block>,
        requested_rows: Range<usize>,
        cx: &mut Context<Self>,
    ) -> usize {
        if !self.tree.is_virtual() || table_block.read(cx).kind() != BlockKind::Table {
            return 0;
        }
        let Some(mut runtime) = table_block.read(cx).table_runtime.clone() else {
            let table = table_block.read(cx).record.table.clone();
            self.initialize_virtual_table_runtime(table_block, table.as_ref(), cx);
            return 0;
        };
        let (columns, alignments, total_rows) = {
            let block = table_block.read(cx);
            let table = block.record.table.as_ref();
            (
                runtime.header.len().max(1),
                table
                    .map(|table| table.alignments.clone())
                    .unwrap_or_default(),
                runtime.rows.len(),
            )
        };
        let header_cells = if runtime.header.is_empty() {
            table_block
                .read(cx)
                .record
                .table
                .as_ref()
                .map(|table| table.header.clone())
        } else {
            None
        };
        if let Some(header) = header_cells {
            for column in 0..columns {
                let title = header.get(column).cloned().unwrap_or_default();
                let alignment = alignments
                    .get(column)
                    .copied()
                    .unwrap_or(TableColumnAlignment::Default);
                let cell = self.create_virtual_table_cell(
                    table_block,
                    title,
                    TableCellPosition { row: 0, column },
                    alignment,
                    cx,
                );
                runtime.header.push(cell);
            }
        }
        let start = requested_rows.start.min(total_rows);
        let end = requested_rows.end.min(total_rows).max(start);
        let mut created_any = 0usize;
        for (row_index, row_slot) in runtime.rows.iter_mut().enumerate().take(end).skip(start) {
            if !row_slot.is_empty() {
                continue;
            }
            let Some(source_row) = table_block
                .read(cx)
                .record
                .table
                .as_ref()
                .and_then(|table| table.rows.get(row_index).cloned())
            else {
                continue;
            };
            let mut row_cells = Vec::with_capacity(columns);
            for column in 0..columns {
                let title = source_row.get(column).cloned().unwrap_or_default();
                let alignment = alignments
                    .get(column)
                    .copied()
                    .unwrap_or(TableColumnAlignment::Default);
                row_cells.push(self.create_virtual_table_cell(
                    table_block,
                    title,
                    TableCellPosition {
                        row: row_index + 1,
                        column,
                    },
                    alignment,
                    cx,
                ));
                created_any += 1;
            }
            *row_slot = row_cells;
        }
        if created_any > 0 {
            table_block.update(cx, |block, _cx| {
                // Lazy materialization only fills in entity handles for existing rows without changing `TableData` semantics; it must not clear column-width/header caches.
                block.sync_materialized_table_runtime(std::sync::Arc::new(runtime));
            });
            self.configure_virtual_roots_after_materialize(std::slice::from_ref(table_block), cx);
        }
        created_any
    }

    /// Before executing complex structural commands when leaving virtual mode, only fill missing rows for already-materialized tables; unloaded roots are still materialized later on demand by the projection.
    pub(super) fn expand_all_virtual_table_runtimes(&mut self, cx: &mut Context<Self>) {
        let tables: Vec<Entity<Block>> = self
            .tree
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .filter(|entity| entity.read(cx).kind() == BlockKind::Table)
            .collect();
        for table in tables {
            let rows = table
                .read(cx)
                .table_runtime
                .as_ref()
                .map(|runtime| runtime.rows.len())
                .unwrap_or(0);
            if rows > 0 {
                self.ensure_virtual_table_rows_materialized(&table, 0..rows, cx);
            }
        }
    }

    /// Materialize cells only for table slices in the visible row plan of this frame; undisplayed rows of giant tables create no entities/subscriptions.
    pub(in super::super) fn ensure_visible_virtual_table_cells(&mut self, cx: &mut Context<Self>) {
        if !self.tree.is_virtual() {
            return;
        }
        let plan = self.rendered_virtual.plan();
        let plan_len = plan.len();
        if plan_len == 0 {
            return;
        }
        let mut viewport = self.rendered_virtual.viewport_row_range(cx);
        if let Some(row) = self.pending_virtual_scroll_row(plan, plan_len, cx) {
            viewport = row..row.saturating_add(1);
        }
        let range = if viewport.start < viewport.end {
            viewport.start.min(plan_len)..viewport.end.min(plan_len)
        } else {
            0..plan_len.min(16)
        };
        let mut requests: Vec<(u128, Range<usize>, bool)> = Vec::new();
        for row_index in range {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            Self::collect_virtual_table_requests(&row.body, &mut requests);
        }
        requests.sort_by_key(|(record_id, rows, header)| (*record_id, rows.start, *header));
        requests.dedup();
        for (record_id, rows, _include_header) in requests {
            let Some(root_index) = self.virtual_record_root_index.get(&record_id).copied() else {
                continue;
            };
            let Some(table) = self
                .tree
                .block_entity_by_record_id(uuid::Uuid::from_u128(record_id))
                .or_else(|| {
                    self.tree
                        .virtual_materialized_root(root_index)
                        .filter(|root| root.read(cx).record.id.as_u128() == record_id)
                })
            else {
                continue;
            };
            if table.read(cx).kind() == BlockKind::Table {
                self.ensure_virtual_table_rows_materialized(&table, rows, cx);
            }
        }
    }

    pub(super) fn collect_virtual_table_requests(
        body: &super::super::virtual_rows::RowBody,
        out: &mut Vec<(u128, Range<usize>, bool)>,
    ) {
        use super::super::virtual_rows::{RowBody, RowCalloutItem};
        match body {
            RowBody::TableSlice {
                id,
                body_rows,
                part,
                ..
            } => out.push((id.record_id, body_rows.clone(), part.is_first())),
            RowBody::Block { id, .. } => out.push((id.record_id, 0..usize::MAX, true)),
            RowBody::Callout { items, .. } => {
                for item in items {
                    match item {
                        RowCalloutItem::Block(entry) => {
                            Self::collect_virtual_table_entry_request(entry, out)
                        }
                        RowCalloutItem::Footnote { blocks, .. } => {
                            for entry in blocks {
                                Self::collect_virtual_table_entry_request(entry, out);
                            }
                        }
                    }
                }
            }
            RowBody::Footnote { items, .. } => {
                for entry in items {
                    Self::collect_virtual_table_entry_request(entry, out);
                }
            }
            RowBody::CodeSlice { .. } => {}
        }
    }

    pub(super) fn collect_virtual_table_entry_request(
        entry: &super::super::virtual_rows::RowBlockEntry,
        out: &mut Vec<(u128, Range<usize>, bool)>,
    ) {
        match &entry.slice {
            Some(super::super::virtual_rows::RowBlockSlice::Table {
                body_rows, part, ..
            }) => out.push((entry.id.record_id, body_rows.clone(), part.is_first())),
            None => out.push((entry.id.record_id, 0..usize::MAX, true)),
            _ => {}
        }
    }

    /// Incrementally maintain table runtime state: unchanged tables keep all their cell entities; changed tables reuse reusable cells by position and rebuild bindings.
    pub(super) fn reconcile_table_runtime(
        &mut self,
        table_block: &Entity<Block>,
        old_table: Option<&TableData>,
        new_table: Option<&TableData>,
        cx: &mut Context<Self>,
    ) {
        let table_id = table_block.entity_id();
        let Some(new_table) = new_table else {
            self.table_cells
                .retain(|_, binding| binding.table_block.entity_id() != table_id);
            table_block.update(cx, |block, _cx| block.clear_table_runtime());
            return;
        };
        let existing_runtime = table_block.read(cx).table_runtime.clone();
        if old_table == Some(new_table) && existing_runtime.is_some() {
            return;
        }
        let existing_cells = existing_runtime
            .map(|runtime| {
                let mut cells = runtime.header;
                for row in runtime.rows {
                    cells.extend(row);
                }
                cells
            })
            .unwrap_or_default();
        self.table_cells
            .retain(|_, binding| binding.table_block.entity_id() != table_id);
        let mut pool: std::collections::VecDeque<Entity<Block>> = existing_cells.into();
        let read_only = self.is_rendered_read_only();
        let revision = Revision::from_u64(self.document.revision());
        let columns = new_table
            .header
            .len()
            .max(new_table.alignments.len())
            .max(new_table.rows.iter().map(Vec::len).max().unwrap_or(0))
            .max(1);
        let header = (0..columns)
            .map(|column| {
                let title = new_table.header.get(column).cloned().unwrap_or_default();
                self.reconcile_table_cell(
                    &mut pool,
                    table_block,
                    title,
                    TableCellPosition { row: 0, column },
                    new_table
                        .alignments
                        .get(column)
                        .copied()
                        .unwrap_or(TableColumnAlignment::Default),
                    read_only,
                    revision,
                    cx,
                )
            })
            .collect::<Vec<_>>();
        let rows = new_table
            .rows
            .iter()
            .enumerate()
            .map(|(body_row_index, row)| {
                (0..columns)
                    .map(|column| {
                        let title = row.get(column).cloned().unwrap_or_default();
                        self.reconcile_table_cell(
                            &mut pool,
                            table_block,
                            title,
                            TableCellPosition {
                                row: body_row_index + 1,
                                column,
                            },
                            new_table
                                .alignments
                                .get(column)
                                .copied()
                                .unwrap_or(TableColumnAlignment::Default),
                            read_only,
                            revision,
                            cx,
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        table_block.update(cx, |block, _cx| {
            block.set_table_runtime(TableRuntime { header, rows });
        });
    }

    // Reason: render or edit callbacks borrow inputs and context separately; parameters are removed once folded into the shared request type.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reconcile_table_cell(
        &mut self,
        pool: &mut std::collections::VecDeque<Entity<Block>>,
        table_block: &Entity<Block>,
        title: crate::markdown::inline::InlineTextTree,
        position: TableCellPosition,
        alignment: TableColumnAlignment,
        read_only: bool,
        revision: Revision,
        cx: &mut Context<Self>,
    ) -> Entity<Block> {
        let cell = pool.pop_front().unwrap_or_else(|| {
            cx.new(|cx| {
                let mut block =
                    Block::with_record(cx, BlockRecord::new(BlockKind::Paragraph, title.clone()));
                block.set_table_cell_mode(position, alignment);
                block.set_read_only(read_only);
                block.set_document_revision(revision);
                block
            })
        });
        cell.update(cx, |block, cx| {
            block.record.set_title(title);
            block.set_table_cell_mode(position, alignment);
            block.set_read_only(read_only);
            block.set_document_revision(revision);
            block.sync_render_cache();
            cx.notify();
        });
        self.table_cells.insert(
            cell.entity_id(),
            TableCellBinding {
                table_block: table_block.clone(),
                cell: cell.clone(),
                position,
            },
        );
        cell
    }

    /// After projection installation completes, uniformly refresh the source surface, find, recovery log, accessibility, and content events.
    pub(in super::super) fn finish_projection_sync_ui(&mut self, cx: &mut Context<Self>) {
        let revision = self
            .prepared_projection
            .as_ref()
            .map(|projection| projection.revision().get())
            .unwrap_or_else(|| self.document.revision());
        self.last_observed_revision = revision;
        if let Some((target_revision, restored_selection)) = self.pending_history_restore.take() {
            if target_revision == revision {
                if self.view_mode == crate::view::MarkdownViewMode::Live
                    && let Some(block) =
                        self.restore_live_selection_from_document(restored_selection, cx)
                {
                    self.pending_focus_block = Some(block.entity_id());
                }
            } else if target_revision > revision {
                // The target revision has not been caught up with yet; keep the pending intent and wait for subsequent batches.
                self.pending_history_restore = Some((target_revision, restored_selection));
            }
        }
        self.encoding_read_only_locked =
            gmark_application::workflows::EncodingConversionGate::requires_confirmation(
                &self.document.encoding(),
            );
        self.sync_source_surface_from_shared(cx);
        self.sync_derived_state(cx);
        self.refresh_find_after_document_change(cx);
        self.schedule_recovery_persist(cx);
        self.bump_accessibility_revision();
        cx.emit(MarkdownViewEvent::ContentChanged {
            revision,
            dirty: self.document.is_dirty(),
        });
        cx.notify();
    }

    #[cfg(test)]
    pub(in super::super) fn inject_projection_result_for_test(
        &mut self,
        document_id: DocumentId,
        target_revision: u64,
        view_generation: u64,
        task_generation: u64,
        projection: PreparedProjection,
        cx: &mut Context<Self>,
    ) {
        let meta = ProjectionJobMeta {
            document_id,
            view_generation,
            task_generation,
            target_revision,
            apply_tree: true,
        };
        let outcome = Arc::new(CachedProjectionOutcome {
            document_id,
            projection: Arc::new(projection),
            stats: None,
            dependencies: None,
            full_parse: false,
        });
        self.finish_projection_job(meta, true, outcome, cx);
    }
}

/// Return the heading level; projection installation uses it to distinguish heading plain-text changes from level/type structural changes,
/// where the former only needs fold-key migration while the latter requires a full display-state refresh.
pub(super) fn heading_level(kind: &BlockKind) -> Option<u8> {
    kind.heading_level()
}

/// Compute the cumulative prefix index from regions to logical root ordinals without materializing root entities, shared by source-line positioning and virtual installation.
pub(super) fn projection_entry_root_starts(projection: &PreparedProjection) -> Vec<usize> {
    let region_count = projection.region_count();
    let mut starts = vec![0usize; region_count.saturating_add(1)];
    let mut cursor = 0usize;
    for entry in projection.entries() {
        if entry.index < region_count {
            starts[entry.index] = cursor;
        }
        let produced = match entry.node {
            Some(nodes) => nodes.len(),
            None => usize::from(entry.region.kind != ProjectionRegionKind::Blank),
        };
        cursor = cursor.saturating_add(produced);
        if entry.index < region_count {
            starts[entry.index.saturating_add(1)] = cursor;
        }
    }
    starts[region_count] = cursor;
    starts
}

pub(super) fn sync_incremental_budget() -> ProjectionBudget {
    ProjectionBudget {
        max_scan_bytes: 64 * 1024,
        max_scan_lines: 1024,
        max_rescanned_regions: 64,
    }
}

pub(super) fn mutation_span_bytes(mutation: &DocumentMutationMap) -> usize {
    mutation.edits().iter().fold(0usize, |total, edit| {
        let removed = edit
            .range
            .end
            .saturating_sub(edit.range.start)
            .min(usize::MAX as u64) as usize;
        let replacement = edit.replacement_len.min(usize::MAX as u64) as usize;
        total.saturating_add(removed).saturating_add(replacement)
    })
}
