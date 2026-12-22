// @author kongweiguang

//! `workspace::routing` 的纯辅助函数：失败原因载荷构造、动作目标提取与规范化已开标签查询。

use std::path::{Path, PathBuf};

use gmark_application::{OpenEntryPoint, UnsupportedReason};
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::{DocumentViewId, FormatId};
use gpui::App;

use crate::contracts::{DocumentOpenRequest, NoticeLevel};
use crate::pane_tree::{PaneId, TabId};
use crate::workbench::Workbench;

use super::routing::WorkspaceAction;
use super::tree::paths_match;

/// 打开失败降级为 `OPEN_FAILURE` 标签或状态栏提示时的结构化参数。
pub(super) struct FailureFallbackArgs {
    pub(super) pane_id: PaneId,
    pub(super) path: PathBuf,
    pub(super) entry_point: OpenEntryPoint,
    pub(super) failure_kind: Option<serde_json::Value>,
    pub(super) message: String,
    pub(super) notice_level: NoticeLevel,
    pub(super) replace_tab: Option<(PaneId, TabId)>,
}

/// 从失败的 `WorkspaceAction` 中提取对应磁盘路径、目标窗格与入口来源。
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

/// 将 `OpenRouteOutcome::Unsupported` 转换为人类可读报错与 `gmark.media` 兼容的失败分类载荷。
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

/// 构造携带真实报错分类与原因的 `OPEN_FAILURE` 请求，确保 `OpenFailureView` 展示真实报错而非泛泛兜底文案。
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

/// 在单轨 `PaneTree` 中按规范化路径查找是否已打开目标文件（优先查找首选窗格）。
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
                .is_some_and(|open_path| paths_match(&open_path, normalized))
            {
                return Some((primary_pane, entry.tab_id));
            }
        }
    }
    for (pane_id, entry) in workbench.pane_tree().all_tabs() {
        if entry
            .item
            .file_path(cx)
            .is_some_and(|open_path| paths_match(&open_path, normalized))
        {
            return Some((pane_id, entry.tab_id));
        }
    }
    None
}
