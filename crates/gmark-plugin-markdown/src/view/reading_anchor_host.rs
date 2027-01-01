// @author kongweiguang

//! 2.5 Reading-anchor host wiring: capture position from real block geometry / the source surface, relocate via `DocumentMutationMap`
//! and bounded context, and restore scrolling after the first stable layout.
//!
//! Constraints and trade-offs:
//! - Rendered-column geometry comes from `Block::last_bounds` inside existing grouped rows; 2.2 virtualization passes
//!   materialized/kept-alive rows via `rendered_reading_blocks` / `rendered_reading_row_map`,
//!   and remote restoration first locates the virtual row by stable block UUID then corrects by intra-block progress, without scanning the whole tree;
//! - User scrolling/jumping wins: if the scroll offset changes without this module writing it, pending restore is cancelled and a new position is captured instead;
//! - Anchor offsets are mapped stepwise with `map_anchor` from the controller's `RevisionChanged.mutation`; when the chain is missing or the subscription lags,
//!   fall back to bounded context search, and only clamp to a valid character boundary when no match exists;
//! - Never hold the entire body text; both context and search window have fixed byte caps.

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
    /// Keep the source column's current horizontal position when syncing across views (Rendered -> Source);
    /// same-surface restoration explicitly applies the anchor's recorded `horizontal_offset` (including `0.0`).
    preserve_horizontal: bool,
}

/// Per-`MarkdownView` reading state; session persistence and in-process reopening share the same anchor semantics.
#[derive(Default)]
pub(crate) struct ReadingState {
    subscription: Option<DocumentEventSubscription>,
    subscription_document: Option<DocumentId>,
    /// Revision hint the view observed at the last poll; the same revision never re-locks the controller to pull events.
    polled_revision_hint: Option<u64>,
    mutations: VecDeque<MutationRecord>,
    rendered: Option<ReadingAnchor>,
    source: Option<ReadingAnchor>,
    pending_rendered: Option<PendingRenderedRestore>,
    pending_source: Option<PendingSourceRestore>,
    /// Rendered-column scroll offset corresponding to the current `Block::last_bounds`; an abrupt offset change means user/external scrolling or a jump.
    last_layout_offset_y: Option<f32>,
    /// Rendered-column viewport width observed at the last layout; offset jumps caused by width-driven rewrapping are not user scrolling.
    last_layout_viewport_width: Option<f32>,
    /// After remote anchors first locate by row number, ListState needs up to two frames to measure adjacent buffer rows; offset jumps during that window
    /// come from programmatic positioning rather than user scrolling and must not cancel the pending anchor restore.
    pending_rendered_scroll_frames: u8,
    /// Frames allowed for layout clamping to converge after programmatically syncing the source column, avoiding ping-pong from misreading GPUI clamping as user scrolling.
    pending_source_sync_frames: u8,
    /// Observed external-compat scroll generation; a change means user/external explicit scrolling and should cancel the pending restore.
    last_external_scroll_generation: u64,
    /// Observed source-surface user-input scroll generation; a change means active user scrolling and immediately voids the programmatic-sync grace frames.
    last_source_user_scroll_generation: u64,
    /// Global vertical scroll baseline of the source surface (non-negative pixels, continuous across >50k sliding-window origins).
    last_source_offset_y: Option<f64>,
    /// Before switching modes, record whether the source surface is already scrolled to end-of-document, avoiding degradation to segment-top positioning across mode switches.
    source_at_end: bool,
    last_mode: Option<MarkdownViewMode>,
    rendered_entity_cache: Option<(u128, EntityId)>,
    recapture_after_layout: bool,
    /// After the source surface scrolls, wait for one frame of visible-row updates before capturing the anchor, avoiding pairing stale row numbers with new offsets.
    source_recapture_after_layout: bool,
}

impl ReadingState {
    /// Maintain an independent event cursor keyed by shared-document identity; keep None on subscription failure and retry on the next revision change.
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

    /// Keep only monotonically increasing revision mappings, preventing duplicate event chains from mapping the same edit twice.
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

/// Rehydrate a session DTO into an in-memory anchor; external input passes through the same numeric normalization first.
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

/// Reduce an in-memory anchor to a session DTO; empty context is not written, keeping legacy session files smaller.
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

/// When restoring onto another view surface, reuse the same source position but drop the viewport displacement caused by pixel line-height differences.
fn cross_surface_anchor(anchor: &ReadingAnchor) -> ReadingAnchor {
    let mut converted = anchor.clone();
    converted.viewport_offset = 0.0;
    converted.horizontal_offset = 0.0;
    converted.slice = None;
    converted
}

impl MarkdownView {
    /// Establish the reading anchor's independent document event subscription; events are only polled on the main thread and never block the controller lock.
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
                // Subscription lag means a gap in the event chain; retire the stale chain and wait for resubscription — the anchor automatically falls back to context relocation.
                self.reading.subscription = None;
                self.reading.subscription_document = None;
                self.reading.mutations.clear();
            }
        }
    }

    /// Read a valid UTF-8 text window for the given document range (expanded up to 3 bytes on each side to land on character boundaries).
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

    /// Map the source anchor along the controller's continuous `DocumentMutationMap` chain; a missing chain or external edit goes through context relocation.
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

    /// Without a usable mutation chain, match the context in a bounded window near the old position; on failure, clamp to a valid character boundary.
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
            // A missed context match proves nothing about the old block's ownership; drop the stable block identity and rebind via the new source line.
            anchor.block_id = None;
        }
        self.refresh_anchor_context(anchor);
        true
    }

    /// Pick the actual block at the viewport top from existing grouped-row geometry; missing bounds mean layout is not ready yet.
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
            // When the viewport top lands in inter-row whitespace, take the next visible row; probe only a bounded neighborhood instead of scanning every block in large documents.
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

    /// Capture the reading anchor from current rendered-column geometry (read-only, shared by render hooks and serialization).
    pub(super) fn capture_rendered_reading_anchor(
        &self,
        visible_blocks: &[VisibleBlock],
        cx: &App,
    ) -> Option<ReadingAnchor> {
        self.capture_rendered_anchor_with_entity(visible_blocks, cx)
            .map(|(anchor, _)| anchor)
    }

    /// Also return the entity identity so callers can populate the O(1) stable-block-to-entity cache, avoiding a whole-tree scan after every scroll.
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

    /// Source line/row heights use the same theme computation as `SourceSurfaceView` rendering, so restored pixel offsets align with row tops.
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
