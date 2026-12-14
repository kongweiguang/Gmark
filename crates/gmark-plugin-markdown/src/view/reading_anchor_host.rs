// @author kongweiguang

//! 2.5 阅读锚点宿主接线：从真实块几何/源码表面捕获位置，按 `DocumentMutationMap`
//! 与有限上下文重定位，并在首个稳定布局后恢复滚动。
//!
//! 约束与取舍：
//! - 渲染列几何来自现有分组行内 `Block::last_bounds`；2.2 虚拟化通过
//!   `rendered_reading_blocks` / `rendered_reading_row_map` 传入已物化/保活行，
//!   远端恢复先按稳定块 UUID 定位虚拟行再按块内进度校正，不扫描整棵树；
//! - 用户滚动/跳转优先：滚动偏移在非本模块写入下发生变化即取消待恢复并改为捕获新位置；
//! - 锚点偏移使用控制器 `RevisionChanged.mutation` 的 `map_anchor` 逐步映射，缺失或订阅落后时
//!   退回有界上下文搜索，无法匹配才夹取到有效字符边界；
//! - 不持有整篇正文；上下文与搜索窗口均有固定字节上限。

use std::collections::{HashMap, VecDeque};

use gmark_config::{
    WorkspaceSessionPaneViewState, WorkspaceSessionReadingAnchor, WorkspaceSessionReadingPosition,
};
use gmark_document_core::{DocumentMutationMap, SourceAffinity, SourceAnchor};
use gmark_document_runtime::{DocumentEvent, DocumentEventSubscription, DocumentId};
use gmark_ui::theme::ThemeManager;
use gpui::{App, Bounds, Context, Entity, EntityId, Pixels, point, px};
use uuid::Uuid;

use crate::blocks::{Block, BlockKind};
use crate::tree::VisibleBlock;
use crate::view_state::SharedMarkdownViewState;

use super::MarkdownView;
use super::mode::MarkdownViewMode;
use super::reading_anchor::{
    CONTEXT_BEFORE_BYTES, MAX_CONTEXT_BYTES, RELOCATE_BUDGET_BYTES, ReadingAnchor, ReadingSlice,
    adjusted_scroll_offset, anchor_y_in_block, capture_block_progress, capture_context,
    capture_viewport_offset, floor_char_boundary, relocate_reading_offset,
};

const MAX_MUTATION_HISTORY: usize = 256;
const SCROLL_EPSILON_PX: f32 = 0.75;
const SOURCE_SCROLL_EPSILON_PX: f32 = 1.0;
const FALLBACK_SOURCE_ROW_HEIGHT: f32 = 22.0;

struct MutationRecord {
    revision: u64,
    mutation: DocumentMutationMap,
}

struct PendingRenderedRestore {
    anchor: ReadingAnchor,
    fallback_scroll: Option<(f32, f32)>,
    external: bool,
}

struct PendingSourceRestore {
    anchor: ReadingAnchor,
    external: bool,
}

/// 每个 `MarkdownView` 私有的阅读状态；会话持久化与进程内重开共享同一锚点语义。
#[derive(Default)]
pub(crate) struct ReadingState {
    subscription: Option<DocumentEventSubscription>,
    subscription_document: Option<DocumentId>,
    /// 上次轮询时视图已观察到的修订提示；同一修订不重复锁控制器拉取事件。
    polled_revision_hint: Option<u64>,
    mutations: VecDeque<MutationRecord>,
    rendered: Option<ReadingAnchor>,
    source: Option<ReadingAnchor>,
    pending_rendered: Option<PendingRenderedRestore>,
    pending_source: Option<PendingSourceRestore>,
    /// 当前 `Block::last_bounds` 对应的渲染列滚动偏移；偏移突变代表用户/外部滚动或跳转。
    last_layout_offset_y: Option<f32>,
    /// 远端锚点先按行号定位后，ListState 需要至多两帧测量相邻缓冲行；期间偏移跳变
    /// 来自程序化定位而非用户滚动，不能取消待恢复锚点。
    pending_rendered_scroll_frames: u8,
    /// 已观察到的外部兼容滚动代次；变化代表用户/外部显式滚动，应取消待恢复。
    last_external_scroll_generation: u64,
    last_source_offset_y: Option<f32>,
    last_mode: Option<MarkdownViewMode>,
    rendered_entity_cache: Option<(u128, EntityId)>,
    recapture_after_layout: bool,
    /// 源码表面滚动后需等其完成一帧可见行更新，再捕获锚点，避免旧行号配新偏移。
    source_recapture_after_layout: bool,
}

impl ReadingState {
    /// 按共享文档身份维护独立事件游标；订阅失败时保留 None，下一次修订变化再重试。
    fn ensure_subscription(&mut self, document: &super::shared_doc::SharedMarkdownDocument) {
        let document_id = document.document_id();
        if self.subscription.is_some() && self.subscription_document == document_id {
            return;
        }
        self.subscription = None;
        self.subscription_document = document_id;
        if let Ok((id, subscription)) = document.subscribe_events() {
            self.subscription_document = Some(id);
            self.subscription = Some(subscription);
        }
    }

    /// 只保留单调递增的修订映射，避免重复事件链把同一编辑映射两次。
    fn record_mutation(&mut self, revision: u64, mutation: DocumentMutationMap) {
        if self
            .mutations
            .back()
            .is_some_and(|record| record.revision >= revision)
        {
            return;
        }
        self.mutations
            .push_back(MutationRecord { revision, mutation });
        while self.mutations.len() > MAX_MUTATION_HISTORY {
            self.mutations.pop_front();
        }
    }
}

/// 把会话 DTO 还原为内存锚点；外部输入先经过同一份数值规范化。
fn position_from_session(
    position: &WorkspaceSessionReadingPosition,
    revision: u64,
) -> ReadingAnchor {
    let mut anchor = ReadingAnchor {
        source_offset: position.source_offset,
        block_id: position.block_id.map(|id| id.as_u128()),
        block_offset: position.block_offset,
        block_progress: position.block_progress,
        viewport_offset: position.viewport_offset,
        revision,
        context: position.context.clone().unwrap_or_default(),
        context_anchor_offset: position
            .context_anchor_offset
            .unwrap_or_default()
            .min(u16::MAX as u32) as u16,
        horizontal_offset: position.horizontal_offset.unwrap_or(0.0),
        slice: match (position.code_line, position.table_row) {
            (Some(line), _) => Some(ReadingSlice::CodeLine(line)),
            (None, Some(row)) => Some(ReadingSlice::TableRow(row)),
            (None, None) => None,
        },
    };
    anchor.sanitize();
    anchor
}

/// 把内存锚点降为会话 DTO；空上下文不写入，减少旧版本会话文件体积。
fn position_to_session(anchor: &ReadingAnchor) -> WorkspaceSessionReadingPosition {
    let has_context = !anchor.context.is_empty();
    let (code_line, table_row) = match anchor.slice {
        Some(ReadingSlice::CodeLine(line)) => (Some(line), None),
        Some(ReadingSlice::TableRow(row)) => (None, Some(row)),
        None => (None, None),
    };
    WorkspaceSessionReadingPosition {
        source_offset: anchor.source_offset,
        block_id: anchor.block_id.map(Uuid::from_u128),
        block_offset: anchor.block_offset,
        block_progress: anchor.block_progress,
        viewport_offset: anchor.viewport_offset,
        context: has_context.then(|| anchor.context.clone()),
        context_anchor_offset: has_context.then_some(anchor.context_anchor_offset as u32),
        horizontal_offset: Some(anchor.horizontal_offset),
        code_line,
        table_row,
    }
}

/// 另一视图表面恢复时复用同一源码位置，但丢弃像素行高差异导致的视口位移。
fn cross_surface_anchor(anchor: &ReadingAnchor) -> ReadingAnchor {
    let mut converted = anchor.clone();
    converted.viewport_offset = 0.0;
    converted.horizontal_offset = 0.0;
    converted.slice = None;
    converted
}

impl MarkdownView {
    /// 建立阅读锚点的独立文档事件订阅；事件只在主线程轮询，不阻塞控制器锁。
    pub(super) fn init_reading_state(&mut self) {
        self.reading.ensure_subscription(&self.document);
    }

    fn poll_reading_mutations(&mut self) {
        let revision_hint = self.last_observed_revision;
        if self.reading.polled_revision_hint == Some(revision_hint) {
            return;
        }
        self.reading.polled_revision_hint = Some(revision_hint);
        self.reading.ensure_subscription(&self.document);
        let polled = match self.reading.subscription.as_mut() {
            Some(subscription) => subscription.poll(),
            None => return,
        };
        match polled {
            Ok(events) => {
                for event in events {
                    if let DocumentEvent::RevisionChanged {
                        revision, mutation, ..
                    } = event
                    {
                        self.reading.record_mutation(revision.0, mutation);
                    }
                }
            }
            Err(_) => {
                // 订阅落后意味着事件链出现缺口；停用旧链并等待重订阅，锚点自动退回上下文定位。
                self.reading.subscription = None;
                self.reading.subscription_document = None;
                self.reading.mutations.clear();
            }
        }
    }

    /// 读取文档指定范围的合法 UTF-8 文本窗口（最多向两侧各扩 3 字节以落到字符边界）。
    fn read_document_window(&self, start: u64, end: u64) -> Option<(String, u64, u64)> {
        let document_len = self.document.len();
        let start = start.min(document_len);
        let end = end.min(document_len).max(start);
        if start == end {
            return Some((String::new(), start, document_len));
        }
        for back in 0..=3u64 {
            for forward in 0..=3u64 {
                let aligned_start = start.saturating_sub(back);
                let aligned_end = end.saturating_add(forward).min(document_len);
                if let Some(text) = self.document.read_text_range(aligned_start..aligned_end) {
                    return Some((text, aligned_start, document_len));
                }
            }
        }
        None
    }

    fn read_context_around_document(&self, offset: u64) -> (String, u16) {
        let document_len = self.document.len();
        let center = offset.min(document_len);
        let start = center.saturating_sub(CONTEXT_BEFORE_BYTES as u64 + 8);
        let end = center
            .saturating_add(MAX_CONTEXT_BYTES as u64 + 16)
            .min(document_len);
        let Some((text, base, _)) = self.read_document_window(start, end) else {
            return (String::new(), 0);
        };
        let local = center.saturating_sub(base).min(text.len() as u64) as usize;
        capture_context(&text, local)
    }

    fn refresh_anchor_context(&self, anchor: &mut ReadingAnchor) {
        let (context, context_anchor_offset) =
            self.read_context_around_document(anchor.source_offset);
        anchor.context = context;
        anchor.context_anchor_offset = context_anchor_offset;
    }

    /// 按控制器连续 `DocumentMutationMap` 链映射源码锚点；链缺失或外部修改走上下文定位。
    fn map_anchor_for_current_revision(
        &self,
        anchor: &mut ReadingAnchor,
        current_revision: u64,
        force_external: bool,
    ) -> bool {
        if force_external || anchor.revision > current_revision {
            return self.relocate_anchor_externally(anchor, current_revision);
        }
        if anchor.revision == current_revision {
            return false;
        }
        if current_revision.saturating_sub(anchor.revision) > MAX_MUTATION_HISTORY as u64 {
            return self.relocate_anchor_externally(anchor, current_revision);
        }
        let mut offset = anchor.source_offset;
        let mut revision = anchor.revision;
        while revision < current_revision {
            let next = revision.saturating_add(1);
            let Some(record) = self
                .reading
                .mutations
                .iter()
                .rev()
                .find(|record| record.revision == next)
            else {
                return self.relocate_anchor_externally(anchor, current_revision);
            };
            offset = record
                .mutation
                .map_anchor(SourceAnchor::new(offset, SourceAffinity::After))
                .byte_offset;
            revision = next;
        }
        anchor.source_offset = offset;
        anchor.revision = current_revision;
        self.refresh_anchor_context(anchor);
        true
    }

    /// 无可用变更链时，在旧位置附近的有限窗口内匹配上下文；失败则夹取到有效字符边界。
    fn relocate_anchor_externally(
        &self,
        anchor: &mut ReadingAnchor,
        current_revision: u64,
    ) -> bool {
        let document_len = self.document.len();
        let reference = anchor.source_offset.min(document_len);
        let start = reference.saturating_sub(RELOCATE_BUDGET_BYTES);
        let end = reference
            .saturating_add(RELOCATE_BUDGET_BYTES)
            .min(document_len);
        let outcome = match self.read_document_window(start, end) {
            Some((window, base, _)) => relocate_reading_offset(
                anchor.source_offset,
                &anchor.context,
                anchor.context_anchor_offset,
                &window,
                base,
                document_len,
            ),
            None => super::reading_anchor::RelocationOutcome {
                offset: reference,
                matched_context: false,
            },
        };
        anchor.source_offset = outcome.offset;
        anchor.revision = current_revision;
        if !outcome.matched_context {
            // 上下文未命中说明旧块归属无法证明；清掉稳定块身份，改用新源码行重新绑定。
            anchor.block_id = None;
        }
        self.refresh_anchor_context(anchor);
        true
    }

    /// 从现有分组行几何中选出视口顶部的实际块；边界缺失说明布局尚未就绪。
    fn rendered_anchor_block<'a>(
        &self,
        visible_blocks: &'a [VisibleBlock],
        viewport_top: f32,
        cx: &App,
    ) -> Option<(&'a Entity<Block>, Bounds<Pixels>)> {
        let bounds_at = |index: usize| -> Option<Bounds<Pixels>> {
            visible_blocks
                .get(index)
                .and_then(|visible| visible.entity.read(cx).reading_bounds())
        };
        let mut low = 0usize;
        let mut high = visible_blocks.len();
        while low < high {
            let mid = (low + high) / 2;
            match bounds_at(mid) {
                Some(bounds) if f32::from(bounds.top()) <= viewport_top + 0.5 => low = mid + 1,
                _ => high = mid,
            }
        }
        let probe = low.saturating_sub(1);
        let mut chosen = None;
        if let Some(bounds) = bounds_at(probe)
            && f32::from(bounds.bottom()) > viewport_top
            && f32::from(bounds.top()) <= viewport_top + 0.5
        {
            chosen = Some((probe, bounds));
        }
        if chosen.is_none() {
            // 视口顶部落在行间空白时取下一可见行；只探测有限邻居，避免大文档逐块扫描。
            for index in probe..visible_blocks.len().min(probe.saturating_add(8)) {
                if let Some(bounds) = bounds_at(index)
                    && f32::from(bounds.bottom()) > viewport_top
                {
                    chosen = Some((index, bounds));
                    break;
                }
            }
        }
        if chosen.is_none() {
            for index in (probe.saturating_sub(8)..probe.saturating_add(1)).rev() {
                if let Some(bounds) = bounds_at(index)
                    && f32::from(bounds.bottom()) > viewport_top
                {
                    chosen = Some((index, bounds));
                    break;
                }
            }
        }
        let (index, bounds) = chosen?;
        Some((&visible_blocks[index].entity, bounds))
    }

    /// 从当前渲染列几何捕获阅读锚点（只读，供渲染钩子与序列化共用）。
    pub(super) fn capture_rendered_reading_anchor(
        &self,
        visible_blocks: &[VisibleBlock],
        cx: &App,
    ) -> Option<ReadingAnchor> {
        self.capture_rendered_anchor_with_entity(visible_blocks, cx)
            .map(|(anchor, _)| anchor)
    }

    /// 同时返回实体身份，供调用方写入 O(1) 的稳定块到实体缓存，避免每次滚动后整树扫描。
    fn capture_rendered_anchor_with_entity(
        &self,
        visible_blocks: &[VisibleBlock],
        cx: &App,
    ) -> Option<(ReadingAnchor, EntityId)> {
        let scroll_bounds = self.reading_viewport_bounds();
        if f32::from(scroll_bounds.size.height) <= 1.0 || f32::from(scroll_bounds.size.width) <= 1.0
        {
            return None;
        }
        let viewport_top = f32::from(scroll_bounds.top());
        let (entity, bounds) = self.rendered_anchor_block(visible_blocks, viewport_top, cx)?;
        let block = entity.read(cx);
        let block_top = f32::from(bounds.top());
        let block_bottom = f32::from(bounds.bottom());
        let block_height = f32::from(bounds.size.height);
        if !block_height.is_finite() || block_height <= 0.0 {
            return None;
        }
        let reading_y = viewport_top.clamp(block_top, block_bottom.max(block_top));
        let mut block_progress = capture_block_progress(reading_y, block_top, block_height);
        let viewport_offset = capture_viewport_offset(reading_y, viewport_top);
        let block_start_line = self.block_start_line_zero_based(entity.entity_id(), cx);
        let kind = block.kind();
        let mut slice = None;
        let mut target_line = None;
        if kind.is_code_block() {
            if let Some((code_line, line_progress)) =
                block.reading_code_position_at_y(px(reading_y))
            {
                slice = Some(ReadingSlice::CodeLine(code_line as u32));
                block_progress = line_progress;
                target_line = Some(block_start_line.saturating_add(1).saturating_add(code_line));
            }
        } else if kind == BlockKind::Table
            && let Some((visual_row, row_top, row_height)) =
                crate::blocks::render::TableUiOverlayStore::table_visual_row_at_window_y(
                    entity.entity_id(),
                    reading_y,
                    cx,
                )
        {
            slice = Some(ReadingSlice::TableRow(visual_row as u32));
            let row_bottom = row_top + row_height.max(1.0);
            let row_reading_y = reading_y.clamp(row_top, row_bottom);
            block_progress = capture_block_progress(row_reading_y, row_top, row_height.max(1.0));
            let visual_line_offset = if visual_row == 0 {
                0
            } else {
                visual_row.saturating_add(1)
            };
            target_line = Some(block_start_line.saturating_add(visual_line_offset));
        }
        let target_line = target_line.unwrap_or_else(|| {
            let display = block.display_text();
            let local_offset = if viewport_top < block_top {
                0
            } else {
                block
                    .text_offset_for_window_y(px(viewport_top))
                    .unwrap_or(0)
            };
            let local_offset = floor_char_boundary(display, local_offset.min(display.len()));
            let line_in_block = display.as_bytes()[..local_offset]
                .iter()
                .filter(|byte| **byte == b'\n')
                .count();
            let fence_adjust = usize::from(kind.is_code_block());
            block_start_line.saturating_add(line_in_block + fence_adjust)
        });
        let document_len = self.document.len();
        let source_offset = self
            .document
            .line_range(target_line as u64)
            .map(|range| range.start)
            .unwrap_or(document_len);
        let block_start_byte = self
            .document
            .line_range(block_start_line as u64)
            .map(|range| range.start)
            .unwrap_or(0);
        let block_offset = source_offset.saturating_sub(block_start_byte);
        let (context, context_anchor_offset) = self.read_context_around_document(source_offset);
        let mut anchor = ReadingAnchor {
            source_offset,
            block_id: Some(block.record.id.as_u128()),
            block_offset,
            block_progress,
            viewport_offset,
            revision: self.document.revision(),
            context,
            context_anchor_offset,
            horizontal_offset: f32::from(self.rendered_scroll_handle.offset().x).max(0.0),
            slice,
        };
        anchor.sanitize();
        Some((anchor, entity.entity_id()))
    }

    fn capture_rendered_reading_anchor_from_tree(&self, cx: &App) -> Option<ReadingAnchor> {
        let visible_blocks = self.rendered_reading_blocks(cx);
        self.capture_rendered_reading_anchor(&visible_blocks, cx)
    }

    fn capture_rendered_anchor_from_tree_with_entity(
        &self,
        cx: &App,
    ) -> Option<(ReadingAnchor, EntityId)> {
        let visible_blocks = self.rendered_reading_blocks(cx);
        self.capture_rendered_anchor_with_entity(&visible_blocks, cx)
    }

    /// 源码行列高与 `SourceSurfaceView` 渲染使用同一主题计算，恢复像素偏移才能对齐行顶。
    fn source_row_height_px(&self, cx: &App) -> f32 {
        cx.try_global::<ThemeManager>()
            .map(|manager| {
                let theme = manager.current_arc();
                gmark_plugin_source::source_row_height_px(
                    theme.typography.text_size,
                    theme.typography.text_line_height,
                )
            })
            .filter(|height| height.is_finite() && *height > 0.0)
            .unwrap_or(FALLBACK_SOURCE_ROW_HEIGHT)
    }

    /// 从内嵌 `SourceSurfaceView` 的可见行/滚动偏移捕获源码列锚点；未渲染出可见行时返回 `None`。
    pub(super) fn capture_source_reading_anchor(&self, cx: &App) -> Option<ReadingAnchor> {
        if !self.view_mode.shows_source() {
            return None;
        }
        let row_height = self.source_row_height_px(cx);
        let (first_line, viewport_offset, scroll_x) = {
            let source = self.source_surface.read(cx);
            let snapshot = source.accessibility_snapshot(cx);
            let state = source.serialize_view_state(cx);
            let scroll_y = state.scroll_y.unwrap_or(0.0);
            let origin = source.source_list_origin();
            let fold_projection = source.fold_projection();
            // 可见行窗口可能包含上下 buffer；按真实滚动偏移筛出第一个仍与视口相交的行，
            // 避免把 buffer 首行当成阅读点导致恢复后向上偏移。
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
                // Source 行可能落在 Callout/列表根容器内部；用根块覆盖的源码行跨度估算
                // 块内比例，不能只看根标题自身的显示行数，否则会错误地贴到容器底部。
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

    fn resolve_anchor_entity(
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
        // 锚点所在块被折叠隐藏时退回最近的可渲染块，避免把视口留在空白或原点。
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

    /// 求锚点当前在窗口中的纵坐标；返回 `(实体, 当前锚点纵坐标)`，供恢复与保持位置统一换算。
    fn rendered_anchor_point(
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
        // 折叠回退实体不是稳定身份对应的实体；不能写入缓存，展开折叠后仍需重新解析原块。
        if used_fallback {
            self.cache_rendered_entity_if_stable(anchor, entity_id, false);
        }
        Some((entity_id, anchor_y))
    }

    /// 返回当前活动表格单元格所在行的窗口纵向范围；仅当单元格仍绑定且行探针几何存在时有效。
    fn active_table_cell_row_window_bounds(&self, cx: &App) -> Option<(f32, f32)> {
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

    /// 仅在稳定块身份命中时更新渲染实体缓存；折叠回退结果不得污染稳定 UUID 映射。
    fn cache_rendered_entity_if_stable(
        &mut self,
        anchor: &ReadingAnchor,
        entity_id: EntityId,
        stable: bool,
    ) {
        if stable && let Some(record_id) = anchor.block_id {
            self.reading.rendered_entity_cache = Some((record_id, entity_id));
        }
    }

    /// 切片锚点几何是否已就位：只有目标代码行/表格行完成真实绘制后才能校正段内进度。
    fn anchor_slice_geometry_ready(&self, anchor: &ReadingAnchor, cx: &App) -> bool {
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

    /// 解析锚点当前应绑定的块实体：已有稳定身份仍命中当前行计划时直接用 UUID，
    /// 跨重开/投影替换导致 UUID 变化时以源码偏移所在行重绑，避免依赖随机块 UUID。
    fn resolved_anchor_entity(&self, anchor: &ReadingAnchor, cx: &App) -> Option<Entity<Block>> {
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

    /// 以源码偏移映射出的实体刷新锚点稳定身份，返回重绑后的实体供切片推导。
    fn rebind_anchor_identity(
        &self,
        anchor: &mut ReadingAnchor,
        cx: &App,
    ) -> Option<Entity<Block>> {
        let entity = self.resolved_anchor_entity(anchor, cx)?;
        anchor.block_id = Some(entity.read(cx).record.id.as_u128());
        Some(entity)
    }

    /// 无切片旧锚点或跨视图源码锚点：按源码行反推出代码行/表格视觉行，
    /// 先定位真实目标切片再按行几何恢复，避免回退到首段。
    fn rendered_slice_from_source_offset(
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
            Some(super::virtual_rows::RowBlockId::new(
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

    /// 锚点带切片时按代码行/表格视觉行定位目标虚拟行；普通块返回 None 沿用原回退。
    fn pending_anchor_target_row(&self, anchor: &ReadingAnchor, cx: &App) -> Option<usize> {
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

    fn publish_reading_anchor_to_process_state(&self, cx: &App) {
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

    fn stored_reading_anchor(&self) -> Option<WorkspaceSessionReadingAnchor> {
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

    /// 生成会话可选阅读锚点；布局未就绪时退回已保存的锚点，旧字段 `scroll_x/y` 保持兼容。
    pub(super) fn serialize_reading_anchor(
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

    /// 返回等待恢复的渲染阅读锚点源码偏移，供虚拟窗口保活目标根。
    pub(super) fn pending_reading_anchor_source_offset(&self) -> Option<u64> {
        self.reading
            .pending_rendered
            .as_ref()
            .map(|pending| pending.anchor.source_offset)
    }

    /// 恢复会话阅读状态：新锚点延迟到首轮布局/折叠稳定后应用，旧会话按像素位置兼容恢复。
    pub(super) fn apply_restored_reading_state(
        &mut self,
        state: &WorkspaceSessionPaneViewState,
        cx: &mut Context<Self>,
    ) {
        // 虚拟模式下先把会话锚点所在行物化成有限窗口，再交给首轮真实布局定位。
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
        self.reading.pending_source = None;
        self.reading.recapture_after_layout = false;
        self.reading.source_recapture_after_layout = false;
        self.reading.last_layout_offset_y = None;
        self.reading.last_source_offset_y = None;
        // 会话恢复以锚点定位为准，清掉之前残留的单元格键盘揭示目标，避免反向覆盖恢复位置。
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
                    });
                } else if let Some((x, y)) = fallback {
                    self.rendered_scroll_handle.set_offset(point(px(x), px(y)));
                }
            }
            if mode.shows_source() {
                let pending_anchor = source
                    .clone()
                    .or_else(|| rendered.clone().map(|anchor| cross_surface_anchor(&anchor)));
                if let Some(anchor) = pending_anchor {
                    self.reading.pending_source = Some(PendingSourceRestore {
                        anchor,
                        external: true,
                    });
                    // 记录应用前基线：用户在首帧恢复前主动滚动时立即取消待恢复。
                    self.reading.last_source_offset_y = Some(
                        self.source_surface
                            .read(cx)
                            .serialize_view_state(cx)
                            .scroll_y
                            .unwrap_or(0.0),
                    );
                } else if let Some((x, y)) = fallback {
                    self.restore_source_pixel_scroll(x, y, cx);
                }
            }
        } else if let Some((x, y)) = fallback {
            // 旧会话只有像素偏移：保留原有渲染列行为，并在纯 Source 模式同步到源码表面。
            self.rendered_scroll_handle.set_offset(point(px(x), px(y)));
            if mode == MarkdownViewMode::Source {
                self.restore_source_pixel_scroll(x, y, cx);
            }
        }
    }

    /// 旧会话只保存像素偏移时复用源码表面既有恢复入口；selection 传 None 避免移动用户选区。
    fn restore_source_pixel_scroll(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        let legacy = WorkspaceSessionPaneViewState {
            selection: None,
            scroll_x: Some(x),
            scroll_y: Some(y),
            ..Default::default()
        };
        self.source_surface.update(cx, |source, cx| {
            source.restore_view_state(&legacy, cx);
        });
        self.reading.last_source_offset_y = Some(y);
    }

    /// 进程内同路径重开时继承上次阅读位置；显式会话状态随后可覆盖或清空它。
    pub(super) fn seed_initial_reading_anchor(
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

    /// 外部重载后强制走有限上下文重定位，避免修订号偶然相等时仍沿用旧源码坐标。
    pub(super) fn schedule_reading_restore_after_reload(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn before_reading_mode_change(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn after_reading_mode_change(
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

    fn apply_source_anchor(&self, anchor: &ReadingAnchor, cx: &mut Context<Self>) -> f32 {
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
    pub(super) fn sync_reading_surfaces_before_render(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn finish_rendered_reading_layout(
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
