// @author kongweiguang

//! Serializer and lossless serialization/recording codec for `PaneTree` and strongly typed `WorkspaceSession` (v1–v10).
//!
//! Maintain the complete binary tree structure, split ratio, focus pane, and each leaf
//! `active_tab`/`pinned` as well as each `PaneItem` as an independent
//! `WorkspaceSessionPaneViewState`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use gmark_application::OpenEntryPoint;
use gmark_config::{
    OPEN_FAILURE_PLUGIN_ID, WorkspaceSession, WorkspaceSessionDocumentRef, WorkspaceSessionPane,
    WorkspaceSessionPaneId, WorkspaceSessionPaneNode, WorkspaceSessionPaneViewState,
    WorkspaceSessionTab, WorkspaceSessionWindow,
};
use gmark_document_core::{DocumentViewId, FormatId};
use gpui::{App, Window};
use uuid::Uuid;

use crate::contracts::{AnyPaneItem, DocumentOpenRequest, PaneItemId, PluginFactoryRegistry};

use super::ids::{PaneId, SplitAxis, TabId};
use super::leaf::{PaneLeafState, PaneTabEntry};
use super::node::PaneNode;
use super::tree::PaneTree;

/// The layout auxiliary fields that are persisted along with `WorkspaceSession` in the shell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionChromeMetadata {
    pub window: Option<WorkspaceSessionWindow>,
    pub workspace_panel_width: Option<f32>,
    pub workspace_docked_open: Option<bool>,
    pub document_sidebar_width: Option<f32>,
    pub document_sidebar_docked_open: Option<bool>,
}

/// Serialize the runtime `PaneTree` into a strongly typed v10 format `WorkspaceSession`.
#[must_use]
pub fn serialize_pane_tree_session(
    tree: &PaneTree,
    window_id: Uuid,
    workspace_root: Option<PathBuf>,
    metadata: SessionChromeMetadata,
    cx: &App,
) -> WorkspaceSession {
    let mut panes = BTreeMap::new();
    for pane_id in tree.pane_ids() {
        let Some(leaf) = tree.pane(pane_id) else {
            continue;
        };
        let tabs: Vec<WorkspaceSessionTab> = leaf
            .tabs()
            .iter()
            .filter(|entry| entry.item.persistence_policy().persists_in_session())
            .filter_map(|entry| {
                let path = entry.item.file_path(cx)?;
                Some(WorkspaceSessionTab {
                    id: entry.tab_id.as_uuid(),
                    document: WorkspaceSessionDocumentRef::File(path),
                    pinned: entry.pinned,
                    state: entry.item.serialize_view_state(cx),
                })
            })
            .collect();
        let active_tab = leaf
            .active_tab_id()
            .map(TabId::as_uuid)
            .filter(|id| tabs.iter().any(|tab| tab.id == *id))
            .or_else(|| tabs.first().map(|tab| tab.id));
        panes.insert(
            WorkspaceSessionPaneId::from(pane_id),
            WorkspaceSessionPane::new(tabs, active_tab),
        );
    }

    WorkspaceSession {
        id: window_id,
        root: pane_node_to_session(tree.root()),
        panes,
        focused_pane: WorkspaceSessionPaneId::from(tree.focused_pane()),
        workspace_root,
        window: metadata.window,
        workspace_panel_width: metadata.workspace_panel_width,
        workspace_docked_open: metadata.workspace_docked_open,
        document_sidebar_width: metadata.document_sidebar_width,
        document_sidebar_docked_open: metadata.document_sidebar_docked_open,
        split_pane_ratio: None,
    }
}

/// Restoring the complete `PaneTree` from the strongly typed `WorkspaceSession`, through `PluginFactoryRegistry`.
///
/// When the creation of a single tab fails (e.g., due to missing/disabled plugins, corrupted view
/// state, or IO errors), the entire pane tree should never be aborted. Instead, the tab should be
/// degraded to a state that retains the original `tab.id`, path, and error message of
/// `FormatId::OPEN_FAILURE`. If the `OPEN_FAILURE` factory is not registered or the degradation
/// attempt still fails, then a log should be recorded, and the tab should be skipped in order to
/// preserve the remaining panes and sibling tabs.
pub fn restore_pane_tree_session(
    session: &WorkspaceSession,
    factories: &PluginFactoryRegistry,
    build_request: impl FnMut(&WorkspaceSessionTab) -> DocumentOpenRequest,
    window: &mut Window,
    cx: &mut App,
) -> Result<PaneTree> {
    let pre_routed = BTreeMap::new();
    restore_pane_tree_session_with_requests(
        session,
        factories,
        &pre_routed,
        build_request,
        window,
        cx,
    )
}

/// Use the pre-calculated `tab.id -> DocumentOpenRequest` mapping provided by the backend `OpenRouter` to restore the complete `PaneTree`.
///
/// When hitting the pre-routing table, the backend decision is directly applied (no secondary
/// inference based on file extensions). Only for tags missing in the table,
/// `fallback_build_request` is called. For single-tag failures, the same in-place degradation
/// strategy as [`restore_pane_tree_session`] is followed.
pub fn restore_pane_tree_session_with_requests(
    session: &WorkspaceSession,
    factories: &PluginFactoryRegistry,
    pre_routed: &BTreeMap<Uuid, DocumentOpenRequest>,
    mut fallback_build_request: impl FnMut(&WorkspaceSessionTab) -> DocumentOpenRequest,
    window: &mut Window,
    cx: &mut App,
) -> Result<PaneTree> {
    let root = session_node_to_pane(&session.root)?;
    let mut panes = BTreeMap::new();

    for (session_pane_id, session_pane) in &session.panes {
        let pane_id = PaneId::from(*session_pane_id);
        let mut entries = Vec::with_capacity(session_pane.tabs.len());
        for session_tab in &session_pane.tabs {
            let mut request = pre_routed
                .get(&session_tab.id)
                .cloned()
                .unwrap_or_else(|| fallback_build_request(session_tab));
            request.item_id = Some(PaneItemId::from_uuid(session_tab.id));
            if request.view_state.is_none() {
                request.view_state = Some(session_tab.state.clone());
            }
            let Some(item) =
                create_tab_item_with_fallback(session_tab, request, factories, window, cx)
            else {
                continue;
            };
            let mut entry =
                PaneTabEntry::with_id(TabId::from_uuid(session_tab.id), item, session_tab.pinned);
            if let WorkspaceSessionDocumentRef::Recovery(recovery_id) = &session_tab.document {
                entry.recovery_id = Some(*recovery_id);
            }
            entries.push(entry);
        }
        let active = session_pane
            .active_tab
            .map(TabId::from_uuid)
            .filter(|id| entries.iter().any(|entry| entry.tab_id == *id))
            .or_else(|| entries.first().map(|entry| entry.tab_id));
        panes.insert(pane_id, PaneLeafState::with_tabs(entries, active));
    }

    let focused = PaneId::from(session.focused_pane);
    PaneTree::from_parts(root, panes, focused)
        .context("restored workspace session violated pane tree invariants")
}

/// Attempt to create a single recovery tag with `AnyPaneItem`; if it fails, degrade to `OPEN_FAILURE` in place, and skip the process if neither fallback nor `AnyPaneItem` are available.
fn create_tab_item_with_fallback(
    session_tab: &WorkspaceSessionTab,
    request: DocumentOpenRequest,
    factories: &PluginFactoryRegistry,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyPaneItem> {
    let original_format = request.format_id.clone();
    let fallback_path = request.path.clone().or_else(|| {
        session_tab
            .document_path()
            .map(std::path::Path::to_path_buf)
    });
    let fallback_recovery_id = request.recovery_id.or(match &session_tab.document {
        WorkspaceSessionDocumentRef::Recovery(id) => Some(*id),
        WorkspaceSessionDocumentRef::File(_) => None,
    });
    let preserved_failure_state = request
        .view_state
        .clone()
        .filter(has_plugin_disabled_failure_payload);

    match factories.create_item(request, window, cx) {
        Ok(item) => Some(item),
        Err(error) => {
            eprintln!(
                "failed to restore tab {} (format '{}'): {error:#}",
                session_tab.id, original_format
            );
            // If the original request is already of the type OPEN_FAILURE or does not have a registered fallback factory, no further recursive retries will be performed to avoid infinite loops.
            if original_format == FormatId::OPEN_FAILURE
                || factories.factory_for(&FormatId::OPEN_FAILURE).is_none()
            {
                return None;
            }
            let fallback_request = build_restore_failure_request(
                session_tab.id,
                fallback_path,
                fallback_recovery_id,
                preserved_failure_state,
                &error.to_string(),
            );
            match factories.create_item(fallback_request, window, cx) {
                Ok(item) => Some(item),
                Err(fallback_error) => {
                    eprintln!(
                        "failed to create open-failure fallback for tab {}: {fallback_error:#}",
                        session_tab.id
                    );
                    None
                }
            }
        }
    }
}

fn has_plugin_disabled_failure_payload(state: &WorkspaceSessionPaneViewState) -> bool {
    let Some(map) = state.table_layout.as_ref().and_then(|v| v.as_object()) else {
        return false;
    };
    if map.get("kind").and_then(|v| v.as_str()) != Some("open_failure") {
        return false;
    }
    match map.get("failure_kind") {
        Some(serde_json::Value::String(tag)) => tag == "plugin_disabled",
        Some(serde_json::Value::Object(obj)) => obj.contains_key("plugin_disabled"),
        _ => false,
    }
}

/// The request with `OPEN_FAILURE` failed to construct the session recovery tag. However, `tab.id`, the path, and the reason for the failure are retained completely.
fn build_restore_failure_request(
    tab_id: Uuid,
    path: Option<PathBuf>,
    recovery_id: Option<Uuid>,
    preserved_state: Option<WorkspaceSessionPaneViewState>,
    error_message: &str,
) -> DocumentOpenRequest {
    let view_state = preserved_state.unwrap_or_else(|| {
        let mut payload = serde_json::Map::new();
        payload.insert(
            "plugin".to_owned(),
            serde_json::json!(OPEN_FAILURE_PLUGIN_ID),
        );
        payload.insert("version".to_owned(), serde_json::json!(1));
        payload.insert("kind".to_owned(), serde_json::json!("open_failure"));
        payload.insert(
            "failure_message".to_owned(),
            serde_json::json!(error_message),
        );
        WorkspaceSessionPaneViewState {
            view_mode: Some("preview".to_owned()),
            table_layout: Some(serde_json::Value::Object(payload)),
            ..WorkspaceSessionPaneViewState::default()
        }
    });
    DocumentOpenRequest {
        format_id: FormatId::OPEN_FAILURE,
        path,
        recovery_id,
        initial_view: Some(DocumentViewId::open_failure()),
        view_state: Some(view_state),
        entry_point: OpenEntryPoint::SessionRestore,
        item_id: Some(PaneItemId::from_uuid(tab_id)),
    }
}

fn pane_node_to_session(node: &PaneNode) -> WorkspaceSessionPaneNode {
    match node {
        PaneNode::Leaf(id) => WorkspaceSessionPaneNode::Leaf(WorkspaceSessionPaneId::from(*id)),
        PaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => WorkspaceSessionPaneNode::Split {
            axis: (*axis).into(),
            ratio: *ratio,
            first: Box::new(pane_node_to_session(first)),
            second: Box::new(pane_node_to_session(second)),
        },
    }
}

fn session_node_to_pane(node: &WorkspaceSessionPaneNode) -> Result<PaneNode> {
    match node {
        WorkspaceSessionPaneNode::Leaf(id) => Ok(PaneNode::Leaf(PaneId::from(*id))),
        WorkspaceSessionPaneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let first = session_node_to_pane(first)?;
            let second = session_node_to_pane(second)?;
            PaneNode::split(SplitAxis::from(*axis), *ratio, first, second)
                .context("invalid split node in workspace session")
        }
    }
}
