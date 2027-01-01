// @author kongweiguang

//! Planning confirmation and background atomic execution controller for cross-file replace in the workspace sidebar.

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, Window};

use super::pane_sync::collect_open_tab_replace_states;
use super::paths::{path_identity_key, paths_match};
use super::replace::{WorkspaceReplaceReport, execute_workspace_replace, plan_workspace_replace};
use super::routing::WorkspaceAction;
use super::view::WorkspaceSidebarView;
use super::view_search::WorkspaceReplacePhase;

impl WorkspaceSidebarView {
    /// Clicking a file skipped due to dirty state in the replace results jumps directly to that open tab so it can be saved.
    pub fn open_skipped_dirty_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_path = Some(path.to_path_buf());
        self.emit_action(
            WorkspaceAction::OpenPath {
                path: path.to_path_buf(),
                target_pane: None,
            },
            window,
            cx,
        );
        cx.notify();
    }

    /// Generates a replace confirmation plan for all currently matched search files (does not modify the disk directly).
    pub fn request_replace_all(&mut self, cx: &mut Context<Self>) {
        let files: Vec<PathBuf> = self
            .search_panel
            .outcome
            .groups
            .iter()
            .map(|group| group.path.clone())
            .collect();
        self.request_replace_for_files(files, cx);
    }

    /// Generates a replace confirmation plan for a single file (does not modify the disk directly).
    pub fn request_replace_in_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.request_replace_for_files(vec![path], cx);
    }

    /// Cancels the current pending replace plan (also invalidating in-flight planning results if still planning).
    pub fn cancel_pending_replace(&mut self, cx: &mut Context<Self>) {
        if self.invalidate_pending_replace_plan() {
            cx.notify();
        }
    }

    /// Dismisses the most recent replace result banner.
    pub fn dismiss_replace_report(&mut self, cx: &mut Context<Self>) {
        if self.search_panel.last_replace_report.take().is_some() {
            cx.notify();
        }
    }

    /// Executes the confirmed cross-file replace plan: re-checks dirty tabs at the moment of confirmation, and write-completion reconciliation keeps delivery across root switches.
    ///
    /// The task is decoupled from the `replace_task` slot via `detach()`, preventing loss of `WorkspaceAction::FilesReplaced`
    /// when the user switches workspace roots mid-write, which would leave already-open clean tabs of the old workspace unreloaded.
    pub fn confirm_pending_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_panel.replace_running {
            return;
        }
        let Some(mut plan) = self.search_panel.pending_replace.take() else {
            self.search_panel.pending_replace_policy_revision = None;
            return;
        };
        let plan_policy_rev = self.search_panel.pending_replace_policy_revision.take();
        // A policy revision mismatch means hidden-file settings changed after the plan was generated; refuse to execute the stale replace plan.
        if plan_policy_rev != Some(self.visibility_policy_revision) {
            self.search_panel.pending_replace_needs_focus = false;
            cx.notify();
            return;
        }
        // Re-collects PaneTree-wide dirty state at the moment of confirmation, isolating files that gained unsaved edits while the confirmation dialog was open.
        let current_open_tabs = self
            .workbench
            .as_ref()
            .and_then(|weak| weak.upgrade())
            .map(|wb| collect_open_tab_replace_states(wb.read(cx).pane_tree(), cx))
            .unwrap_or_default();
        let mut remaining_targets = Vec::with_capacity(plan.targets.len());
        for target in plan.targets.drain(..) {
            let became_dirty = current_open_tabs
                .iter()
                .any(|tab| tab.dirty && paths_match(&tab.path, &target.path));
            if became_dirty {
                if !plan
                    .skipped_dirty
                    .iter()
                    .any(|p| paths_match(p, &target.path))
                {
                    plan.skipped_dirty.push(target.path);
                }
            } else {
                remaining_targets.push(target);
            }
        }
        plan.targets = remaining_targets;
        if plan.targets.is_empty() {
            self.search_panel.last_replace_report = Some(WorkspaceReplaceReport {
                skipped_dirty: plan.skipped_dirty,
                ..WorkspaceReplaceReport::default()
            });
            cx.notify();
            return;
        }

        let origin_root_key = path_identity_key(&plan.root);
        let generation = self.search_panel.replace_generation.wrapping_add(1);
        self.search_panel.replace_generation = generation;
        self.search_panel.replace_running = true;
        self.search_panel.replace_phase = WorkspaceReplacePhase::Executing;
        self.search_panel.last_replace_report = None;
        cx.spawn_in(window, async move |this, cx| {
            let report = cx
                .background_spawn(async move { execute_workspace_replace(&plan) })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                let replaced_paths = report.replaced_files.clone();
                if !replaced_paths.is_empty() {
                    view.emit_action(
                        WorkspaceAction::FilesReplaced {
                            paths: replaced_paths,
                        },
                        window,
                        cx,
                    );
                }
                let same_root = view.root.as_deref().map(path_identity_key).as_deref()
                    == Some(origin_root_key.as_str());
                if !same_root || view.search_panel.replace_generation != generation {
                    return;
                }
                view.search_panel.replace_task = None;
                view.search_panel.replace_running = false;
                view.search_panel.replace_phase = WorkspaceReplacePhase::Idle;
                let has_replaced = !report.replaced_files.is_empty();
                view.search_panel.last_replace_report = Some(report);
                if has_replaced {
                    view.rerun_search_if_active(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn request_replace_for_files(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.search_panel.replace_running || files.is_empty() {
            return;
        }
        let Some(root) = self.root.clone() else {
            return;
        };
        let query = self.search_panel.search_input.read(cx).text().to_owned();
        if query.is_empty() {
            return;
        }
        let replacement = self.search_panel.replace_input.read(cx).text().to_owned();
        let options = self.search_panel.options.clone();
        let open_tabs = self
            .workbench
            .as_ref()
            .and_then(|weak| weak.upgrade())
            .map(|wb| collect_open_tab_replace_states(wb.read(cx).pane_tree(), cx))
            .unwrap_or_default();

        let policy_revision = self.visibility_policy_revision;
        let generation = self.search_panel.replace_generation.wrapping_add(1);
        self.search_panel.replace_generation = generation;
        self.search_panel.replace_running = true;
        self.search_panel.replace_phase = WorkspaceReplacePhase::Planning;
        self.search_panel.pending_replace = None;
        self.search_panel.pending_replace_policy_revision = None;
        self.search_panel.replace_task = Some(cx.spawn(async move |this, cx| {
            let planned = cx
                .background_spawn(async move {
                    plan_workspace_replace(
                        &root,
                        &files,
                        &query,
                        &replacement,
                        &options,
                        &open_tabs,
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.search_panel.replace_generation != generation
                    || view.visibility_policy_revision != policy_revision
                {
                    return;
                }
                view.search_panel.replace_task = None;
                view.search_panel.replace_running = false;
                view.search_panel.replace_phase = WorkspaceReplacePhase::Idle;
                match planned {
                    Ok(plan) => {
                        view.search_panel.pending_replace = Some(plan);
                        view.search_panel.pending_replace_policy_revision = Some(policy_revision);
                        view.search_panel.pending_replace_needs_focus = true;
                        view.search_panel.error = None;
                    }
                    Err(error) => {
                        view.search_panel.error = Some(error);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}
