// @author kongweiguang

//! 工作区侧栏跨文件替换的规划确认与后台原子执行控制器。

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Context, Window};

use super::pane_sync::collect_open_tab_replace_states;
use super::replace::{WorkspaceReplaceReport, execute_workspace_replace, plan_workspace_replace};
use super::routing::WorkspaceAction;
use super::view::WorkspaceSidebarView;

impl WorkspaceSidebarView {
    /// 点击替换结果中因脏态跳过的文件，直接跳转到该打开标签以便保存。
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

    /// 针对当前全部搜索命中文件生成替换确认计划（不会直接改盘）。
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

    /// 针对单个文件生成替换确认计划（不会直接改盘）。
    pub fn request_replace_in_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.request_replace_for_files(vec![path], cx);
    }

    /// 取消当前待确认替换计划。
    pub fn cancel_pending_replace(&mut self, cx: &mut Context<Self>) {
        self.search_panel.pending_replace_needs_focus = false;
        if self.search_panel.pending_replace.take().is_some() {
            cx.notify();
        }
    }

    /// 关闭最近一次替换结果横幅。
    pub fn dismiss_replace_report(&mut self, cx: &mut Context<Self>) {
        if self.search_panel.last_replace_report.take().is_some() {
            cx.notify();
        }
    }

    /// 执行已确认的跨文件替换计划：后台原子落盘 -> 发 `WorkspaceAction::FilesReplaced` -> 重跑搜索。
    pub fn confirm_pending_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_panel.replace_running {
            return;
        }
        let Some(plan) = self.search_panel.pending_replace.take() else {
            return;
        };
        if plan.targets.is_empty() {
            self.search_panel.last_replace_report = Some(WorkspaceReplaceReport {
                skipped_dirty: plan.skipped_dirty,
                ..WorkspaceReplaceReport::default()
            });
            cx.notify();
            return;
        }

        let generation = self.search_panel.replace_generation.wrapping_add(1);
        self.search_panel.replace_generation = generation;
        self.search_panel.replace_running = true;
        self.search_panel.last_replace_report = None;
        self.search_panel.replace_task = Some(cx.spawn_in(window, async move |this, cx| {
            let report = cx
                .background_spawn(async move { execute_workspace_replace(&plan) })
                .await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.search_panel.replace_generation != generation {
                    return;
                }
                view.search_panel.replace_task = None;
                view.search_panel.replace_running = false;
                let replaced_paths = report.replaced_files.clone();
                view.search_panel.last_replace_report = Some(report);
                if !replaced_paths.is_empty() {
                    view.emit_action(
                        WorkspaceAction::FilesReplaced {
                            paths: replaced_paths,
                        },
                        window,
                        cx,
                    );
                    view.rerun_search_if_active(cx);
                }
                cx.notify();
            });
        }));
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

        let generation = self.search_panel.replace_generation.wrapping_add(1);
        self.search_panel.replace_generation = generation;
        self.search_panel.replace_running = true;
        self.search_panel.pending_replace = None;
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
                if view.search_panel.replace_generation != generation {
                    return;
                }
                view.search_panel.replace_task = None;
                view.search_panel.replace_running = false;
                match planned {
                    Ok(plan) => {
                        view.search_panel.pending_replace = Some(plan);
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
