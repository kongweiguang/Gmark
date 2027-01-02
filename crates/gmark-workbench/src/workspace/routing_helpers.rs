// @author kongweiguang

//! Pure helper functions for `workspace::routing`: failure-reason payload construction, action target extraction, and normalized open-tab lookup.

use std::path::{Path, PathBuf};

use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document::{DocumentViewId, FormatId};
use gmark_session::{OpenEntryPoint, UnsupportedReason};
use gpui::App;

use crate::contracts::{DocumentOpenRequest, NoticeLevel};
use crate::pane_tree::{PaneId, TabId};
use crate::workbench::Workbench;

use super::paths::path_identity_eq;
use super::routing::WorkspaceAction;
use super::tree::paths_match;

/// Structured parameters for falling back to an `OPEN_FAILURE` tab or status-bar notice when opening fails.
pub(super) struct FailureFallbackArgs {
    pub(super) pane_id: PaneId,
    pub(super) path: PathBuf,
    pub(super) entry_point: OpenEntryPoint,
    pub(super) failure_kind: Option<serde_json::Value>,
    pub(super) message: String,
    pub(super) notice_level: NoticeLevel,
    pub(super) replace_tab: Option<(PaneId, TabId)>,
}

/// Extracts the disk path, target pane, and entry point from a failed `WorkspaceAction`.
pub(super) fn failed_open_target_for_action(
    action: &WorkspaceAction,
) -> Option<(PathBuf, Option<PaneId>, OpenEntryPoint)> {
    match action {
        WorkspaceAction::OpenPath { path, target_pane }
        | WorkspaceAction::OpenSearchHit {
            path, target_pane, ..
        }
        | WorkspaceAction::OpenCreatedFile { path, target_pane } => {
            Some((path.clone(), *target_pane, OpenEntryPoint::WorkspaceTree))
        }
        WorkspaceAction::OpenDroppedPaths { paths, target_pane } => paths
            .iter()
            .find(|p| !p.as_os_str().is_empty())
            .map(|p| (p.clone(), *target_pane, OpenEntryPoint::FileDrop)),
        WorkspaceAction::JumpToOutline(_)
        | WorkspaceAction::PathRenamed { .. }
        | WorkspaceAction::PathDeleted { .. }
        | WorkspaceAction::FilesReplaced { .. } => None,
    }
}

/// Converts `OpenRouteOutcome::Unsupported` into a human-readable error plus a `gmark.media`-compatible failure-classification payload.
pub(super) fn unsupported_failure_payload(
    extension: &str,
    reason: &UnsupportedReason,
) -> (serde_json::Value, String) {
    let ext = (!extension.is_empty()).then_some(extension);
    let kind = match reason {
        UnsupportedReason::PluginDisabled { plugin_id, .. } => serde_json::json!({
            "plugin_disabled": {
                "plugin_id": plugin_id,
            }
        }),
        _ => serde_json::json!({ "binary_unsupported": { "extension": ext } }),
    };
    let message = match reason {
        UnsupportedReason::KnownBinaryContainer => {
            if extension.is_empty() {
                "Binary container files cannot be opened in the editor".to_owned()
            } else {
                format!("Unsupported binary file type '.{extension}'")
            }
        }
        UnsupportedReason::BinaryContentProbed(detail) => detail.clone(),
        UnsupportedReason::UnsupportedStorageClass => {
            "Unsupported structured storage format".to_owned()
        }
        UnsupportedReason::PluginDisabled { .. } => String::new(),
    };
    (kind, message)
}

/// Builds an `OPEN_FAILURE` request carrying the real failure classification and message, so `OpenFailureView` shows the actual error instead of generic fallback copy.
pub(super) fn build_open_failure_request(
    path: PathBuf,
    entry_point: OpenEntryPoint,
    failure_kind: Option<serde_json::Value>,
    message: &str,
) -> DocumentOpenRequest {
    let mut payload = serde_json::Map::new();
    payload.insert(
        "plugin".to_owned(),
        serde_json::json!(gmark_config::OPEN_FAILURE_PLUGIN_ID),
    );
    payload.insert("version".to_owned(), serde_json::json!(1));
    payload.insert("kind".to_owned(), serde_json::json!("open_failure"));
    if let Some(kind) = failure_kind {
        payload.insert("failure_kind".to_owned(), kind);
    }
    payload.insert("failure_message".to_owned(), serde_json::json!(message));
    let mut request = DocumentOpenRequest::for_path(FormatId::OPEN_FAILURE, path, entry_point);
    request.initial_view = Some(DocumentViewId::open_failure());
    request.view_state = Some(WorkspaceSessionPaneViewState {
        view_mode: Some("preview".to_owned()),
        table_layout: Some(serde_json::Value::Object(payload)),
        ..WorkspaceSessionPaneViewState::default()
    });
    request
}

/// Looks up whether the target file is already open by normalized path in the single `PaneTree` (preferred pane first).
pub(super) fn find_existing_tab_normalized(
    workbench: &Workbench,
    normalized: &Path,
    preferred_pane: Option<PaneId>,
    cx: &App,
) -> Option<(PaneId, TabId)> {
    let primary_pane = preferred_pane.unwrap_or_else(|| workbench.focused_pane_id());
    if let Some(leaf) = workbench.pane_tree().pane(primary_pane) {
        for entry in leaf.tabs() {
            if entry
                .item
                .file_path(cx)
                .is_some_and(|open_path| tab_path_matches_normalized(&open_path, normalized))
            {
                return Some((primary_pane, entry.tab_id));
            }
        }
    }
    for (pane_id, entry) in workbench.pane_tree().all_tabs() {
        if entry
            .item
            .file_path(cx)
            .is_some_and(|open_path| tab_path_matches_normalized(&open_path, normalized))
        {
            return Some((pane_id, entry.tab_id));
        }
    }
    None
}

/// Fast zero-I/O identity check with a leaf-name-gated canonical fallback so drive-relative
/// paths (e.g. `/tmp/recovered.pdf` vs `D:\tmp\recovered.pdf`), 8.3 short names, and symlinked
/// parents still match existing tabs without paying `fs::canonicalize` for unrelated tabs.
fn tab_path_matches_normalized(open_path: &Path, normalized: &Path) -> bool {
    if path_identity_eq(open_path, normalized) {
        return true;
    }
    let same_leaf = match (open_path.file_name(), normalized.file_name()) {
        (Some(a), Some(b)) => {
            if cfg!(windows) {
                a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
            } else {
                a == b
            }
        }
        (None, None) => true,
        _ => false,
    };
    same_leaf && paths_match(open_path, normalized)
}
