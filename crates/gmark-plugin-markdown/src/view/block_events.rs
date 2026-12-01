// @author kongweiguang

//! 富文本 `BlockEvent` 订阅路由：结构编辑提交、折叠切换、表格列宽与 `OverlayStack` 请求转发。

use gmark_workbench::OverlayRequest;
use gpui::{AppContext as _, Context, Entity, EntityId, Window};

use crate::blocks::{Block, BlockEvent, BlockKind, BlockRecord};
use crate::link_completion::{
    WorkspaceLinkCompletionState, detect_workspace_link_trigger, format_completed_markdown_link,
    rank_workspace_link_candidates, workspace_link_block_kind,
};
use crate::markdown::table::TableAxisKind;
use crate::view_state::SharedMarkdownViewState;

use super::MarkdownView;
use super::overlays::{build_diagram_overlay_request, build_table_axis_context_menu_request};

impl MarkdownView {
    /// 为 `DocumentTree` 中所有可见块与表格单元格重新建立 `BlockEvent` 订阅。
    pub(super) fn resubscribe_blocks(&mut self, cx: &mut Context<Self>) {
        self.block_subscriptions.clear();
        let mut blocks: Vec<Entity<Block>> = self
            .tree
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect();
        blocks.extend(
            self.table_cells
                .values()
                .map(|binding| binding.cell.clone()),
        );
        for block in blocks {
            let entity_id = block.entity_id();
            let sub = cx.subscribe(&block, move |this, block, event, cx| {
                this.handle_block_event(entity_id, block, event, cx);
            });
            self.block_subscriptions.push(sub);
        }
    }

    /// 消费单个块（含表格单元格）发射的 `BlockEvent`，并将变更回写共享文档或更新视图状态。
    fn handle_block_event(
        &mut self,
        entity_id: EntityId,
        block: Entity<Block>,
        event: &BlockEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            BlockEvent::Changed => {
                self.active_block_id = Some(entity_id);
                if let Some(binding) = self.table_cells.get(&entity_id).cloned() {
                    self.sync_table_record_from_runtime(&binding.table_block, cx);
                }
                self.refresh_workspace_link_completion(&block, cx);
                self.commit_tree_to_shared_document(cx);
            }
            BlockEvent::SelectionChanged | BlockEvent::RequestFocus => {
                self.active_block_id = Some(entity_id);
                self.refresh_workspace_link_completion(&block, cx);
                self.bump_accessibility_revision();
                cx.notify();
            }
            BlockEvent::ToggleTaskChecked if !self.is_rendered_read_only() => {
                block.update(cx, |blk, cx| {
                    if let BlockKind::TaskListItem { checked } = &mut blk.record.kind {
                        *checked = !*checked;
                        cx.notify();
                    }
                });
                self.commit_tree_to_shared_document(cx);
            }
            BlockEvent::RequestToggleCollapse { key, heading } => {
                self.toggle_rendered_collapse(key, *heading, cx);
            }
            BlockEvent::TableColumnLayoutChanged { key, fractions } => {
                self.view_state
                    .table_column_widths
                    .insert(key.clone(), fractions.clone());
                if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
                    shared.set_table_layout(self.tab_state_id, key.clone(), fractions.clone());
                }
                cx.notify();
            }
            BlockEvent::ResetTableColumnLayout { key } => {
                self.view_state.table_column_widths.remove(key);
                if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
                    shared.remove_table_layout(self.tab_state_id, key);
                }
                self.apply_presentation_state_to_blocks(cx);
                cx.notify();
            }
            BlockEvent::RequestNewline {
                trailing,
                insert_before,
                ..
            } if !self.is_rendered_read_only() => {
                self.insert_sibling_after_block(entity_id, trailing.clone(), *insert_before, cx);
            }
            BlockEvent::RequestDelete
                if !self.is_rendered_read_only() && self.tree.root_count() > 1 =>
            {
                let _ = self.tree.remove_block_by_id_raw(entity_id, cx);
                self.tree.rebuild_metadata_and_snapshot(cx);
                self.resubscribe_blocks(cx);
                self.commit_tree_to_shared_document(cx);
            }
            BlockEvent::RequestRenderedSelectAll => {
                let visible = self.visible_blocks_after_folds(cx);
                if let (Some(first), Some(last)) = (visible.first(), visible.last()) {
                    let last_len = last.entity.read(cx).display_text().len();
                    self.cross_block_selection = Some(super::CrossBlockSelection {
                        anchor_block: first.entity.entity_id(),
                        anchor_offset: 0,
                        head_block: last.entity.entity_id(),
                        head_offset: last_len,
                    });
                    cx.notify();
                }
            }
            BlockEvent::RequestJumpToTocHeading { target } => {
                self.active_block_id = Some(*target);
                self.bump_accessibility_revision();
                cx.notify();
            }
            BlockEvent::RequestJumpToFootnoteDefinition { id } => {
                self.jump_to_footnote_definition(id, cx);
            }
            BlockEvent::RequestJumpToFootnoteBackref { id } => {
                self.jump_to_footnote_backref(id, cx);
            }
            BlockEvent::RequestOpenMermaidOverlay { .. } => {
                self.queue_overlay_request(build_diagram_overlay_request(
                    "Mermaid Diagram",
                    "mermaid",
                ));
                cx.notify();
            }
            BlockEvent::RequestAppendTableColumn => {
                self.append_table_column(&block, cx);
            }
            BlockEvent::RequestAppendTableRow => {
                self.append_table_row(&block, cx);
            }
            BlockEvent::RequestTableAxisPreview {
                kind,
                index,
                hovered,
            } => {
                self.preview_table_axis(entity_id, *kind, *index, *hovered, cx);
            }
            BlockEvent::RequestOpenTableAxisMenu {
                kind,
                index,
                position,
            } => {
                self.select_table_axis(entity_id, *kind, *index, cx);
                let request = build_table_axis_context_menu_request(
                    *kind,
                    *index,
                    f32::from(position.x),
                    f32::from(position.y),
                    self.is_editing_blocked(),
                );
                self.queue_overlay_request(request);
                cx.notify();
            }
            _ => {}
        }
    }

    /// 切换指定标题或 Callout 的仅渲染态折叠状态（绝不回写 Markdown 源码）。
    pub fn toggle_rendered_collapse(
        &mut self,
        key: &str,
        heading: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let next = if heading {
            let entry = self
                .view_state
                .collapsed_headings
                .entry(key.to_owned())
                .or_insert(false);
            *entry = !*entry;
            *entry
        } else {
            let entry = self
                .view_state
                .collapsed_callouts
                .entry(key.to_owned())
                .or_insert(false);
            *entry = !*entry;
            *entry
        };
        if let Some(shared) = cx.try_global::<SharedMarkdownViewState>() {
            if heading {
                shared.set_heading_collapsed(self.tab_state_id, key.to_owned(), next);
            } else {
                shared.set_callout_collapsed(self.tab_state_id, key.to_owned(), next);
            }
        }
        self.apply_presentation_state_to_blocks(cx);
        self.bump_accessibility_revision();
        cx.notify();
        next
    }

    /// 检测活动块中是否存在 `[[query` 触发前缀，自动刷新候选并入队 `OverlayStack` 展示或收起请求。
    pub fn refresh_workspace_link_completion(
        &mut self,
        block: &Entity<Block>,
        cx: &mut Context<Self>,
    ) {
        let had_completion = self.link_completion.is_some();
        self.link_completion = None;

        let next_state = self.compute_workspace_link_completion(block, cx);
        if let Some((state, anchor_x, anchor_y)) = next_state {
            let request = state.to_overlay_request(anchor_x, anchor_y);
            self.link_completion = Some(state);
            self.queue_overlay_request(request);
            cx.notify();
        } else if had_completion {
            self.queue_overlay_request(OverlayRequest::DismissTransient);
            cx.notify();
        }
    }

    fn compute_workspace_link_completion(
        &self,
        block: &Entity<Block>,
        cx: &Context<Self>,
    ) -> Option<(WorkspaceLinkCompletionState, f32, f32)> {
        if self.view_mode != super::MarkdownViewMode::Live || self.is_editing_blocked() {
            return None;
        }
        let current_file = self.file_path.as_ref()?;
        let block_ref = block.read(cx);
        if !workspace_link_block_kind(&block_ref.kind()) || !block_ref.selected_range.is_empty() {
            return None;
        }
        let caret = block_ref.current_to_clean_offset(block_ref.selected_range.end);
        let text = block_ref.record.title.visible_text();
        if block_ref
            .record
            .title
            .attributes_for_insertion_at(caret)
            .style
            .code
        {
            return None;
        }
        let (trigger_range, query) = detect_workspace_link_trigger(&text, caret)?;
        let provider = self.workspace_markdown_provider.as_ref()?;
        let (root, paths) = provider()?;
        if !current_file.starts_with(&root) {
            return None;
        }
        let candidates = rank_workspace_link_candidates(&root, paths, current_file, &query);
        if candidates.is_empty() {
            return None;
        }
        let (anchor_x, anchor_y) = block_ref
            .last_bounds
            .map(|bounds| (f32::from(bounds.origin.x), f32::from(bounds.bottom())))
            .unwrap_or((120.0, 200.0));
        Some((
            WorkspaceLinkCompletionState {
                block_id: block.entity_id(),
                base_revision: self.document.revision(),
                trigger_range,
                selected: 0,
                candidates,
            },
            anchor_x,
            anchor_y,
        ))
    }

    /// 接受指定索引的工作区链接补全候选，将其替换为相对 Markdown 链接并同步共享文档。
    pub fn accept_workspace_link_completion(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.link_completion.clone() else {
            return false;
        };
        if self.document.revision() != state.base_revision {
            self.link_completion = None;
            return false;
        }
        let Some(candidate) = state.candidates.get(index) else {
            self.link_completion = None;
            return false;
        };
        let Some(current_file) = self.file_path.as_ref() else {
            self.link_completion = None;
            return false;
        };
        let Some(markdown) = format_completed_markdown_link(current_file, candidate) else {
            self.link_completion = None;
            return false;
        };
        let Some(block) = self.tree.block_entity_by_id(state.block_id) else {
            self.link_completion = None;
            return false;
        };
        block.update(cx, |blk, cx| {
            blk.replace_text_in_visible_range(
                state.trigger_range.clone(),
                &markdown,
                None,
                false,
                cx,
            );
        });
        self.link_completion = None;
        self.commit_tree_to_shared_document(cx);
        true
    }

    /// 在指定窗口坐标请求 `Workbench` `OverlayStack` 展示表格轴右键菜单。
    pub fn open_table_axis_context_menu(
        &self,
        kind: TableAxisKind,
        index: usize,
        anchor_x: f32,
        anchor_y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = build_table_axis_context_menu_request(
            kind,
            index,
            anchor_x,
            anchor_y,
            self.is_editing_blocked(),
        );
        self.emit_pane_event(
            gmark_workbench::PaneItemEvent::RequestOverlay {
                item_id: self.item_id,
                request,
            },
            window,
            cx,
        );
    }

    fn insert_sibling_after_block(
        &mut self,
        entity_id: EntityId,
        trailing: crate::markdown::inline::InlineTextTree,
        insert_before: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(location) = self.tree.find_block_location(entity_id) else {
            return;
        };
        let next_kind = self
            .tree
            .block_entity_by_id(entity_id)
            .map(|blk| blk.read(cx).kind().newline_sibling_kind())
            .unwrap_or(BlockKind::Paragraph);
        let new_block = cx.new(|cx| Block::with_record(cx, BlockRecord::new(next_kind, trailing)));
        let new_id = new_block.entity_id();
        let insert_idx = if insert_before {
            location.index
        } else {
            location.index + 1
        };
        self.tree
            .insert_blocks_at(location.parent, insert_idx, vec![new_block], cx);
        self.active_block_id = Some(new_id);
        self.resubscribe_blocks(cx);
        self.commit_tree_to_shared_document(cx);
    }
}
