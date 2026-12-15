// @author kongweiguang

use super::*;

impl MarkdownView {
    /// 外部重载后强制走有限上下文重定位，避免修订号偶然相等时仍沿用旧源码坐标。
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
            });
            self.reading.rendered = Some(anchor);
        }
        if self.view_mode.shows_source() {
            if let Some(mut anchor) = self.reading.source.clone() {
                anchor.revision = current_revision;
                self.reading.pending_source = Some(PendingSourceRestore {
                    anchor: anchor.clone(),
                    external: true,
                });
                self.reading.source = Some(anchor);
            } else if let Some(rendered) = self.reading.rendered.clone() {
                self.reading.pending_source = Some(PendingSourceRestore {
                    anchor: cross_surface_anchor(&rendered),
                    external: true,
                });
            }
        }
        self.reading.last_layout_offset_y = None;
        self.reading.pending_rendered_scroll_frames = 0;
        // 外部重载后旧单元格实体可能已替换，清空未完成的表格揭示请求以免向已失效目标滚动。
        self.pending_table_cell_reveal = None;
        self.reading.last_source_offset_y = self.reading.pending_source.as_ref().map(|_| {
            self.source_surface
                .read(cx)
                .serialize_view_state(cx)
                .scroll_y
                .unwrap_or(0.0)
        });
        self.reading.recapture_after_layout = false;
        self.reading.source_recapture_after_layout = false;
        self.reading.last_mode = Some(self.view_mode);
    }

    /// 切模式前保存当前可见表面的阅读锚点，供新模式的对应表面或跨视图换算恢复。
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
        } else if self.view_mode.shows_source()
            && let Some(fresh) = self.capture_source_reading_anchor(cx)
        {
            self.reading.source = Some(fresh);
            self.reading.source_recapture_after_layout = false;
        }
        self.reading.last_mode = Some(self.view_mode);
    }

    /// 切模式后只为新显示表面排入待恢复：优先该侧既有锚点，否则从另一侧源码坐标换算。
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
        let source_candidate = if previous.shows_source() {
            self.reading.source.clone()
        } else {
            self.reading
                .rendered
                .clone()
                .map(|anchor| cross_surface_anchor(&anchor))
                .or_else(|| self.reading.source.clone())
        };
        self.reading.pending_rendered = if mode.shows_rendered() {
            rendered_candidate.map(|anchor| PendingRenderedRestore {
                anchor,
                fallback_scroll: None,
                external: false,
            })
        } else {
            None
        };
        self.reading.pending_source = if mode.shows_source() {
            source_candidate.map(|anchor| PendingSourceRestore {
                anchor,
                external: false,
            })
        } else {
            None
        };
        self.reading.last_layout_offset_y = None;
        self.reading.pending_rendered_scroll_frames = 0;
        self.reading.last_external_scroll_generation =
            self.rendered_virtual.external_scroll_generation();
        self.reading.last_source_offset_y = self.reading.pending_source.as_ref().map(|_| {
            self.source_surface
                .read(cx)
                .serialize_view_state(cx)
                .scroll_y
                .unwrap_or(0.0)
        });
        self.reading.recapture_after_layout = false;
        self.reading.source_recapture_after_layout = false;
        self.reading.rendered_entity_cache = None;
    }

    pub(super) fn apply_source_anchor(
        &self,
        anchor: &ReadingAnchor,
        cx: &mut Context<Self>,
    ) -> f32 {
        let document_len = self.document.len();
        let line = self
            .document
            .line_for_offset(anchor.source_offset.min(document_len))
            .unwrap_or(0) as usize;
        let row_height = self.source_row_height_px(cx);
        let (visible_row, origin) = {
            let source = self.source_surface.read(cx);
            (
                source.fold_projection().visible_line_for_real(line),
                source.source_list_origin(),
            )
        };
        let target_row = visible_row.saturating_sub(origin);
        let target_y = (anchor.viewport_offset - target_row as f32 * row_height).min(0.0);
        let current_horizontal = self
            .source_surface
            .read(cx)
            .serialize_view_state(cx)
            .scroll_x
            .unwrap_or(0.0);
        // 跨视图锚点没有源码水平信息（0）时保留当前横向位置；同侧会话锚点仍按记录值恢复。
        let horizontal = if anchor.horizontal_offset > 0.0 {
            anchor.horizontal_offset
        } else {
            current_horizontal
        };
        let state = WorkspaceSessionPaneViewState {
            selection: None,
            scroll_x: Some(horizontal),
            scroll_y: Some(target_y),
            ..Default::default()
        };
        self.source_surface.update(cx, |source, cx| {
            source.restore_view_state(&state, cx);
        });
        target_y
    }

    /// 渲染入口前同步源码列待恢复与用户滚动优先；渲染列由分组行钩子处理。
    pub(in super::super) fn sync_reading_surfaces_before_render(&mut self, cx: &mut Context<Self>) {
        self.poll_reading_mutations();
        if !self.view_mode.shows_source() {
            return;
        }
        let actual_y = self
            .source_surface
            .read(cx)
            .serialize_view_state(cx)
            .scroll_y
            .unwrap_or(0.0);
        if let Some(mut pending) = self.reading.pending_source.take() {
            let current_revision = self.document.revision();
            let mut anchor = pending.anchor.clone();
            self.map_anchor_for_current_revision(&mut anchor, current_revision, pending.external);
            anchor.sanitize();
            pending.anchor = anchor.clone();
            let user_scrolled = self
                .reading
                .last_source_offset_y
                .is_some_and(|previous| (previous - actual_y).abs() > SOURCE_SCROLL_EPSILON_PX);
            if user_scrolled {
                self.reading.last_source_offset_y = Some(actual_y);
                self.reading.source_recapture_after_layout = true;
                return;
            }
            let visible_lines = self
                .source_surface
                .read(cx)
                .accessibility_snapshot(cx)
                .lines
                .len();
            let ready = visible_lines > 0 || self.document.is_empty();
            if ready {
                let applied_y = self.apply_source_anchor(&anchor, cx);
                anchor.revision = current_revision;
                self.reading.source = Some(anchor);
                self.reading.last_source_offset_y = Some(applied_y);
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
            self.reading.last_source_offset_y = Some(actual_y);
            self.reading.source_recapture_after_layout = true;
            return;
        }
        if self.reading.source_recapture_after_layout {
            self.reading.source_recapture_after_layout = false;
            if let Some(fresh) = self.capture_source_reading_anchor(cx) {
                self.reading.source = Some(fresh.clone());
                // Split 下以实际滚动的一侧为准，在布局稳定后把同一源码锚点交给另一侧。
                if self.view_mode == MarkdownViewMode::Split {
                    self.reading.pending_rendered = Some(PendingRenderedRestore {
                        anchor: cross_surface_anchor(&fresh),
                        fallback_scroll: None,
                        external: false,
                    });
                }
                self.publish_reading_anchor_to_process_state(cx);
            }
        }
    }

    /// 在现有分组行布局完成后运行：恢复待定锚点、响应用户滚动优先并校正内容重排偏移。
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
            return;
        }
        if had_explicit_scroll_target {
            // 显式跳转/大纲导航优先：取消待恢复，并在跳转后的布局帧再捕获新锚点。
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
            if self.reading.pending_rendered.is_some()
                && !external_scroll
                && self.reading.pending_rendered_scroll_frames > 0
            {
                // 程序化远端定位后的缓冲测量会改变滚动换算值；保留待恢复锚点，
                // 等布局稳定后再按块内进度校正。
                self.reading.pending_rendered_scroll_frames -= 1;
                return;
            }
            if had_previous_layout {
                // 非本模块写入的滚动变化（用户滚轮/跳转）立即优先，取消尚未应用的恢复。
                self.reading.pending_rendered = None;
                self.reading.recapture_after_layout = true;
            }
            return;
        }
        if self.reading.pending_rendered.is_some() && external_scroll {
            self.reading.pending_rendered = None;
            self.reading.recapture_after_layout = true;
            self.reading.last_layout_offset_y = Some(actual_y);
            return;
        }
        self.reading.pending_rendered_scroll_frames = 0;
        let viewport_top = f32::from(bounds.top());
        if let Some(mut pending) = self.reading.pending_rendered.take() {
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
                    // 目标块/切片尚未物化：先按稳定 UUID 与切片行定位虚拟行滚动，
                    // 等目标段几何就绪后再按段内进度校正。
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
                // Split 下让源码列跟随用户实际滚动的渲染列；待应用路径不再反向生成，避免循环。
                if self.view_mode == MarkdownViewMode::Split {
                    self.reading.pending_source = Some(PendingSourceRestore {
                        anchor: cross_surface_anchor(&fresh),
                        external: false,
                    });
                    self.reading.source_recapture_after_layout = false;
                }
                self.publish_reading_anchor_to_process_state(cx);
            }
            self.reading.last_layout_offset_y = Some(actual_y);
            return;
        }
        // 活动表格单元格仍在视口内时，阅读锚点校正不得把视口移离正在编辑的行；
        // 行高变化由列表锚点与单元格揭示处理，下一稳定帧再以当前视口刷新锚点，
        // 避免陈旧表格行探针或重映射把视口跳到其它切片。
        if let Some((row_top, row_height)) = self.active_table_cell_row_window_bounds(cx) {
            let row_bottom = row_top + row_height.max(1.0);
            let viewport_top = f32::from(bounds.top());
            let viewport_bottom = f32::from(bounds.bottom());
            if row_bottom > viewport_top && row_top < viewport_bottom {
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
