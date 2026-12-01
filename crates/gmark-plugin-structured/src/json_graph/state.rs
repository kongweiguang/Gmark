// @author kongweiguang

//! Interactive state container for the JSON Graph subdomain.
//!
//! Uses `gmark_ui::text::TextInput` for both the filter/search box and node-value edit modal
//! (zero `Entity<Block>`), tracks layout memoization, collapse/row-limit state, and context menus.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use gmark_document_core::{
    DerivedProjectionProvider as _, DerivedProjectionRequest, DocumentSnapshot,
    ProjectionCancellation,
};
use gmark_json_graph::{JsonGraphItemId, JsonGraphNode, JsonGraphSnapshot};
use gmark_ui::text::{TextInput, TextInputOptions};
use gpui::{App, AppContext as _, Bounds, Entity, Pixels, SharedString};

use crate::projections::{JsonFocusedRoots, JsonGraphProjectionProvider};

use super::editing::{JsonGraphEditIssue, JsonGraphEditTarget};
use super::layout::{
    GraphLayout, GraphLayoutCache, GraphLayoutKey, MAX_ZOOM, MIN_ZOOM, READABLE_MIN_ZOOM,
    ROW_LIMIT_STEP, SEARCH_REVEAL_ZOOM, fit_camera, graph_layout, initial_collapsed_items,
    row_limit,
};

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

/// Domain state owned by `StructuredSurfaceView` when viewing a `FormatId::JSON` document.
pub struct JsonGraphState {
    pub provider: JsonGraphProjectionProvider,
    pub focused_roots: JsonFocusedRoots,
    pub snapshot: Option<Arc<JsonGraphSnapshot>>,
    pub parse_error: Option<SharedString>,
    pub layout_cache: Option<GraphLayoutCache>,
    pub collapsed: HashSet<Arc<str>>,
    pub row_limits: HashMap<JsonGraphItemId, usize>,
    pub camera_x: f32,
    pub camera_y: f32,
    pub zoom: f32,
    pub camera_fitted: bool,
    pub selected_item: Option<JsonGraphItemId>,
    pub filter_input: Entity<TextInput>,
    pub filter_query: String,
    pub matches: Vec<JsonGraphMatch>,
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
        let filter_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: "Filter JSON keys or values…".into(),
                    monospace: true,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });
        let edit_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: "Valid JSON value…".into(),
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
            layout_cache: None,
            collapsed: HashSet::new(),
            row_limits: HashMap::new(),
            camera_x: 0.0,
            camera_y: 0.0,
            zoom: 1.0,
            camera_fitted: false,
            selected_item: None,
            filter_input,
            filter_query: String::new(),
            matches: Vec::new(),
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

    /// Rebuilds the JSON Graph projection from an immutable `DocumentSnapshot`.
    pub fn rebuild_from_snapshot(
        &mut self,
        document: &dyn DocumentSnapshot,
        document_epoch: u64,
        item_limit: usize,
    ) {
        self.generation = self.generation.wrapping_add(1);
        let request = DerivedProjectionRequest {
            document_epoch,
            revision: document.revision().0,
            generation: self.generation,
            root: None,
            item_limit: item_limit.max(1),
        };
        let had_snapshot = self.snapshot.is_some();
        match self.provider.build(document, &request, &NeverCancelled) {
            Ok(raw) => {
                if let Some(typed) = raw.as_any().downcast_ref::<JsonGraphSnapshot>() {
                    let typed_arc = Arc::new(typed.clone());
                    if !had_snapshot {
                        for id in initial_collapsed_items(typed_arc.projection(), &self.row_limits)
                        {
                            self.collapsed.insert(id);
                        }
                    }
                    self.snapshot = Some(typed_arc);
                    self.parse_error = None;
                    self.layout_cache = None;
                    self.recompute_matches();
                }
            }
            Err(error) => {
                self.parse_error = Some(error.to_string().into());
            }
        }
    }

    /// Returns (or recomputes and caches) the laid-out [`GraphLayout`] for the current snapshot.
    pub fn ensure_layout(&mut self) -> Option<Arc<GraphLayout>> {
        let snapshot = self.snapshot.as_ref()?;
        let key = GraphLayoutKey::new(
            snapshot.document_epoch,
            snapshot.revision,
            snapshot.generation,
            &self.collapsed,
            &self.row_limits,
        );
        if let Some(cache) = &self.layout_cache
            && cache.key == key
        {
            return Some(Arc::clone(&cache.layout));
        }
        let layout = Arc::new(graph_layout(
            snapshot.projection(),
            &self.collapsed,
            &self.row_limits,
        ));
        self.layout_cache = Some(GraphLayoutCache {
            key,
            layout: Arc::clone(&layout),
        });
        Some(layout)
    }

    /// Fits the camera into the current viewport bounds if available.
    pub fn fit_to_viewport(&mut self, minimum_zoom: f32) {
        let Some(layout) = self.ensure_layout() else {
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
        let (cx, cy, zoom) = fit_camera(&layout, vw.max(240.0), vh.max(180.0), minimum_zoom);
        self.camera_x = cx;
        self.camera_y = cy;
        self.zoom = zoom;
        self.camera_fitted = true;
    }

    /// Adjusts zoom within `[MIN_ZOOM, MAX_ZOOM]`.
    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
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

    /// Returns `true` when `item_id` matches the active filter query (plus whether it is active).
    #[must_use]
    pub fn match_highlight(&self, item_id: &JsonGraphItemId) -> Option<bool> {
        let active_id = self.matches.get(self.active_match).map(|m| &m.item_id);
        self.matches
            .iter()
            .any(|m| &m.item_id == item_id)
            .then(|| active_id == Some(item_id))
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
        self.matches.clear();
        self.active_match = 0;
        let query = self.filter_query.trim().to_ascii_lowercase();
        if query.is_empty() {
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        for (node_index, node) in snapshot.projection().nodes.iter().enumerate() {
            if node.label.to_ascii_lowercase().contains(&query)
                || node.json_path.to_ascii_lowercase().contains(&query)
            {
                self.matches.push(JsonGraphMatch {
                    item_id: node.id.clone(),
                    node_index,
                    label: SharedString::from(node.label.as_ref().to_owned()),
                });
            }
            for field in node.fields.iter() {
                if field.label.to_ascii_lowercase().contains(&query)
                    || field.display_value.to_ascii_lowercase().contains(&query)
                {
                    self.matches.push(JsonGraphMatch {
                        item_id: field.id.clone(),
                        node_index,
                        label: SharedString::from(format!(
                            "{}: {}",
                            field.label, field.display_value
                        )),
                    });
                }
            }
        }
    }
}
