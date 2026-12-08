// @author kongweiguang

//! Lossless `WorkspaceSessionPaneViewState` encoding and decoding for Typst document panes.
//!
//! Stores a versioned `gmark.typst` payload inside `WorkspaceSessionPaneViewState::table_layout`
//! alongside standard `view_mode`, `split_ratio`, `scroll_x`, and `scroll_y` fields so active
//! mode, split ratio, zoom, fit mode, page, and scroll position survive session restoration
//! and pane forking cleanly.

use gmark_config::WorkspaceSessionPaneViewState;
use serde::{Deserialize, Serialize};

use crate::preview::layout::{MAX_ZOOM, MIN_ZOOM, TypstFitMode};

/// Stable plugin namespace embedded inside `table_layout`.
pub const TYPST_STATE_PLUGIN_ID: &str = "gmark.typst";
/// Current schema version for serialized Typst view state.
pub const TYPST_STATE_VERSION: u32 = 1;

const MAX_SCROLL_ABS: f32 = 10_000_000.0;

/// Restorable Typst preview viewport state persisted across sessions and split forks.
#[derive(Clone, Debug, PartialEq)]
pub struct TypstViewState {
    /// Zero-based active page index.
    pub page: usize,
    /// Manual or resolved logical zoom factor (`1.0` = 100%, clamped to `0.25..=4.0`).
    pub zoom: f32,
    /// Active viewport fit policy (`Width`, `Page`, or `Manual`).
    pub fit_mode: TypstFitMode,
    /// Horizontal viewport scroll offset in logical pixels.
    pub scroll_x: f32,
    /// Vertical viewport scroll offset in logical pixels.
    pub scroll_y: f32,
}

impl Default for TypstViewState {
    fn default() -> Self {
        Self {
            page: 0,
            zoom: 1.0,
            fit_mode: TypstFitMode::Width,
            scroll_x: 0.0,
            scroll_y: 0.0,
        }
    }
}

impl TypstViewState {
    /// Constructs a sanitized Typst view state with finite clamped zoom and scroll offsets.
    #[must_use]
    pub fn new(
        page: usize,
        zoom: f32,
        fit_mode: TypstFitMode,
        scroll_x: f32,
        scroll_y: f32,
    ) -> Self {
        Self {
            page,
            zoom: sanitize_zoom(zoom),
            fit_mode,
            scroll_x: sanitize_scroll_value(scroll_x),
            scroll_y: sanitize_scroll_value(scroll_y),
        }
    }

    /// Encodes this preview state into a `WorkspaceSessionPaneViewState`.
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

/// Encodes [`TypstViewState`] into `WorkspaceSessionPaneViewState`.
#[must_use]
pub fn encode_view_state(state: &TypstViewState) -> WorkspaceSessionPaneViewState {
    let payload = PersistedTypstPayload {
        plugin: TYPST_STATE_PLUGIN_ID.to_owned(),
        version: TYPST_STATE_VERSION,
        page: state.page,
        zoom: sanitize_zoom(state.zoom),
        fit_mode: state.fit_mode,
    };
    WorkspaceSessionPaneViewState {
        scroll_x: sanitize_scroll_option(state.scroll_x),
        scroll_y: sanitize_scroll_option(state.scroll_y),
        table_layout: serde_json::to_value(payload).ok(),
        ..WorkspaceSessionPaneViewState::default()
    }
}

/// Decodes [`TypstViewState`] from an optional `WorkspaceSessionPaneViewState`.
#[must_use]
pub fn decode_view_state(state: Option<&WorkspaceSessionPaneViewState>) -> TypstViewState {
    let Some(state) = state else {
        return TypstViewState::default();
    };
    let scroll_x = state.scroll_x.map(sanitize_scroll_value).unwrap_or(0.0);
    let scroll_y = state.scroll_y.map(sanitize_scroll_value).unwrap_or(0.0);

    if let Some(raw) = state.table_layout.as_ref()
        && let Ok(payload) = serde_json::from_value::<PersistedTypstPayload>(raw.clone())
        && payload.plugin == TYPST_STATE_PLUGIN_ID
        && payload.version == TYPST_STATE_VERSION
    {
        return TypstViewState {
            page: payload.page,
            zoom: sanitize_zoom(payload.zoom),
            fit_mode: payload.fit_mode,
            scroll_x,
            scroll_y,
        };
    }

    TypstViewState {
        page: 0,
        zoom: 1.0,
        fit_mode: TypstFitMode::Width,
        scroll_x,
        scroll_y,
    }
}

/// Clamps and sanitizes a Typst zoom factor into `[0.25, 4.0]`.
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
struct PersistedTypstPayload {
    plugin: String,
    version: u32,
    #[serde(default)]
    page: usize,
    #[serde(default = "default_zoom")]
    zoom: f32,
    #[serde(default)]
    fit_mode: TypstFitMode,
}

const fn default_zoom() -> f32 {
    1.0
}
