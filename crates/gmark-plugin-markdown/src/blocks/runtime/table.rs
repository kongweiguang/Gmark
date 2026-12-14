// @author kongweiguang

//! Native table cell and axis runtime state.

use super::*;

impl Block {
    pub fn is_table_cell(&self) -> bool {
        self.table_cell_position.is_some()
    }

    pub fn table_cell_position(&self) -> Option<TableCellPosition> {
        self.table_cell_position
    }

    pub fn table_cell_alignment(&self) -> Option<TableColumnAlignment> {
        self.table_cell_alignment
    }

    pub fn text_align(&self) -> TextAlign {
        match self
            .table_cell_alignment()
            .unwrap_or(TableColumnAlignment::Default)
        {
            TableColumnAlignment::Default | TableColumnAlignment::Left => TextAlign::Left,
            TableColumnAlignment::Center => TextAlign::Center,
            TableColumnAlignment::Right => TextAlign::Right,
        }
    }

    pub fn set_table_cell_mode(
        &mut self,
        position: TableCellPosition,
        alignment: TableColumnAlignment,
    ) {
        self.table_cell_position = Some(position);
        self.table_cell_alignment = Some(alignment);
        self.edit_mode = EditMode::RenderedRich;
        self.clear_inline_projection();
        self.sync_render_cache();
    }

    /// 替换 cell 实体后标记视口待同步，确保新实体拿到所属正文的裁剪范围。
    ///
    /// 主目录第一阶段契约直接持有 `Option<TableRuntime>`，因此此处保留值的副本；
    /// 同时维护共享 `Arc` 供第二阶段虚拟表格切片逐帧借用，避免切片渲染复制整张表行表。
    pub fn set_table_runtime(&mut self, runtime: TableRuntime) {
        self.table_cells_toolbar_viewport_dirty = true;
        self.table_runtime_shared = Some(std::sync::Arc::new(runtime.clone()));
        self.table_runtime = Some(runtime);
        self.table_layout_measure_cache = None;
        self.table_intrinsic_cache = None;
    }

    /// 返回第二阶段渲染使用的共享表格运行时快照；未设置运行时时返回 `None`。
    ///
    /// 该入口仅供虚拟切片渲染与锚点/资源读取，不替代主目录按值字段的交易读取语义。
    pub(crate) fn shared_table_runtime(&self) -> Option<std::sync::Arc<TableRuntime>> {
        self.table_runtime_shared.clone()
    }

    /// 表格结构或单元格内容变化后清空自动测量缓存，避免复用旧列宽与固有宽度。
    pub(crate) fn invalidate_table_measure_cache(&mut self) {
        self.table_layout_measure_cache = None;
        self.table_intrinsic_cache = None;
    }

    pub fn set_table_column_layout(&mut self, layout: Option<TableColumnLayout>) {
        self.table_column_layout = layout;
    }

    /// 读取全表单元格测量实际执行次数；供回归验证切片/帧复用缓存。
    pub fn table_full_measure_count(&self) -> u64 {
        self.table_full_measure_count
    }

    /// 拖拽只保存本次起点与实际内容宽度；焦点由所属分隔线独立持有。
    pub fn start_table_column_resize(
        &mut self,
        boundary: usize,
        start_x: Pixels,
        table_width: f32,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() || self.table_column_layout.is_none() {
            return;
        }
        self.table_column_resize_session =
            self.table_column_layout
                .clone()
                .map(|start_layout| TableColumnResizeSession {
                    boundary,
                    start_x,
                    start_layout,
                    table_width: table_width.max(1.0),
                });
        cx.stop_propagation();
        cx.notify();
    }

    /// 只读切换立即阻止仍存活的拖拽会话修改列宽。
    pub fn update_table_column_resize(
        &mut self,
        pointer_x: Pixels,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_read_only() {
            return false;
        }
        let Some(session) = self.table_column_resize_session.as_ref() else {
            return false;
        };
        let mut next = session.start_layout.clone();
        let delta = f32::from(pointer_x - session.start_x);
        let minimum = 48.0;
        if !next.resize_boundary(session.boundary, delta, session.table_width, minimum) {
            return false;
        }
        if self.table_column_layout.as_ref() == Some(&next) {
            return false;
        }
        self.table_column_layout = Some(next.clone());
        if let Some(key) = self.table_view_key.as_ref() {
            cx.emit(BlockEvent::TableColumnLayoutChanged {
                key: key.to_string(),
                fractions: next.fractions(),
            });
        }
        cx.notify();
        true
    }

    /// 结束拖拽时清除会话，键盘焦点仍由当前分隔线持有。
    pub fn finish_table_column_resize(&mut self, cx: &mut Context<Self>) -> bool {
        let changed = self.table_column_resize_session.take().is_some();
        if changed {
            cx.notify();
        }
        changed
    }

    /// 丢失释放事件后以无按键的移动结束会话，避免后续拖选误改列宽。
    pub fn on_table_column_resize_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.dragging() {
            self.update_table_column_resize(event.position.x, cx);
        } else {
            self.finish_table_column_resize(cx);
        }
    }

    pub fn on_table_column_resize_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_table_column_resize(cx);
    }

    /// 复位会放弃当前拖拽，并同步已持久化的列宽状态。
    pub fn reset_table_column_layout(&mut self, cx: &mut Context<Self>) {
        if self.is_read_only() {
            return;
        }
        self.table_column_layout = None;
        self.table_column_resize_session = None;
        if let Some(key) = self.table_view_key.as_ref() {
            cx.emit(BlockEvent::ResetTableColumnLayout {
                key: key.to_string(),
            });
        }
        cx.notify();
    }

    /// 使用实际渲染宽度调整列宽，统一处理可配置快捷键对应的步长。
    pub fn resize_table_column_by_delta(
        &mut self,
        boundary: usize,
        content_width: f32,
        delta: f32,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() {
            return;
        }
        let Some(layout) = self.table_column_layout.clone() else {
            return;
        };
        let mut next = layout;
        if !next.resize_boundary(boundary, delta, content_width.max(1.0), 48.0) {
            return;
        }
        self.table_column_layout = Some(next.clone());
        if let Some(key) = self.table_view_key.as_ref() {
            cx.emit(BlockEvent::TableColumnLayoutChanged {
                key: key.to_string(),
                fractions: next.fractions(),
            });
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// 解除表格运行时关联时同时释放瞬态拖拽，避免旧文档状态泄漏。
    pub fn clear_table_runtime(&mut self) {
        self.table_runtime = None;
        self.table_runtime_shared = None;
        self.invalidate_table_measure_cache();
        self.table_axis_preview = None;
        self.table_axis_selection = None;
        self.table_axis_highlight = TableAxisHighlight::None;
        self.table_append_column_edge_hovered = false;
        self.table_append_column_hovered = false;
        self.table_append_column_zone_hovered = false;
        self.table_append_column_button_hovered = false;
        self.table_append_column_close_task = None;
        self.table_append_row_edge_hovered = false;
        self.table_append_row_hovered = false;
        self.table_append_row_zone_hovered = false;
        self.table_append_row_button_hovered = false;
        self.table_append_row_close_task = None;
        self.table_column_layout = None;
        self.table_view_key = None;
        self.table_column_resize_session = None;
        self.table_column_resize_focus_handles.clear();
    }

    pub fn set_table_axis_visual_state(
        &mut self,
        preview: Option<TableAxisMarker>,
        selection: Option<TableAxisMarker>,
    ) {
        self.table_axis_preview = preview;
        self.table_axis_selection = selection;
    }

    pub fn set_table_axis_highlight(&mut self, highlight: TableAxisHighlight) {
        self.table_axis_highlight = highlight;
    }
}
