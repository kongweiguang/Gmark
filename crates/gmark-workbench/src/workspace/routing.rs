// @author kongweiguang

//! Unified workspace file-open routing and action dispatch (root-cause fix for BUG-03).
//!
//! Workspace file-tree clicks, Enter-to-open, full-text search result jumps, opening after
//! creating a zero-content file, and external file drops no longer read the disk directly or
//! touch legacy `tabs.records`:
//! 1. They all produce a `WorkspaceAction`, delivered reentrancy-safe to the `Workbench` via `window.defer`;
//! 2. The whole single-track `PaneTree` is searched by normalized path first; if already open, the existing tab is reused and focused;
//! 3. When not yet open, the single `gmark_application::OpenRouter` + `DocumentService` decides the format and shared lease,
//!    and the single-flight lease is kept alive until `PluginFactoryRegistry::create_item` completes, guaranteeing zero duplicate watchers;
//! 4. After opening, the new item's `focus_handle(cx)` is explicitly focused, so newly created zero-content files are editable on the first frame.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter, UnsupportedReason};
use gmark_document_core::{DocumentViewId, FormatId, LoadingPolicy};
use gpui::{App, Context, SharedString, WeakEntity, Window};

use crate::contracts::{DocumentOpenRequest, NoticeLevel, OutlineEntryContribution};
use crate::pane_tree::{PaneId, TabId};
use crate::workbench::Workbench;

use super::file_ops::{
    WorkspacePathSyncReport, sync_pane_tree_path_deleted, sync_pane_tree_path_renamed,
};
use super::outline::dispatch_outline_jump;
use super::pane_sync::{WorkspaceFilesReloadReport, sync_pane_tree_files_replaced};
use super::routing_helpers::{
    FailureFallbackArgs, build_open_failure_request, failed_open_target_for_action,
    find_existing_tab_normalized, unsupported_failure_payload,
};
use super::tree::normalize_workspace_path;

pub use gmark_plugin_sdk::{
    WORKSPACE_JUMP_LINE_COMMAND_PREFIX, build_jump_line_command, parse_jump_line_command,
};

/// Async callback handle for the workspace sidebar to report high-level actions to the `Workbench`.
pub type WorkspaceActionSink = Arc<dyn Fn(WorkspaceAction, &mut Window, &mut App) + Send + Sync>;
/// Callback that reads the current `LoadingPolicy` from live runtime preferences, so threshold changes take effect immediately.
pub type WorkspaceLoadingPolicyProvider = Arc<dyn Fn(&App) -> LoadingPolicy + Send + Sync>;

/// Unified file-open routing contract consumed by the `Workbench`; `gmark_application::OpenRouter` implements this trait directly.
pub trait WorkspaceOpenRouter: Send + Sync {
    /// Performs the single open-routing decision based on entry point, path, and loading policy, and returns the shared lease outcome.
    fn prepare_open_for(
        &self,
        entry_point: OpenEntryPoint,
        path: &Path,
        policy: LoadingPolicy,
    ) -> OpenRouteOutcome;
}

impl WorkspaceOpenRouter for OpenRouter {
    fn prepare_open_for(
        &self,
        entry_point: OpenEntryPoint,
        path: &Path,
        policy: LoadingPolicy,
    ) -> OpenRouteOutcome {
        OpenRouter::prepare_open_for(self, entry_point, path, policy)
    }
}

/// All semantic actions produced by the workspace sidebar, funneled into `Workbench` routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceAction {
    /// Opens a path via file-tree click or keyboard Enter.
    OpenPath {
        path: PathBuf,
        target_pane: Option<PaneId>,
    },
    /// Opens one or more paths via external drag-and-drop.
    OpenDroppedPaths {
        paths: Vec<PathBuf>,
        target_pane: Option<PaneId>,
    },
    /// Opens a file from a sidebar full-text search result and jumps to the given 1-based line.
    OpenSearchHit {
        path: PathBuf,
        line: usize,
        target_pane: Option<PaneId>,
    },
    /// Opens a newly created zero-content file in the target pane immediately after it lands on disk and focuses the editor.
    OpenCreatedFile {
        path: PathBuf,
        target_pane: Option<PaneId>,
    },
    /// Clicking a document outline entry, dispatched precisely to the currently focused pane.
    JumpToOutline(OutlineEntryContribution),
    /// Syncs the whole `PaneTree` after a file/directory rename or move completes.
    PathRenamed { from: PathBuf, to: PathBuf },
    /// Syncs the whole `PaneTree` after a file/directory deletion completes.
    PathDeleted { path: PathBuf },
    /// Reloads all matching clean open tabs after a cross-file replace finishes writing to disk.
    FilesReplaced { paths: Vec<PathBuf> },
}

/// Structured request parameters for opening a single disk path via the `OpenRouter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspacePathOpen {
    pub path: PathBuf,
    pub target_pane: Option<PaneId>,
    pub entry_point: OpenEntryPoint,
    pub policy: LoadingPolicy,
}

impl WorkspacePathOpen {
    /// Builds a path-open request with the default loading policy.
    #[must_use]
    pub fn new(
        path: impl Into<PathBuf>,
        target_pane: Option<PaneId>,
        entry_point: OpenEntryPoint,
        policy: LoadingPolicy,
    ) -> Self {
        Self {
            path: path.into(),
            target_pane,
            entry_point,
            policy,
        }
    }
}

/// Structured result of opening a path through the `OpenRouter`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceOpenResult {
    /// The path is already open in the single-track `PaneTree`; reuses the existing `(PaneId, TabId)` without creating a new watcher.
    ReusedExisting {
        pane_id: PaneId,
        tab_id: TabId,
        path: PathBuf,
    },
    /// A new `AnyPaneItem` was created and focused in the target pane via `OpenRouter` + `PluginFactoryRegistry`.
    OpenedNew {
        pane_id: PaneId,
        tab_id: TabId,
        format_id: FormatId,
        path: PathBuf,
    },
    /// Open failure or unsupported format degraded to a real `OPEN_FAILURE` tab.
    OpenedFailureTab {
        pane_id: PaneId,
        tab_id: TabId,
        path: PathBuf,
        message: String,
    },
    /// Unsupported binary or encoding format with no `OPEN_FAILURE` factory registered; only a clear notice is shown.
    Unsupported {
        path: PathBuf,
        extension: String,
        reason: UnsupportedReason,
    },
    /// Open failed with no `OPEN_FAILURE` factory registered; the original workspace state is preserved.
    Failed {
        path: PathBuf,
        format_id: FormatId,
        message: String,
    },
}

/// Structured feedback after executing a single `WorkspaceAction`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceActionOutcome {
    Opened(WorkspaceOpenResult),
    OpenedBatch(Vec<WorkspaceOpenResult>),
    OutlineDispatched(crate::contracts::CommandDispatchResult),
    PathSynced(WorkspacePathSyncReport),
    FilesReloaded(WorkspaceFilesReloadReport),
}

impl Workbench {
    /// Builds a reentrancy-safe action callback bound to the given `Workbench` and `WorkspaceOpenRouter` (e.g. `OpenRouter`).
    #[must_use]
    pub fn workspace_action_sink(
        workbench: WeakEntity<Self>,
        router: Arc<dyn WorkspaceOpenRouter>,
        policy: LoadingPolicy,
    ) -> WorkspaceActionSink {
        Self::workspace_action_sink_with_policy_provider(
            workbench,
            router,
            Arc::new(move |_| policy),
        )
    }

    /// Builds a reentrancy-safe action callback with a dynamic `LoadingPolicy` provider; open failures either show a clear notice or degrade to an `OPEN_FAILURE` tab.
    #[must_use]
    pub fn workspace_action_sink_with_policy_provider(
        workbench: WeakEntity<Self>,
        router: Arc<dyn WorkspaceOpenRouter>,
        policy_provider: WorkspaceLoadingPolicyProvider,
    ) -> WorkspaceActionSink {
        Arc::new(move |action, window, cx| {
            let workbench = workbench.clone();
            let router = Arc::clone(&router);
            let policy_provider = Arc::clone(&policy_provider);
            window.defer(cx, move |window, cx| {
                let _ = workbench.update(cx, |this, cx| {
                    let policy = policy_provider(cx);
                    let failure_target = failed_open_target_for_action(&action);
                    if let Err(error) =
                        this.handle_workspace_action(action, router.as_ref(), policy, window, cx)
                    {
                        let detail = error.to_string();
                        if let Some((path, target_pane, entry_point)) = failure_target {
                            let pane_id = target_pane
                                .filter(|id| this.pane_tree().pane(*id).is_some())
                                .unwrap_or_else(|| this.focused_pane_id());
                            let _ = this.open_failure_tab_or_notice(
                                FailureFallbackArgs {
                                    pane_id,
                                    path,
                                    entry_point,
                                    failure_kind: None,
                                    message: detail,
                                    notice_level: NoticeLevel::Error,
                                    replace_tab: None,
                                },
                                window,
                                cx,
                            );
                        } else {
                            let strings = crate::i18n::current_i18n(cx);
                            this.push_notice(
                                NoticeLevel::Error,
                                SharedString::from(format!(
                                    "{}: {detail}",
                                    strings.open_failed_title
                                )),
                                cx,
                            );
                        }
                    }
                });
            });
        })
    }

    /// Uniformly handles a `WorkspaceAction` coming from the workspace sidebar or external drag-and-drop.
    pub fn handle_workspace_action(
        &mut self,
        action: WorkspaceAction,
        router: &dyn WorkspaceOpenRouter,
        policy: LoadingPolicy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<WorkspaceActionOutcome> {
        match action {
            WorkspaceAction::OpenPath { path, target_pane } => {
                let open = WorkspacePathOpen::new(
                    path,
                    target_pane,
                    OpenEntryPoint::WorkspaceTree,
                    policy,
                );
                Ok(WorkspaceActionOutcome::Opened(
                    self.open_path_via_router(open, router, window, cx)?,
                ))
            }
            WorkspaceAction::OpenDroppedPaths { paths, target_pane } => {
                let mut outcomes = Vec::with_capacity(paths.len());
                for path in paths.into_iter().filter(|p| !p.as_os_str().is_empty()) {
                    let open =
                        WorkspacePathOpen::new(path, target_pane, OpenEntryPoint::FileDrop, policy);
                    outcomes.push(self.open_path_via_router(open, router, window, cx)?);
                }
                Ok(WorkspaceActionOutcome::OpenedBatch(outcomes))
            }
            WorkspaceAction::OpenSearchHit {
                path,
                line,
                target_pane,
            } => {
                let origin = self.capture_current_navigation_spot(cx);
                let open = WorkspacePathOpen::new(
                    path,
                    target_pane,
                    OpenEntryPoint::WorkspaceTree,
                    policy,
                );
                let result = self.open_path_via_router(open, router, window, cx)?;
                if matches!(
                    result,
                    WorkspaceOpenResult::ReusedExisting { .. }
                        | WorkspaceOpenResult::OpenedNew { .. }
                ) {
                    let target = crate::navigation::NavigationSpot {
                        path: self.focused_item().and_then(|item| item.file_path(cx)),
                        line: line.max(1).saturating_sub(1),
                        column: 0,
                    };
                    let _ = self.dispatch_recorded_navigation_command(
                        build_jump_line_command(line.max(1)),
                        origin,
                        target,
                        window,
                        cx,
                    );
                }
                Ok(WorkspaceActionOutcome::Opened(result))
            }
            WorkspaceAction::OpenCreatedFile { path, target_pane } => {
                let open = WorkspacePathOpen::new(
                    path,
                    target_pane,
                    OpenEntryPoint::WorkspaceTree,
                    policy,
                );
                let result = self.open_path_via_router(open, router, window, cx)?;
                // Strictly guarantees that after opening a newly created file, first-frame focus lands on the actual editable item.
                if let Some(item) = self.focused_item() {
                    let handle = item.focus_handle(cx);
                    window.focus(&handle, cx);
                }
                Ok(WorkspaceActionOutcome::Opened(result))
            }
            WorkspaceAction::JumpToOutline(entry) => {
                let dispatched = dispatch_outline_jump(self, &entry, window, cx);
                Ok(WorkspaceActionOutcome::OutlineDispatched(dispatched))
            }
            WorkspaceAction::PathRenamed { from, to } => {
                let report = sync_pane_tree_path_renamed(self, &from, &to, window, cx);
                Ok(WorkspaceActionOutcome::PathSynced(report))
            }
            WorkspaceAction::PathDeleted { path } => {
                let report = sync_pane_tree_path_deleted(self, &path, window, cx);
                Ok(WorkspaceActionOutcome::PathSynced(report))
            }
            WorkspaceAction::FilesReplaced { paths } => {
                let report = sync_pane_tree_files_replaced(self, &paths, cx);
                Ok(WorkspaceActionOutcome::FilesReloaded(report))
            }
        }
    }

    /// The single file-open path: reuse an existing tab in the single-track `PaneTree` first; otherwise create via `OpenRouter` + `DocumentService` single-flight.
    pub fn open_path_via_router(
        &mut self,
        open: WorkspacePathOpen,
        router: &dyn WorkspaceOpenRouter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<WorkspaceOpenResult> {
        let WorkspacePathOpen {
            path,
            target_pane,
            entry_point,
            policy,
        } = open;
        let normalized = normalize_workspace_path(&path);
        let mut stale_failure_tab: Option<(PaneId, TabId)> = None;
        if let Some((existing_pane, existing_tab)) =
            find_existing_tab_normalized(self, &normalized, target_pane, cx)
        {
            let is_open_failure = self
                .pane_tree()
                .tab(existing_pane, existing_tab)
                .is_some_and(|entry| entry.item.format_id() == FormatId::OPEN_FAILURE);
            if !is_open_failure {
                self.set_active_tab(existing_pane, existing_tab, window, cx)?;
                return Ok(WorkspaceOpenResult::ReusedExisting {
                    pane_id: existing_pane,
                    tab_id: existing_tab,
                    path: normalized,
                });
            }
            // A stale failure placeholder tab must not short-circuit to reuse on reopening: re-route through the `OpenRouter` and replace it in place.
            stale_failure_tab = Some((existing_pane, existing_tab));
        }

        // Keeps `route_outcome` (and the `DocumentLease` it holds) alive while the factory creates the `AnyPaneItem`,
        // so that when the plugin requests a lease for the same path from `DocumentService` it always hits `RegistryOpen::Reused`,
        // avoiding lease count dropping to zero, controller reclamation, and duplicate watcher startup.
        let route_outcome = router.prepare_open_for(entry_point, &normalized, policy);
        let pane_id = target_pane
            .filter(|id| self.pane_tree().pane(*id).is_some())
            .unwrap_or_else(|| self.focused_pane_id());

        match &route_outcome {
            OpenRouteOutcome::Markdown(route) => self.open_routed_file(
                pane_id,
                (
                    &route.format_id,
                    &route.open.file_path,
                    &route.plan.initial_view,
                ),
                entry_point,
                stale_failure_tab,
                window,
                cx,
            ),
            OpenRouteOutcome::StructuredOrSource(route) => self.open_routed_file(
                pane_id,
                (
                    &route.format_id,
                    &route.open.file_path,
                    &route.plan.initial_view,
                ),
                entry_point,
                stale_failure_tab,
                window,
                cx,
            ),
            OpenRouteOutcome::Svg(route) => self.open_routed_file(
                pane_id,
                (
                    &route.format_id,
                    &route.open.file_path,
                    &route.plan.initial_view,
                ),
                entry_point,
                stale_failure_tab,
                window,
                cx,
            ),
            OpenRouteOutcome::Paged(route) => {
                // Oversized or safe-source-fallback documents are uniformly opened via `FormatId::PLAIN_TEXT` + the `"paged-source"` paged-source factory,
                // never handing Markdown/SVG/structured formats as-is to the resident factory, which would fail to create them.
                let paged_view = DocumentViewId::new("paged-source");
                self.open_routed_file(
                    pane_id,
                    (&FormatId::PLAIN_TEXT, &route.open.file_path, &paged_view),
                    entry_point,
                    stale_failure_tab,
                    window,
                    cx,
                )
            }
            OpenRouteOutcome::Image(route) => self.open_routed_file(
                pane_id,
                (&route.format_id, &route.path, &route.plan.initial_view),
                entry_point,
                stale_failure_tab,
                window,
                cx,
            ),
            OpenRouteOutcome::Pdf(route) => self.open_routed_file(
                pane_id,
                (&route.format_id, &route.path, &route.plan.initial_view),
                entry_point,
                stale_failure_tab,
                window,
                cx,
            ),
            OpenRouteOutcome::Unsupported {
                path,
                extension,
                reason,
            } => {
                let (failure_kind, message) = unsupported_failure_payload(extension, reason);
                if let Some(tab_id) = self.open_failure_tab_or_notice(
                    FailureFallbackArgs {
                        pane_id,
                        path: path.clone(),
                        entry_point,
                        failure_kind: Some(failure_kind),
                        message: message.clone(),
                        notice_level: NoticeLevel::Warning,
                        replace_tab: stale_failure_tab,
                    },
                    window,
                    cx,
                )? {
                    return Ok(WorkspaceOpenResult::OpenedFailureTab {
                        pane_id,
                        tab_id,
                        path: path.clone(),
                        message,
                    });
                }
                Ok(WorkspaceOpenResult::Unsupported {
                    path: path.clone(),
                    extension: extension.clone(),
                    reason: reason.clone(),
                })
            }
            OpenRouteOutcome::Failed {
                path,
                format_id,
                message,
            } => {
                if let Some(tab_id) = self.open_failure_tab_or_notice(
                    FailureFallbackArgs {
                        pane_id,
                        path: path.clone(),
                        entry_point,
                        failure_kind: None,
                        message: message.clone(),
                        notice_level: NoticeLevel::Error,
                        replace_tab: stale_failure_tab,
                    },
                    window,
                    cx,
                )? {
                    return Ok(WorkspaceOpenResult::OpenedFailureTab {
                        pane_id,
                        tab_id,
                        path: path.clone(),
                        message: message.clone(),
                    });
                }
                Ok(WorkspaceOpenResult::Failed {
                    path: path.clone(),
                    format_id: format_id.clone(),
                    message: message.clone(),
                })
            }
        }
    }

    fn open_failure_tab_or_notice(
        &mut self,
        args: FailureFallbackArgs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Option<TabId>> {
        let FailureFallbackArgs {
            pane_id,
            path,
            entry_point,
            failure_kind,
            message,
            notice_level,
            replace_tab,
        } = args;
        if self
            .factories()
            .factory_for(&FormatId::OPEN_FAILURE)
            .is_some()
        {
            let request = build_open_failure_request(path, entry_point, failure_kind, &message);
            let item = self.factories().create_item(request, window, cx)?;
            let tab_id = if let Some((old_pane, old_tab)) = replace_tab {
                let _ = self.replace_tab_item(old_pane, old_tab, item, window, cx)?;
                self.set_active_tab(old_pane, old_tab, window, cx)?;
                old_tab
            } else {
                let tab_id = self.open_item_in_pane(pane_id, item.clone(), true, cx)?;
                let handle = item.focus_handle(cx);
                window.focus(&handle, cx);
                tab_id
            };
            return Ok(Some(tab_id));
        }
        self.push_notice(notice_level, SharedString::from(message), cx);
        Ok(None)
    }

    fn open_routed_file(
        &mut self,
        pane_id: PaneId,
        target: (&FormatId, &Path, &DocumentViewId),
        entry_point: OpenEntryPoint,
        stale_failure_tab: Option<(PaneId, TabId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<WorkspaceOpenResult> {
        let (format_id, raw_path, initial_view) = target;
        let resolved_path = normalize_workspace_path(raw_path);
        let mut request =
            DocumentOpenRequest::for_path(format_id.clone(), resolved_path.clone(), entry_point);
        request.initial_view = Some(initial_view.clone());
        self.create_and_focus_routed_item(
            pane_id,
            request,
            resolved_path,
            stale_failure_tab,
            window,
            cx,
        )
    }

    fn create_and_focus_routed_item(
        &mut self,
        pane_id: PaneId,
        request: DocumentOpenRequest,
        resolved_path: PathBuf,
        stale_failure_tab: Option<(PaneId, TabId)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<WorkspaceOpenResult> {
        let format_id = request.format_id.clone();
        let item = self.factories().create_item(request, window, cx)?;
        let (result_pane, tab_id) = if let Some((old_pane, old_tab)) = stale_failure_tab
            && format_id != FormatId::OPEN_FAILURE
        {
            let _ = self.replace_tab_item(old_pane, old_tab, item.clone(), window, cx)?;
            self.set_active_tab(old_pane, old_tab, window, cx)?;
            (old_pane, old_tab)
        } else {
            let tab_id = self.open_item_in_pane(pane_id, item.clone(), true, cx)?;
            let handle = item.focus_handle(cx);
            window.focus(&handle, cx);
            (pane_id, tab_id)
        };
        Ok(WorkspaceOpenResult::OpenedNew {
            pane_id: result_pane,
            tab_id,
            format_id,
            path: resolved_path,
        })
    }
}
