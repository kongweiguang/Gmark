// @author kongweiguang

//! 桌面组合根的更新浮层（`UpdatePanelView`）与全局 `UpdateCoordinator` 双向状态/动作桥接。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter};
use gmark_document_core::LoadingPolicy;
use gmark_plugin_media::{OpenFailureRetryCallback, SvgLeaseAcquireCallback};
use gmark_workbench::chrome::{UpdatePanelAction, UpdatePanelState, UpdatePanelView};
use gmark_workbench::workspace::WorkspacePathOpen;
use gmark_workbench::{NoticeLevel, Workbench};
use gpui::{App, AppContext as _, ClipboardItem, Entity, WeakEntity, Window};

use crate::i18n::I18nManager;
use crate::net::update_v2::SystemTrust;
use crate::updater::{UpdateCoordinator, UpdateState};

/// 构造窗口级 `UpdatePanelView` 并将其动作回派给全局 `UpdateCoordinator`。
pub(super) fn build_update_panel(cx: &mut App) -> Entity<UpdatePanelView> {
    let initial = cx
        .try_global::<UpdateCoordinator>()
        .map(|_| map_update_panel_state(&UpdateCoordinator::state(cx)))
        .unwrap_or(UpdatePanelState::Hidden);
    cx.new(|cx| {
        let mut view = UpdatePanelView::new(cx);
        view.set_state(initial, cx);
        view.set_on_action(Arc::new(|action, _window, cx| {
            dispatch_update_panel_action(action, cx);
        }));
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

/// 构造 `OpenFailureView` 重试回调，经 `OpenRouter` 重新路由并避免持锁重入。
pub(super) fn build_open_failure_retry_hook(
    workbench: WeakEntity<Workbench>,
    open_router: Arc<OpenRouter>,
    loading_policy: LoadingPolicy,
) -> OpenFailureRetryCallback {
    Arc::new(
        move |_item_id, path: PathBuf, window: &mut Window, cx: &mut App| {
            let wb = workbench.clone();
            let router = Arc::clone(&open_router);
            window.defer(cx, move |window, cx| {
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
                        eprintln!(
                            "retry open failed for '{}': {error:#}",
                            path.display()
                        );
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

/// 构造 SVG 共享租约获取回调，使 `MediaPluginFactory::create_item` 也复用唯一 `OpenRouter` 租约。
pub(super) fn build_svg_lease_acquire_hook(
    open_router: Arc<OpenRouter>,
    loading_policy: LoadingPolicy,
) -> SvgLeaseAcquireCallback {
    Arc::new(move |path: &Path| {
        match open_router.prepare_open_for(OpenEntryPoint::WorkspaceTree, path, loading_policy) {
            OpenRouteOutcome::Svg(route) => Some((route.open.lease, route.open.document_id)),
            _ => None,
        }
    })
}
