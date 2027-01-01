// @author kongweiguang

//! Lossless `WorkspaceSessionPaneViewState` encoding and decoding for PDF reader panes.
//!
//! Stores a versioned, namespaced `gmark.pdf` payload inside
//! `WorkspaceSessionPaneViewState::table_layout` so current page, zoom factor,
//! fit mode, and scroll offsets survive session restoration and split-pane forking
//! without modifying `gmark-config`.

use std::path::Path;
use std::time::SystemTime;

use gmark_config::WorkspaceSessionPaneViewState;
use gpui::{CursorStyle, Pixels, Point, SharedString};
use serde::{Deserialize, Serialize};

use super::cache::PdfTileCache;
use super::layout::{FitMode, MAX_ZOOM, MIN_ZOOM, PdfLayout};
use crate::engine::text::{PageRect, PageText, PdfLinkTarget, SelectionGranularity, TextAnchor};
use crate::engine::{PdfDocInfo, PdfLoadError};

/// Stable plugin namespace embedded inside `table_layout`.
pub const PDF_STATE_PLUGIN_ID: &str = "gmark.pdf";
/// Current schema version for serialized PDF view state.
pub const PDF_STATE_VERSION: u32 = 1;

const MAX_SCROLL_ABS: f32 = 10_000_000.0;

/// Restorable PDF reader viewport state persisted across sessions and split forks.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfViewState {
    /// 0-based active page index.
    pub page: u32,
    /// Manual or resolved logical zoom factor (`1.0` = 100%).
    pub zoom: f32,
    /// Active viewport fit policy (`Width`, `Page`, or `Manual`).
    pub fit_mode: FitMode,
    /// Horizontal viewport scroll offset in logical pixels.
    pub scroll_x: f32,
    /// Vertical viewport scroll offset in logical pixels.
    pub scroll_y: f32,
}

impl Default for PdfViewState {
    fn default() -> Self {
        Self {
            page: 0,
            zoom: 1.0,
            fit_mode: FitMode::Width,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }
}

impl PdfViewState {
    /// Constructs a sanitized PDF view state with finite clamped zoom and scroll coordinates.
    #[must_use]
    pub fn new(page: u32, zoom: f32, fit_mode: FitMode, scroll_x: f32, scroll_y: f32) -> Self {
        Self {
            page,
            zoom: sanitize_zoom(zoom),
            fit_mode,
            scroll_x: sanitize_scroll_value(scroll_x),
            scroll_y: sanitize_scroll_value(scroll_y),
        }
    }

    /// Encodes this PDF view state into a `WorkspaceSession`-compatible pane state.
    #[must_use]
    pub fn encode(&self) -> WorkspaceSessionPaneViewState {
        encode_view_state(self)
    }

    /// Decodes a persisted `WorkspaceSessionPaneViewState`, falling back safely on corrupt or foreign payloads.
    #[must_use]
    pub fn decode(state: Option<&WorkspaceSessionPaneViewState>) -> Self {
        decode_view_state(state)
    }
}

/// Encodes [`PdfViewState`] into `WorkspaceSessionPaneViewState` with `table_layout` metadata.
#[must_use]
pub fn encode_view_state(state: &PdfViewState) -> WorkspaceSessionPaneViewState {
    let payload = PersistedPdfPayload {
        plugin: PDF_STATE_PLUGIN_ID.to_owned(),
        version: PDF_STATE_VERSION,
        page: state.page,
        zoom: sanitize_zoom(state.zoom),
        fit_mode: state.fit_mode,
    };
    WorkspaceSessionPaneViewState {
        view_mode: Some("preview".to_owned()),
        scroll_x: sanitize_scroll_option(state.scroll_x),
        scroll_y: sanitize_scroll_option(state.scroll_y),
        table_layout: serde_json::to_value(payload).ok(),
        ..WorkspaceSessionPaneViewState::default()
    }
}

/// Decodes [`PdfViewState`] from an optional `WorkspaceSessionPaneViewState`.
///
/// Rejects payloads from other plugins, unsupported schema versions, or malformed JSON by
/// returning clean defaults while preserving valid scroll offsets when available.
#[must_use]
pub fn decode_view_state(state: Option<&WorkspaceSessionPaneViewState>) -> PdfViewState {
    let Some(state) = state else {
        return PdfViewState::default();
    };
    let scroll_x = state.scroll_x.map(sanitize_scroll_value).unwrap_or(0.0);
    let scroll_y = state.scroll_y.map(sanitize_scroll_value).unwrap_or(0.0);

    if let Some(raw) = state.table_layout.as_ref()
        && let Ok(payload) = serde_json::from_value::<PersistedPdfPayload>(raw.clone())
        && payload.plugin == PDF_STATE_PLUGIN_ID
        && payload.version == PDF_STATE_VERSION
    {
        return PdfViewState {
            page: payload.page,
            zoom: sanitize_zoom(payload.zoom),
            fit_mode: payload.fit_mode,
            scroll_x,
            scroll_y,
        };
    }

    PdfViewState {
        page: 0,
        zoom: 1.0,
        fit_mode: FitMode::Width,
        scroll_x,
        scroll_y,
    }
}

/// Clamps and sanitizes a PDF zoom factor so non-finite or out-of-range inputs never break layout.
#[must_use]
pub fn sanitize_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() && zoom > 0.0 {
        zoom.clamp(MIN_ZOOM, MAX_ZOOM)
    } else {
        1.0
    }
}

fn sanitize_scroll_value(offset: f32) -> f32 {
    if offset.is_finite() {
        offset.clamp(0.0, MAX_SCROLL_ABS)
    } else {
        0.0
    }
}

fn sanitize_scroll_option(offset: f32) -> Option<f32> {
    offset
        .is_finite()
        .then(|| offset.clamp(0.0, MAX_SCROLL_ABS))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PersistedPdfPayload {
    plugin: String,
    version: u32,
    #[serde(default)]
    page: u32,
    #[serde(default = "default_zoom")]
    zoom: f32,
    #[serde(default)]
    fit_mode: FitMode,
}

const fn default_zoom() -> f32 {
    1.0
}

/// Cross-page interactive text selection state for `PdfViewerView`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PdfSelectionState {
    pub anchor: TextAnchor,
    pub head: TextAnchor,
    pub granularity: SelectionGranularity,
    pub dragging: bool,
}

impl PdfSelectionState {
    /// Starts a new pointer selection at `(page, x, y)` with the given granularity.
    #[must_use]
    pub const fn begin(page: u32, x: f32, y: f32, granularity: SelectionGranularity) -> Self {
        let anchor = TextAnchor { page, x, y };
        Self {
            anchor,
            head: anchor,
            granularity,
            dragging: true,
        }
    }

    /// Selects the entire bounding area of `page`.
    #[must_use]
    pub const fn whole_page(page: u32, width: f32, height: f32) -> Self {
        Self {
            anchor: TextAnchor {
                page,
                x: 0.0,
                y: 0.0,
            },
            head: TextAnchor {
                page,
                x: width,
                y: height,
            },
            granularity: SelectionGranularity::Line,
            dragging: false,
        }
    }

    /// Returns `(start, end)` ordered by reading position `(page, y, x)`.
    #[must_use]
    pub fn ordered(&self) -> (TextAnchor, TextAnchor) {
        let (a, b) = (self.anchor, self.head);
        if (a.page, a.y, a.x) <= (b.page, b.y, b.x) {
            (a, b)
        } else {
            (b, a)
        }
    }

    /// Extracts selected plain text across all pages covered by this selection.
    #[must_use]
    pub fn selected_text(&self, cache: &PdfTileCache) -> Option<String> {
        let (start, end) = self.ordered();
        let mut parts = Vec::new();
        for page in start.page..=end.page {
            let Some(text) = cache.peek_text(page) else {
                continue;
            };
            if let Some(range) = page_selection_range(text, page, start, end, self.granularity) {
                let segment = text.range_text(range);
                if !segment.is_empty() {
                    parts.push(segment);
                }
            }
        }
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    /// Returns merged PDF-point highlight rectangles for `page`.
    #[must_use]
    pub fn rects_for_page(&self, page: u32, cache: &PdfTileCache) -> Vec<PageRect> {
        let (start, end) = self.ordered();
        if page < start.page || page > end.page {
            return Vec::new();
        }
        cache
            .peek_text(page)
            .and_then(|text| {
                page_selection_range(text, page, start, end, self.granularity)
                    .map(|range| text.range_rects(range))
            })
            .unwrap_or_default()
    }
}

fn page_selection_range(
    text: &PageText,
    page: u32,
    start: TextAnchor,
    end: TextAnchor,
    granularity: SelectionGranularity,
) -> Option<std::ops::Range<usize>> {
    if start.page == end.page {
        return text.selection_range((start.x, start.y), (end.x, end.y), granularity);
    }
    if page == start.page {
        text.selection_range((start.x, start.y), (f32::MAX, f32::MAX), granularity)
    } else if page == end.page {
        text.selection_range((0.0, 0.0), (end.x, end.y), granularity)
    } else {
        (!text.glyphs.is_empty()).then_some(0..text.glyphs.len())
    }
}

const LINK_CLICK_SLOP_PX: f32 = 4.0;

/// Groups pointer pan, Space-hand, scrollbar drag, link-click, and text-selection state for `PdfViewerView`.
#[derive(Clone, Debug, Default)]
pub struct PdfPointerState {
    pub pan_anchor: Option<(Point<Pixels>, f32, f64)>,
    pub scrollbar_drag_offset: Option<f32>,
    pub hovering_scrollbar: bool,
    pub space_held: bool,
    pub selection: Option<PdfSelectionState>,
    pub hovering_link: bool,
    pub pending_link: Option<(Point<Pixels>, PdfLinkTarget)>,
}

impl PdfPointerState {
    /// Starts drag-panning from window coordinates `pos` and current layout scroll offsets.
    pub fn begin_pan(&mut self, pos: Point<Pixels>, layout: &PdfLayout) {
        self.pending_link = None;
        self.scrollbar_drag_offset = None;
        self.pan_anchor = Some((pos, layout.scroll_x(), layout.scroll_y()));
    }

    /// Attempts to handle a left-down event on the vertical scrollbar track or thumb.
    ///
    /// Clicking the thumb preserves the grab offset; clicking the track centers the thumb
    /// under the cursor immediately and begins continuous dragging.
    pub fn try_begin_scrollbar_drag(
        &mut self,
        local: (f32, f32),
        layout: &mut PdfLayout,
    ) -> Option<bool> {
        let geom = layout.scrollbar_geometry()?;
        if !geom.hit_track(local.0, local.1) {
            return None;
        }
        self.pending_link = None;
        self.pan_anchor = None;
        self.hovering_scrollbar = true;
        if geom.hit_thumb(local.0, local.1) {
            self.scrollbar_drag_offset = Some(local.1 - geom.thumb_top);
            return Some(false);
        }
        let grab_offset = geom.thumb_height * 0.5;
        let prev_y = layout.scroll_y();
        let next_y = geom.scroll_y_for_thumb_top(local.1 - grab_offset, layout.max_scroll_y());
        layout.set_scroll(layout.scroll_x(), next_y);
        self.scrollbar_drag_offset = Some(grab_offset);
        Some(next_y >= prev_y)
    }

    /// Updates an active scrollbar thumb drag; returns `Some(scroll_dir_down)` when consumed.
    pub fn update_scrollbar_drag(&mut self, local_y: f32, layout: &mut PdfLayout) -> Option<bool> {
        let grab_offset = self.scrollbar_drag_offset?;
        let geom = layout.scrollbar_geometry()?;
        let prev_y = layout.scroll_y();
        let next_y = geom.scroll_y_for_thumb_top(local_y - grab_offset, layout.max_scroll_y());
        layout.set_scroll(layout.scroll_x(), next_y);
        Some(next_y >= prev_y)
    }

    /// Updates drag-panning; returns `Some(scroll_dir_down)` when panning consumed the move.
    pub fn update_pan(&mut self, pos: Point<Pixels>, layout: &mut PdfLayout) -> Option<bool> {
        let (start, sx, sy) = self.pan_anchor?;
        let (dx, dy) = (f32::from(pos.x - start.x), f32::from(pos.y - start.y));
        layout.set_scroll(sx - dx, sy - f64::from(dy));
        Some(dy < 0.0)
    }

    /// Starts text selection for `click_count` at viewport-local coordinates `local`.
    pub fn begin_selection(&mut self, click_count: usize, local: (f32, f32), layout: &PdfLayout) {
        let gran = match click_count {
            0 | 1 => SelectionGranularity::Char,
            2 => SelectionGranularity::Word,
            _ => SelectionGranularity::Line,
        };
        self.selection = layout
            .nearest_page_point(local.0, local.1)
            .map(|(p, x, y)| PdfSelectionState::begin(p, x, y, gran));
    }

    /// Updates active drag selection, scrollbar hover, and link-hover cursor hint; returns `true` to repaint.
    pub fn update_move(
        &mut self,
        pos: Point<Pixels>,
        local: (f32, f32),
        layout: &PdfLayout,
        cache: &PdfTileCache,
    ) -> bool {
        if let Some((start, _)) = &self.pending_link {
            let moved = (f32::from(pos.x - start.x)).hypot(f32::from(pos.y - start.y));
            if moved > LINK_CLICK_SLOP_PX {
                self.pending_link = None;
            }
        }
        if let Some(sel) = self.selection.as_mut()
            && sel.dragging
            && let Some((page, x, y)) = layout.nearest_page_point(local.0, local.1)
        {
            sel.head = TextAnchor { page, x, y };
            return true;
        }
        let over_sb = layout
            .scrollbar_geometry()
            .is_some_and(|g| g.hit_track(local.0, local.1));
        let hovering_link = !over_sb
            && layout
                .hit_test_page(local.0, local.1)
                .and_then(|(p, x, y)| cache.peek_text(p)?.hit_link(x, y))
                .is_some();
        let changed = over_sb != self.hovering_scrollbar || hovering_link != self.hovering_link;
        self.hovering_scrollbar = over_sb;
        self.hovering_link = hovering_link;
        changed
    }

    /// Ends active pan, scrollbar drag, or selection drag; returns `(dirty, activated_link)`.
    pub fn finish(&mut self, pos: Option<Point<Pixels>>) -> (bool, Option<PdfLinkTarget>) {
        let mut dirty =
            self.pan_anchor.take().is_some() | self.scrollbar_drag_offset.take().is_some();
        let link = self.pending_link.take().and_then(|(start, target)| {
            let end = pos?;
            let moved = (f32::from(end.x - start.x)).hypot(f32::from(end.y - start.y));
            (moved <= LINK_CLICK_SLOP_PX).then_some(target)
        });
        if let Some(sel) = self.selection.as_mut()
            && sel.dragging
        {
            sel.dragging = false;
            if sel.granularity == SelectionGranularity::Char && sel.anchor == sel.head {
                self.selection = None;
            }
            dirty = true;
        }
        (dirty, link)
    }

    /// Returns `true` when the vertical scrollbar thumb should render in its active/hovered state.
    #[must_use]
    pub const fn scrollbar_active(&self) -> bool {
        self.hovering_scrollbar || self.scrollbar_drag_offset.is_some()
    }

    /// Resolves the appropriate mouse cursor for the current interaction mode.
    #[must_use]
    pub fn cursor_style(&self) -> CursorStyle {
        if self.scrollbar_active() {
            CursorStyle::Arrow
        } else if self.pan_anchor.is_some() {
            CursorStyle::ClosedHand
        } else if self.space_held {
            CursorStyle::OpenHand
        } else if self.hovering_link {
            CursorStyle::PointingHand
        } else {
            CursorStyle::IBeam
        }
    }
}

/// Lifecycle state of an asynchronous PDF open request.
#[derive(Clone, Debug)]
pub enum PdfLoadState {
    Loading,
    Ready(PdfDocInfo),
    Failed(PdfLoadError),
}

impl PdfLoadState {
    #[must_use]
    pub fn doc_info(&self) -> Option<&PdfDocInfo> {
        match self {
            Self::Ready(info) => Some(info),
            _ => None,
        }
    }

    #[must_use]
    pub fn load_error(&self) -> Option<&PdfLoadError> {
        match self {
            Self::Failed(err) => Some(err),
            _ => None,
        }
    }

    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// Reads `(mtime, byte_len)` for a PDF path on disk without panicking on IO errors.
#[must_use]
pub fn read_file_meta(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
}

/// Derives a non-empty tab title from `path`.
#[must_use]
pub fn pdf_file_title(path: &Path) -> SharedString {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
        .into()
}

/// First fit the recorded target page, then restore the absolute scroll offset, avoiding mixed-size documents reusing the first page's ratio.
pub fn apply_restored_layout(layout: &mut PdfLayout, restored: &PdfViewState) {
    layout.apply_initial_zoom(restored.fit_mode, restored.zoom);
    if restored.fit_mode == FitMode::Page {
        layout.scroll_to_page(restored.page);
    }
    if restored.scroll_y > 1.0 || restored.scroll_x > 1.0 {
        layout.set_scroll(restored.scroll_x, f64::from(restored.scroll_y));
    } else if restored.page > 0 {
        layout.scroll_to_page(restored.page);
    }
}
