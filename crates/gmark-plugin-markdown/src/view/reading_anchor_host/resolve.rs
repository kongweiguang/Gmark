// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Capture a source-column anchor from the embedded `SourceSurfaceView` visible rows / scroll offset; returns `None` when no visible row has been rendered.
    pub(in super::super) fn capture_source_reading_anchor(
        &self,
        cx: &App,
    ) -> Option<ReadingAnchor> {
        if !self.view_mode.shows_source() {
            return None;
        }
        let row_height = self.source_row_height_px(cx);
        // In Split mode with soft wrap enabled, consume the ListState logical top row directly instead of back-computing from a fixed line height.
        let (first_line, viewport_offset, scroll_x) = {
            let source = self.source_surface.read(cx);
            let state = source.serialize_view_state(cx);
            if source.soft_wrap_enabled() {
                let (top_line, offset) = source.wrapped_top_line_and_offset();
                (top_line, offset, state.scroll_x.unwrap_or(0.0))
            } else {
                let snapshot = source.accessibility_snapshot(cx);
                let scroll_y = state.scroll_y.unwrap_or(0.0);
                let origin = source.source_list_origin();
                let fold_projection = source.fold_projection();
                // The visible-row window may include buffer rows above and below; pick the first row still intersecting the viewport by real scroll offset,
                // avoiding treating a buffer row as the reading point, which would shift restoration upward.
                let visible_top = snapshot
                    .lines
                    .iter()
                    .find_map(|(line, _)| {
                        let line = *line as usize;
                        let visible = fold_projection.visible_line_for_real(line);
                        let content_y = (visible.saturating_sub(origin)) as f32 * row_height;
                        let top = content_y + scroll_y;
                        (top >= -0.5).then_some((line, top.max(0.0)))
                    })
                    .or_else(|| {
                        snapshot
                            .lines
                            .first()
                            .map(|(line, _)| (*line as usize, 0.0))
                    })?;
                (
                    visible_top.0,
                    visible_top.1.clamp(0.0, row_height),
                    state.scroll_x.unwrap_or(0.0),
                )
            }
        };
        let document_len = self.document.len();
        let source_offset = self
            .document
            .line_range(first_line as u64)
            .map(|range| range.start)
            .unwrap_or(document_len);
        let (block_id, block_offset, block_progress) = self
            .block_entity_for_source_line(first_line, cx)
            .and_then(|entity_id| {
                let entity = self.tree.block_entity_by_id(entity_id)?;
                let record_id = entity.read(cx).record.id.as_u128();
                let block_start_line = self.block_start_line_zero_based(entity_id, cx);
                let line_in_block = first_line.saturating_sub(block_start_line);
                let block_start_byte = self
                    .document
                    .line_range(block_start_line as u64)
                    .map(|range| range.start)
                    .unwrap_or(0);
                let block_offset = source_offset.saturating_sub(block_start_byte);
                // A source line may fall inside a Callout/list root container; estimate the intra-block fraction using the root block's covered source-line span —
                // looking only at the root heading's own display-line count would wrongly snap to the container bottom.
                let root_index = self.tree.root_index_for_entity(entity_id);
                let block_end_line = root_index
                    .and_then(|index| {
                        self.tree
                            .cached_root_source_start(index.saturating_add(1), cx)
                    })
                    .and_then(|offset| self.document.line_for_offset(offset as u64))
                    .unwrap_or(self.document.line_count())
                    .min(usize::MAX as u64) as usize;
                let block_lines = block_end_line.saturating_sub(block_start_line).max(1);
                let block_progress = (line_in_block as f32 / block_lines as f32).clamp(0.0, 1.0);
                Some((Some(record_id), block_offset, block_progress))
            })
            .unwrap_or((None, 0, 0.0));
        let (context, context_anchor_offset) = self.read_context_around_document(source_offset);
        let mut anchor = ReadingAnchor {
            source_offset,
            block_id,
            block_offset,
            block_progress,
            viewport_offset: if viewport_offset.is_finite() {
                viewport_offset
            } else {
                0.0
            },
            revision: self.document.revision(),
            context,
            context_anchor_offset,
            horizontal_offset: if scroll_x.is_finite() {
                scroll_x.max(0.0)
            } else {
                0.0
            },
            slice: None,
        };
        anchor.sanitize();
        Some(anchor)
    }

    pub(super) fn resolve_anchor_entity(
        &self,
        anchor: &ReadingAnchor,
        row_index_by_entity: &HashMap<EntityId, usize>,
        cx: &App,
    ) -> Option<(Entity<Block>, bool)> {
        let is_rendered = |entity_id: EntityId| row_index_by_entity.contains_key(&entity_id);
        let mut resolved: Option<Entity<Block>> = None;
        if let Some(record_id) = anchor.block_id {
            if let Some((cached_record, cached_entity)) = self.reading.rendered_entity_cache
                && cached_record == record_id
                && is_rendered(cached_entity)
                && let Some(block) = self.tree.block_entity_by_id(cached_entity)
            {
                resolved = Some(block);
            }
            if resolved.is_none()
                && let Some(block) = self.rendered_entity_for_record_id(record_id)
            {
                resolved = Some(block);
            }
        }
        if resolved.is_none() {
            let line = self
                .document
                .line_for_offset(anchor.source_offset)
                .unwrap_or(0) as usize;
            if let Some(entity_id) = self.block_entity_for_source_line(line, cx) {
                resolved = self.tree.block_entity_by_id(entity_id);
            }
        }
        let entity = resolved?;
        let entity_id = entity.entity_id();
        if is_rendered(entity_id) {
            return Some((entity, false));
        }
        // When the anchor's block is hidden by folding, fall back to the nearest renderable block instead of leaving the viewport in blank space or at the origin.
        let position = self.tree.visible_index_for_entity_id(entity_id)?;
        let rendered_blocks = self.rendered_reading_blocks(cx);
        let mut previous: Option<(usize, Entity<Block>)> = None;
        let mut next: Option<(usize, Entity<Block>)> = None;
        for visible in rendered_blocks {
            let Some(index) = self
                .tree
                .visible_index_for_entity_id(visible.entity.entity_id())
            else {
                continue;
            };
            if index < position {
                if previous.as_ref().is_none_or(|(best, _)| index > *best) {
                    previous = Some((index, visible.entity));
                }
            } else if index > position && next.as_ref().is_none_or(|(best, _)| index < *best) {
                next = Some((index, visible.entity));
            }
        }
        previous.or(next).map(|(_, block)| (block, true))
    }

    /// Compute the anchor's current vertical coordinate in the window; returns `(entity, current anchor Y)` for unified conversion by restore and position-keeping.
    pub(super) fn rendered_anchor_point(
        &mut self,
        anchor: &ReadingAnchor,
        row_index_by_entity: &HashMap<EntityId, usize>,
        cx: &App,
    ) -> Option<(EntityId, f32)> {
        let (entity, used_fallback) =
            self.resolve_anchor_entity(anchor, row_index_by_entity, cx)?;
        let entity_id = entity.entity_id();
        let anchor_y = if !used_fallback {
            match anchor.slice {
                Some(ReadingSlice::CodeLine(code_line)) => {
                    let block = entity.read(cx);
                    let y = block.reading_code_line_y(code_line as usize, anchor.block_progress)?;
                    self.cache_rendered_entity_if_stable(anchor, entity_id, true);
                    y
                }
                Some(ReadingSlice::TableRow(visual_row)) => {
                    let chunk_key =
                        crate::blocks::render::TableUiOverlayStore::table_chunk_key_for_visual_row(
                            visual_row as usize,
                        );
                    let (row_top, row_height) =
                        crate::blocks::render::TableUiOverlayStore::table_visual_row_window_bounds(
                            entity_id,
                            visual_row as usize,
                            chunk_key,
                            cx,
                        )?;
                    self.cache_rendered_entity_if_stable(anchor, entity_id, true);
                    row_top + row_height.max(1.0) * anchor.block_progress.clamp(0.0, 1.0)
                }
                None => {
                    let block = entity.read(cx);
                    let bounds = block.reading_bounds()?;
                    let block_top = f32::from(bounds.top());
                    let block_height = f32::from(bounds.size.height);
                    if !block_top.is_finite() || !block_height.is_finite() || block_height <= 0.0 {
                        return None;
                    }
                    self.cache_rendered_entity_if_stable(anchor, entity_id, true);
                    anchor_y_in_block(block_top, block_height, anchor.block_progress)
                }
            }
        } else {
            let block = entity.read(cx);
            let bounds = block.reading_bounds()?;
            let block_top = f32::from(bounds.top());
            let block_height = f32::from(bounds.size.height);
            if !block_top.is_finite() || !block_height.is_finite() || block_height <= 0.0 {
                return None;
            }
            let progress = 0.0;
            anchor_y_in_block(block_top, block_height, progress)
        };
        // The fold-fallback entity does not correspond to the stable identity; it must not enter the cache, since the original block must be re-resolved after unfolding.
        if used_fallback {
            self.cache_rendered_entity_if_stable(anchor, entity_id, false);
        }
        Some((entity_id, anchor_y))
    }

    /// Return the window vertical range of the row containing the active table cell; valid only while the cell is still bound and row-probe geometry exists.
    pub(super) fn active_table_cell_row_window_bounds(&self, cx: &App) -> Option<(f32, f32)> {
        let active_id = self.active_block_id?;
        let binding = self.table_cells.get(&active_id)?;
        let chunk_key = crate::blocks::render::TableUiOverlayStore::table_chunk_key_for_visual_row(
            binding.position.row,
        );
        crate::blocks::render::TableUiOverlayStore::table_visual_row_window_bounds(
            binding.table_block.entity_id(),
            binding.position.row,
            chunk_key,
            cx,
        )
    }

    /// Update the render-entity cache only on a stable block-identity hit; fold-fallback results must not pollute the stable UUID mapping.
    pub(super) fn cache_rendered_entity_if_stable(
        &mut self,
        anchor: &ReadingAnchor,
        entity_id: EntityId,
        stable: bool,
    ) {
        if stable && let Some(record_id) = anchor.block_id {
            self.reading.rendered_entity_cache = Some((record_id, entity_id));
        }
    }

    /// Whether slice-anchor geometry is ready: intra-slice progress can only be corrected after the target code/table row has been actually painted.
    pub(super) fn anchor_slice_geometry_ready(&self, anchor: &ReadingAnchor, cx: &App) -> bool {
        let Some(record_id) = anchor.block_id else {
            return true;
        };
        let Some(slice) = anchor.slice else {
            return true;
        };
        let Some(entity) = self.rendered_entity_for_record_id(record_id) else {
            return false;
        };
        let block = entity.read(cx);
        match slice {
            ReadingSlice::CodeLine(line) => block
                .reading_code_line_y(line as usize, anchor.block_progress)
                .is_some(),
            ReadingSlice::TableRow(row) => {
                let chunk_key =
                    crate::blocks::render::TableUiOverlayStore::table_chunk_key_for_visual_row(
                        row as usize,
                    );
                crate::blocks::render::TableUiOverlayStore::table_visual_row_window_bounds(
                    entity.entity_id(),
                    row as usize,
                    chunk_key,
                    cx,
                )
                .is_some()
            }
        }
    }

    /// Resolve the block entity the anchor should now bind to: when the existing stable identity still matches the current row plan, use the UUID directly;
    /// when UUIDs change across reopens/projection replacement, rebind by the source line containing the anchor offset instead of depending on random block UUIDs.
    pub(super) fn resolved_anchor_entity(
        &self,
        anchor: &ReadingAnchor,
        cx: &App,
    ) -> Option<Entity<Block>> {
        if let Some(record_id) = anchor.block_id
            && let Some(entity) = self.rendered_entity_for_record_id(record_id)
        {
            return Some(entity);
        }
        let source_line = self
            .document
            .line_for_offset(anchor.source_offset.min(self.document.len()))
            .unwrap_or(0) as usize;
        let entity_id = self.block_entity_for_source_line(source_line, cx)?;
        self.tree.block_entity_by_id(entity_id)
    }

    /// Refresh the anchor's stable identity with the entity mapped from the source offset, returning the rebound entity for slice derivation.
    pub(super) fn rebind_anchor_identity(
        &self,
        anchor: &mut ReadingAnchor,
        cx: &App,
    ) -> Option<Entity<Block>> {
        let entity = self.resolved_anchor_entity(anchor, cx)?;
        anchor.block_id = Some(entity.read(cx).record.id.as_u128());
        Some(entity)
    }

    /// Slice-less legacy anchors or cross-view source anchors: reverse-derive the code line / table visual row from the source line,
    /// locate the real target slice first, then restore via line geometry — avoiding fallback to the first segment.
    pub(super) fn rendered_slice_from_source_offset(
        &self,
        anchor: &ReadingAnchor,
        cx: &App,
    ) -> Option<ReadingSlice> {
        let entity = self.resolved_anchor_entity(anchor, cx)?;
        let block = entity.read(cx);
        let entity_id = entity.entity_id();
        let record_id = block.record.id.as_u128();
        let start_line = self.block_start_line_zero_based(entity_id, cx);
        let source_line = self
            .document
            .line_for_offset(anchor.source_offset.min(self.document.len()))
            .unwrap_or(0) as usize;
        let line_in_block = source_line.saturating_sub(start_line);
        let plan = self.rendered_virtual.plan();
        let plan_id = plan.block_id_for_record_id(record_id).or_else(|| {
            Some(super::super::virtual_rows::RowBlockId::new(
                record_id,
                entity_id.as_u64(),
            ))
        });
        match block.kind() {
            BlockKind::CodeBlock { .. } => {
                let max_line = plan_id
                    .and_then(|id| plan.code_line_count(id))
                    .unwrap_or(1)
                    .saturating_sub(1);
                let code_line = line_in_block.saturating_sub(1).min(max_line);
                Some(ReadingSlice::CodeLine(code_line as u32))
            }
            BlockKind::Table => {
                let max_row = plan_id.and_then(|id| plan.table_row_count(id)).unwrap_or(0);
                let visual_row = if line_in_block == 0 {
                    0
                } else {
                    line_in_block.saturating_sub(1)
                }
                .min(max_row);
                Some(ReadingSlice::TableRow(visual_row as u32))
            }
            _ => None,
        }
    }

    /// For anchors carrying a slice, locate the target virtual row by code line / table visual row; plain blocks return None and keep the original fallback.
    pub(super) fn pending_anchor_target_row(
        &self,
        anchor: &ReadingAnchor,
        cx: &App,
    ) -> Option<usize> {
        let record_id = anchor.block_id?;
        let slice = anchor.slice?;
        let plan = self.rendered_virtual.plan();
        let block_id = plan.block_id_for_record_id(record_id)?;
        let _ = cx;
        match slice {
            ReadingSlice::CodeLine(line) => plan.row_for_code_line(block_id, line as usize),
            ReadingSlice::TableRow(row) => plan.row_for_table_row(block_id, row as usize),
        }
    }

    pub(super) fn publish_reading_anchor_to_process_state(&self, cx: &App) {
        let Some(anchor) = self.stored_reading_anchor() else {
            return;
        };
        let Some(shared) = cx.try_global::<SharedMarkdownViewState>() else {
            return;
        };
        if shared
            .state_for_tab(self.tab_state_id)
            .is_some_and(|state| state.reading_anchor.as_ref() == Some(&anchor))
        {
            return;
        }
        shared.update_tab(self.tab_state_id, move |state| {
            state.reading_anchor = Some(anchor);
        });
    }

    pub(super) fn stored_reading_anchor(&self) -> Option<WorkspaceSessionReadingAnchor> {
        let rendered = self.reading.rendered.as_ref().map(position_to_session);
        let source = self.reading.source.as_ref().map(position_to_session);
        if rendered.is_none() && source.is_none() {
            return None;
        }
        let revision = self
            .reading
            .rendered
            .as_ref()
            .map(|anchor| anchor.revision)
            .or_else(|| self.reading.source.as_ref().map(|anchor| anchor.revision))
            .unwrap_or_else(|| self.document.revision());
        Some(WorkspaceSessionReadingAnchor {
            view_mode: Some(self.view_mode.as_session_str().to_owned()),
            revision: Some(revision),
            rendered,
            source,
        })
    }

    /// Produce the optional session reading anchor; fall back to the saved anchor when layout is not ready, keeping the legacy `scroll_x/y` fields compatible.
    pub(in super::super) fn serialize_reading_anchor(
        &self,
        cx: &App,
    ) -> Option<WorkspaceSessionReadingAnchor> {
        let rendered = if self.view_mode.shows_rendered() {
            self.capture_rendered_reading_anchor_from_tree(cx)
                .or_else(|| self.reading.rendered.clone())
        } else {
            self.reading.rendered.clone()
        };
        let source = if self.view_mode.shows_source() {
            self.capture_source_reading_anchor(cx)
                .or_else(|| self.reading.source.clone())
        } else {
            self.reading.source.clone()
        };
        let rendered = rendered.map(|anchor| position_to_session(&anchor));
        let source = source.map(|anchor| position_to_session(&anchor));
        if rendered.is_none() && source.is_none() {
            return None;
        }
        Some(WorkspaceSessionReadingAnchor {
            view_mode: Some(self.view_mode.as_session_str().to_owned()),
            revision: Some(self.document.revision()),
            rendered,
            source,
        })
    }

    /// Return the source offset of the pending rendered reading anchor, used as the virtual window's keep-alive target root.
    pub(in super::super) fn pending_reading_anchor_source_offset(&self) -> Option<u64> {
        self.reading
            .pending_rendered
            .as_ref()
            .map(|pending| pending.anchor.source_offset)
    }

    /// Restore session reading state: new anchors are deferred until the first layout/folding stabilizes; legacy sessions restore compatibly by pixel position.
    pub(in super::super) fn apply_restored_reading_state(
        &mut self,
        state: &WorkspaceSessionPaneViewState,
        cx: &mut Context<Self>,
    ) {
        // In virtual mode, first materialize the session anchor's row into a bounded window, then hand off to the first real layout pass for positioning.
        if self.tree.is_virtual() {
            let source_offset = state.reading_anchor.as_ref().and_then(|anchor| {
                anchor
                    .rendered
                    .as_ref()
                    .or(anchor.source.as_ref())
                    .map(|position| position.source_offset)
            });
            if let Some(offset) = source_offset
                && let Some(line) = self.document.line_for_offset(offset)
            {
                let _ = self.ensure_virtual_root_for_source_line(line as usize, cx);
            }
        }
        let mode = self.view_mode;
        self.reading.pending_rendered = None;
        self.reading.pending_rendered_scroll_frames = 0;
        self.reading.last_external_scroll_generation =
            self.rendered_virtual.external_scroll_generation();
        self.reading.last_source_user_scroll_generation =
            self.source_surface.read(cx).user_scroll_generation();
        self.reading.source_at_end = false;
        self.reading.pending_source = None;
        self.reading.recapture_after_layout = false;
        self.reading.source_recapture_after_layout = false;
        self.reading.last_layout_offset_y = None;
        self.reading.last_source_offset_y = None;
        // Session restore is governed by anchor positioning; clear any leftover cell keyboard-reveal target to prevent it from overwriting the restored position in reverse.
        self.pending_table_cell_reveal = None;
        self.reading.rendered = None;
        self.reading.source = None;
        self.reading.rendered_entity_cache = None;
        self.reading.last_mode = Some(mode);
        let fallback = state
            .scroll_x
            .or(state.scroll_y)
            .map(|_| (state.scroll_x.unwrap_or(0.0), state.scroll_y.unwrap_or(0.0)));
        if let Some(workspace_anchor) = state.reading_anchor.as_ref() {
            let revision = workspace_anchor
                .revision
                .unwrap_or_else(|| self.document.revision());
            let rendered = workspace_anchor
                .rendered
                .as_ref()
                .map(|position| position_from_session(position, revision));
            let source = workspace_anchor
                .source
                .as_ref()
                .map(|position| position_from_session(position, revision));
            self.reading.rendered = rendered.clone();
            self.reading.source = source.clone();
            if mode.shows_rendered() {
                let pending_anchor = rendered
                    .clone()
                    .or_else(|| source.clone().map(|anchor| cross_surface_anchor(&anchor)));
                if let Some(anchor) = pending_anchor {
                    self.reading.pending_rendered = Some(PendingRenderedRestore {
                        anchor,
                        fallback_scroll: fallback,
                        external: true,
                        sync_to_end: false,
                    });
                } else if let Some((x, y)) = fallback {
                    self.rendered_scroll_handle.set_offset(point(px(x), px(y)));
                }
            }
            if mode.shows_source() {
                let is_cross_surface = source.is_none();
                let pending_anchor = source
                    .clone()
                    .or_else(|| rendered.clone().map(|anchor| cross_surface_anchor(&anchor)));
                if let Some(anchor) = pending_anchor {
                    self.reading.pending_source = Some(PendingSourceRestore {
                        anchor,
                        external: true,
                        sync_to_end: false,
                        preserve_horizontal: is_cross_surface,
                    });
                    // Record the pre-application baseline (global pixel coordinates, continuous across 50k window origins): cancel pending restore immediately if the user scrolls before the first restore frame.
                    self.reading.last_source_offset_y =
                        Some(self.source_surface.read(cx).global_scroll_offset_y());
                } else if let Some((x, y)) = fallback {
                    self.restore_source_pixel_scroll(x, y, cx);
                }
            }
        } else if let Some((x, y)) = fallback {
            // Legacy sessions only have pixel offsets: keep the original rendered-column behavior and sync to the source surface in pure Source mode.
            self.rendered_scroll_handle.set_offset(point(px(x), px(y)));
            if mode == MarkdownViewMode::Source {
                self.restore_source_pixel_scroll(x, y, cx);
            }
        }
    }

    /// Reuse the source surface's existing restore entry when a legacy session only saved pixel offsets; pass None for selection to avoid moving the user's selection.
    pub(super) fn restore_source_pixel_scroll(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        let legacy = WorkspaceSessionPaneViewState {
            selection: None,
            scroll_x: Some(x),
            scroll_y: Some(y),
            ..Default::default()
        };
        self.source_surface.update(cx, |source, cx| {
            source.restore_view_state(&legacy, cx);
        });
        self.reading.last_source_offset_y =
            Some(self.source_surface.read(cx).global_scroll_offset_y());
    }

    /// Inherit the last reading position when reopening the same path within the process; explicit session state can later overwrite or clear it.
    pub(in super::super) fn seed_initial_reading_anchor(
        &mut self,
        anchor: Option<WorkspaceSessionReadingAnchor>,
        cx: &mut Context<Self>,
    ) {
        let Some(anchor) = anchor else {
            return;
        };
        let state = WorkspaceSessionPaneViewState {
            reading_anchor: Some(anchor),
            ..Default::default()
        };
        self.apply_restored_reading_state(&state, cx);
    }
}
