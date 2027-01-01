// @author kongweiguang

//! Markdown 渲染列（Live / Preview）完整鼠标跨块拖拽选区与视觉高亮投影（RC6）。
//!
//! 设计约束：
//! - 跨块选区统一以各块稳定 `selectable_clean_text()` 字节偏移建模，避免聚焦块展开 `**`/`[]()` 时偏移漂移；
//! - 每次跨块选区变化（鼠标跨块拖拽或 `Ctrl+A`）都会实时投影到各可见块的 `editor_selection_range`，
//!   保证视觉高亮、状态栏字符统计与 `Ctrl+C`/`CopyAsMarkdown` 复制内容严格一致；
//! - 单击新位置或按 `Escape` 时干净清空跨块选区与全部块级投影。

use std::collections::HashMap;
use std::ops::Range;

use gpui::{App, Context, Entity, EntityId, MouseDownEvent, MouseMoveEvent, Pixels, Point, Window};

use crate::blocks::{Block, BlockKind, PointerSelectionGranularity};

use super::status_metrics::clamp_char_boundary;
use super::{CrossBlockSelection, MarkdownView};

/// 渲染列跨块拖拽的粒度模式（单击按字符、双击按词、三击按块）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PointerDragGranularity {
    Char,
    Word,
    Block,
}

/// 渲染列鼠标跨块拖拽会话状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PointerBlockDragSession {
    pub(crate) anchor_block: EntityId,
    pub(crate) anchor_clean_offset: usize,
    pub(crate) anchor_unit: Range<usize>,
    pub(crate) granularity: PointerDragGranularity,
    pub(crate) crossed_blocks: bool,
}

impl MarkdownView {
    /// 按虚拟行计划的逻辑顺序返回可见块稳定记录身份与所属根序号；不创建离屏实体。
    pub(super) fn virtual_logical_block_records(&self) -> Vec<(uuid::Uuid, usize)> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let plan = self.rendered_virtual.plan();
        for row in plan.rows() {
            for id in row.body.block_ids() {
                if !seen.insert(id.record_id) {
                    continue;
                }
                if let Some(&root_index) = self.virtual_record_root_index.get(&id.record_id) {
                    out.push((uuid::Uuid::from_u128(id.record_id), root_index));
                }
            }
        }
        if out.is_empty() {
            for meta in self.tree.virtual_visible_block_metas(None) {
                if seen.insert(meta.record_id.as_u128()) {
                    out.push((meta.record_id, meta.root_index));
                }
            }
        }
        out
    }

    /// 获取逻辑块纯文本：已物化读实体，未物化直接读投影轻量节点；不触发整树升级。
    pub(super) fn virtual_logical_block_text(
        &self,
        record_id: uuid::Uuid,
        root_index: usize,
        cx: &App,
    ) -> String {
        if let Some(entity) = self.tree.block_entity_by_record_id(record_id) {
            return entity.read(cx).selectable_clean_text().to_owned();
        }
        self.tree
            .virtual_block_visible_text(root_index, record_id)
            .unwrap_or_default()
    }

    /// 获取逻辑块 Markdown：根级读权威快照范围，子块读投影节点语义，保证跨屏复制不漏内容。
    pub(super) fn virtual_logical_block_markdown(
        &self,
        record_id: uuid::Uuid,
        root_index: usize,
        cx: &App,
    ) -> String {
        if let Some(entity) = self.tree.block_entity_by_record_id(record_id) {
            return crate::tree::DocumentTree::markdown_text_for_roots(
                std::slice::from_ref(&entity),
                cx,
            );
        }
        self.tree
            .virtual_block_markdown(root_index, record_id)
            .unwrap_or_default()
    }

    /// 虚拟跨块选区按逻辑顺序读取文本与 Markdown，未加载中间块不丢失；返回有序片段列表。
    pub(super) fn virtual_selected_logical_blocks(
        &self,
        selection: &CrossBlockSelection,
        cx: &App,
    ) -> Vec<(uuid::Uuid, usize)> {
        let records = self.virtual_logical_block_records();
        let anchor_id = self
            .tree
            .block_entity_by_id(selection.anchor_block)
            .map(|entity| entity.read(cx).record.id)
            .or_else(|| self.tree.stable_block_record_id(selection.anchor_block))
            .or_else(|| {
                self.stable_cross_block_selection
                    .as_ref()
                    .map(|s| s.anchor_record_id)
            });
        let head_id = self
            .tree
            .block_entity_by_id(selection.head_block)
            .map(|entity| entity.read(cx).record.id)
            .or_else(|| self.tree.stable_block_record_id(selection.head_block))
            .or_else(|| {
                self.stable_cross_block_selection
                    .as_ref()
                    .map(|s| s.head_record_id)
            });
        let (Some(anchor_id), Some(head_id)) = (anchor_id, head_id) else {
            return Vec::new();
        };
        let Some(anchor_idx) = records.iter().position(|(id, _)| *id == anchor_id) else {
            return Vec::new();
        };
        let Some(head_idx) = records.iter().position(|(id, _)| *id == head_id) else {
            return Vec::new();
        };
        if anchor_idx <= head_idx {
            records[anchor_idx..=head_idx].to_vec()
        } else {
            let mut reversed = records[head_idx..=anchor_idx].to_vec();
            reversed.reverse();
            reversed
        }
    }

    /// 虚拟跨块选区文本抽取；与 legacy 按 "\n" 拼接保持一致，中间未物化块按范围读取。
    pub(super) fn extract_virtual_cross_block_selection_text(
        &self,
        selection: &CrossBlockSelection,
        cx: &App,
    ) -> Option<String> {
        let blocks = self.virtual_selected_logical_blocks(selection, cx);
        if blocks.is_empty() {
            return None;
        }
        let records = self.virtual_logical_block_records();
        let anchor_id = self
            .tree
            .stable_block_record_id(selection.anchor_block)
            .or_else(|| {
                self.tree
                    .block_entity_by_id(selection.anchor_block)
                    .map(|entity| entity.read(cx).record.id)
            })?;
        let head_id = self
            .tree
            .stable_block_record_id(selection.head_block)
            .or_else(|| {
                self.tree
                    .block_entity_by_id(selection.head_block)
                    .map(|entity| entity.read(cx).record.id)
            })?;
        let anchor_idx = records.iter().position(|(id, _)| *id == anchor_id)?;
        let head_idx = records.iter().position(|(id, _)| *id == head_id)?;
        let (start_off, end_off) = if anchor_idx <= head_idx {
            (selection.anchor_offset, selection.head_offset)
        } else {
            (selection.head_offset, selection.anchor_offset)
        };
        let count = blocks.len();
        if count == 1 {
            let (record_id, root) = blocks[0];
            let text = self.virtual_logical_block_text(record_id, root, cx);
            let lo = clamp_char_boundary(&text, start_off.min(end_off));
            let hi = clamp_char_boundary(&text, start_off.max(end_off));
            return (hi > lo).then(|| text[lo..hi].to_owned());
        }
        let mut out = String::new();
        for (index, (record_id, root)) in blocks.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            let text = self.virtual_logical_block_text(*record_id, *root, cx);
            if index == 0 {
                let start = clamp_char_boundary(&text, start_off);
                out.push_str(&text[start..]);
            } else if index + 1 == count {
                let end = clamp_char_boundary(&text, end_off);
                out.push_str(&text[..end]);
            } else {
                out.push_str(&text);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// 虚拟跨块选区 Markdown 片段列表；供 CopyAsMarkdown 与选区导出按原分隔拼接。
    pub(super) fn virtual_cross_block_selected_markdowns(
        &self,
        selection: &CrossBlockSelection,
        cx: &App,
    ) -> Vec<String> {
        self.virtual_selected_logical_blocks(selection, cx)
            .into_iter()
            .map(|(record_id, root)| self.virtual_logical_block_markdown(record_id, root, cx))
            .collect()
    }

    /// 将当前 `cross_block_selection` 实时投影到全部块的 `editor_selection_range` 以驱动视觉高亮。
    pub(super) fn sync_cross_block_selection_projection(&mut self, cx: &mut Context<Self>) {
        let mut projected: HashMap<EntityId, Range<usize>> = HashMap::new();
        if let Some(selection) = self.cross_block_selection.as_ref()
            && self.tree.is_virtual()
        {
            let records = self.virtual_logical_block_records();
            let anchor_record = self
                .tree
                .block_entity_by_id(selection.anchor_block)
                .map(|entity| entity.read(cx).record.id)
                .or_else(|| self.tree.stable_block_record_id(selection.anchor_block))
                .or_else(|| {
                    self.stable_cross_block_selection
                        .as_ref()
                        .map(|s| s.anchor_record_id)
                });
            let head_record = self
                .tree
                .block_entity_by_id(selection.head_block)
                .map(|entity| entity.read(cx).record.id)
                .or_else(|| self.tree.stable_block_record_id(selection.head_block))
                .or_else(|| {
                    self.stable_cross_block_selection
                        .as_ref()
                        .map(|s| s.head_record_id)
                });
            if let (Some(anchor_id), Some(head_id)) = (anchor_record, head_record)
                && let (Some(anchor_idx), Some(head_idx)) = (
                    records.iter().position(|(id, _)| *id == anchor_id),
                    records.iter().position(|(id, _)| *id == head_id),
                )
            {
                let (start_idx, start_off, end_idx, end_off) = if anchor_idx <= head_idx {
                    (
                        anchor_idx,
                        selection.anchor_offset,
                        head_idx,
                        selection.head_offset,
                    )
                } else {
                    (
                        head_idx,
                        selection.head_offset,
                        anchor_idx,
                        selection.anchor_offset,
                    )
                };
                let materialized = self.tree.visible_blocks().to_vec();
                for item in materialized {
                    let record_id = item.entity.read(cx).record.id;
                    let Some(idx) = records.iter().position(|(id, _)| *id == record_id) else {
                        continue;
                    };
                    if idx < start_idx || idx > end_idx {
                        continue;
                    }
                    let blk = item.entity.read(cx);
                    let clean_text = blk.selectable_clean_text();
                    let clean_len = clean_text.len();
                    let clean_range = if idx == start_idx && idx == end_idx {
                        let lo = clamp_char_boundary(clean_text, start_off.min(end_off));
                        let hi = clamp_char_boundary(clean_text, start_off.max(end_off));
                        lo..hi
                    } else if idx == start_idx {
                        clamp_char_boundary(clean_text, start_off)..clean_len
                    } else if idx == end_idx {
                        0..clamp_char_boundary(clean_text, end_off)
                    } else {
                        0..clean_len
                    };
                    let display_range = if blk.uses_rendered_html_selection() {
                        clean_range
                    } else {
                        blk.clean_to_current_range(clean_range)
                    };
                    if !display_range.is_empty() {
                        projected.insert(item.entity.entity_id(), display_range);
                    }
                }
            }
        }
        if let Some(selection) = self.cross_block_selection.as_ref()
            && !self.tree.is_virtual()
        {
            let visible = self.visible_blocks_after_folds(cx);
            if let (Some(anchor_idx), Some(head_idx)) = (
                visible
                    .iter()
                    .position(|item| item.entity.entity_id() == selection.anchor_block),
                visible
                    .iter()
                    .position(|item| item.entity.entity_id() == selection.head_block),
            ) {
                let (start_idx, start_off, end_idx, end_off) = if anchor_idx <= head_idx {
                    (
                        anchor_idx,
                        selection.anchor_offset,
                        head_idx,
                        selection.head_offset,
                    )
                } else {
                    (
                        head_idx,
                        selection.head_offset,
                        anchor_idx,
                        selection.anchor_offset,
                    )
                };
                for (idx, item) in visible.iter().enumerate().take(end_idx + 1).skip(start_idx) {
                    let blk = item.entity.read(cx);
                    let clean_text = blk.selectable_clean_text();
                    let clean_len = clean_text.len();
                    let clean_range = if idx == start_idx && idx == end_idx {
                        let lo = clamp_char_boundary(clean_text, start_off.min(end_off));
                        let hi = clamp_char_boundary(clean_text, start_off.max(end_off));
                        lo..hi
                    } else if idx == start_idx {
                        clamp_char_boundary(clean_text, start_off)..clean_len
                    } else if idx == end_idx {
                        0..clamp_char_boundary(clean_text, end_off)
                    } else {
                        0..clean_len
                    };
                    let display_range = if blk.uses_rendered_html_selection() {
                        clean_range
                    } else {
                        blk.clean_to_current_range(clean_range)
                    };
                    if !display_range.is_empty() {
                        projected.insert(item.entity.entity_id(), display_range);
                    }
                }
            }
        }

        let all_blocks: Vec<Entity<Block>> = self
            .tree
            .visible_blocks()
            .iter()
            .map(|item| item.entity.clone())
            .collect();
        for block in all_blocks {
            let target = projected.get(&block.entity_id()).cloned();
            if block.read(cx).editor_selection_range != target {
                block.update(cx, |blk, cx| {
                    blk.editor_selection_range = target;
                    cx.notify();
                });
            }
        }
    }

    /// 同步 `cross_block_selection` 到稳定 UUID 镜像，保证虚拟视口驱逐后仍可定位端点。
    pub(super) fn sync_stable_cross_block_selection(&mut self, cx: &App) {
        let Some(selection) = self.cross_block_selection.as_ref() else {
            self.stable_cross_block_selection = None;
            return;
        };
        let resolve_record_id = |entity_id: EntityId, fallback: Option<uuid::Uuid>| {
            self.tree
                .block_entity_by_id(entity_id)
                .map(|entity| entity.read(cx).record.id)
                .or_else(|| self.tree.stable_block_record_id(entity_id))
                .or(fallback)
        };
        let prev = self.stable_cross_block_selection.as_ref();
        let (Some(anchor_record_id), Some(head_record_id)) = (
            resolve_record_id(selection.anchor_block, prev.map(|s| s.anchor_record_id)),
            resolve_record_id(selection.head_block, prev.map(|s| s.head_record_id)),
        ) else {
            return;
        };
        let selection_snapshot = self.document.selection();
        let start = selection_snapshot
            .anchor
            .byte_offset
            .min(selection_snapshot.head.byte_offset) as usize;
        let end = selection_snapshot
            .anchor
            .byte_offset
            .max(selection_snapshot.head.byte_offset) as usize;
        let doc_byte_range = (end > start).then_some(start..end);
        self.stable_cross_block_selection = Some(super::StableCrossBlockSelection {
            anchor_record_id,
            anchor_offset: selection.anchor_offset,
            head_record_id,
            head_offset: selection.head_offset,
            doc_byte_range,
        });
    }

    /// 虚拟块重新物化或实体映射变化后，按稳定 UUID 镜像恢复瞬时 `EntityId`。
    pub(super) fn rebind_cross_block_selection_from_stable(&mut self, cx: &App) {
        let Some(stable) = self.stable_cross_block_selection.clone() else {
            return;
        };
        let Some(selection) = self.cross_block_selection.as_mut() else {
            return;
        };
        if let Some(anchor) = self.tree.block_entity_by_record_id(stable.anchor_record_id) {
            selection.anchor_block = anchor.entity_id();
        }
        if let Some(head) = self.tree.block_entity_by_record_id(stable.head_record_id) {
            selection.head_block = head.entity_id();
        }
        let _ = cx;
    }

    /// 清空跨块选区、拖拽会话及所有块的投影选区高亮。
    pub fn clear_cross_block_selection(&mut self, cx: &mut Context<Self>) {
        let had_cross = self.cross_block_selection.take().is_some();
        self.stable_cross_block_selection = None;
        self.pointer_block_drag = None;
        self.sync_cross_block_selection_projection(cx);
        if had_cross {
            self.sync_live_cursor_and_selection(cx);
            cx.notify();
        }
    }

    /// 全选当前可见渲染列中的所有块并立即投影视觉高亮（供 `Ctrl+A` 与右键全选复用）。
    pub(super) fn select_all_rendered_blocks(&mut self, cx: &mut Context<Self>) -> bool {
        if self.tree.is_virtual() {
            let records = self.virtual_logical_block_records();
            let (Some((first_record, first_root)), Some((last_record, last_root))) =
                (records.first().copied(), records.last().copied())
            else {
                return false;
            };
            let _ = self.materialize_virtual_root_now(first_root, cx);
            let _ = self.materialize_virtual_root_now(last_root, cx);
            let Some(first) = self
                .tree
                .block_entity_by_record_id(first_record)
                .or_else(|| self.tree.virtual_materialized_root(first_root))
            else {
                return false;
            };
            let Some(last) = self
                .tree
                .block_entity_by_record_id(last_record)
                .or_else(|| self.tree.virtual_materialized_root(last_root))
            else {
                return false;
            };
            let last_len = self
                .virtual_logical_block_text(last_record, last_root, cx)
                .len();
            self.pointer_block_drag = None;
            self.set_cross_block_selection(
                Some(CrossBlockSelection {
                    anchor_block: first.entity_id(),
                    anchor_offset: 0,
                    head_block: last.entity_id(),
                    head_offset: last_len,
                }),
                cx,
            );
            return true;
        }
        let visible = self.visible_blocks_after_folds(cx);
        let (Some(first), Some(last)) = (visible.first(), visible.last()) else {
            return false;
        };
        let last_len = last.entity.read(cx).selectable_clean_text().len();
        self.pointer_block_drag = None;
        self.set_cross_block_selection(
            Some(CrossBlockSelection {
                anchor_block: first.entity.entity_id(),
                anchor_offset: 0,
                head_block: last.entity.entity_id(),
                head_offset: last_len,
            }),
            cx,
        );
        true
    }

    /// 渲染列左键按下：清除旧跨块选区，确保点击块获得焦点并在非表格文本块上记录跨块拖拽锚点。
    pub(super) fn handle_rendered_pointer_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.modifiers.secondary(cx) {
            return;
        }
        self.pending_context_paste_target = None;
        self.clear_cross_block_selection(cx);

        let Some((_, target_entity, clean_offset)) =
            self.resolve_rendered_pointer_target(event.position, cx)
        else {
            return;
        };
        if target_entity.read(cx).kind() == BlockKind::Table {
            return;
        }

        let target_id = target_entity.entity_id();
        self.active_block_id = Some(target_id);
        let focus_handle = target_entity.read(cx).focus_handle.clone();
        if !focus_handle.is_focused(window) {
            window.focus(&focus_handle, cx);
        }
        self.clear_other_blocks_local_selection(target_id, cx);

        let (granularity, anchor_unit) = {
            let blk = target_entity.read(cx);
            match event.click_count {
                2 => (
                    PointerDragGranularity::Word,
                    blk.pointer_selection_unit_range(
                        clean_offset,
                        PointerSelectionGranularity::Word,
                    ),
                ),
                3.. => (
                    PointerDragGranularity::Block,
                    0..blk.selectable_clean_text().len(),
                ),
                _ => (PointerDragGranularity::Char, clean_offset..clean_offset),
            }
        };
        self.pointer_block_drag = Some(PointerBlockDragSession {
            anchor_block: target_id,
            anchor_clean_offset: clean_offset,
            anchor_unit,
            granularity,
            crossed_blocks: false,
        });
    }

    /// 渲染列鼠标拖拽移动：一旦指针越出锚点块，即实时生成并投影双向跨块选区。
    pub(super) fn handle_rendered_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if self.pointer_block_drag.is_none() {
            return;
        }
        if !event.dragging() {
            self.pointer_block_drag = None;
            return;
        }
        self.update_cross_block_drag_at(event.position, cx);
    }

    /// 根据当前窗口坐标更新跨块拖拽选区（同时暴露给集成测试验证几何跨块选区链路）。
    pub fn update_cross_block_drag_at(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(mut session) = self.pointer_block_drag.clone() else {
            return;
        };
        let Some((head_idx, head_entity, head_clean_offset)) =
            self.resolve_rendered_pointer_target(position, cx)
        else {
            return;
        };
        let head_id = head_entity.entity_id();
        if head_id == session.anchor_block && !session.crossed_blocks {
            return;
        }
        session.crossed_blocks = true;
        self.pointer_block_drag = Some(session.clone());

        if let Some(anchor_block) = self.tree.block_entity_by_id(session.anchor_block) {
            anchor_block.update(cx, |blk, _| {
                blk.end_pointer_selection_session();
            });
        }

        let visible = self.visible_blocks_after_folds(cx);
        let Some(anchor_idx) = visible
            .iter()
            .position(|item| item.entity.entity_id() == session.anchor_block)
        else {
            self.pointer_block_drag = None;
            return;
        };

        let (anchor_offset, head_offset) = match session.granularity {
            PointerDragGranularity::Char => (session.anchor_clean_offset, head_clean_offset),
            PointerDragGranularity::Word => {
                let head_unit = head_entity.read(cx).pointer_selection_unit_range(
                    head_clean_offset,
                    PointerSelectionGranularity::Word,
                );
                if head_idx > anchor_idx
                    || (head_idx == anchor_idx && head_clean_offset >= session.anchor_unit.end)
                {
                    (session.anchor_unit.start, head_unit.end)
                } else if head_idx < anchor_idx
                    || (head_idx == anchor_idx && head_clean_offset < session.anchor_unit.start)
                {
                    (session.anchor_unit.end, head_unit.start)
                } else {
                    (session.anchor_unit.start, session.anchor_unit.end)
                }
            }
            PointerDragGranularity::Block => {
                let head_len = head_entity.read(cx).selectable_clean_text().len();
                if head_idx >= anchor_idx {
                    (0, head_len)
                } else {
                    (session.anchor_unit.end, 0)
                }
            }
        };

        self.set_cross_block_selection(
            Some(CrossBlockSelection {
                anchor_block: session.anchor_block,
                anchor_offset,
                head_block: head_id,
                head_offset,
            }),
            cx,
        );
    }

    /// 结束渲染列跨块鼠标拖拽会话。
    pub(super) fn handle_rendered_pointer_up(&mut self) {
        self.pointer_block_drag = None;
    }

    /// 清除非当前点击块的局部单块选区，同时覆盖表格单元格，避免 Preview 或右键换块后残留多个高亮块。
    pub(super) fn clear_other_blocks_local_selection(
        &self,
        keep_block: EntityId,
        cx: &mut Context<Self>,
    ) {
        let mut blocks: Vec<Entity<Block>> = self
            .tree
            .visible_blocks()
            .iter()
            .map(|item| item.entity.clone())
            .collect();
        blocks.extend(
            self.table_cells
                .values()
                .map(|binding| binding.cell.clone()),
        );
        for block in blocks {
            if block.entity_id() == keep_block {
                continue;
            }
            if !block.read(cx).selected_range.is_empty() {
                block.update(cx, |blk, cx| {
                    let caret = blk.cursor_offset();
                    blk.selected_range = caret..caret;
                    blk.selection_reversed = false;
                    cx.notify();
                });
            }
        }
    }

    /// 判断右键命中的块、偏移与指针几何是否仍落在既有跨块选区内；边界偏移必须由块内
    /// 选区高亮几何复核，避免选区左右缘外紧邻右键误保留选区导致粘贴覆盖。
    pub(super) fn cross_block_selection_contains_hit(
        &self,
        selection: &CrossBlockSelection,
        entity_id: EntityId,
        position: Point<Pixels>,
        clean_offset: usize,
        cx: &App,
    ) -> bool {
        if selection.anchor_block == selection.head_block {
            let range = selection.anchor_offset.min(selection.head_offset)
                ..selection.anchor_offset.max(selection.head_offset);
            return entity_id == selection.anchor_block
                && !range.is_empty()
                && clean_offset >= range.start
                && clean_offset <= range.end
                && self
                    .editable_block_by_id(entity_id, cx)
                    .is_some_and(|block| {
                        block.read(cx).pointer_in_clean_selection(position, &range)
                    });
        }
        let positions: Option<(usize, usize, usize)> = (|| -> Option<(usize, usize, usize)> {
            if self.tree.is_virtual() {
                let records = self.virtual_logical_block_records();
                let key_for = |id: EntityId| -> Option<uuid::Uuid> {
                    self.tree
                        .block_entity_by_id(id)
                        .map(|block| block.read(cx).record.id)
                        .or_else(|| self.tree.stable_block_record_id(id))
                };
                let position = |id: EntityId| -> Option<usize> {
                    let key = key_for(id)?;
                    records.iter().position(|(record_id, _)| *record_id == key)
                };
                Some((
                    position(selection.anchor_block)?,
                    position(selection.head_block)?,
                    position(entity_id)?,
                ))
            } else {
                let visible = self.visible_blocks_after_folds(cx);
                let position = |id: EntityId| {
                    visible
                        .iter()
                        .position(|item| item.entity.entity_id() == id)
                };
                Some((
                    position(selection.anchor_block)?,
                    position(selection.head_block)?,
                    position(entity_id)?,
                ))
            }
        })();
        let Some((anchor_idx, head_idx, hit_idx)) = positions else {
            return false;
        };
        let (start_idx, start_off, end_idx, end_off) = if anchor_idx <= head_idx {
            (
                anchor_idx,
                selection.anchor_offset,
                head_idx,
                selection.head_offset,
            )
        } else {
            (
                head_idx,
                selection.head_offset,
                anchor_idx,
                selection.anchor_offset,
            )
        };
        if hit_idx < start_idx || hit_idx > end_idx {
            return false;
        }
        if hit_idx == start_idx {
            if clean_offset < start_off {
                return false;
            }
            if clean_offset > start_off {
                return true;
            }
            let Some(block) = self.editable_block_by_id(entity_id, cx) else {
                return false;
            };
            let block_len = block.read(cx).selectable_clean_text().len();
            return start_off < block_len
                && block
                    .read(cx)
                    .pointer_in_clean_selection(position, &(start_off..block_len));
        }
        if hit_idx == end_idx {
            if clean_offset > end_off {
                return false;
            }
            if clean_offset < end_off {
                return true;
            }
            let Some(block) = self.editable_block_by_id(entity_id, cx) else {
                return false;
            };
            return end_off > 0
                && block
                    .read(cx)
                    .pointer_in_clean_selection(position, &(0..end_off));
        }
        true
    }

    /// 将窗口鼠标坐标命中到渲染列中的最近可见块及其稳定 clean 字节偏移。
    fn resolve_rendered_pointer_target(
        &self,
        position: Point<Pixels>,
        cx: &App,
    ) -> Option<(usize, Entity<Block>, usize)> {
        let visible = self.visible_blocks_after_folds(cx);
        let rendered_rows = self.rendered_virtual.rendered_row_indices();
        let filter_rendered = !rendered_rows.is_empty();
        let mut bounded = Vec::with_capacity(visible.len());
        for (idx, item) in visible.iter().enumerate() {
            if filter_rendered {
                let plan = self.rendered_virtual.plan();
                let row_indices: Vec<usize> = if self.tree.is_virtual() {
                    self.tree
                        .stable_block_record_id(item.entity.entity_id())
                        .and_then(|record_id| plan.block_id_for_record_id(record_id.as_u128()))
                        .map(|block_id| plan.row_indices_for_block(block_id).to_vec())
                        .unwrap_or_default()
                } else {
                    plan.row_indices_for_entity(item.entity.entity_id().as_u64())
                        .to_vec()
                };
                let rendered = row_indices
                    .iter()
                    .any(|row| self.rendered_virtual.is_row_rendered(*row));
                if !rendered {
                    continue;
                }
            }
            if let Some(bounds) = item.entity.read(cx).visual_bounds() {
                bounded.push((idx, item.entity.clone(), bounds));
            }
        }
        let first = bounded.first()?;
        if position.y < first.2.top() {
            return Some((first.0, first.1.clone(), 0));
        }
        let last = bounded.last()?;
        if position.y > last.2.bottom() {
            let len = last.1.read(cx).selectable_clean_text().len();
            return Some((last.0, last.1.clone(), len));
        }

        if let Some((idx, entity, _)) = bounded
            .iter()
            .find(|(_, _, bounds)| position.y >= bounds.top() && position.y <= bounds.bottom())
        {
            let blk = entity.read(cx);
            let display_off = blk.index_for_mouse_position(position);
            let clean_off = blk.pointer_clean_offset(display_off);
            return Some((*idx, entity.clone(), clean_off));
        }

        // 落在两个相邻块之间的纵向间距内：按垂直距离就近归属至上方块尾或下方块首。
        let nearest = bounded.iter().min_by(|a, b| {
            let da = vertical_distance(position.y, a.2.top(), a.2.bottom());
            let db = vertical_distance(position.y, b.2.top(), b.2.bottom());
            da.total_cmp(&db)
        })?;
        let blk = nearest.1.read(cx);
        let offset = if position.y >= nearest.2.bottom() {
            blk.selectable_clean_text().len()
        } else {
            0
        };
        Some((nearest.0, nearest.1.clone(), offset))
    }
}

fn vertical_distance(y: Pixels, top: Pixels, bottom: Pixels) -> f32 {
    if y < top {
        f32::from(top - y)
    } else if y > bottom {
        f32::from(y - bottom)
    } else {
        0.0
    }
}
