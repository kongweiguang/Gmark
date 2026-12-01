// @author kongweiguang

//! 富文本 `BlockEvent` 订阅路由：结构编辑提交、折叠切换、表格列宽与 `OverlayStack` 请求转发。

use gmark_workbench::{DocumentCommand, OverlayMenuEntry};
use gpui::{AppContext as _, Context, Entity, EntityId, SharedString, Window};

use crate::blocks::{Block, BlockEvent, BlockKind, BlockRecord};
use crate::link_completion::{
    WorkspaceLinkCompletionState, detect_workspace_link_trigger, format_completed_markdown_link,
    rank_workspace_link_candidates, workspace_link_block_kind,
};
use crate::markdown::table::TableAxisKind;
use crate::view_state::SharedMarkdownViewState;

use super::MarkdownView;

impl MarkdownView {
    /// 为 `DocumentTree` 中所有可见块重新建立 `BlockEvent` 订阅。
    pub(super) fn resubscribe_blocks(&mut self, cx: &mut Context<Self>) {
        self.block_subscriptions.clear();
        let blocks: Vec<Entity<Block>> = self
            .tree
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.clone())
            .collect();
        for block in blocks {
            let entity_id = block.entity_id();
            let sub = cx.subscribe(&block, move |this, block, event, cx| {
                this.handle_block_event(entity_id, block, event, cx);
            });
            self.block_subscriptions.push(sub);
        }
    }

    /// 消费单个块发射的 `BlockEvent`，并将变更回写共享文档或更新视图状态。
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
            BlockEvent::RequestOpenMermaidOverlay { .. } => {
                self.status_message = Some("Mermaid diagram viewer requested".into());
                cx.notify();
            }
            BlockEvent::RequestOpenTableAxisMenu {
                kind,
                index,
                position,
            } => {
                self.status_message = Some(
                    format!(
                        "Table {} #{} menu at ({:.0}, {:.0})",
                        match kind {
                            TableAxisKind::Row => "row",
                            TableAxisKind::Column => "column",
                        },
                        index + 1,
                        f32::from(position.x),
                        f32::from(position.y)
                    )
                    .into(),
                );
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

    /// 检测活动块中是否存在 `[[query` 触发前缀并刷新工作区链接补全候选。
    pub fn refresh_workspace_link_completion(
        &mut self,
        block: &Entity<Block>,
        cx: &mut Context<Self>,
    ) {
        self.link_completion = None;
        if self.view_mode != super::MarkdownViewMode::Live || self.is_read_only() {
            return;
        }
        let Some(current_file) = self.file_path.as_ref() else {
            return;
        };
        let block_ref = block.read(cx);
        if !workspace_link_block_kind(&block_ref.kind()) || !block_ref.selected_range.is_empty() {
            return;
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
            return;
        }
        let Some((trigger_range, query)) = detect_workspace_link_trigger(&text, caret) else {
            return;
        };
        let Some(provider) = self.workspace_markdown_provider.as_ref() else {
            return;
        };
        let Some((root, paths)) = provider() else {
            return;
        };
        if !current_file.starts_with(&root) {
            return;
        }
        let candidates = rank_workspace_link_candidates(&root, paths, current_file, &query);
        if candidates.is_empty() {
            return;
        }
        self.link_completion = Some(WorkspaceLinkCompletionState {
            block_id: block.entity_id(),
            base_revision: self.document.revision(),
            trigger_range,
            selected: 0,
            candidates,
        });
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
        let label = match kind {
            TableAxisKind::Row => format!("Row {}", index + 1),
            TableAxisKind::Column => format!("Column {}", index + 1),
        };
        let items = vec![
            OverlayMenuEntry {
                id: SharedString::from("table-insert-dialog"),
                label: SharedString::from("Insert Table…"),
                shortcut: None,
                disabled: self.is_read_only(),
                danger: false,
                command: Some(DocumentCommand::Custom("markdown:table_insert:3x3".into())),
            },
            OverlayMenuEntry {
                id: SharedString::from("table-merge-fragments"),
                label: SharedString::from("Merge Table Fragments…"),
                shortcut: None,
                disabled: self.is_read_only(),
                danger: false,
                command: Some(DocumentCommand::Custom("markdown:table_merge".into())),
            },
        ];
        self.request_context_menu_overlay(
            Some(label.into()),
            anchor_x,
            anchor_y,
            items,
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
