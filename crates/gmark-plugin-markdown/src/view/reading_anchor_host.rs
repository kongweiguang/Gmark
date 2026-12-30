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
const SOURCE_SCROLL_EPSILON_PX: f64 = 1.0;
const FALLBACK_SOURCE_ROW_HEIGHT: f32 = 22.0;

struct MutationRecord {
    revision: u64,
    mutation: DocumentMutationMap,
}

struct PendingRenderedRestore {
    anchor: ReadingAnchor,
    fallback_scroll: Option<(f32, f32)>,
    external: bool,
    sync_to_end: bool,
}

struct PendingSourceRestore {
    anchor: ReadingAnchor,
    external: bool,
    sync_to_end: bool,
    /// 跨视图同步（Rendered -> Source）时保留源码列现有横向位置；
    /// 同侧恢复则显式应用锚点记录的 `horizontal_offset`（包括 `0.0`）。
    preserve_horizontal: bool,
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
    /// 最近一次布局观察到的渲染列视口宽度；列宽变化引起的换行重排偏移突变不属于用户滚动。
    last_layout_viewport_width: Option<f32>,
    /// 远端锚点先按行号定位后，ListState 需要至多两帧测量相邻缓冲行；期间偏移跳变
    /// 来自程序化定位而非用户滚动，不能取消待恢复锚点。
    pending_rendered_scroll_frames: u8,
    /// 程序化同步源码列后允许布局夹取收敛的帧数，避免把 GPUI 夹取误判为用户滚动引发乒乓。
    pending_source_sync_frames: u8,
    /// 已观察到的外部兼容滚动代次；变化代表用户/外部显式滚动，应取消待恢复。
    last_external_scroll_generation: u64,
    /// 已观察到的源码表面用户输入滚动代次；变化代表用户主动滚动，立即失效程序化同步宽限帧。
    last_source_user_scroll_generation: u64,
    /// 源码表面全局纵向滚动基线（非负像素，跨 >50k 滑动窗口原点连续）。
    last_source_offset_y: Option<f64>,
    /// 切模式前记录源码表面是否已滚至文档末尾，避免跨模式切换时退化为段顶定位。
    source_at_end: bool,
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
}

mod resolve;
mod restore;
