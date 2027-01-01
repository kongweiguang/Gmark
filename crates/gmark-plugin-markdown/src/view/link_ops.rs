// @author kongweiguang

//! `MarkdownView` 的 Wiki 与标准 Markdown 链接补全触发、候选索引/排序、浮层投影与确认回写。
//!
//! Wiki (`[[`) 保持既有 Markdown 文档排名与接受语义；标准链接复用 `link_completion` 独立模型，
//! 在确认前复核共享文档 revision、DocumentId、文件身份、当前块/光标/选区、触发文本与索引代次。

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use gmark_plugin_sdk::OverlayRequest;
use gpui::{Bounds, Context, Entity, Pixels, Window};

use crate::blocks::Block;
use crate::link_completion::{
    MAX_TARGET_HEADING_BYTES, MarkdownHeading, MarkdownLinkTrigger, StandardLinkCandidate,
    StandardLinkCompletionContext, StandardLinkCompletionEdit, StandardLinkCompletionKind,
    StandardLinkCompletionSession, WorkspaceLinkCandidate, WorkspaceLinkCompletionState,
    WorkspaceLinkFileClass, WorkspaceLinkIndex, apply_standard_link_completion,
    compute_heading_anchors, detect_markdown_link_trigger, format_completed_markdown_link,
    path_is_within_root, rank_workspace_link_candidates, read_target_headings_bounded,
    same_workspace_file_path, workspace_link_block_kind,
};

use super::MarkdownView;

const COMPLETION_MENU_ROW_ESTIMATE: f32 = 34.0;
const COMPLETION_MENU_CHROME_ESTIMATE: f32 = 48.0;
const COMPLETION_MENU_MAX_HEIGHT_ESTIMATE: f32 = 320.0;
const COMPLETION_MENU_WIDTH_ESTIMATE: f32 = 240.0;
const COMPLETION_MENU_GAP: f32 = 4.0;

impl MarkdownView {
    /// 检测活动块中的 Wiki 或标准链接触发，自动刷新候选并入队 `OverlayStack` 展示或收起请求。
    pub fn refresh_workspace_link_completion(
        &mut self,
        block: &Entity<Block>,
        cx: &mut Context<Self>,
    ) {
        let had_completion = self.link_completion.is_some();
        self.link_completion = None;

        let next_state = self.compute_link_completion(block, cx);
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

    /// 从活动块生成 Wiki 或标准补全会话；仅 Live、非只读、非 IME 组合且无选区时触发。
    fn compute_link_completion(
        &self,
        block: &Entity<Block>,
        cx: &Context<Self>,
    ) -> Option<(WorkspaceLinkCompletionState, f32, f32)> {
        if self.view_mode != super::MarkdownViewMode::Live || self.is_editing_blocked() {
            return None;
        }
        let current_file = self.file_path.as_ref()?;
        let block_ref = block.read(cx);
        if !workspace_link_block_kind(&block_ref.kind())
            || !block_ref.selected_range.is_empty()
            || block_ref.has_ime_composition()
        {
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
        let trigger = detect_markdown_link_trigger(&text, caret)?;
        let provider = self.workspace_markdown_provider.as_ref()?;
        let (root, paths) = provider()?;
        if !path_is_within_root(&root, current_file) {
            return None;
        }
        let state = match trigger {
            MarkdownLinkTrigger::WorkspaceWiki { range, query } => {
                let markdown_paths = paths
                    .into_iter()
                    .filter(|path| {
                        matches!(
                            WorkspaceLinkIndex::classify_file(path),
                            WorkspaceLinkFileClass::Markdown
                        )
                    })
                    .collect();
                let candidates =
                    rank_workspace_link_candidates(&root, markdown_paths, current_file, &query);
                if candidates.is_empty() {
                    return None;
                }
                WorkspaceLinkCompletionState {
                    block_id: block.entity_id(),
                    base_revision: self.document.revision(),
                    trigger_range: range,
                    selected: 0,
                    candidates,
                    standard: None,
                }
            }
            MarkdownLinkTrigger::Standard(trigger) => {
                let index = workspace_index(&root, &paths);
                let target_document = if matches!(
                    &trigger.kind,
                    StandardLinkCompletionKind::TargetDocumentHeading { .. }
                ) {
                    index.resolve_target_document_path(current_file, &trigger)
                } else {
                    None
                };
                let target_is_current = target_document
                    .as_deref()
                    .is_some_and(|target| same_workspace_file_path(target, current_file));
                let current_headings = if matches!(
                    &trigger.kind,
                    StandardLinkCompletionKind::CurrentDocumentHeading
                ) || target_is_current
                {
                    self.current_document_headings(cx)
                } else {
                    Vec::new()
                };
                let target_headings = if let Some(target) = target_document.as_deref() {
                    if target_is_current {
                        current_headings.clone()
                    } else {
                        target_headings(target, false).unwrap_or_default()
                    }
                } else {
                    Vec::new()
                };
                let context = StandardLinkCompletionContext {
                    current_file,
                    current_headings: &current_headings,
                    target_headings: &target_headings,
                };
                let candidates = index.complete(&trigger, &context);
                if candidates.is_empty() {
                    return None;
                }
                let projected = candidates
                    .iter()
                    .map(|candidate| WorkspaceLinkCandidate {
                        title: candidate.title.clone(),
                        path: candidate.path.clone().unwrap_or_default(),
                        relative_workspace_path: candidate
                            .relative_workspace_path
                            .clone()
                            .or_else(|| candidate.anchor.clone())
                            .unwrap_or_else(|| candidate.destination.clone()),
                        disambiguate: candidate.disambiguate,
                    })
                    .collect();
                let trigger_range = trigger.syntax_range.clone();
                let index_generation = index.generation();
                let session = StandardLinkCompletionSession {
                    trigger,
                    candidates,
                    index_generation,
                    document_id: self.shared_document_id(),
                    document_identity: self.document.identity().ok(),
                    current_file: current_file.to_path_buf(),
                    caret,
                    target_document,
                };
                WorkspaceLinkCompletionState {
                    block_id: block.entity_id(),
                    base_revision: self.document.revision(),
                    trigger_range,
                    selected: 0,
                    candidates: projected,
                    standard: Some(session),
                }
            }
        };
        let candidate_count = state.candidates.len();
        let (anchor_x, anchor_y) = completion_overlay_anchor(
            block_ref.active_range_or_cursor_bounds(),
            block_ref.last_bounds,
            block_ref.selection_toolbar_viewport,
            candidate_count,
        );
        Some((state, anchor_x, anchor_y))
    }

    /// 从当前块树可见（虚拟模式含全部逻辑根）标题生成与真实跳转一致的去重锚点快照，
    /// 避免整篇 Markdown 重解析，同时确保大文档离屏标题也参与补全。
    fn current_document_headings(&self, cx: &Context<Self>) -> Vec<MarkdownHeading> {
        let headings = if self.tree.is_virtual() {
            self.tree
                .virtual_visible_block_metas(None)
                .into_iter()
                .filter_map(|meta| {
                    meta.kind
                        .heading_level()
                        .map(|level| (level, meta.fold_text.unwrap_or_default()))
                })
                .collect::<Vec<_>>()
        } else {
            self.tree
                .visible_blocks()
                .iter()
                .filter_map(|visible| {
                    let block = visible.entity.read(cx);
                    block
                        .kind()
                        .heading_level()
                        .map(|level| (level, block.record.title.visible_text()))
                })
                .collect::<Vec<_>>()
        };
        compute_heading_anchors(headings)
    }

    /// 接受指定索引的补全候选；标准会话复核全部快照条件后仅替换触发范围并提交共享文档。
    pub fn accept_workspace_link_completion(
        &mut self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.link_completion.clone() else {
            return false;
        };
        if let Some(session) = state.standard.clone() {
            let Some(candidate) = session.candidates.get(index).cloned() else {
                return self.reject_standard_link_completion(cx);
            };
            let Some((block, edit)) =
                self.prepare_standard_link_completion(&state, &session, &candidate, cx)
            else {
                return self.reject_standard_link_completion(cx);
            };
            let edit_range = edit.range.clone();
            let edit_replacement = edit.replacement.clone();
            block.update(cx, |blk, cx| {
                let visible_range = blk.clean_to_current_range(edit_range);
                blk.replace_text_in_visible_range(
                    visible_range,
                    &edit_replacement,
                    None,
                    false,
                    cx,
                );
            });
            self.link_completion = None;
            self.commit_tree_to_shared_document(cx);
            return true;
        }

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
            let visible_range = blk.clean_to_current_range(state.trigger_range.clone());
            blk.replace_text_in_visible_range(visible_range, &markdown, None, false, cx);
        });
        self.link_completion = None;
        self.commit_tree_to_shared_document(cx);
        true
    }

    /// 标准补全确认前的完整复核：文档修订/身份、工作区索引代次、目标标题、块光标与触发文本。
    fn prepare_standard_link_completion(
        &self,
        state: &WorkspaceLinkCompletionState,
        session: &StandardLinkCompletionSession,
        candidate: &StandardLinkCandidate,
        cx: &Context<Self>,
    ) -> Option<(Entity<Block>, StandardLinkCompletionEdit)> {
        if self.view_mode != super::MarkdownViewMode::Live
            || self.is_editing_blocked()
            || self.document.revision() != state.base_revision
        {
            return None;
        }
        if self.file_path.as_deref() != Some(session.current_file.as_path()) {
            return None;
        }
        let document_id = session.document_id?;
        if self.shared_document_id() != Some(document_id) {
            return None;
        }
        let document_identity = session.document_identity.as_ref()?;
        if self.document.identity().ok().as_ref() != Some(document_identity) {
            return None;
        }
        let provider = self.workspace_markdown_provider.as_ref()?;
        let (root, paths) = provider()?;
        if !path_is_within_root(&root, &session.current_file)
            || workspace_generation(&root, &paths) != session.index_generation
        {
            return None;
        }
        let index = workspace_index(&root, &paths);
        if index.generation() != session.index_generation {
            return None;
        }
        if matches!(
            &session.trigger.kind,
            StandardLinkCompletionKind::TargetDocumentHeading { .. }
        ) {
            let resolved =
                index.resolve_target_document_path(&session.current_file, &session.trigger)?;
            let expected = session.target_document.as_deref()?;
            if !same_workspace_file_path(&resolved, expected) {
                return None;
            }
            let anchor = candidate.anchor.as_deref()?;
            let headings = if same_workspace_file_path(&resolved, &session.current_file) {
                self.current_document_headings(cx)
            } else {
                target_headings(&resolved, true)?
            };
            if !headings
                .iter()
                .any(|heading| heading.anchor.as_str() == anchor)
            {
                return None;
            }
        }
        let block = self.tree.block_entity_by_id(state.block_id)?;
        let block_ref = block.read(cx);
        if !workspace_link_block_kind(&block_ref.kind())
            || !block_ref.selected_range.is_empty()
            || block_ref.has_ime_composition()
        {
            return None;
        }
        let caret = block_ref.current_to_clean_offset(block_ref.selected_range.end);
        if caret != session.caret || caret != session.trigger.destination_range.end {
            return None;
        }
        let text = block_ref.record.title.visible_text();
        if !session.trigger.revalidate(&text) {
            return None;
        }
        let edit = apply_standard_link_completion(&text, &session.trigger, candidate)?;
        Some((block.clone(), edit))
    }

    /// 处理补全浮层的方向键/Enter/Tab/Esc；IME 组合期间不消费按键以保留候选窗优先。
    pub(super) fn handle_workspace_link_completion_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.link_completion.clone() else {
            return false;
        };
        if self.view_mode != super::MarkdownViewMode::Live || self.is_editing_blocked() {
            self.cancel_workspace_link_completion(cx);
            return key == "escape";
        }
        if let Some(block) = self.tree.block_entity_by_id(state.block_id)
            && block.read(cx).has_ime_composition()
        {
            return false;
        }
        match key {
            "up" | "shift-tab" => {
                self.move_workspace_link_completion_selection(-1, window, cx);
                true
            }
            "down" => {
                self.move_workspace_link_completion_selection(1, window, cx);
                true
            }
            "enter" | "tab" => {
                let index = state.selected.min(state.candidates.len().saturating_sub(1));
                let accepted = !state.candidates.is_empty()
                    && self.accept_workspace_link_completion(index, cx);
                if accepted {
                    self.dismiss_transient_overlay(window, cx);
                } else {
                    self.queue_overlay_request(OverlayRequest::DismissTransient);
                }
                cx.notify();
                true
            }
            "escape" => {
                self.cancel_workspace_link_completion(cx);
                true
            }
            _ => false,
        }
    }

    /// 在候选列表内循环移动键盘选中项，并通过既有 OverlayStack 菜单重新呈现选中标记。
    fn move_workspace_link_completion_selection(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (block_id, candidate_count) = {
            let Some(state) = self.link_completion.as_mut() else {
                return;
            };
            let count = state.candidates.len();
            if count == 0 {
                return;
            }
            let current = state.selected.min(count - 1);
            state.selected = if delta < 0 {
                (current + count - 1) % count
            } else {
                (current + 1) % count
            };
            (state.block_id, count)
        };
        let (anchor_x, anchor_y) = self
            .tree
            .block_entity_by_id(block_id)
            .map(|block| {
                let block = block.read(cx);
                completion_overlay_anchor(
                    block.active_range_or_cursor_bounds(),
                    block.last_bounds,
                    block.selection_toolbar_viewport,
                    candidate_count,
                )
            })
            .unwrap_or((120.0, 200.0));
        self.request_workspace_link_completion_overlay(anchor_x, anchor_y, window, cx);
        cx.notify();
    }

    /// 清理当前补全会话并请求收起瞬态浮层；取消、IME 开始和 Escape 共用此唯一出口。
    pub(super) fn cancel_workspace_link_completion(&mut self, cx: &mut Context<Self>) -> bool {
        if self.link_completion.take().is_none() {
            return false;
        }
        self.queue_overlay_request(OverlayRequest::DismissTransient);
        cx.notify();
        true
    }

    /// 拒绝过期/失效标准补全时清理会话并收起浮层，绝不改写正文或共享历史。
    fn reject_standard_link_completion(&mut self, cx: &mut Context<Self>) -> bool {
        self.link_completion = None;
        self.queue_overlay_request(OverlayRequest::DismissTransient);
        cx.notify();
        false
    }
}

/// 计算贴靠光标的补全浮层锚点；下方空间不足且上方更宽裕时向上展开并夹取到视口。
fn completion_overlay_anchor(
    cursor_bounds: Option<Bounds<Pixels>>,
    block_bounds: Option<Bounds<Pixels>>,
    viewport: Option<Bounds<Pixels>>,
    candidate_count: usize,
) -> (f32, f32) {
    let Some(anchor) = cursor_bounds.or(block_bounds) else {
        return (120.0, 200.0);
    };
    let Some(viewport) = viewport else {
        return (
            f32::from(anchor.left()),
            f32::from(anchor.bottom()) + COMPLETION_MENU_GAP,
        );
    };
    let estimated_height = (candidate_count.clamp(1, 8) as f32 * COMPLETION_MENU_ROW_ESTIMATE
        + COMPLETION_MENU_CHROME_ESTIMATE)
        .min(COMPLETION_MENU_MAX_HEIGHT_ESTIMATE);
    let above =
        (f32::from(anchor.top()) - f32::from(viewport.top()) - COMPLETION_MENU_GAP).max(0.0);
    let below =
        (f32::from(viewport.bottom()) - f32::from(anchor.bottom()) - COMPLETION_MENU_GAP).max(0.0);
    let open_above = below < estimated_height && above > below;
    let anchor_y = if open_above {
        (f32::from(anchor.top()) - estimated_height - COMPLETION_MENU_GAP)
            .max(f32::from(viewport.top()))
    } else {
        f32::from(anchor.bottom()) + COMPLETION_MENU_GAP
    };
    let max_left = (f32::from(viewport.right()) - COMPLETION_MENU_WIDTH_ESTIMATE)
        .max(f32::from(viewport.left()));
    let anchor_x = f32::from(anchor.left()).clamp(f32::from(viewport.left()), max_left);
    (anchor_x, anchor_y)
}

struct CachedWorkspaceIndex {
    root: PathBuf,
    generation: u64,
    index: Arc<WorkspaceLinkIndex>,
}

struct CachedTargetHeadings {
    path: PathBuf,
    fingerprint: u64,
    headings: Vec<MarkdownHeading>,
}

thread_local! {
    static WORKSPACE_CACHE: RefCell<Option<CachedWorkspaceIndex>> = const { RefCell::new(None) };
    static TARGET_CACHE: RefCell<Option<CachedTargetHeadings>> = const { RefCell::new(None) };
}

/// 按当前工作区快照代次复用只读索引；快照变化时重建并淘汰旧快照。
fn workspace_index(root: &Path, files: &[PathBuf]) -> Arc<WorkspaceLinkIndex> {
    let generation = WorkspaceLinkIndex::snapshot_generation(root, files);
    WORKSPACE_CACHE.with(|cell| {
        let mut slot = cell.borrow_mut();
        if let Some(cached) = slot.as_ref()
            && cached.generation == generation
            && cached.root == root
        {
            return Arc::clone(&cached.index);
        }
        let index = Arc::new(WorkspaceLinkIndex::new(
            root.to_path_buf(),
            files.iter().cloned(),
        ));
        let generation = index.generation();
        *slot = Some(CachedWorkspaceIndex {
            root: root.to_path_buf(),
            generation,
            index: Arc::clone(&index),
        });
        index
    })
}

/// 计算当前工作区快照索引代次，供确认前与补全会话记录的代次比对。
fn workspace_generation(root: &Path, files: &[PathBuf]) -> u64 {
    WorkspaceLinkIndex::snapshot_generation(root, files)
}

/// 读取明确目标文档标题：补全输入过程复用元数据相同的缓存，确认时强制重读校验锚点。
fn target_headings(path: &Path, force_refresh: bool) -> Option<Vec<MarkdownHeading>> {
    let fingerprint = target_fingerprint(path)?;
    if !force_refresh {
        let cached = TARGET_CACHE.with(|cell| {
            cell.borrow()
                .as_ref()
                .filter(|cached| {
                    same_workspace_file_path(&cached.path, path)
                        && cached.fingerprint == fingerprint
                })
                .map(|cached| cached.headings.clone())
        });
        if let Some(headings) = cached {
            return Some(headings);
        }
    }
    let headings = match read_target_headings_bounded(path, MAX_TARGET_HEADING_BYTES) {
        Ok(headings) => headings,
        Err(_) => {
            TARGET_CACHE.with(|cell| {
                *cell.borrow_mut() = None;
            });
            return None;
        }
    };
    TARGET_CACHE.with(|cell| {
        *cell.borrow_mut() = Some(CachedTargetHeadings {
            path: path.to_path_buf(),
            fingerprint,
            headings: headings.clone(),
        });
    });
    Some(headings)
}

/// 由路径、长度与修改时间生成目标文件指纹；元数据不可读时返回 `None`，不缓存失败读取。
fn target_fingerprint(path: &Path) -> Option<u64> {
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut hash = 0xcbf29ce484222325u64;
    for byte in path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for byte in metadata.len().to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for byte in modified.to_le_bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    Some(hash)
}

#[cfg(test)]
#[path = "../../tests/unit/view/link_ops.rs"]
mod tests;
