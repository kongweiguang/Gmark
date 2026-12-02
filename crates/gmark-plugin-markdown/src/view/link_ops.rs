// @author kongweiguang

//! `MarkdownView` 的 `[[` 工作区链接补全触发、候选排名与接受回写。

use gmark_plugin_sdk::OverlayRequest;
use gpui::{Context, Entity};

use crate::blocks::Block;
use crate::link_completion::{
    WorkspaceLinkCompletionState, detect_workspace_link_trigger, format_completed_markdown_link,
    rank_workspace_link_candidates, workspace_link_block_kind,
};

use super::MarkdownView;

impl MarkdownView {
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
            let chinese = crate::i18n::is_chinese(cx);
            let request = state.to_localized_overlay_request(anchor_x, anchor_y, chinese);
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
}
