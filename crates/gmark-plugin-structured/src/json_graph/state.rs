// @author kongweiguang

//! Interactive state container for the JSON Graph subdomain.
//!
//! Uses `gmark_ui::text::TextInput` for both the filter/search box and node-value edit modal
//! (zero `Entity<Block>`), tracks layout memoization, collapse/row-limit state, automatic
//! Split/viewport camera fitting, and context menus.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::json_graph_model::{JsonGraphItemId, JsonGraphNode, JsonGraphSnapshot};
use gmark_document_core::{
    DerivedProjectionProvider as _, DerivedProjectionRequest, DocumentSnapshot,
    ProjectionCancellation, ProjectionError,
};
use gmark_ui::text::{TextInput, TextInputOptions, TextInputSlot};
use gmark_ui::theme::ThemeManager;
use gpui::{App, AppContext as _, Bounds, Entity, Pixels, SharedString, prelude::*, px, svg};

use crate::i18n;
use crate::projections::{JsonFocusedRoots, JsonGraphProjectionProvider};

use super::camera::{collect_graph_matches, is_empty_json_document};
use super::editing::{JsonGraphEditIssue, JsonGraphEditTarget};
use super::layout::{
    CardTypographyMetrics, GraphLayout, GraphLayoutCache, GraphLayoutKey, MAX_ZOOM, MIN_ZOOM,
    READABLE_MIN_ZOOM, ROW_LIMIT_STEP, SEARCH_REVEAL_ZOOM, fit_camera, graph_layout_with_metrics,
    initial_collapsed_items, row_limit, zoom_camera_around_point,
};

const ICON_SEARCH: &str = "icon/ui/search.svg";
const AUTO_FIT_WIDTH_DELTA_THRESHOLD: f32 = 48.0;

/// One filter/find match inside the currently projected JSON Graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonGraphMatch {
    pub item_id: JsonGraphItemId,
    pub node_index: usize,
    pub label: SharedString,
}

/// Anchored right-click context menu state for a graph node or field.
#[derive(Clone, Debug, PartialEq)]
pub struct JsonGraphContextMenu {
    pub item_id: JsonGraphItemId,
    pub x: f32,
    pub y: f32,
}

struct NeverCancelled;

impl ProjectionCancellation for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Unified result of building a JSON Graph projection in the background or synchronously, avoiding duplicated state-transition logic between main and worker threads.
pub(crate) enum JsonGraphBuildOutcome {
    Empty,
    Ready(Arc<JsonGraphSnapshot>),
    Error(ProjectionError),
}

/// Build a JSON Graph projection from an immutable snapshot; safe to execute in background thread pools and responsive to cancellation signals.
pub(crate) fn build_json_graph_outcome(
    document: &dyn DocumentSnapshot,
    focused_roots: &JsonFocusedRoots,
    document_epoch: u64,
    generation: u64,
    item_limit: usize,
    cancellation: &dyn ProjectionCancellation,
) -> JsonGraphBuildOutcome {
    if cancellation.is_cancelled() {
        return JsonGraphBuildOutcome::Error(ProjectionError::Cancelled);
    }
    if is_empty_json_document(document) {
        return JsonGraphBuildOutcome::Empty;
    }
    let provider = JsonGraphProjectionProvider::new(Arc::clone(focused_roots));
    let request = DerivedProjectionRequest {
        document_epoch,
        revision: document.revision().0,
        generation,
        root: None,
        item_limit: item_limit.max(1),
    };
    match provider.build(document, &request, cancellation) {
        Ok(raw) => match raw.as_any().downcast_ref::<JsonGraphSnapshot>() {
            Some(typed) => JsonGraphBuildOutcome::Ready(Arc::new(typed.clone())),
            None => JsonGraphBuildOutcome::Empty,
        },
        Err(error) => JsonGraphBuildOutcome::Error(error),
    }
}

/// Domain state owned by `StructuredSurfaceView` when viewing a `FormatId::JSON` document.
pub struct JsonGraphState {
    pub provider: JsonGraphProjectionProvider,
    pub focused_roots: JsonFocusedRoots,
    pub snapshot: Option<Arc<JsonGraphSnapshot>>,
    pub parse_error: Option<SharedString>,
    pub parse_error_detail: Option<(u64, SharedString)>,
    pub layout_cache: Option<GraphLayoutCache>,
    pub typography: CardTypographyMetrics,
    pub collapsed: HashSet<Arc<str>>,
    pub row_limits: HashMap<JsonGraphItemId, usize>,
    pub camera_x: f32,
    pub camera_y: f32,
    pub zoom: f32,
    pub pan_drag_origin: Option<(f32, f32, f32, f32)>,
    pub camera_fitted: bool,
    pub pending_auto_fit: bool,
    pub auto_fit_min_zoom: f32,
    pub last_fitted_viewport: Option<(f32, f32)>,
    pub selected_item: Option<JsonGraphItemId>,
    pub filter_input: Entity<TextInput>,
    pub filter_query: String,
    pub matches: Vec<JsonGraphMatch>,
    match_ids: HashSet<JsonGraphItemId>,
    pub active_match: usize,
    pub edit_input: Entity<TextInput>,
    pub edit_target: Option<JsonGraphEditTarget>,
    pub edit_original: Option<Arc<str>>,
    pub edit_error: Option<SharedString>,
    pub edit_issue: Option<JsonGraphEditIssue>,
    pub context_menu: Option<JsonGraphContextMenu>,
    pub canvas_bounds: Arc<Mutex<Option<Bounds<Pixels>>>>,
    pub generation: u64,
}

impl JsonGraphState {
    /// Initializes an empty [`JsonGraphState`] with dedicated `TextInput` entities.
    pub fn new(cx: &mut App) -> Self {
        let focused_roots: JsonFocusedRoots = Arc::new(Mutex::new(HashMap::new()));
        let provider = JsonGraphProjectionProvider::new(Arc::clone(&focused_roots));
        let filter_placeholder = i18n::json_graph_filter_placeholder(cx);
        let edit_placeholder = i18n::json_graph_edit_placeholder(cx);
        let filter_input = cx.new(|cx| {
            let mut input = TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: filter_placeholder,
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            );
            input.set_prefix_slot(
                Some(TextInputSlot::Element(Arc::new(|_window, cx| {
                    let icon_color = cx
                        .global::<ThemeManager>()
                        .current_arc()
                        .colors
                        .workbench
                        .icon;
                    svg()
                        .path(ICON_SEARCH)
                        .size(px(13.0))
                        .text_color(icon_color)
                        .into_any_element()
                }))),
                cx,
            );
            input
        });
        let edit_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: edit_placeholder,
                    monospace: true,
                    sanitize_newlines: false,
                    ..TextInputOptions::default()
                },
            )
        });
        Self {
            provider,
            focused_roots,
            snapshot: None,
            parse_error: None,
            parse_error_detail: None,
            layout_cache: None,
            typography: CardTypographyMetrics::default(),
            collapsed: HashSet::new(),
            row_limits: HashMap::new(),
            camera_x: 0.0,
            camera_y: 0.0,
            zoom: 1.0,
            pan_drag_origin: None,
            camera_fitted: false,
            pending_auto_fit: false,
            auto_fit_min_zoom: READABLE_MIN_ZOOM,
            last_fitted_viewport: None,
            selected_item: None,
            filter_input,
            filter_query: String::new(),
            matches: Vec::new(),
            match_ids: HashSet::new(),
            active_match: 0,
            edit_input,
            edit_target: None,
            edit_original: None,
            edit_error: None,
            edit_issue: None,
            context_menu: None,
            canvas_bounds: Arc::new(Mutex::new(None)),
            generation: 0,
        }
    }

    /// Refreshes locale-sensitive placeholders when the global UI language changes.
    pub fn sync_localized_placeholders(&self, cx: &mut App) {
        let filter_ph = i18n::json_graph_filter_placeholder(cx);
        let edit_ph = i18n::json_graph_edit_placeholder(cx);
        self.filter_input
            .update(cx, |input, cx| input.set_placeholder(filter_ph, cx));
        self.edit_input
            .update(cx, |input, cx| input.set_placeholder(edit_ph, cx));
    }

    /// Schedules an automatic camera re-fit (e.g. upon entering Split mode) using `min_zoom`.
    pub fn request_auto_fit(&mut self, min_zoom: f32) {
        self.pending_auto_fit = true;
        self.auto_fit_min_zoom = min_zoom;
    }

    /// Returns `true` when the camera should automatically re-fit for viewport `(width, height)`.
    #[must_use]
    pub fn should_auto_fit_for_viewport(&self, width: f32, height: f32) -> bool {
        if self.snapshot.is_none() || width <= 1.0 || height <= 1.0 {
            return false;
        }
        if !self.camera_fitted || self.pending_auto_fit {
            return true;
        }
        self.last_fitted_viewport
            .is_none_or(|(prev_w, _)| (width - prev_w).abs() > AUTO_FIT_WIDTH_DELTA_THRESHOLD)
    }

    /// Rebuilds the JSON Graph projection from an immutable `DocumentSnapshot`.
    ///
    /// Empty or whitespace/BOM-only JSON documents clear the projection cleanly without setting a
    /// red syntax error so the canvas displays the graceful empty-document state.
    pub fn rebuild_from_snapshot(
        &mut self,
        document: &dyn DocumentSnapshot,
        document_epoch: u64,
        item_limit: usize,
    ) {
        let generation = self.generation.wrapping_add(1);
        let outcome = build_json_graph_outcome(
            document,
            &self.focused_roots,
            document_epoch,
            generation,
            item_limit,
            &NeverCancelled,
        );
        self.apply_build_outcome(generation, outcome);
    }

    /// Apply a projection result produced synchronously or in the background; cancellation errors do not overwrite existing view state.
    pub(crate) fn apply_build_outcome(&mut self, generation: u64, outcome: JsonGraphBuildOutcome) {
        self.generation = generation;
        match outcome {
            JsonGraphBuildOutcome::Empty => {
                self.snapshot = None;
                self.parse_error = None;
                self.parse_error_detail = None;
                self.layout_cache = None;
                self.matches.clear();
                self.match_ids.clear();
                self.selected_item = None;
                self.active_match = 0;
            }
            JsonGraphBuildOutcome::Ready(typed_arc) => {
                let had_snapshot = self.snapshot.is_some();
                if !had_snapshot {
                    for id in initial_collapsed_items(typed_arc.projection(), &self.row_limits) {
                        self.collapsed.insert(id);
                    }
                }
                self.snapshot = Some(typed_arc);
                self.parse_error = None;
                self.parse_error_detail = None;
                self.layout_cache = None;
                self.recompute_matches();
            }
            JsonGraphBuildOutcome::Error(ProjectionError::Cancelled) => {}
            JsonGraphBuildOutcome::Error(error) => {
                self.parse_error_detail = match &error {
                    ProjectionError::InvalidJson { offset, message } => {
                        Some((*offset, SharedString::from(message.clone())))
                    }
                    _ => None,
                };
                self.parse_error = Some(error.to_string().into());
            }
        }
    }

    /// Updates card typography metrics from active theme typography, invalidating layout cache if changed.
    pub fn set_typography(&mut self, text_size: f32, line_height: f32) {
        let next = CardTypographyMetrics::from_typography(text_size, line_height);
        if self.typography.cache_key() != next.cache_key() {
            self.typography = next;
            self.layout_cache = None;
        }
    }

    /// Returns (or recomputes and caches) the laid-out [`GraphLayout`] for the current snapshot.
    pub fn ensure_layout(&mut self) -> Option<Arc<GraphLayout>> {
        let snapshot = self.snapshot.as_ref()?;
        let key = GraphLayoutKey::with_metrics(
            snapshot.document_epoch,
            snapshot.revision,
            snapshot.generation,
            self.typography,
            &self.collapsed,
            &self.row_limits,
        );
        if let Some(cache) = &self.layout_cache
            && cache.key == key
        {
            return Some(Arc::clone(&cache.layout));
        }
        let layout = Arc::new(graph_layout_with_metrics(
            snapshot.projection(),
            &self.collapsed,
            &self.row_limits,
            self.typography,
        ));
        self.layout_cache = Some(GraphLayoutCache {
            key,
            layout: Arc::clone(&layout),
        });
        Some(layout)
    }

    /// Fits the camera into the current measured viewport bounds (or fallback dimensions before first paint).
    pub fn fit_to_viewport(&mut self, minimum_zoom: f32) {
        let measured = self
            .canvas_bounds
            .lock()
            .ok()
            .and_then(|bounds| *bounds)
            .map(|bounds| (f32::from(bounds.size.width), f32::from(bounds.size.height)))
            .filter(|(w, h)| *w > 1.0 && *h > 1.0);
        let (vw, vh) = measured.unwrap_or((960.0, 600.0));
        self.fit_to_viewport_dimensions(vw, vh, minimum_zoom, measured.is_some());
    }

    /// Fits the camera explicitly to `(viewport_width, viewport_height)`.
    pub fn fit_to_viewport_dimensions(
        &mut self,
        viewport_width: f32,
        viewport_height: f32,
        minimum_zoom: f32,
        measured_from_layout: bool,
    ) {
        let Some(layout) = self.ensure_layout() else {
            return;
        };
        let (cx, cy, zoom) = fit_camera(
            &layout,
            viewport_width.max(240.0),
            viewport_height.max(180.0),
            minimum_zoom,
        );
        self.camera_x = cx;
        self.camera_y = cy;
        self.zoom = zoom;
        self.camera_fitted = true;
        if measured_from_layout {
            self.last_fitted_viewport = Some((viewport_width, viewport_height));
            self.pending_auto_fit = false;
        }
    }

    /// Adjusts zoom within `[MIN_ZOOM, MAX_ZOOM]`.
    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
    }

    /// Adjusts zoom around a viewport-local point `(anchor_x, anchor_y)` for mouse-wheel zoom.
    pub fn zoom_around_point(&mut self, delta: f32, anchor_x: f32, anchor_y: f32) {
        let next_zoom = (self.zoom + delta).clamp(MIN_ZOOM, MAX_ZOOM);
        self.apply_anchored_zoom(next_zoom, anchor_x, anchor_y);
    }

    /// Scale the canvas by the given factor around the in-viewport anchor `(anchor_x, anchor_y)`, for continuous zoom gestures such as touchpad two-finger pinch.
    ///
    /// Factor scaling corresponds 1:1 with the ratio semantics of DirectManipulation / macOS `PinchEvent.delta`,
    /// maintaining stable gesture tracking at every zoom level, avoiding fixed-step addition being too slow at high magnification or jumping at low magnification.
    pub fn zoom_by_factor_around_point(
        &mut self,
        factor: f32,
        anchor_x: f32,
        anchor_y: f32,
    ) -> bool {
        if !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        let next_zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.apply_anchored_zoom(next_zoom, anchor_x, anchor_y)
    }

    fn apply_anchored_zoom(&mut self, next_zoom: f32, anchor_x: f32, anchor_y: f32) -> bool {
        if (next_zoom - self.zoom).abs() < f32::EPSILON {
            return false;
        }
        let (cx, cy, z) = zoom_camera_around_point(
            self.camera_x,
            self.camera_y,
            self.zoom,
            next_zoom,
            anchor_x,
            anchor_y,
        );
        self.camera_x = cx;
        self.camera_y = cy;
        self.zoom = z;
        self.camera_fitted = true;
        self.pending_auto_fit = false;
        true
    }

    /// Toggles collapsed state for a graph node ID.
    pub fn toggle_collapse(&mut self, node_id: &str) {
        if self.collapsed.contains(node_id) {
            self.collapsed.remove(node_id);
        } else {
            self.collapsed.insert(Arc::from(node_id));
        }
        self.layout_cache = None;
    }

    /// Expands the visible row limit for `node_id` by one step.
    pub fn expand_more_rows(&mut self, node_id: &JsonGraphItemId) {
        let next = row_limit(node_id, &self.row_limits).saturating_add(ROW_LIMIT_STEP);
        self.row_limits.insert(node_id.clone(), next);
        self.layout_cache = None;
    }

    /// Updates the search/filter query and jumps to the first matching node or field.
    pub fn set_filter_query(&mut self, query: String) {
        self.filter_query = query;
        self.recompute_matches();
        if let Some(first) = self.matches.first().cloned() {
            self.selected_item = Some(first.item_id.clone());
            self.reveal_node(first.node_index);
        }
    }

    /// Advances to the next match in the JSON Graph.
    pub fn find_next(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        self.active_match = (self.active_match + 1) % self.matches.len();
        if let Some(hit) = self.matches.get(self.active_match).cloned() {
            self.selected_item = Some(hit.item_id);
            self.reveal_node(hit.node_index);
        }
    }

    /// Moves to the previous match in the JSON Graph.
    pub fn find_previous(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        self.active_match = if self.active_match == 0 {
            self.matches.len().saturating_sub(1)
        } else {
            self.active_match - 1
        };
        if let Some(hit) = self.matches.get(self.active_match).cloned() {
            self.selected_item = Some(hit.item_id);
            self.reveal_node(hit.node_index);
        }
    }

    /// Returns whether any JSON Graph `TextInput` currently holds an active IME composition.
    #[must_use]
    pub fn has_active_ime_composition(&self, cx: &App) -> bool {
        self.filter_input.read(cx).has_ime_composition()
            || self.edit_input.read(cx).has_ime_composition()
    }

    /// Use a `HashSet` to determine in O(1) whether `item_id` matches the current filter term (also returning whether it is the active item).
    #[must_use]
    pub fn match_highlight(&self, item_id: &JsonGraphItemId) -> Option<bool> {
        if !self.match_ids.contains(item_id) {
            return None;
        }
        let is_active = self
            .matches
            .get(self.active_match)
            .is_some_and(|m| &m.item_id == item_id);
        Some(is_active)
    }

    /// Centers the camera on `node_index` at a readable zoom level.
    pub fn reveal_node(&mut self, node_index: usize) {
        let Some(layout) = self.ensure_layout() else {
            return;
        };
        let Some(positioned) = layout.nodes.iter().find(|n| n.index == node_index) else {
            return;
        };
        let (vw, vh) = self
            .canvas_bounds
            .lock()
            .ok()
            .and_then(|bounds| *bounds)
            .map_or((960.0, 600.0), |bounds| {
                (f32::from(bounds.size.width), f32::from(bounds.size.height))
            });
        let zoom = self.zoom.clamp(SEARCH_REVEAL_ZOOM, MAX_ZOOM);
        self.zoom = zoom.max(READABLE_MIN_ZOOM);
        self.camera_x = vw * 0.5 - (positioned.x + positioned.width * 0.5) * self.zoom;
        self.camera_y = vh * 0.5 - (positioned.y + positioned.height * 0.5) * self.zoom;
    }

    /// Returns the projected nodes slice when available (used by outline and tests).
    #[must_use]
    pub fn nodes(&self) -> &[JsonGraphNode] {
        self.snapshot
            .as_ref()
            .map_or(&[], |snap| &snap.projection().nodes)
    }

    fn recompute_matches(&mut self) {
        self.active_match = 0;
        self.matches = self.snapshot.as_ref().map_or_else(Vec::new, |snap| {
            collect_graph_matches(snap.projection(), &self.filter_query)
        });
        self.match_ids = self.matches.iter().map(|m| m.item_id.clone()).collect();
    }
}
