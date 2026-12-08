// @author kongweiguang

//! 桌面组合根的更新浮层（`UpdatePanelView`）与全局 `UpdateCoordinator` 双向状态/动作桥接。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock, RwLock};

use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter};
use gmark_document_core::LoadingPolicy;
use gmark_plugin_media::{OpenFailureRetryCallback, SvgLeaseAcquireCallback};
use gmark_workbench::chrome::{
    TitleBarCallbacks, UpdatePanelAction, UpdatePanelState, UpdatePanelView,
};
use gmark_workbench::workspace::{WorkspacePathOpen, WorkspaceSidebarTab, WorkspaceSidebarView};
use gmark_workbench::{ExternalFolderDropHandler, GlobalLoadingPolicy, NoticeLevel, Workbench};
use gpui::{App, AppContext as _, ClipboardItem, Entity, WeakEntity, Window};

use crate::i18n::I18nManager;
use crate::net::update_v2::SystemTrust;
use crate::updater::{UpdateCoordinator, UpdateState};

static LIVE_LOADING_POLICY: OnceLock<RwLock<Option<LoadingPolicy>>> = OnceLock::new();

/// 刷新进程内共享的最新大文件分级加载策略，供已打开窗口的各打开路径即时生效。
pub(super) fn update_live_loading_policy(policy: LoadingPolicy) {
    let lock = LIVE_LOADING_POLICY.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = Some(policy);
    }
}

/// 读取当前运行态最新 `LoadingPolicy`（优先 GPUI `GlobalLoadingPolicy`，其次偏好缓存，最后默认策略）。
pub(super) fn current_live_loading_policy(cx: &App) -> LoadingPolicy {
    if let Some(policy) = GlobalLoadingPolicy::try_current(cx) {
        return policy;
    }
    cached_live_loading_policy_or_default()
}

/// 在无 GPUI `App` 上下文的回调中读取最新缓存的 `LoadingPolicy`。
pub(super) fn cached_live_loading_policy_or_default() -> LoadingPolicy {
    LIVE_LOADING_POLICY
        .get()
        .and_then(|lock| lock.read().ok().and_then(|guard| *guard))
        .unwrap_or_else(crate::app_menu::default_loading_policy)
}

/// 构造外部文件夹拖放回调：首个目录直接挂载到当前窗口工作区并展开左侧文件树，其余目录在新窗打开。
pub(super) fn build_external_folder_drop_handler(
    workbench: WeakEntity<Workbench>,
    workspace_sidebar: WeakEntity<WorkspaceSidebarView>,
) -> ExternalFolderDropHandler {
    Arc::new(
        move |dirs: Vec<PathBuf>, window: &mut Window, cx: &mut App| {
            let wb = workbench.clone();
            let sidebar = workspace_sidebar.clone();
            window.defer(cx, move |_window, cx| {
                let mut iter = dirs.into_iter().filter(|dir| dir.is_dir());
                if let Some(primary) = iter.next() {
                    if let Some(view) = sidebar.upgrade() {
                        view.update(cx, |v, cx| {
                            v.set_root(primary.clone(), cx);
                            v.set_open(true, cx);
                            v.set_active_tab(WorkspaceSidebarTab::Files, cx);
                        });
                        let _ = wb.update(cx, |wb, cx| {
                            wb.clear_compact_drawer_dismissal(cx);
                            cx.notify();
                        });
                    } else if let Err(error) =
                        crate::app_menu::open_folder_in_new_window(cx, &primary)
                    {
                        eprintln!(
                            "failed to open dropped folder '{}': {error:#}",
                            primary.display()
                        );
                    }
                }
                for extra in iter {
                    if let Err(error) = crate::app_menu::open_folder_in_new_window(cx, &extra) {
                        eprintln!(
                            "failed to open dropped folder '{}': {error:#}",
                            extra.display()
                        );
                    }
                }
            });
        },
    )
}

/// 构造窗口级 `UpdatePanelView` 并将其动作回派给全局 `UpdateCoordinator`。
pub(super) fn build_update_panel(cx: &mut App) -> Entity<UpdatePanelView> {
    let initial = cx
        .try_global::<UpdateCoordinator>()
        .map(|_| map_update_panel_state(&UpdateCoordinator::state(cx)))
        .unwrap_or(UpdatePanelState::Hidden);
    cx.new(|cx| {
        let mut view = UpdatePanelView::new(cx);
        view.set_on_action(Arc::new(|action, _window, cx| {
            dispatch_update_panel_action(action, cx);
        }));
        view.set_on_auto_dismiss(Arc::new(|cx| {
            if cx.try_global::<UpdateCoordinator>().is_some() {
                UpdateCoordinator::dismiss(cx);
            }
        }));
        view.set_state(initial, cx);
        view
    })
}

/// 将全局 `UpdateCoordinator` 状态同步到窗口级 `UpdatePanelView`。
pub(super) fn sync_update_panel(panel: &Entity<UpdatePanelView>, cx: &mut App) {
    if cx.try_global::<UpdateCoordinator>().is_none() {
        return;
    }
    let next = map_update_panel_state(&UpdateCoordinator::state(cx));
    panel.update(cx, |view, cx| view.set_state(next, cx));
}

fn map_update_panel_state(state: &UpdateState) -> UpdatePanelState {
    if !state.is_visible() {
        return UpdatePanelState::Hidden;
    }
    match state {
        UpdateState::Idle => UpdatePanelState::Hidden,
        UpdateState::Restoring => UpdatePanelState::Restoring,
        UpdateState::Checking { .. } => UpdatePanelState::Checking,
        UpdateState::UpToDate {
            current_version,
            latest_version,
        } => UpdatePanelState::UpToDate {
            current_version: current_version.clone().into(),
            latest_version: latest_version.clone().into(),
        },
        UpdateState::Available(release) => UpdatePanelState::Available {
            version: release.version.clone().into(),
            notes: release.notes.clone().into(),
            can_self_install: UpdateCoordinator::can_self_install(),
            unsigned: matches!(release.system_trust, SystemTrust::Unsigned),
        },
        UpdateState::Downloading {
            release,
            downloaded,
            total,
            bytes_per_second,
        } => UpdatePanelState::Downloading {
            version: release.version.clone().into(),
            downloaded_bytes: *downloaded,
            total_bytes: *total,
            bytes_per_second: *bytes_per_second,
        },
        UpdateState::Paused {
            release,
            downloaded,
            total,
        } => UpdatePanelState::Paused {
            version: release.version.clone().into(),
            downloaded_bytes: *downloaded,
            total_bytes: *total,
        },
        UpdateState::Verifying { release } => UpdatePanelState::Verifying {
            version: release.version.clone().into(),
        },
        UpdateState::Ready {
            release,
            artifact_path,
        }
        | UpdateState::Staged {
            release,
            artifact_path,
        } => {
            debug_assert!(!artifact_path.as_os_str().is_empty());
            UpdatePanelState::Ready {
                version: release.version.clone().into(),
                unsigned: matches!(release.system_trust, SystemTrust::Unsigned),
            }
        }
        UpdateState::StagingInstall {
            release,
            artifact_path,
        } => {
            debug_assert!(!artifact_path.as_os_str().is_empty());
            UpdatePanelState::StagingInstall {
                version: release.version.clone().into(),
            }
        }
        UpdateState::Succeeded { version, message } => UpdatePanelState::Succeeded {
            version: version.clone().into(),
            message: message.clone().into(),
        },
        UpdateState::UnconfiguredDevBuild => UpdatePanelState::UnconfiguredDevBuild,
        UpdateState::Failed {
            release,
            message,
            retryable,
        } => UpdatePanelState::Failed {
            message: message.clone().into(),
            retryable: *retryable,
            has_manual_download: release.is_some(),
        },
    }
}

fn dispatch_update_panel_action(action: UpdatePanelAction, cx: &mut App) {
    if cx.try_global::<UpdateCoordinator>().is_none() {
        return;
    }
    match action {
        UpdatePanelAction::Download => UpdateCoordinator::download(cx),
        UpdatePanelAction::Pause => UpdateCoordinator::pause(cx),
        UpdatePanelAction::Resume => UpdateCoordinator::resume(cx),
        UpdatePanelAction::Retry => UpdateCoordinator::retry(cx),
        UpdatePanelAction::InstallAndRestart => UpdateCoordinator::install_and_restart(cx),
        UpdatePanelAction::OpenRelease => {
            if let Some(release) = UpdateCoordinator::state(cx).release() {
                cx.open_url(&release.release_url);
            }
        }
        UpdatePanelAction::OpenManualDownload => {
            if let Some(release) = UpdateCoordinator::state(cx).release() {
                cx.open_url(&release.artifact_url);
            }
        }
        UpdatePanelAction::CopyErrorAndDismiss => {
            if let UpdateState::Failed { message, .. } = UpdateCoordinator::state(cx) {
                cx.write_to_clipboard(ClipboardItem::new_string(message));
            }
            UpdateCoordinator::dismiss(cx);
        }
        UpdatePanelAction::Dismiss => {
            if matches!(
                UpdateCoordinator::state(cx),
                UpdateState::StagingInstall { .. }
            ) {
                UpdateCoordinator::cancel_pending_install(cx);
            } else {
                UpdateCoordinator::dismiss(cx);
            }
        }
    }
}

/// 构造 `OpenFailureView` 重试回调，经 `OpenRouter` 动态按最新 `LoadingPolicy` 重新路由。
pub(super) fn build_open_failure_retry_hook(
    workbench: WeakEntity<Workbench>,
    open_router: Arc<OpenRouter>,
) -> OpenFailureRetryCallback {
    Arc::new(
        move |_item_id, path: PathBuf, window: &mut Window, cx: &mut App| {
            let wb = workbench.clone();
            let router = Arc::clone(&open_router);
            window.defer(cx, move |window, cx| {
                let loading_policy = current_live_loading_policy(cx);
                let _ = wb.update(cx, |this, cx| {
                    if let Err(error) = this.open_path_via_router(
                        WorkspacePathOpen::new(
                            path.clone(),
                            None,
                            OpenEntryPoint::WorkspaceTree,
                            loading_policy,
                        ),
                        router.as_ref(),
                        window,
                        cx,
                    ) {
                        eprintln!("retry open failed for '{}': {error:#}", path.display());
                        let title = cx
                            .global::<I18nManager>()
                            .strings()
                            .open_failed_title
                            .clone();
                        this.show_notice(NoticeLevel::Error, format!("{title}: {error}"), cx);
                    }
                });
            });
            Ok(())
        },
    )
}

/// 构造桌面标题栏回调集合：接通窗口三键、手动检查更新与独占单例「设置」标签页入口。
pub(super) fn build_titlebar_callbacks(
    workbench: WeakEntity<Workbench>,
    update_panel: Entity<UpdatePanelView>,
) -> TitleBarCallbacks {
    let close_wb = workbench.clone();
    let settings_wb = workbench;
    TitleBarCallbacks {
        on_minimize_window: Some(Rc::new(|window, _cx| window.minimize_window())),
        on_toggle_maximize_window: Some(Rc::new(|window, _cx| window.zoom_window())),
        on_close_window: Some(Rc::new(move |window, cx| {
            if let Some(wb) = close_wb.upgrade() {
                let _ = wb.update(cx, |wb, cx| wb.request_close_window(window, cx));
            }
        })),
        on_check_updates: Some(Rc::new(move |window, cx| {
            activate_titlebar_update_button(&update_panel, window, cx);
        })),
        on_open_settings: Some(Rc::new(move |window, cx| {
            let wb = settings_wb.clone();
            window.defer(cx, move |window, cx| {
                let _ = wb.update(cx, |this, cx| {
                    if let Err(error) =
                        crate::preferences::open_settings_tab_in_workbench(this, window, cx)
                    {
                        eprintln!("failed to open settings tab: {error}");
                    }
                });
            });
        })),
        has_pending_update: false,
        update_tooltip: None,
    }
}

/// 响应顶栏更新图标点击：仅打开/聚焦现有更新面板（仅在可重试失败态触发 retry），绝不以 `check(Manual)` 覆盖已有 Available/Ready 状态。
pub(super) fn activate_titlebar_update_button(
    update_panel: &Entity<UpdatePanelView>,
    window: &mut Window,
    cx: &mut App,
) {
    if cx.try_global::<UpdateCoordinator>().is_some() {
        let current = UpdateCoordinator::state(cx);
        if matches!(
            current,
            UpdateState::Failed {
                retryable: true,
                ..
            }
        ) {
            UpdateCoordinator::retry(cx);
        }
        sync_update_panel(update_panel, cx);
    } else if matches!(
        update_panel.read(cx).state(),
        UpdatePanelState::Failed {
            retryable: true,
            ..
        }
    ) {
        update_panel.update(cx, |view, cx| {
            view.trigger_action(UpdatePanelAction::Retry, window, cx);
        });
    }
    let _ = update_panel.update(cx, |view, cx| view.focus_panel(window, cx));
}

/// 构造 SVG 共享租约获取回调，使 `MediaPluginFactory::create_item` 动态读取最新 `LoadingPolicy`。
pub(super) fn build_svg_lease_acquire_hook(
    open_router: Arc<OpenRouter>,
) -> SvgLeaseAcquireCallback {
    Arc::new(move |path: &Path| {
        let loading_policy = cached_live_loading_policy_or_default();
        match open_router.prepare_open_for(OpenEntryPoint::WorkspaceTree, path, loading_policy) {
            OpenRouteOutcome::Svg(route) => Some((route.open.lease, route.open.document_id)),
            _ => None,
        }
    })
}

/// 为 Typst 插件构造经由 `OpenRouter` 获取共享 `DocumentLease` 的回调。
pub(super) fn build_typst_lease_acquire_hook(
    open_router: Arc<OpenRouter>,
) -> gmark_plugin_typst::TypstLeaseAcquireCallback {
    Arc::new(move |path: &Path| {
        let loading_policy = cached_live_loading_policy_or_default();
        match open_router.prepare_open_for(OpenEntryPoint::WorkspaceTree, path, loading_policy) {
            OpenRouteOutcome::StructuredOrSource(route) => {
                Some((route.open.lease, route.open.document_id))
            }
            _ => None,
        }
    })
}
