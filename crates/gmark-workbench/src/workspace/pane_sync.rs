// @author kongweiguang

//! After renaming, moving, or deleting files in the workspace, all `PaneTree` synchronizers will be updated accordingly.
//!
//! Traverse the single track `PaneTree::all_tabs()` (no longer relying on the old `tabs.records`),
//! and precisely synchronize the path changes or safely close the clean labels of all affected
//! `AnyPaneItem`s within the panes, as well as those files that have been deleted.

use std::path::{Path, PathBuf};

use gpui::{App, Context, Window};

use crate::contracts::PaneItemId;
use crate::pane_tree::{PaneId, PaneTree, TabId};
use crate::workbench::{CloseRequestOutcome, Workbench};

use super::paths::{normalize_workspace_path, path_is_within, paths_match};
use super::replace::OpenTabReplaceState;

pub use gmark_plugin_sdk::{
    PATH_DELETED_COMMAND_PREFIX, PATH_RENAMED_COMMAND_PREFIX, build_path_deleted_command,
    build_path_renamed_command, parse_path_deleted_command, parse_path_renamed_command,
};

/// Persist to disk the reloading report for all `PaneTree` tags that have been opened after the persist to disk operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceFilesReloadReport {
    pub reloaded_tabs: Vec<(PaneId, TabId)>,
    pub skipped_dirty_tabs: Vec<(PaneId, TabId)>,
    pub failed_tabs: Vec<(PaneId, TabId, String)>,
}

/// There are `PaneTree` tags whose paths have been changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AffectedPaneTab {
    pub pane_id: PaneId,
    pub tab_id: TabId,
    pub item_id: PaneItemId,
    pub path: PathBuf,
    pub dirty: bool,
}

/// After the path is changed (renamed/moved/removed), all `PaneTree` synchronization results will be updated accordingly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspacePathSyncReport {
    pub affected_tabs: Vec<AffectedPaneTab>,
    pub notified_items: Vec<(PaneId, TabId, PathBuf)>,
    pub closed_tabs: Vec<(PaneId, TabId)>,
    pub blocked_tabs: Vec<(PaneId, TabId)>,
}

/// The new disk path after the renaming/moving of the calculation path (supporting individual files or entire subtree paths).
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

/// Traverse the entire single-track structure `PaneTree`, and collect all tags that are affected by `target_path` (either as individual files or sub-directories).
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

/// Check whether there are any dirty files in the entire `PaneTree` that could be affected by the target path.
#[must_use]
pub fn has_dirty_affected_pane_tabs(pane_tree: &PaneTree, target_path: &Path, cx: &App) -> bool {
    collect_affected_pane_tabs(pane_tree, target_path, cx)
        .into_iter()
        .any(|tab| tab.dirty)
}

/// After renaming or moving files/directories, the system will traverse the entire `PaneTree` structure and notify every affected `PaneItemHandle` of the updated paths.
pub fn sync_pane_tree_path_renamed(
    workbench: &mut Workbench,
    from: &Path,
    to: &Path,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> WorkspacePathSyncReport {
    // History paths must follow both exact file renames and directory moves before notifications.
    workbench.navigation_history.relocate(from, to);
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

/// After the files/directories are deleted, the entire `PaneTree` system is searched to identify all affected clean tags. Tags that cannot be closed immediately are notified accordingly.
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

/// All open tags associated with disk paths within `PaneTree` have been collected, along with their dirty status. This information can be used by the cross-file replacement planner to isolate dirty tags during the replacement process.
#[must_use]
pub fn collect_open_tab_replace_states(pane_tree: &PaneTree, cx: &App) -> Vec<OpenTabReplaceState> {
    pane_tree
        .all_tabs()
        .into_iter()
        .filter_map(|(_, entry)| {
            let path = entry.item.file_path(cx)?;
            Some(OpenTabReplaceState {
                path: normalize_workspace_path(&path),
                dirty: entry.item.is_dirty(cx),
            })
        })
        .collect()
}

/// After persist to disk is completed, refresh all open tags that hit `paths` and are in a clean state within `PaneTree`.
///
/// Dirty tags never call `reload_from_disk` to prevent overwriting edits that have not been saved by the user.
pub fn sync_pane_tree_files_replaced(
    workbench: &mut Workbench,
    paths: &[PathBuf],
    cx: &mut Context<Workbench>,
) -> WorkspaceFilesReloadReport {
    let mut report = WorkspaceFilesReloadReport::default();
    if paths.is_empty() {
        return report;
    }
    let normalized_paths: Vec<PathBuf> = paths
        .iter()
        .map(|path| normalize_workspace_path(path))
        .collect();
    let targets: Vec<_> = workbench
        .pane_tree()
        .all_tabs()
        .into_iter()
        .filter_map(|(pane_id, entry)| {
            let open_path = entry.item.file_path(cx)?;
            normalized_paths
                .iter()
                .any(|replaced| paths_match(&open_path, replaced))
                .then(|| (pane_id, entry.tab_id, entry.item.clone()))
        })
        .collect();

    for (pane_id, tab_id, item) in targets {
        if item.is_dirty(cx) {
            report.skipped_dirty_tabs.push((pane_id, tab_id));
            continue;
        }
        match item.reload_from_disk(cx) {
            Ok(()) => report.reloaded_tabs.push((pane_id, tab_id)),
            Err(err) => report.failed_tabs.push((pane_id, tab_id, err.to_string())),
        }
    }
    cx.notify();
    report
}
