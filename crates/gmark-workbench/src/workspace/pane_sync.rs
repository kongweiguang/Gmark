// @author kongweiguang

//! 工作区文件重命名、移动、删除后的全 `PaneTree` 同步器。
//!
//! 遍历单轨 `PaneTree::all_tabs()`（不再依赖旧 `tabs.records`），对全部窗格内受影响的
//! `AnyPaneItem` 精确同步路径变更或安全关闭已删除文件对应的干净标签。

use std::path::{Path, PathBuf};

use gpui::{App, Context, Window};

use crate::contracts::PaneItemId;
use crate::pane_tree::{PaneId, PaneTree, TabId};
use crate::workbench::{CloseRequestOutcome, Workbench};

use super::paths::{normalize_workspace_path, path_is_within, paths_match};

pub use gmark_plugin_sdk::{
    PATH_DELETED_COMMAND_PREFIX, PATH_RENAMED_COMMAND_PREFIX, build_path_deleted_command,
    build_path_renamed_command, parse_path_deleted_command, parse_path_renamed_command,
};

/// 全 `PaneTree` 受路径变更影响的标签记录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AffectedPaneTab {
    pub pane_id: PaneId,
    pub tab_id: TabId,
    pub item_id: PaneItemId,
    pub path: PathBuf,
    pub dirty: bool,
}

/// 路径变更（重命名/移动/删除）后全 `PaneTree` 同步结果。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspacePathSyncReport {
    pub affected_tabs: Vec<AffectedPaneTab>,
    pub notified_items: Vec<(PaneId, TabId, PathBuf)>,
    pub closed_tabs: Vec<(PaneId, TabId)>,
    pub blocked_tabs: Vec<(PaneId, TabId)>,
}

/// 计算路径在重命名/移动后的新磁盘路径（支持单文件或整棵子树）。
#[must_use]
pub fn map_moved_path(path: &Path, source: &Path, destination: &Path) -> PathBuf {
    let norm_path = normalize_workspace_path(path);
    let norm_src = normalize_workspace_path(source);
    let norm_dst = normalize_workspace_path(destination);
    if paths_match(&norm_path, &norm_src) {
        return norm_dst;
    }
    if let Ok(suffix) = norm_path.strip_prefix(&norm_src) {
        return norm_dst.join(suffix);
    }
    if cfg!(windows) && path_is_within(&norm_path, &norm_src) {
        let src_count = norm_src.components().count();
        let mut mapped = norm_dst;
        for component in norm_path.components().skip(src_count) {
            mapped.push(component.as_os_str());
        }
        return mapped;
    }
    norm_path
}

/// 遍历整棵单轨 `PaneTree`，收集全部受 `target_path`（单文件或目录子树）影响的标签。
#[must_use]
pub fn collect_affected_pane_tabs(
    pane_tree: &PaneTree,
    target_path: &Path,
    cx: &App,
) -> Vec<AffectedPaneTab> {
    pane_tree
        .all_tabs()
        .into_iter()
        .filter_map(|(pane_id, entry)| {
            let file_path = entry.item.file_path(cx)?;
            path_is_within(&file_path, target_path).then(|| AffectedPaneTab {
                pane_id,
                tab_id: entry.tab_id,
                item_id: entry.item.item_id(),
                path: file_path,
                dirty: entry.item.is_dirty(cx),
            })
        })
        .collect()
}

/// 检查整棵 `PaneTree` 中是否存在受目标路径影响的脏文档。
#[must_use]
pub fn has_dirty_affected_pane_tabs(pane_tree: &PaneTree, target_path: &Path, cx: &App) -> bool {
    collect_affected_pane_tabs(pane_tree, target_path, cx)
        .into_iter()
        .any(|tab| tab.dirty)
}

/// 文件/目录重命名或移动后，遍历整棵 `PaneTree` 通知每一个受影响 `PaneItemHandle` 更新路径。
pub fn sync_pane_tree_path_renamed(
    workbench: &mut Workbench,
    from: &Path,
    to: &Path,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> WorkspacePathSyncReport {
    let affected = collect_affected_pane_tabs(workbench.pane_tree(), from, cx);
    let mut report = WorkspacePathSyncReport {
        affected_tabs: affected.clone(),
        ..WorkspacePathSyncReport::default()
    };
    let targets: Vec<_> = affected
        .iter()
        .filter_map(|tab| {
            let entry = workbench.pane_tree().tab(tab.pane_id, tab.tab_id)?;
            let next_path = map_moved_path(&tab.path, from, to);
            Some((
                tab.pane_id,
                tab.tab_id,
                tab.path.clone(),
                next_path,
                entry.item.clone(),
            ))
        })
        .collect();
    for (pane_id, tab_id, old_path, new_path, item) in targets {
        let cmd = build_path_renamed_command(&old_path, &new_path);
        let _ = item.dispatch_command(cmd, window, cx);
        report.notified_items.push((pane_id, tab_id, new_path));
    }
    cx.notify();
    report
}

/// 文件/目录删除后，遍历整棵 `PaneTree` 关闭受影响的干净标签并通知无法立即关闭的标签。
pub fn sync_pane_tree_path_deleted(
    workbench: &mut Workbench,
    deleted_path: &Path,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> WorkspacePathSyncReport {
    let affected = collect_affected_pane_tabs(workbench.pane_tree(), deleted_path, cx);
    let mut report = WorkspacePathSyncReport {
        affected_tabs: affected.clone(),
        ..WorkspacePathSyncReport::default()
    };
    for tab in affected {
        let Some(item) = workbench
            .pane_tree()
            .tab(tab.pane_id, tab.tab_id)
            .map(|entry| entry.item.clone())
        else {
            continue;
        };
        if tab.dirty {
            let _ = item.dispatch_command(build_path_deleted_command(&tab.path), window, cx);
            report.blocked_tabs.push((tab.pane_id, tab.tab_id));
            continue;
        }
        match workbench.request_close_tab(tab.pane_id, tab.tab_id, window, cx) {
            CloseRequestOutcome::ClosedImmediately => {
                report.closed_tabs.push((tab.pane_id, tab.tab_id));
            }
            CloseRequestOutcome::PromptingUser { .. } | CloseRequestOutcome::Blocked(_) => {
                let _ = item.dispatch_command(build_path_deleted_command(&tab.path), window, cx);
                report.blocked_tabs.push((tab.pane_id, tab.tab_id));
            }
            CloseRequestOutcome::NotFound => {}
        }
    }
    cx.notify();
    report
}
