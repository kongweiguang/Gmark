// @author kongweiguang

//! Lossless `WorkspaceSessionPaneViewState` encoding and decoding for media views.
//!
//! `WorkspaceSession` v10 validates `view_mode` against `"live" | "source" | "preview" | "split"`
//! while preserving bounded opaque JSON in `table_layout`. Media views never own tabular
//! column layouts, so storing a namespaced `gmark.media` payload in `table_layout` preserves
//! independent `zoom` and failure details across both `serde_json` and `WorkspaceSessionStore`
//! normalization without modifying `gmark-config`.

use gmark_config::WorkspaceSessionPaneViewState;
use serde::{Deserialize, Serialize};

use crate::zoom::{MEDIA_MAX_ZOOM, MEDIA_MIN_ZOOM};

const MEDIA_STATE_PLUGIN_ID: &str = "gmark.media";
const MEDIA_STATE_VERSION: u32 = 1;

/// Failure classification carried by `OpenFailureView` and persisted across session reloads.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenFailureKind {
    NotFound,
    PermissionDenied,
    BinaryUnsupported {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extension: Option<String>,
    },
    Corrupted,
    Oversized,
    #[default]
    IoOrGeneric,
}

impl OpenFailureKind {
    /// Classifies a failure message into a stable UI and accessibility category.
    ///
    /// Keeps error classification deterministic across `OpenRouter::Unsupported`,
    /// `OpenRouter::Failed`, and local filesystem failures.
    #[must_use]
    pub fn classify(message: &str, extension: Option<String>) -> Self {
        let lower = message.to_ascii_lowercase();
        if lower.contains("permission denied") || lower.contains("access is denied") {
            Self::PermissionDenied
        } else if lower.contains("no such file")
            || lower.contains("not found")
            || lower.contains("cannot find the file")
            || lower.contains("cannot find the path")
        {
            Self::NotFound
        } else if lower.contains("binary")
            || lower.contains("unsupported file type")
            || lower.contains("unsupported encoding")
            || lower.contains("unsupported text encoding")
            || lower.contains("unsupported control characters")
            || lower.contains("known binary container")
        {
            Self::BinaryUnsupported { extension }
        } else if lower.contains("exceed")
            || lower.contains("too large")
            || lower.contains("limit")
            || lower.contains("oversized")
        {
            Self::Oversized
        } else if lower.contains("corrupt")
            || lower.contains("invalid")
            || lower.contains("malformed")
            || lower.contains("failed to decode")
            || lower.contains("failed to parse")
            || lower.contains("unexpected eof")
        {
            Self::Corrupted
        } else {
            Self::IoOrGeneric
        }
    }

    /// Returns a concise, stable English status tag for accessibility and status bars.
    #[must_use]
    pub const fn tag(&self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::PermissionDenied => "permission_denied",
            Self::BinaryUnsupported { .. } => "binary_unsupported",
            Self::Corrupted => "corrupted",
            Self::Oversized => "oversized",
            Self::IoOrGeneric => "open_failed",
        }
    }
}

/// Discriminator identifying which media view produced a serialized payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaViewKind {
    ImagePreview,
    SvgPreview,
    OpenFailure,
}

/// Structured view state persisted inside `WorkspaceSessionPaneViewState`.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaViewState {
    pub kind: MediaViewKind,
    pub zoom: f32,
    pub scroll_x: f32,
    pub scroll_y: f32,
    pub failure_kind: Option<OpenFailureKind>,
    pub failure_message: Option<String>,
}

impl MediaViewState {
    /// Creates default image preview state at fit-width zoom (`1.0`).
    #[must_use]
    pub const fn image(zoom: f32, scroll_x: f32, scroll_y: f32) -> Self {
        Self {
            kind: MediaViewKind::ImagePreview,
            zoom,
            scroll_x,
            scroll_y,
            failure_kind: None,
            failure_message: None,
        }
    }

    /// Creates default SVG preview state at fit-width zoom (`1.0`).
    #[must_use]
    pub const fn svg(zoom: f32, scroll_x: f32, scroll_y: f32) -> Self {
        Self {
            kind: MediaViewKind::SvgPreview,
            zoom,
            scroll_x,
            scroll_y,
            failure_kind: None,
            failure_message: None,
        }
    }

    /// Creates open-failure placeholder state carrying classified failure context.
    #[must_use]
    pub fn open_failure(failure_kind: OpenFailureKind, message: String) -> Self {
        Self {
            kind: MediaViewKind::OpenFailure,
            zoom: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            failure_kind: Some(failure_kind),
            failure_message: Some(message),
        }
    }

    /// Encodes this media state into a `WorkspaceSession` v10-compatible pane view state.
    #[must_use]
    pub fn to_session_view_state(&self) -> WorkspaceSessionPaneViewState {
        let zoom = sanitize_zoom(self.zoom);
        let plugin = if self.kind == MediaViewKind::OpenFailure {
            gmark_config::OPEN_FAILURE_PLUGIN_ID
        } else {
            MEDIA_STATE_PLUGIN_ID
        };
        let payload = PersistedMediaPayload {
            plugin: plugin.to_owned(),
            version: MEDIA_STATE_VERSION,
            kind: self.kind,
            zoom: Some(zoom),
            failure_kind: self.failure_kind.clone(),
            failure_message: self.failure_message.clone(),
        };
        let encoded_payload = serde_json::to_value(payload).ok();
        WorkspaceSessionPaneViewState {
            view_mode: Some("preview".to_owned()),
            scroll_x: sanitize_scroll(self.scroll_x),
            scroll_y: sanitize_scroll(self.scroll_y),
            table_layout: encoded_payload,
            ..WorkspaceSessionPaneViewState::default()
        }
    }

    /// Decodes media state from a persisted `WorkspaceSessionPaneViewState`, falling back
    /// safely to defaults when legacy sessions or unrelated payloads are encountered.
    #[must_use]
    pub fn from_session_view_state(
        expected_kind: MediaViewKind,
        state: Option<&WorkspaceSessionPaneViewState>,
    ) -> Self {
        let Some(state) = state else {
            return Self::default_for(expected_kind);
        };
        let scroll_x = state
            .scroll_x
            .filter(|value| value.is_finite())
            .unwrap_or(0.0);
        let scroll_y = state
            .scroll_y
            .filter(|value| value.is_finite())
            .unwrap_or(0.0);
        if let Some(raw) = state.table_layout.as_ref()
            && let Ok(payload) = serde_json::from_value::<PersistedMediaPayload>(raw.clone())
            && (payload.plugin == MEDIA_STATE_PLUGIN_ID
                || (expected_kind == MediaViewKind::OpenFailure
                    && payload.plugin == gmark_config::OPEN_FAILURE_PLUGIN_ID))
        {
            return Self {
                kind: expected_kind,
                zoom: payload.zoom.map(sanitize_zoom).unwrap_or(1.0),
                scroll_x,
                scroll_y,
                failure_kind: payload.failure_kind,
                failure_message: payload.failure_message,
            };
        }
        Self {
            kind: expected_kind,
            zoom: 1.0,
            scroll_x,
            scroll_y,
            failure_kind: None,
            failure_message: None,
        }
    }

    fn default_for(kind: MediaViewKind) -> Self {
        Self {
            kind,
            zoom: 1.0,
            scroll_x: 0.0,
            scroll_y: 0.0,
            failure_kind: None,
            failure_message: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct PersistedMediaPayload {
    plugin: String,
    version: u32,
    kind: MediaViewKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    zoom: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure_kind: Option<OpenFailureKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure_message: Option<String>,
}

/// Clamps and sanitizes zoom factors so corrupt or non-finite session values never break layout.
#[must_use]
pub fn sanitize_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(MEDIA_MIN_ZOOM, MEDIA_MAX_ZOOM)
    } else {
        1.0
    }
}

fn sanitize_scroll(offset: f32) -> Option<f32> {
    offset
        .is_finite()
        .then(|| offset.clamp(-10_000_000.0, 10_000_000.0))
}
