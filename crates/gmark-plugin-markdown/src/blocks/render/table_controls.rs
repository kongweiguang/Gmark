// @author kongweiguang

//! Jitter-free table cheat control layer (top column `⋯`, left row `⋯`, right and bottom `+` bars).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{EntityId, ScrollHandle};
use uuid::Uuid;

use super::table_axis_menu::{AxisPopoverArgs, render_axis_popover};
use super::*;
use crate::markdown::table::TableColumnAlignment;
pub use crate::markdown::table::layout::TableHeaderHeightCache;
use crate::markdown::table::layout::TableHeaderHeightSignature;

/// The actual prepainted table slice surface geometry within a single frame; collected
/// independently according to the current view, to prevent expired coordinates across frames or
/// GPUI automatic scrolling from causing false probes that appear to be the currently visible
/// geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct TableChunkSurfaceMetrics {
    pub entity_id: EntityId,
    pub record_id: Uuid,
    pub chunk_key: usize,
    /// Used to filter out those off-screen slices that have not been rendered yet, for comparison with `list_state.rendered_range()`.
    pub row_index: Option<usize>,
    pub surface_top: f32,
    pub surface_bottom: f32,
    pub header_top: Option<f32>,
    pub header_height: Option<f32>,
    pub host_left: f32,
    pub host_right: f32,
    pub table_width: f32,
    pub content_width: f32,
    pub resolved_layout: Option<Arc<crate::markdown::table::layout::ResolvedTableLayout>>,
    pub is_first: bool,
    pub is_last: bool,
    pub body_row_count: usize,
}

/// Pane-based single-frame table rendering state: isolates the surface geometry of multiple panes
/// from width recheck requests. This prevents writing to global storage during `List::prepaint` and
/// avoiding cross-pane requests or dirty data across frames.
#[derive(Debug, Default)]
pub struct TableFrameState {
    pub surfaces: Vec<TableChunkSurfaceMetrics>,
    pub pending_remeasure: HashSet<EntityId>,
}

impl TableFrameState {
    /// When the frame starts, the surface geometry of the previous frame in this pane is cleared, along with any requests that need to be rechecked.
    pub fn clear(&mut self) {
        self.surfaces.clear();
        self.pending_remeasure.clear();
    }
}

/// A shared handle for the frame-level table state held by a single `MarkdownView`.
pub type SharedTableFrameState = Rc<RefCell<TableFrameState>>;

pub(super) const TABLE_SAFE_MARGIN_Y: f32 = 14.0;
pub(super) const TABLE_HOVER_BLEED_LEFT: f32 = 22.0;
pub(super) const TABLE_HOVER_BLEED_RIGHT: f32 = 20.0;
const MORE_HORIZONTAL_ICON: &str = "icon/ui/more-horizontal.svg";

/// The table declares that horizontal events are attributed to elements with a custom `on_scroll`
/// defined on them. Registration is done first using the built-in scrolling processor, followed by
/// registering the event. The events bubble in reverse order, so the built-in scrolling mechanism
/// applies the offset along the restrict axis first. After that, the watch stops, and the
/// horizontal events continue to bubble. This prevents the ancestor container from mapping x to y
/// again. Regular vertical scrolling and dual-axis touchpad events continue to bubble. The
/// determination is based solely on the axis of the event, without relying on speed, step size, or
/// platform origin.
#[cfg(feature = "native-html-render")]
pub(super) fn claim_table_horizontal_scroll_event(
    event: &ScrollEvent,
    window: &mut Window,
    cx: &mut App,
) {
    claim_table_horizontal_scroll_event_for_entity(None, event, window, cx);
}

/// Allow users to input data horizontally by scrolling the pane, separating the brother pane from other tables.
pub(super) fn claim_table_horizontal_scroll_event_for_entity(
    table_entity_id: Option<EntityId>,
    event: &ScrollEvent,
    _window: &mut Window,
    cx: &mut App,
) {
    let horizontal_only = match event.delta {
        ScrollDelta::Pixels(delta) => f32::from(delta.x) != 0.0 && f32::from(delta.y) == 0.0,
        ScrollDelta::Lines(delta) => delta.x != 0.0 && delta.y == 0.0,
    };
    if horizontal_only {
        if let Some(entity_id) = table_entity_id {
            TableUiOverlayStore::record_user_horizontal_scroll_input_for_entity(entity_id, cx);
        }
        cx.stop_propagation();
    }
}

#[derive(Clone, Default)]
pub(super) struct TableUiEntry {
    pub(super) hovered_cell: Option<(usize, usize)>,
    pub(super) zone_hovered: bool,
    pub(super) open_menu: Option<(TableAxisKind, usize)>,
}

/// The coordinates of the table rows/block windows within a single view; isolated by block entities to prevent overlapping across multiple panes of the same document.
#[derive(Clone, Default)]
struct TableGeometryEntry {
    table_top_y: Option<f32>,
    chunk_tops: HashMap<usize, f32>,
    row_metrics: HashMap<usize, (f32, f32)>,
    /// The window boundaries of each slice on the host are visible horizontally. When multiple
    /// slices share the same physical space, it is necessary to compare the coordinates of the
    /// target segments themselves. The old coordinates after the first segment leaves the screen
    /// cannot be reused. Otherwise, the horizontal display will cause the target segments to be
    /// displayed in the wrong positions.
    chunk_viewports: HashMap<usize, (f32, f32)>,
    /// The horizontal boundary of the table cell that was actually drawn in the previous frame; only one table cell is saved, and it is bounded by the slice boundaries.
    focused_cell_horizontal: Option<(usize, usize, f32, f32)>,
    /// The last measured effective table header height; intentionally retained when chunk 0 is rolled out of the viewport, and only refreshed when the entire entity is released or the signature changes.
    last_header_height: Option<TableHeaderHeightCache>,
}

impl TableGeometryEntry {
    /// Read the top edge of the specified slice; only the first segment is allowed to fall back to `table_top_y` to avoid borrowing errors in non-first segments.
    fn chunk_top(&self, chunk_key: usize) -> Option<f32> {
        self.chunk_tops
            .get(&chunk_key)
            .copied()
            .or_else(|| (chunk_key == 0).then_some(self.table_top_y).flatten())
    }
}

#[derive(Default)]
pub struct TableUiOverlayStore {
    /// Table external UI states that are isolated based on the entity's block identity (hovering over table cells, hovering over hot zones, open axis menus) to avoid interference with multiple panes in the same document.
    entity_entries: HashMap<EntityId, TableUiEntry>,
    /// The geometry of the probe is saved based on the entity identity (each view is an independent
    /// entity). The read anchor points and control layers only retrieve the row coordinates drawn
    /// in the current view last time. It is not possible to share absolute coordinates across
    /// different panes using a stable UUID.
    geometry: HashMap<EntityId, TableGeometryEntry>,
    /// The horizontal scroll handle is isolated by block entities; the segmented tables share an offset within the same pane, and multiple panes are independent of each other.
    entity_horizontal_scroll: HashMap<EntityId, ScrollHandle>,
    /// For users who are isolated based on table entities, simply scroll horizontally to enter the sequence numbers.
    entity_horizontal_scroll_seq: HashMap<EntityId, u64>,
}

impl TableUiOverlayStore {
    /// Lazy initialization and returning global storage references eliminate duplicate initialization patterns.
    fn ensure_mut(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }

    /// Users can simply scroll horizontally to enter the serial numbers of the specified table entities they want to read.
    pub(crate) fn user_horizontal_scroll_seq_for_entity(entity_id: EntityId, cx: &App) -> u64 {
        cx.try_global::<Self>()
            .and_then(|store| store.entity_horizontal_scroll_seq.get(&entity_id))
            .copied()
            .unwrap_or_default()
    }

    /// Records a single horizontal scrolling input by a user into a specified table entity.
    pub(crate) fn record_user_horizontal_scroll_input_for_entity(
        entity_id: EntityId,
        cx: &mut App,
    ) {
        let sequence = Self::ensure_mut(cx)
            .entity_horizontal_scroll_seq
            .entry(entity_id)
            .or_default();
        *sequence = sequence.wrapping_add(1);
    }

    /// Read the external UI state of the specified table block entity (isolated in multiple panes).
    pub(super) fn entry_for_entity(table_entity_id: EntityId, cx: &App) -> TableUiEntry {
        cx.try_global::<Self>()
            .and_then(|store| store.entity_entries.get(&table_entity_id))
            .cloned()
            .unwrap_or_default()
    }

    /// Query the currently open axis menu for the specified table block entity (multi-pane isolation).
    pub fn open_menu_for_entity(
        table_entity_id: EntityId,
        cx: &App,
    ) -> Option<(TableAxisKind, usize)> {
        cx.try_global::<Self>()
            .and_then(|store| store.entity_entries.get(&table_entity_id))
            .and_then(|entry| entry.open_menu)
    }

    pub fn has_open_menu(cx: &App) -> bool {
        cx.try_global::<Self>().is_some_and(|store| {
            store
                .entity_entries
                .values()
                .any(|entry| entry.open_menu.is_some())
        })
    }

    /// Synchronize table geometry based on the view: Retain the entities/blobs rendered in the
    /// previous frame, and clear any remaining entities and blobs from that view. Only operate on
    /// the entity keys recorded in the current view; do not affect the geometry in other panes.
    pub(crate) fn sync_active_table_geometry(
        previously_retained: &HashMap<EntityId, HashSet<usize>>,
        active: &HashMap<EntityId, HashSet<usize>>,
        cx: &mut App,
    ) {
        if cx.try_global::<Self>().is_none() {
            return;
        }
        let store = cx.global_mut::<Self>();
        for entity_id in previously_retained.keys() {
            match active.get(entity_id) {
                Some(chunks) => {
                    if let Some(entry) = store.geometry.get_mut(entity_id) {
                        Self::prune_geometry_chunks(entry, chunks);
                    }
                }
                None => {
                    store.geometry.remove(entity_id);
                }
            }
        }
        for (entity_id, chunks) in active {
            if let Some(entry) = store.geometry.get_mut(entity_id) {
                Self::prune_geometry_chunks(entry, chunks);
            }
        }
    }

    /// The probe is cliped according to the currently visible slice key, to avoid the situation
    /// where old slice coordinates still affect anchor hit after scrolling. `last_header_height`
    /// must be retained beyond chunk 0, so that the table header can maintain a stable height
    /// during deep scrolling.
    fn prune_geometry_chunks(entry: &mut TableGeometryEntry, chunks: &HashSet<usize>) {
        if !chunks.contains(&0) {
            entry.table_top_y = None;
        }
        entry.chunk_tops.retain(|chunk, _| chunks.contains(chunk));
        entry
            .chunk_viewports
            .retain(|chunk, _| chunks.contains(chunk));
        entry.row_metrics.retain(|&visual_row, _| {
            chunks.contains(&Self::table_chunk_key_for_visual_row(visual_row))
        });
        if let Some((visual_row, _, _, _)) = entry.focused_cell_horizontal
            && !chunks.contains(&Self::table_chunk_key_for_visual_row(visual_row))
        {
            entry.focused_cell_horizontal = None;
        }
    }

    /// Clear the geometry, external UI state, and horizontal scroll handle of a single block entity. Called when the block entity is released, to prevent repeated reopening and accumulation.
    pub(crate) fn remove_block_geometry(entity_id: EntityId, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            let store = cx.global_mut::<Self>();
            store.geometry.remove(&entity_id);
            store.entity_entries.remove(&entity_id);
            store.entity_horizontal_scroll.remove(&entity_id);
            store.entity_horizontal_scroll_seq.remove(&entity_id);
        }
    }

    /// Record the latest valid cache of the table header for the specified table entity, so that the table header can be continued to be displayed after chunk 0 is removed from the screen.
    pub(crate) fn record_header_height(
        table_entity_id: EntityId,
        signature: TableHeaderHeightSignature,
        height_px: f32,
        cx: &mut App,
    ) {
        if height_px <= 0.0 || !height_px.is_finite() {
            return;
        }
        Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default()
            .last_header_height = Some(TableHeaderHeightCache {
            signature,
            height_px,
        });
    }

    /// Read the cached table header height stored in the specified table entity (not affected by the clip of chunk 0).
    pub(crate) fn last_header_height(
        table_entity_id: EntityId,
        cx: &App,
    ) -> Option<TableHeaderHeightCache> {
        cx.try_global::<Self>()?
            .geometry
            .get(&table_entity_id)?
            .last_header_height
    }

    /// The table slices are divided into segments based on `MAX_TABLE_BODY_ROWS_PER_ROW`; the
    /// segment keys are derived from the visual rows, allowing for quick access to the geometry and
    /// target segments without scanning the entire table.
    pub(crate) fn table_chunk_key_for_visual_row(visual_row: usize) -> usize {
        if visual_row == 0 {
            0
        } else {
            let body_row = visual_row - 1;
            let step = crate::view::MAX_TABLE_BODY_ROWS_PER_ROW.max(1);
            (body_row / step) * step
        }
    }

    /// Query the relative position of the drawn table rows to the top edge of the window and the
    /// row height. Only the visible slice rows from the last drawing are returned. The operation
    /// does not involve traversing the entire table during execution. The caller provides the
    /// current block entity ID to isolate the coordinates of multiple panes.
    pub(crate) fn table_visual_row_window_bounds(
        table_entity_id: EntityId,
        visual_row: usize,
        chunk_key: usize,
        cx: &App,
    ) -> Option<(f32, f32)> {
        let entry = cx.try_global::<Self>()?.geometry.get(&table_entity_id)?;
        let &(relative_top, height) = entry.row_metrics.get(&visual_row)?;
        let chunk_top = entry.chunk_top(chunk_key)?;
        Some((chunk_top + relative_top, height))
    }

    /// The visual row that falls from the top of the viewport, calculated based on the geometry of the probe's real table row; only the rows that have been drawn in the current view are considered.
    pub(crate) fn table_visual_row_at_window_y(
        table_entity_id: EntityId,
        window_y: f32,
        cx: &App,
    ) -> Option<(usize, f32, f32)> {
        let entry = cx.try_global::<Self>()?.geometry.get(&table_entity_id)?;
        let mut covering: Option<(usize, f32, f32)> = None;
        let mut nearest_before: Option<(usize, f32, f32)> = None;
        for (&visual_row, &(relative_top, height)) in &entry.row_metrics {
            let Some(chunk_top) = entry.chunk_top(Self::table_chunk_key_for_visual_row(visual_row))
            else {
                continue;
            };
            let top = chunk_top + relative_top;
            let bottom = top + height;
            if top <= window_y + 0.5 && bottom > window_y {
                // When multiple probes with the same key overlap, the row closest to the top edge of the viewport is selected to avoid the anchor row being determined by the order of the HashMap.
                if covering.is_none_or(|(_, best_top, _)| top > best_top) {
                    covering = Some((visual_row, top, height));
                }
            } else if top <= window_y
                && nearest_before.is_none_or(|(_, best_top, _)| top > best_top)
            {
                nearest_before = Some((visual_row, top, height));
            }
        }
        if covering.is_some() {
            return covering;
        }
        if nearest_before.is_some() {
            return nearest_before;
        }
        entry
            .row_metrics
            .iter()
            .filter_map(|(&visual_row, &(relative_top, height))| {
                let chunk_top =
                    entry.chunk_top(Self::table_chunk_key_for_visual_row(visual_row))?;
                Some((visual_row, chunk_top + relative_top, height))
            })
            .min_by(|left, right| left.1.total_cmp(&right.1))
    }

    /// Read the relative metric of the target visual line within the sliced area currently displayed in the view. In the absence of geometry, the conservative fallback value is provided by the caller.
    pub(super) fn row_metric(
        table_entity_id: EntityId,
        visual_row: usize,
        cx: &App,
    ) -> Option<(f32, f32)> {
        cx.try_global::<Self>()?
            .geometry
            .get(&table_entity_id)?
            .row_metrics
            .get(&visual_row)
            .copied()
    }

    /// Set the hover table cell for the specified table block entity (multi-pane isolation).
    pub(super) fn set_hovered_cell_for_entity(
        table_entity_id: EntityId,
        cell: Option<(usize, usize)>,
        cx: &mut App,
    ) -> bool {
        let entry = Self::ensure_mut(cx)
            .entity_entries
            .entry(table_entity_id)
            .or_default();
        if entry.hovered_cell == cell {
            return false;
        }
        entry.hovered_cell = cell;
        true
    }

    /// Record the horizontally visible range of the window of the current slice host. The host
    /// probe does not include horizontal scrolling displacement, allowing the target table cell to
    /// be displayed horizontally by comparing the cell boundary with the actual viewport of the
    /// slice.
    pub(crate) fn record_chunk_viewport_horizontal(
        table_entity_id: EntityId,
        chunk_key: usize,
        left: f32,
        right: f32,
        cx: &mut App,
    ) {
        Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default()
            .chunk_viewports
            .insert(chunk_key, (left, right));
    }

    /// Read the horizontally visible range of the specified slice host; return None if the off-screen section has been clipped and is waiting for revelation logic to process it.
    pub(crate) fn table_chunk_viewport_horizontal(
        table_entity_id: EntityId,
        chunk_key: usize,
        cx: &App,
    ) -> Option<(f32, f32)> {
        cx.try_global::<Self>()?
            .geometry
            .get(&table_entity_id)?
            .chunk_viewports
            .get(&chunk_key)
            .copied()
    }

    /// Record the horizontal boundary of the table cell wrapper for the focus; each frame is
    /// overwritten by the current focus cell, allowing the horizontal reveal to scroll to the true
    /// outer boundary of the column without relying on guessing the text width.
    pub(crate) fn record_focused_cell_horizontal(
        table_entity_id: EntityId,
        visual_row: usize,
        column: usize,
        left: f32,
        right: f32,
        cx: &mut App,
    ) {
        Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default()
            .focused_cell_horizontal = Some((visual_row, column, left, right));
    }

    /// Read the horizontal boundary of the specified focus table cell wrapper; return None if the rows and columns do not match, to avoid reusing the outdated geometry of the previous focus.
    pub(crate) fn focused_cell_horizontal_bounds(
        table_entity_id: EntityId,
        visual_row: usize,
        column: usize,
        cx: &App,
    ) -> Option<(f32, f32)> {
        let (row, col, left, right) = cx
            .try_global::<Self>()?
            .geometry
            .get(&table_entity_id)?
            .focused_cell_horizontal?;
        (row == visual_row && col == column).then_some((left, right))
    }

    /// Record the top edge of a certain table slice. Isolate the view coordinates based on the entity identity of each block, and use relative positioning within each segment.
    pub(super) fn record_chunk_top(
        table_entity_id: EntityId,
        chunk_key: usize,
        top_y: f32,
        cx: &mut App,
    ) {
        let entry = Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default();
        entry.chunk_tops.insert(chunk_key, top_y);
        if chunk_key == 0 {
            entry.table_top_y = Some(top_y);
        }
    }

    /// Returns the handle for horizontal scrolling in a table shared with isolated block entities. The same applies to pane-based tables sharing column offsets, with multiple panes not interfering with each other.
    pub(crate) fn horizontal_scroll_handle_for_entity(
        table_entity_id: EntityId,
        cx: &mut App,
    ) -> ScrollHandle {
        Self::ensure_mut(cx)
            .entity_horizontal_scroll
            .entry(table_entity_id)
            .or_default()
            .clone()
    }

    /// Record the position and height of the visual line relative to the top edge of the
    /// corresponding slice. Non-first-slide slices must wait until their top edges are written
    /// before being converted. They cannot borrow the coordinates of another segment's
    /// `table_top_y`, otherwise mixing the coordinates of two segments could result in incorrect
    /// line geometry, leading to misleading display or reading of the anchor points.
    pub(super) fn record_row_bounds(
        table_entity_id: EntityId,
        chunk_key: usize,
        visual_row: usize,
        top_y: f32,
        height: f32,
        cx: &mut App,
    ) -> bool {
        let entry = Self::ensure_mut(cx)
            .geometry
            .entry(table_entity_id)
            .or_default();
        let Some(chunk_top) = entry.chunk_top(chunk_key) else {
            return false;
        };
        let rel_top = (top_y - chunk_top).max(0.0);
        let next = (rel_top, height.max(1.0));
        let changed = entry
            .row_metrics
            .get(&visual_row)
            .is_none_or(|prev| (prev.0 - next.0).abs() > 1.0 || (prev.1 - next.1).abs() > 1.0);
        entry.row_metrics.insert(visual_row, next);
        changed
    }

    /// Switch the axis operation menu for the specified table block entity, while closing the open menus on other panes.
    pub fn toggle_menu_for_entity(
        table_entity_id: EntityId,
        kind: TableAxisKind,
        index: usize,
        cx: &mut App,
    ) {
        let store = Self::ensure_mut(cx);
        let already_open = store
            .entity_entries
            .get(&table_entity_id)
            .is_some_and(|entry| entry.open_menu == Some((kind, index)));
        for entry in store.entity_entries.values_mut() {
            entry.open_menu = None;
        }
        if !already_open {
            store
                .entity_entries
                .entry(table_entity_id)
                .or_default()
                .open_menu = Some((kind, index));
        }
    }

    /// Set the hover state of the specified table block entity's extended thermal area (multi-pane isolation).
    pub(super) fn set_zone_hovered_for_entity(
        table_entity_id: EntityId,
        hovered: bool,
        cx: &mut App,
    ) -> bool {
        let entry = Self::ensure_mut(cx)
            .entity_entries
            .entry(table_entity_id)
            .or_default();
        if entry.zone_hovered == hovered {
            return false;
        }
        entry.zone_hovered = hovered;
        true
    }

    /// Only the axis operation menu of the specified table block entity is disabled (multi-pane isolation).
    pub fn close_menu_for_entity(table_entity_id: EntityId, cx: &mut App) {
        if cx.try_global::<Self>().is_some()
            && let Some(entry) = cx
                .global_mut::<Self>()
                .entity_entries
                .get_mut(&table_entity_id)
        {
            entry.open_menu = None;
            if !entry.zone_hovered {
                entry.hovered_cell = None;
            }
        }
    }

    pub fn close_all(cx: &mut App) -> bool {
        if !Self::has_open_menu(cx) {
            return false;
        }
        let store = cx.global_mut::<Self>();
        for entry in store.entity_entries.values_mut() {
            entry.open_menu = None;
            if !entry.zone_hovered {
                entry.hovered_cell = None;
            }
        }
        true
    }
}

impl Global for TableUiOverlayStore {}

/// Combine the surfaces of all slices, hosts, and table headers with the probe in the pane into a single snapshot.
pub(super) fn upsert_frame_table_surface(
    state: &SharedTableFrameState,
    default: TableChunkSurfaceMetrics,
    update: impl FnOnce(&mut TableChunkSurfaceMetrics),
) {
    let mut frame = state.borrow_mut();
    if let Some(existing) = frame
        .surfaces
        .iter_mut()
        .find(|item| item.entity_id == default.entity_id && item.chunk_key == default.chunk_key)
    {
        update(existing);
    } else {
        let mut item = default;
        update(&mut item);
        frame.surfaces.push(item);
    }
}

/// Write the retest request into the frame status of the corresponding pane, to avoid multiple panes sharing the global to-do collection.
pub(crate) fn request_frame_table_remeasure(state: &SharedTableFrameState, entity_id: EntityId) {
    state.borrow_mut().pending_remeasure.insert(entity_id);
}

/// When the viewport scrolls horizontally, the visible right boundary of the `+` rows and columns of the plugin `+` will never exceed the viewport container `host_width`.
pub fn table_visible_right_edge(table_width: f32, host_width: f32) -> f32 {
    table_width.min(host_width).max(0.0)
}

/// Constrain the X-coordinate of the `⋯` column to within `[0.0, (visible_right_edge - pill_width).max(0.0)]`.
pub fn clamped_table_column_pill_left(
    col_left: f32,
    col_width: f32,
    pill_width: f32,
    visible_right_edge: f32,
) -> f32 {
    let max_left = (visible_right_edge - pill_width).max(0.0);
    (col_left + (col_width - pill_width) / 2.0).clamp(0.0, max_left)
}

pub(super) struct TableExternalControlsArgs<'a> {
    pub(super) table_id: Uuid,
    pub(super) table_geometry_id: EntityId,
    pub(super) column_widths: &'a [f32],
    pub(super) total_rows: usize,
    pub(super) active_cell: Option<(usize, usize)>,
    pub(super) alignments: &'a [TableColumnAlignment],
    pub(super) table_width: f32,
    pub(super) host_width: f32,
    pub(super) weak_table: WeakEntity<Block>,
    pub(super) env: BlockRenderEnv<'a>,
    /// The visual row range of the current virtual slice and the boundary at both ends: This is only applicable to the axis control associated with this render section, to avoid duplicate elements in the same table.
    pub(super) rendered_visual_rows: std::ops::Range<usize>,
    pub(super) edges: SliceEdges,
}

struct AxisCapsuleSpec<'a> {
    table_id: Uuid,
    geometry_id: EntityId,
    kind: TableAxisKind,
    index: usize,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    icon_size: f32,
    is_open: bool,
    weak_table: WeakEntity<Block>,
    theme: &'a Theme,
}

/// Unify the `⋯` axis operations for the top column and left row in the render, ensuring that interaction routing, hover highlighting, and menu functionality are mutually exclusive.
fn render_axis_capsule(spec: AxisCapsuleSpec<'_>) -> AnyElement {
    let wb = &spec.theme.colors.workbench;
    let (id_prefix, debug_selector) = match spec.kind {
        TableAxisKind::Column => ("table-col-capsule", "table-column-axis-capsule"),
        TableAxisKind::Row => ("table-row-capsule", "table-row-axis-capsule"),
    };
    let geometry_id = spec.geometry_id;
    let kind = spec.kind;
    let index = spec.index;
    let is_open = spec.is_open;
    let hover_block = spec.weak_table.clone();
    let click_block = spec.weak_table.clone();
    let right_block = spec.weak_table;

    div()
        .id(ElementId::Name(
            format!("{id_prefix}-{}-{index}", spec.table_id).into(),
        ))
        .debug_selector(move || debug_selector.to_owned())
        .absolute()
        .top(px(spec.top))
        .left(px(spec.left))
        .w(px(spec.width))
        .h(px(spec.height))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border(px(1.0))
        .border_color(if is_open {
            wb.accent.opacity(0.65)
        } else {
            wb.border_subtle
        })
        .bg(if is_open {
            wb.accent_soft
        } else {
            wb.elevated_surface
        })
        .hover(|this| {
            this.bg(wb.control_hover)
                .border_color(wb.accent.opacity(0.5))
        })
        .cursor_pointer()
        .on_hover(move |hovered, _w, cx| {
            let _ = hover_block.update(cx, |_block, cx| {
                cx.emit(BlockEvent::RequestTableAxisPreview {
                    kind,
                    index,
                    hovered: *hovered,
                });
            });
        })
        .on_mouse_down(MouseButton::Left, move |_e, _w, cx| {
            cx.stop_propagation();
            crate::blocks::slash_command::BlockActionMenuStore::close_menu(cx);
            super::CalloutVariantPickerStore::close(cx);
            TableUiOverlayStore::toggle_menu_for_entity(geometry_id, kind, index, cx);
            cx.refresh_windows();
            let _ = click_block.update(cx, |_block, cx| cx.notify());
        })
        .on_mouse_down(MouseButton::Right, move |event, _w, cx| {
            cx.stop_propagation();
            TableUiOverlayStore::close_menu_for_entity(geometry_id, cx);
            let _ = right_block.update(cx, |_block, cx| {
                cx.emit(BlockEvent::RequestOpenTableAxisMenu {
                    kind,
                    index,
                    position: event.position,
                });
            });
        })
        .child(
            svg()
                .path(MORE_HORIZONTAL_ICON)
                .size(px(spec.icon_size))
                .text_color(if is_open {
                    wb.accent
                } else {
                    wb.text_secondary
                }),
        )
        .into_any_element()
}

/// Add additional columns on the right side and rows at the bottom of the render `+` bars.
fn render_append_axis_button(
    table_id: Uuid,
    kind: TableAxisKind,
    visible_right_edge: f32,
    tooltip: SharedString,
    weak_table: WeakEntity<Block>,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let (id_prefix, debug_selector) = match kind {
        TableAxisKind::Column => ("table-append-column-button", "table-append-column-button"),
        TableAxisKind::Row => ("table-append-row-button", "table-append-row-button"),
    };
    let base = div()
        .id(ElementId::Name(format!("{id_prefix}-{table_id}").into()))
        .debug_selector(move || debug_selector.to_owned())
        .absolute();
    let positioned = match kind {
        TableAxisKind::Column => base
            .top(px(TABLE_SAFE_MARGIN_Y))
            .bottom(px(TABLE_SAFE_MARGIN_Y))
            .left(px(visible_right_edge + 3.0))
            .w(px(13.0)),
        TableAxisKind::Row => base
            .left_0()
            .w(px(visible_right_edge))
            .bottom(px(0.0))
            .h(px(11.0)),
    };
    positioned
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .bg(wb.control_surface.opacity(0.45))
        .hover(|this| this.bg(wb.control_hover))
        .cursor_pointer()
        .tooltip(move |_w, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx))
        .on_mouse_down(MouseButton::Left, |_e, _w, cx| cx.stop_propagation())
        .on_click(move |_e, _w, cx| {
            cx.stop_propagation();
            let _ = weak_table.update(cx, |block, cx| {
                if !block.is_read_only() && block.kind() == BlockKind::Table {
                    let event = match kind {
                        TableAxisKind::Column => BlockEvent::RequestAppendTableColumn,
                        TableAxisKind::Row => BlockEvent::RequestAppendTableRow,
                    };
                    cx.emit(event);
                }
            });
        })
        .child(
            svg()
                .path(PLUS_ICON)
                .size(px(10.0))
                .text_color(wb.text_tertiary),
        )
        .into_any_element()
}

/// The control is located on the outer surface of the display. The column positioning is determined by the coordinates set by both the surface border and the column width inside the display.
pub(super) fn render_table_external_controls(
    args: TableExternalControlsArgs<'_>,
    cx: &mut Context<Block>,
) -> Vec<AnyElement> {
    let TableExternalControlsArgs {
        table_id,
        table_geometry_id: geometry_id,
        column_widths,
        total_rows,
        active_cell,
        alignments,
        table_width,
        host_width,
        weak_table,
        env,
        rendered_visual_rows,
        edges,
    } = args;
    let theme = env.theme;
    let strings = env.strings;
    let ui_entry = TableUiOverlayStore::entry_for_entity(geometry_id, cx);
    let open_menu = ui_entry.open_menu;
    let active_col = open_menu
        .and_then(|(kind, idx)| (kind == TableAxisKind::Column).then_some(idx))
        .or_else(|| active_cell.map(|(_, col)| col));
    let active_row = open_menu
        .and_then(|(kind, idx)| (kind == TableAxisKind::Row).then_some(idx))
        .or_else(|| active_cell.map(|(row, _)| row));

    let mut controls = Vec::with_capacity(6);
    let visible_right_edge = table_visible_right_edge(table_width, host_width);
    let pill_w = 26.0f32;
    let column_pill = active_col
        .filter(|col| *col < column_widths.len())
        .map(|col| {
            let scroll_offset_x = f32::from(
                TableUiOverlayStore::horizontal_scroll_handle_for_entity(geometry_id, cx)
                    .offset()
                    .x,
            );
            let col_start = theme.markdown_style.blocks.table_border_width
                + column_widths.iter().take(col).sum::<f32>()
                + scroll_offset_x;
            let col_end = col_start + column_widths[col];
            let is_open = open_menu == Some((TableAxisKind::Column, col));
            (col, col_start, col_end, is_open)
        });

    // The menu is disabled, and it only displays on the currently visible columns. This prevents the capsule from rolling out horizontally and hitting the edge of the host.
    if edges.first
        && let Some((col, col_start, col_end, is_open)) = column_pill
        && (is_open
            || !(col_end <= 0.0 || col_start >= visible_right_edge || visible_right_edge < pill_w))
    {
        let pill_h = 13.0f32;
        let pill_left = clamped_table_column_pill_left(
            col_start,
            column_widths[col],
            pill_w,
            visible_right_edge,
        )
        .max(0.0);
        controls.push(render_axis_capsule(AxisCapsuleSpec {
            table_id,
            geometry_id,
            kind: TableAxisKind::Column,
            index: col,
            left: pill_left,
            top: 0.0,
            width: pill_w,
            height: pill_h,
            icon_size: 12.0,
            is_open,
            weak_table: weak_table.clone(),
            theme,
        }));

        if is_open {
            let align = alignments
                .get(col)
                .copied()
                .unwrap_or(TableColumnAlignment::Default);
            let popover_left = pill_left.min((visible_right_edge - 184.0).max(0.0));
            controls.push(render_axis_popover(
                AxisPopoverArgs {
                    table_id,
                    table_geometry_id: geometry_id,
                    kind: TableAxisKind::Column,
                    index: col,
                    total_count: column_widths.len(),
                    current_alignment: Some(align),
                    left: popover_left,
                    top: pill_h + 4.0,
                    weak_table: weak_table.clone(),
                    theme,
                },
                cx,
            ));
        }
    }

    if rendered_visual_rows.contains(&active_row.unwrap_or(usize::MAX))
        && let Some(row) = active_row
        && row < total_rows
        && let Some((row_top, row_height)) = TableUiOverlayStore::row_metric(geometry_id, row, cx)
    {
        let pill_w = 14.0f32;
        let pill_h = 22.0f32;
        // The subsequent segments do not have any top-level safety margins. Only the first segment is overlapped with `TABLE_SAFE_MARGIN_Y` to prevent the capsule at the `⋯` position from being too far down.
        let top_margin = if edges.first {
            TABLE_SAFE_MARGIN_Y
        } else {
            0.0
        };
        let pill_top = top_margin + row_top + ((row_height - pill_h) / 2.0).max(0.0);
        let is_open = open_menu == Some((TableAxisKind::Row, row));
        controls.push(render_axis_capsule(AxisCapsuleSpec {
            table_id,
            geometry_id,
            kind: TableAxisKind::Row,
            index: row,
            left: -18.0,
            top: pill_top,
            width: pill_w,
            height: pill_h,
            icon_size: 11.0,
            is_open,
            weak_table: weak_table.clone(),
            theme,
        }));

        if is_open {
            controls.push(render_axis_popover(
                AxisPopoverArgs {
                    table_id,
                    table_geometry_id: geometry_id,
                    kind: TableAxisKind::Row,
                    index: row,
                    total_count: total_rows,
                    current_alignment: None,
                    left: 0.0,
                    top: pill_top,
                    weak_table: weak_table.clone(),
                    theme,
                },
                cx,
            ));
        }
    }

    // The block table only renders additional rows at the end of each section, preventing duplicate IDs for the same element in adjacent rows.
    if (ui_entry.zone_hovered || active_cell.is_some() || open_menu.is_some())
        && (edges.first || edges.last)
    {
        if edges.first {
            controls.push(render_append_axis_button(
                table_id,
                TableAxisKind::Column,
                visible_right_edge,
                strings.table_append_column.clone().into(),
                weak_table.clone(),
                theme,
            ));
        }
        if edges.last {
            controls.push(render_append_axis_button(
                table_id,
                TableAxisKind::Row,
                visible_right_edge,
                strings.table_append_row.clone().into(),
                weak_table,
                theme,
            ));
        }
    }

    controls
}
