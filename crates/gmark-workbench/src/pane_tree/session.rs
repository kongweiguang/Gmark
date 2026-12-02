// @author kongweiguang

//! `PaneTree` 与强类型 `WorkspaceSession` (v1–v10) 的无损序列化与恢复编解码器。
//!
//! 保留完整二叉树结构、拆分比例、焦点窗格、各叶子 `active_tab`/`pinned` 与每个
//! `PaneItem` 独立的 `WorkspaceSessionPaneViewState`。

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use gmark_config::{
    WorkspaceSession, WorkspaceSessionDocumentRef, WorkspaceSessionPane, WorkspaceSessionPaneId,
    WorkspaceSessionPaneNode, WorkspaceSessionTab, WorkspaceSessionWindow,
};
use gpui::{App, Window};
use uuid::Uuid;

use crate::contracts::{DocumentOpenRequest, PaneItemId, PluginFactoryRegistry};

use super::ids::{PaneId, SplitAxis, TabId};
use super::leaf::{PaneLeafState, PaneTabEntry};
use super::node::PaneNode;
use super::tree::PaneTree;

/// 窗口壳层随 `WorkspaceSession` 一同持久化的布局辅助字段。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionChromeMetadata {
    pub window: Option<WorkspaceSessionWindow>,
    pub workspace_panel_width: Option<f32>,
    pub workspace_docked_open: Option<bool>,
    pub document_sidebar_width: Option<f32>,
    pub document_sidebar_docked_open: Option<bool>,
}

/// 将运行期 `PaneTree` 序列化为强类型 v10 `WorkspaceSession`。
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
            .map(|entry| {
                let document = if let Some(path) = entry.item.file_path(cx) {
                    WorkspaceSessionDocumentRef::File(path)
                } else {
                    WorkspaceSessionDocumentRef::Recovery(
                        entry.recovery_id.unwrap_or_else(|| entry.tab_id.as_uuid()),
                    )
                };
                WorkspaceSessionTab {
                    id: entry.tab_id.as_uuid(),
                    document,
                    pinned: entry.pinned,
                    state: entry.item.serialize_view_state(cx),
                }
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

/// 从强类型 `WorkspaceSession` 经 `PluginFactoryRegistry` 恢复完整 `PaneTree`。
///
/// `build_request` 负责把持久化 `WorkspaceSessionTab`（文件路径或恢复 ID + 独立视图状态）
/// 翻译为对应的 `DocumentOpenRequest`，使恢复路径能无损保留 `.svg`/`.png`/`.md` 等格式与视图模式。
pub fn restore_pane_tree_session(
    session: &WorkspaceSession,
    factories: &PluginFactoryRegistry,
    mut build_request: impl FnMut(&WorkspaceSessionTab) -> DocumentOpenRequest,
    window: &mut Window,
    cx: &mut App,
) -> Result<PaneTree> {
    let root = session_node_to_pane(&session.root)?;
    let mut panes = BTreeMap::new();

    for (session_pane_id, session_pane) in &session.panes {
        let pane_id = PaneId::from(*session_pane_id);
        let mut entries = Vec::with_capacity(session_pane.tabs.len());
        for session_tab in &session_pane.tabs {
            let mut request = build_request(session_tab);
            request.item_id = Some(PaneItemId::from_uuid(session_tab.id));
            if request.view_state.is_none() {
                request.view_state = Some(session_tab.state.clone());
            }
            let item = factories
                .create_item(request, window, cx)
                .with_context(|| format!("failed to restore tab {}", session_tab.id))?;
            let mut entry =
                PaneTabEntry::with_id(TabId::from_uuid(session_tab.id), item, session_tab.pinned);
            if let WorkspaceSessionDocumentRef::Recovery(recovery_id) = &session_tab.document {
                entry.recovery_id = Some(*recovery_id);
            }
            entries.push(entry);
        }
        let active = session_pane.active_tab.map(TabId::from_uuid);
        panes.insert(pane_id, PaneLeafState::with_tabs(entries, active));
    }

    let focused = PaneId::from(session.focused_pane);
    PaneTree::from_parts(root, panes, focused)
        .context("restored workspace session violated pane tree invariants")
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
