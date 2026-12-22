// @author kongweiguang

//! 统一工作区文件打开路由与动作派发（根治 BUG-03）。
//!
//! 工作区文件树点击、回车打开、全文搜索结果跳转、新建零内容文件后打开、外部文件拖放
//! 均不再直接读盘或操作 legacy `tabs.records`：
//! 1. 统一产生 `WorkspaceAction`，通过 `window.defer` 防重入投递给 `Workbench`；
//! 2. 先在整棵单轨 `PaneTree` 按规范化路径查找是否已打开，若已打开则直接复用并聚焦既有 Tab；
//! 3. 未打开时经唯一 `gmark_application::OpenRouter` + `DocumentService` 决策格式与共享租约，
//!    并在 `PluginFactoryRegistry::create_item` 完成前保持单飞租约存活，确保零重复 watcher；
//! 4. 打开完成后显式聚焦新项 `focus_handle(cx)`，保证新建零内容文件首帧即可编辑。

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

/// 供工作区侧栏向 `Workbench` 上报高层动作的异步回调句柄。
pub type WorkspaceActionSink = Arc<dyn Fn(WorkspaceAction, &mut Window, &mut App) + Send + Sync>;
/// 按实时运行态偏好读取当前 `LoadingPolicy` 的回调，确保阈值调整即时生效。
pub type WorkspaceLoadingPolicyProvider = Arc<dyn Fn(&App) -> LoadingPolicy + Send + Sync>;

/// 供 `Workbench` 消费的统一文件打开路由契约；`gmark_application::OpenRouter` 直接实现本 trait。
pub trait WorkspaceOpenRouter: Send + Sync {
    /// 依据入口来源、路径与加载策略执行唯一打开路由决策并返回共享租约结果。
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

/// 工作区侧栏产生的所有语义动作，统一收口到 `Workbench` 路由。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceAction {
    /// 文件树点击或键盘回车打开路径。
    OpenPath {
        path: PathBuf,
        target_pane: Option<PaneId>,
    },
    /// 外部拖放打开一个或多个路径。
    OpenDroppedPaths {
        paths: Vec<PathBuf>,
        target_pane: Option<PaneId>,
    },
    /// 从侧栏全文搜索结果打开文件并跳转到指定 1-based 行号。
    OpenSearchHit {
        path: PathBuf,
        line: usize,
        target_pane: Option<PaneId>,
    },
    /// 新建零内容文件落盘后立即在目标窗格打开并聚焦编辑器。
    OpenCreatedFile {
        path: PathBuf,
        target_pane: Option<PaneId>,
    },
    /// 点击文档大纲条目，精准派发给当前焦点窗格。
    JumpToOutline(OutlineEntryContribution),
    /// 重命名或移动文件/目录完成后同步整棵 `PaneTree`。
    PathRenamed { from: PathBuf, to: PathBuf },
    /// 删除文件/目录完成后同步整棵 `PaneTree`。
    PathDeleted { path: PathBuf },
    /// 跨文件替换落盘完成后重载所有匹配的干净打开标签。
    FilesReplaced { paths: Vec<PathBuf> },
}

/// 通过 `OpenRouter` 打开单个磁盘路径的结构化请求参数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspacePathOpen {
    pub path: PathBuf,
    pub target_pane: Option<PaneId>,
    pub entry_point: OpenEntryPoint,
    pub policy: LoadingPolicy,
}

impl WorkspacePathOpen {
    /// 构造带默认加载策略的路径打开请求。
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

/// 经 `OpenRouter` 打开路径后的结构化结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceOpenResult {
    /// 路径已在单轨 `PaneTree` 中打开，直接复用既有 `(PaneId, TabId)` 且不新建 watcher。
    ReusedExisting {
        pane_id: PaneId,
        tab_id: TabId,
        path: PathBuf,
    },
    /// 经 `OpenRouter` + `PluginFactoryRegistry` 在目标窗格新建并聚焦 `AnyPaneItem`。
    OpenedNew {
        pane_id: PaneId,
        tab_id: TabId,
        format_id: FormatId,
        path: PathBuf,
    },
    /// 打开失败或不受支持的格式已降级为真实 `OPEN_FAILURE` 标签。
    OpenedFailureTab {
        pane_id: PaneId,
        tab_id: TabId,
        path: PathBuf,
        message: String,
    },
    /// 不受支持的二进制或编码格式且未注册 `OPEN_FAILURE` 工厂，仅给出清晰提示。
    Unsupported {
        path: PathBuf,
        extension: String,
        reason: UnsupportedReason,
    },
    /// 打开失败且未注册 `OPEN_FAILURE` 工厂，保留原工作区状态。
    Failed {
        path: PathBuf,
        format_id: FormatId,
        message: String,
    },
}

/// 执行单条 `WorkspaceAction` 后的结构化反馈。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkspaceActionOutcome {
    Opened(WorkspaceOpenResult),
    OpenedBatch(Vec<WorkspaceOpenResult>),
    OutlineDispatched(crate::contracts::CommandDispatchResult),
    PathSynced(WorkspacePathSyncReport),
    FilesReloaded(WorkspaceFilesReloadReport),
}

impl Workbench {
    /// 构造绑定到指定 `Workbench` 与 `WorkspaceOpenRouter`（如 `OpenRouter`）的防重入动作回调。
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

    /// 构造带动态 `LoadingPolicy` 提供者的防重入动作回调，打开失败时清晰提示或降级为 `OPEN_FAILURE` 标签。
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

    /// 统一处理来自工作区侧栏或外部拖放的 `WorkspaceAction`。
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
                // 严格保证新建文件打开后首帧焦点落在实际可编辑项上。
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

    /// 唯一文件打开路径：先复用单轨 `PaneTree` 既有标签，未打开时走 `OpenRouter` + `DocumentService` 单飞创建。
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
            // 旧的失败占位标签在重新打开时不得短路为复用：继续经 `OpenRouter` 重路由并原地替换。
            stale_failure_tab = Some((existing_pane, existing_tab));
        }

        // 保持 `route_outcome`（及其持有的 `DocumentLease`）在工厂创建 `AnyPaneItem` 期间存活，
        // 使插件向 `DocumentService` 申请同路径租约时 100% 命中 `RegistryOpen::Reused`，
        // 避免租约归零导致 controller 回收与重复启动 watcher。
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
                // 超限或安全源码回退文档统一经 `FormatId::PLAIN_TEXT` + `"paged-source"` 分页源码工厂打开，
                // 绝不把 Markdown/SVG/结构化格式原样交给常驻工厂导致创建失败。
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
