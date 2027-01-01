// @author kongweiguang

use super::*;

impl MarkdownView {
    /// Whether the current render scroll generation is newer than the last layout observation, preventing selection events from overriding a just-happened manual scroll.
    pub(in super::super) fn has_new_rendered_user_scroll(&self) -> bool {
        self.rendered_virtual.external_scroll_generation()
            != self.reading.last_external_scroll_generation
    }

    /// Force bounded-context relocation after an external reload, avoiding reuse of stale source coordinates when revision numbers happen to match.
    pub(in super::super) fn schedule_reading_restore_after_reload(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        self.poll_reading_mutations();
        let current_revision = self.document.revision();
        self.reading.rendered_entity_cache = None;
        if self.view_mode.shows_rendered()
            && let Some(mut anchor) = self.reading.rendered.clone()
        {
            anchor.revision = current_revision;
            self.reading.pending_rendered = Some(PendingRenderedRestore {
                anchor: anchor.clone(),
                fallback_scroll: None,
                external: true,
                sync_to_end: false,
            });
            self.reading.rendered = Some(anchor);
        }
        if self.view_mode.shows_source() {
            if let Some(mut anchor) = self.reading.source.clone() {
                anchor.revision = current_revision;
                self.reading.pending_source = Some(PendingSourceRestore {
                    anchor: anchor.clone(),
                    external: true,
                    sync_to_end: false,
                    preserve_horizontal: false,
                });
                self.reading.source = Some(anchor);
            } else if let Some(rendered) = self.reading.rendered.clone() {
                self.reading.pending_source = Some(PendingSourceRestore {
                    anchor: cross_surface_anchor(&rendered),
                    external: true,
                    sync_to_end: false,
                    preserve_horizontal: true,
                });
            }
        }
        self.reading.last_layout_offset_y = None;
        self.reading.last_layout_viewport_width = None;
        self.reading.pending_rendered_scroll_frames = 0;
        self.reading.pending_source_sync_frames = 0;
        self.reading.last_source_user_scroll_generation =
            self.source_surface.read(cx).user_scroll_generation();
        self.reading.source_at_end = false;
        // Old cell entities may have been replaced after an external reload; clear unfinished table reveal requests to avoid scrolling toward invalidated targets.
        self.pending_table_cell_reveal = None;
        self.reading.last_source_offset_y = self
            .reading
            .pending_source
            .as_ref()
            .map(|_| self.source_surface.read(cx).global_scroll_offset_y());
        self.reading.recapture_after_layout = false;
        self.reading.source_recapture_after_layout = false;
        self.reading.last_mode = Some(self.view_mode);
    }

    /// Before switching modes, save the reading anchor of the currently visible surface so the new mode's counterpart surface or cross-view conversion can restore it.
    pub(in super::super) fn before_reading_mode_change(&mut self, cx: &mut Context<Self>) {
        self.poll_reading_mutations();
        let current_revision = self.document.revision();
        if let Some(pending) = self.reading.pending_rendered.take() {
            let mut anchor = pending.anchor.clone();
            self.map_anchor_for_current_revision(&mut anchor, current_revision, pending.external);
            anchor.sanitize();
            self.reading.rendered = Some(anchor);
        } else if self.view_mode.shows_rendered()
            && let Some((fresh, entity_id)) = self.capture_rendered_anchor_from_tree_with_entity(cx)
        {
            if let Some(record_id) = fresh.block_id {
                self.reading.rendered_entity_cache = Some((record_id, entity_id));
            }
            self.reading.rendered = Some(fresh);
        }
        if let Some(pending) = self.reading.pending_source.take() {
            let mut anchor = pending.anchor.clone();
            self.map_anchor_for_current_revision(&mut anchor, current_revision, pending.external);
            anchor.sanitize();
            self.reading.source = Some(anchor);
            self.reading.source_at_end = pending.sync_to_end;
        } else if self.view_mode.shows_source()
            && let Some(fresh) = self.capture_source_reading_anchor(cx)
        {
            self.reading.source = Some(fresh);
            self.reading.source_at_end = self.source_surface.read(cx).is_scrolled_to_end();
            self.reading.source_recapture_after_layout = false;
        }
        self.reading.last_mode = Some(self.view_mode);
    }

    /// After switching modes, enqueue pending restore only for the newly visible surface: prefer that side's existing anchor, otherwise convert from the other side's source coordinates.
    pub(in super::super) fn after_reading_mode_change(
        &mut self,
        mode: MarkdownViewMode,
        cx: &mut Context<Self>,
    ) {
        let previous = self.reading.last_mode.unwrap_or(mode);
        self.reading.last_mode = Some(mode);
        let rendered_candidate = if previous.shows_rendered() {
            self.reading.rendered.clone()
        } else {
            self.reading
                .source
                .clone()
                .map(|anchor| cross_surface_anchor(&anchor))
                .or_else(|| self.reading.rendered.clone())
        };
        let (source_candidate, preserve_source_horizontal) = if previous.shows_source() {
            (self.reading.source.clone(), false)
        } else if let Some(rendered) = self.reading.rendered.clone() {
            (Some(cross_surface_anchor(&rendered)), true)
        } else {
            (self.reading.source.clone(), false)
        };
        let source_sync_to_end = previous.shows_source() && self.reading.source_at_end;
        let rendered_sync_to_end = !previous.shows_rendered() && source_sync_to_end;
        self.reading.source_at_end = false;
        self.reading.pending_rendered = if mode.shows_rendered() {
            rendered_candidate.map(|anchor| PendingRenderedRestore {
                anchor,
                fallback_scroll: None,
                external: false,
                sync_to_end: rendered_sync_to_end,
            })
        } else {
            None
        };
        self.reading.pending_source = if mode.shows_source() {
            source_candidate.map(|anchor| PendingSourceRestore {
                anchor,
                external: false,
                sync_to_end: source_sync_to_end,
                preserve_horizontal: preserve_source_horizontal,
            })
        } else {
            None
        };
        self.reading.last_layout_offset_y = None;
        self.reading.last_layout_viewport_width = None;
        self.reading.pending_rendered_scroll_frames = 0;
        self.reading.pending_source_sync_frames = 0;
        self.reading.last_external_scroll_generation =
            self.rendered_virtual.external_scroll_generation();
        self.reading.last_source_user_scroll_generation =
            self.source_surface.read(cx).user_scroll_generation();
        self.reading.last_source_offset_y = self
            .reading
            .pending_source
            .as_ref()
            .map(|_| self.source_surface.read(cx).global_scroll_offset_y());
        self.reading.recapture_after_layout = false;
        self.reading.source_recapture_after_layout = false;
        self.reading.rendered_entity_cache = None;
    }

    /// Perform positioning or stick-to-bottom uniformly through `SourceSurfaceView`, returning the actually clamped `scroll_y`.
    /// `preserve_horizontal` distinguishes cross-view sync (keep the source column's horizontal position) from same-surface restore (explicitly apply the recorded value, including `0.0`).
    pub(super) fn apply_source_anchor(
        &self,
        anchor: &ReadingAnchor,
        sync_to_end: bool,
        preserve_horizontal: bool,
        cx: &mut Context<Self>,
    ) -> f32 {
        let document_len = self.document.len();
        let line = self
            .document
            .line_for_offset(anchor.source_offset.min(document_len))
            .unwrap_or(0) as usize;
        let horizontal = if preserve_horizontal {
            None
        } else {
            Some(anchor.horizontal_offset)
        };
        self.source_surface.update(cx, |source, cx| {
            if sync_to_end {
                source.scroll_to_end(cx)
            } else {
                source.sync_to_real_line(line, anchor.viewport_offset, horizontal, cx)
            }
        })
    }

    /// Before the render entry, sync the source column's pending restore and user-scroll priority; track changes in global vertical pixel coordinates
    /// so scrolling is still recognized across 50k sliding-window origins and synced to the rendered column.
    pub(in super::super) fn sync_reading_surfaces_before_render(&mut self, cx: &mut Context<Self>) {
        self.poll_reading_mutations();
        if !self.view_mode.shows_source() {
            return;
        }
        let actual_y = self.source_surface.read(cx).global_scroll_offset_y();
        let source_user_scroll_generation = self.source_surface.read(cx).user_scroll_generation();
        let source_user_scrolled =
            source_user_scroll_generation != self.reading.last_source_user_scroll_generation;
        self.reading.last_source_user_scroll_generation = source_user_scroll_generation;
        if let Some(mut pending) = self.reading.pending_source.take() {
            let current_revision = self.document.revision();
            let mut anchor = pending.anchor.clone();
            self.map_anchor_for_current_revision(&mut anchor, current_revision, pending.external);
            anchor.sanitize();
            pending.anchor = anchor.clone();
            let vertical_changed = self
                .reading
                .last_source_offset_y
                .is_some_and(|previous| (previous - actual_y).abs() > SOURCE_SCROLL_EPSILON_PX);
            if source_user_scrolled || vertical_changed {
                // Horizontal drags or user-scroll signals without vertical offset change only cancel expired restores and grace windows,
                // without triggering vertical recapture of the Split preview column.
                self.reading.pending_source_sync_frames = 0;
                self.reading.last_source_offset_y = Some(actual_y);
                if vertical_changed {
                    self.reading.source_recapture_after_layout = true;
                }
                return;
            }
            let (visible_lines, wrap_ready) = {
                let source = self.source_surface.read(cx);
                (
                    source.accessibility_snapshot(cx).lines.len(),
                    !source.soft_wrap_enabled() || source.is_wrapped_layout_ready(),
                )
            };
            // In soft-wrap mode, non-empty documents must wait for the wrapped layout to be ready before consuming pending_source,
            // preventing first-frame positioning on unwrapped temporary line heights from misplacing and losing the pending restore anchor.
            let ready = self.document.is_empty() || (visible_lines > 0 && wrap_ready);
            if ready {
                let _ = self.apply_source_anchor(
                    &anchor,
                    pending.sync_to_end,
                    pending.preserve_horizontal,
                    cx,
                );
                // Re-read the baseline in the same global coordinate system after applying, avoiding mixing local-window scroll_y with global offsets.
                let applied_global_y = self.source_surface.read(cx).global_scroll_offset_y();
                anchor.revision = current_revision;
                self.reading.source = Some(anchor);
                self.reading.last_source_offset_y = Some(applied_global_y);
                self.reading.last_source_user_scroll_generation =
                    self.source_surface.read(cx).user_scroll_generation();
                self.reading.pending_source_sync_frames = 1;
                self.reading.source_recapture_after_layout = false;
                self.publish_reading_anchor_to_process_state(cx);
            } else {
                pending.external = false;
                self.reading.pending_source = Some(pending);
                self.reading.last_source_offset_y = Some(actual_y);
            }
            return;
        }
        if self.reading.last_source_offset_y.is_none() {
            self.reading.last_source_offset_y = Some(actual_y);
            return;
        }
        let previous = self.reading.last_source_offset_y.unwrap_or(actual_y);
        if (previous - actual_y).abs() > SOURCE_SCROLL_EPSILON_PX {
            // Only let the programmatic-sync grace absorb GPUI layout clamping when no user-input generation change occurred;
            // user wheel/drag scrolling must void the grace immediately and trigger reverse synchronization.
            if !source_user_scrolled && self.reading.pending_source_sync_frames > 0 {
                self.reading.pending_source_sync_frames -= 1;
                self.reading.last_source_offset_y = Some(actual_y);
                return;
            }
            self.reading.pending_source_sync_frames = 0;
            self.reading.last_source_offset_y = Some(actual_y);
            self.reading.source_recapture_after_layout = true;
            return;
        }
        self.reading.pending_source_sync_frames = 0;
        // The recapture flag above is only set when the vertical global_scroll_offset_y truly changes;
        // pure horizontal drags or zero-displacement keys only cancel the grace and must not pull the Split preview column vertically back to the source top row.
        if self.reading.source_recapture_after_layout {
            self.reading.source_recapture_after_layout = false;
            if let Some(fresh) = self.capture_source_reading_anchor(cx) {
                let at_end = self.source_surface.read(cx).is_scrolled_to_end();
                self.reading.source = Some(fresh.clone());
                // In Split, whichever side the user actually scrolled wins; once layout stabilizes, hand the same source anchor (including stick-to-bottom semantics) to the other side.
                if self.view_mode == MarkdownViewMode::Split {
                    self.reading.pending_rendered = Some(PendingRenderedRestore {
                        anchor: cross_surface_anchor(&fresh),
                        fallback_scroll: None,
                        external: false,
                        sync_to_end: at_end,
                    });
                }
                self.publish_reading_anchor_to_process_state(cx);
            }
        }
    }

    /// Runs after grouped-row layout completes: restore pending anchors, honor user-scroll priority, and correct content-reflow offset drift.
    pub(in super::super) fn finish_rendered_reading_layout(
        &mut self,
        visible_blocks: &[VisibleBlock],
        row_index_by_entity: &HashMap<EntityId, usize>,
        had_explicit_scroll_target: bool,
        cx: &mut Context<Self>,
    ) {
        self.poll_reading_mutations();
        let current_revision = self.document.revision();
        let bounds = self.reading_viewport_bounds();
        let actual_y = self.reading_scroll_offset_y();
        let actual_x = f32::from(self.rendered_scroll_handle.offset().x);
        let external_scroll_generation = self.rendered_virtual.external_scroll_generation();
        let external_scroll =
            external_scroll_generation != self.reading.last_external_scroll_generation;
        self.reading.last_external_scroll_generation = external_scroll_generation;
        let layout_ready =
            f32::from(bounds.size.width) > 1.0 && f32::from(bounds.size.height) > 1.0;
        if !layout_ready {
            self.reading.last_layout_offset_y = Some(actual_y);
            self.reading.last_layout_viewport_width = None;
            return;
        }
        let current_width = f32::from(bounds.size.width);
        let width_changed = self
            .reading
            .last_layout_viewport_width
            .is_some_and(|previous| (previous - current_width).abs() > 0.5);
        self.reading.last_layout_viewport_width = Some(current_width);
        if had_explicit_scroll_target {
            // Explicit jumps/outline navigation win: cancel pending restore and capture a fresh anchor on the post-jump layout frame.
            self.reading.pending_rendered = None;
            self.reading.pending_rendered_scroll_frames = 0;
            self.reading.last_layout_offset_y = Some(actual_y);
            self.reading.recapture_after_layout = true;
            return;
        }
        let had_previous_layout = self.reading.last_layout_offset_y.is_some();
        let consistent = self
            .reading
            .last_layout_offset_y
            .is_some_and(|previous| (previous - actual_y).abs() <= SCROLL_EPSILON_PX);
        if !consistent {
            self.reading.last_layout_offset_y = Some(actual_y);
            if !external_scroll
                && (self.reading.pending_rendered_scroll_frames > 0 || width_changed)
            {
                // Programmatic positioning, stick-to-bottom buffer measurement, or viewport width changes that rewrap lines all alter the scroll conversion value;
                // without external user scroll input, only refresh the baseline — neither cancel the pending anchor restore nor trigger a reverse `recapture_after_layout`.
                if !width_changed {
                    self.reading.pending_rendered_scroll_frames -= 1;
                }
                return;
            }
            if had_previous_layout {
                // Scroll changes not written by this module (user wheel/jumps) take priority immediately, cancelling unapplied restores and grace windows.
                self.reading.pending_rendered = None;
                self.reading.pending_rendered_scroll_frames = 0;
                self.reading.recapture_after_layout = true;
            }
            return;
        }
        if self.reading.pending_rendered.is_some() && external_scroll {
            self.reading.pending_rendered = None;
            self.reading.pending_rendered_scroll_frames = 0;
            self.reading.recapture_after_layout = true;
            self.reading.last_layout_offset_y = Some(actual_y);
            return;
        }
        self.reading.pending_rendered_scroll_frames = 0;
        let viewport_top = f32::from(bounds.top());
        if let Some(mut pending) = self.reading.pending_rendered.take() {
            if pending.sync_to_end {
                if self.reading_max_scroll_y() <= 0.5 {
                    // Skip `scroll_to_end` when the rendered column fits in one screen, avoiding ineffective offset jitter that would bounce a long source column back to the first row.
                    self.reading.last_layout_offset_y = Some(actual_y);
                    let mut anchor = pending.anchor;
                    self.map_anchor_for_current_revision(
                        &mut anchor,
                        current_revision,
                        pending.external,
                    );
                    anchor.sanitize();
                    anchor.revision = current_revision;
                    self.refresh_anchor_context(&mut anchor);
                    self.reading.rendered = Some(anchor);
                } else {
                    self.rendered_virtual.list_state().scroll_to_end();
                    self.sync_rendered_scroll_after_programmatic_scroll(cx);
                    self.reading.last_layout_offset_y = Some(-self.reading_max_scroll_y().max(0.0));
                    // Grant two frames of layout convergence grace, absorbing post-stick-to-bottom measurement adjustments without triggering a reverse `recapture_after_layout`.
                    self.reading.pending_rendered_scroll_frames = 2;
                    // Clear the cross-surface anchor; once stick-to-bottom layout stabilizes, the rendered column recaptures the real EOF anchor itself,
                    // avoiding the next frame dragging the rendered column away from end-of-document using the source column's top block with `viewport_offset = 0.0`.
                    self.reading.rendered = None;
                }
                self.reading.pending_rendered = None;
                self.publish_reading_anchor_to_process_state(cx);
                return;
            }
            let mut anchor = pending.anchor.clone();
            self.map_anchor_for_current_revision(&mut anchor, current_revision, pending.external);
            anchor.sanitize();
            self.rebind_anchor_identity(&mut anchor, cx);
            if let Some(derived_slice) = self.rendered_slice_from_source_offset(&anchor, cx)
                && anchor.slice != Some(derived_slice)
            {
                anchor.slice = Some(derived_slice);
                anchor.block_progress = 0.0;
            }
            pending.anchor = anchor.clone();
            let target_row = self.pending_anchor_target_row(&anchor, cx);
            let target_rendered = if let Some(row) = target_row {
                self.rendered_row_is_materialized(row)
                    && self.anchor_slice_geometry_ready(&anchor, cx)
            } else {
                anchor.block_id.is_none_or(|record_id| {
                    self.rendered_entity_for_record_id(record_id)
                        .is_some_and(|entity| row_index_by_entity.contains_key(&entity.entity_id()))
                })
            };
            if !target_rendered {
                let scroll_row = target_row.or_else(|| {
                    anchor.block_id.and_then(|record_id| {
                        self.rendered_root_row_index(Uuid::from_u128(record_id))
                    })
                });
                if let Some(row) = scroll_row {
                    // The target block/slice is not materialized yet: first scroll the virtual row into place by stable UUID and slice row,
                    // then correct by intra-slice progress once the target segment geometry is ready.
                    self.rendered_virtual.scroll_to_row(row);
                    self.sync_rendered_scroll_after_programmatic_scroll(cx);
                    pending.external = false;
                    self.reading.pending_rendered = Some(pending);
                    self.reading.pending_rendered_scroll_frames = 2;
                    let settled_y = self.reading_scroll_offset_y();
                    self.reading.last_layout_offset_y = Some(settled_y);
                    return;
                }
            }
            if let Some((_entity_id, current_y)) =
                self.rendered_anchor_point(&anchor, row_index_by_entity, cx)
            {
                let desired_y = viewport_top + anchor.viewport_offset;
                let max_scroll_y = self.reading_max_scroll_y();
                let new_y = adjusted_scroll_offset(actual_y, max_scroll_y, current_y, desired_y);
                self.set_reading_scroll_y(new_y);
                let applied_y = self.reading_scroll_offset_y();
                self.reading.last_layout_offset_y = Some(applied_y);
                anchor.revision = current_revision;
                self.refresh_anchor_context(&mut anchor);
                self.reading.rendered = Some(anchor);
                self.reading.pending_rendered = None;
                self.publish_reading_anchor_to_process_state(cx);
                return;
            }
            if visible_blocks.is_empty() || self.document.is_empty() {
                let (fallback_x, fallback_y) = pending.fallback_scroll.unwrap_or((actual_x, 0.0));
                let max_scroll_y = self.reading_max_scroll_y();
                let clamped_y = fallback_y.clamp(-max_scroll_y.max(0.0), 0.0);
                let _ = fallback_x;
                self.set_reading_scroll_y(clamped_y);
                let applied_y = self.reading_scroll_offset_y();
                self.reading.last_layout_offset_y = Some(applied_y);
                self.reading.rendered = Some(anchor);
                self.reading.pending_rendered = None;
                return;
            }
            pending.external = false;
            self.reading.pending_rendered = Some(pending);
            self.reading.last_layout_offset_y = Some(actual_y);
            return;
        }
        if self.reading.recapture_after_layout {
            self.reading.recapture_after_layout = false;
            if let Some((fresh, entity_id)) =
                self.capture_rendered_anchor_with_entity(visible_blocks, cx)
            {
                self.reading.rendered = Some(fresh.clone());
                self.reading.rendered_entity_cache =
                    fresh.block_id.map(|record_id| (record_id, entity_id));
                // In Split, let the source column follow the rendered column the user actually scrolled; the pending-application path no longer generates reverse sync, avoiding loops.
                if self.view_mode == MarkdownViewMode::Split {
                    let at_end = self.rendered_virtual.is_at_bottom();
                    self.reading.pending_source = Some(PendingSourceRestore {
                        anchor: cross_surface_anchor(&fresh),
                        external: false,
                        sync_to_end: at_end,
                        preserve_horizontal: true,
                    });
                    self.reading.source_recapture_after_layout = false;
                }
                self.publish_reading_anchor_to_process_state(cx);
            }
            self.reading.last_layout_offset_y = Some(actual_y);
            return;
        }
        // While the active table cell is still inside the safe viewport, reading-anchor correction must not move the viewport away from the row being edited;
        // with the sticky header active, body rows must be judged by `viewport_top + top_inset`, otherwise occluded rows get their reveal skipped.
        // Row-height changes are handled by the list anchor and cell reveal; refresh the anchor from the current viewport on the next stable frame,
        // avoiding stale table-row probes or remapping jumping the viewport to other slices.
        if let Some((row_top, row_height)) = self.active_table_cell_row_window_bounds(cx) {
            let row_bottom = row_top + row_height.max(1.0);
            let viewport_top = f32::from(bounds.top());
            let viewport_bottom = f32::from(bounds.bottom());
            let top_inset = self
                .active_block_id
                .and_then(|id| self.table_cells.get(&id))
                .filter(|binding| binding.position.row > 0)
                .map(|binding| {
                    self.sticky_header_top_inset_for_table(binding.table_block.entity_id(), cx)
                })
                .unwrap_or(0.0);
            let safe_top = viewport_top + top_inset;
            let usable_h = (viewport_bottom - safe_top).max(0.0);
            let active_cell = self
                .active_block_id
                .and_then(|id| self.table_cells.get(&id))
                .map(|binding| binding.cell.read(cx));
            let (target_top, target_bottom) = super::super::table_ops::table_target_vertical_bounds(
                row_top,
                row_height,
                active_cell,
                usable_h,
            );
            let cell_visible = if row_height.max(1.0) > usable_h {
                if target_top == row_top {
                    row_top >= safe_top + 0.5 && row_top < viewport_bottom
                } else {
                    target_top >= safe_top + 0.5 && target_bottom <= viewport_bottom - 0.5
                }
            } else if top_inset > 0.0 {
                row_top >= safe_top && row_top < viewport_bottom
            } else {
                row_bottom > viewport_top && row_top < viewport_bottom
            };
            if cell_visible {
                if let Some((fresh, entity_id)) =
                    self.capture_rendered_anchor_with_entity(visible_blocks, cx)
                {
                    self.reading.rendered_entity_cache =
                        fresh.block_id.map(|record_id| (record_id, entity_id));
                    self.reading.rendered = Some(fresh);
                    self.publish_reading_anchor_to_process_state(cx);
                }
                self.reading.last_layout_offset_y = Some(actual_y);
                return;
            }
        }
        let Some(mut anchor) = self.reading.rendered.clone() else {
            if let Some((fresh, entity_id)) =
                self.capture_rendered_anchor_with_entity(visible_blocks, cx)
            {
                self.reading.rendered_entity_cache =
                    fresh.block_id.map(|record_id| (record_id, entity_id));
                self.reading.rendered = Some(fresh);
                self.publish_reading_anchor_to_process_state(cx);
            }
            self.reading.last_layout_offset_y = Some(actual_y);
            return;
        };
        self.map_anchor_for_current_revision(&mut anchor, current_revision, false);
        if self.reading.rendered.as_ref() != Some(&anchor) {
            self.reading.rendered = Some(anchor.clone());
        }
        if let Some((_entity_id, current_y)) =
            self.rendered_anchor_point(&anchor, row_index_by_entity, cx)
        {
            let desired_y = viewport_top + anchor.viewport_offset;
            let max_scroll_y = self.reading_max_scroll_y();
            let new_y = adjusted_scroll_offset(actual_y, max_scroll_y, current_y, desired_y);
            if (new_y - actual_y).abs() > 0.5 {
                self.set_reading_scroll_y(new_y);
                let applied_y = self.reading_scroll_offset_y();
                self.reading.last_layout_offset_y = Some(applied_y);
            } else {
                self.reading.last_layout_offset_y = Some(actual_y);
            }
        } else {
            self.reading.last_layout_offset_y = Some(actual_y);
        }
    }
}
