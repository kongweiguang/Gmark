// @author kongweiguang

//! 桌面组合根的更新浮层（`UpdatePanelView`）与全局 `UpdateCoordinator` 双向状态/动作桥接。

use std::path::PathBuf;
use std::sync::Arc;

use gmark_application::{OpenEntryPoint, OpenRouter};
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_media::{MediaHostHooks, StdSystemActionPort};
use gmark_workbench::chrome::{UpdatePanelAction, UpdatePanelState, UpdatePanelView};
use gmark_workbench::workspace::WorkspacePathOpen;
use gmark_workbench::{DocumentOpenRequest, PaneItemEventSink, Workbench};
use gpui::{App, AppContext as _, ClipboardItem, Entity, WeakEntity, Window};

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

/// 构造绑定到指定窗口的 `MediaHostHooks`（系统打开/文件管理器、防重入事件、SVG 切源码与失败重试）。
pub(super) fn build_media_hooks(
    workbench: WeakEntity<Workbench>,
    open_router: Arc<OpenRouter>,
    event_sink: PaneItemEventSink,
    loading_policy: LoadingPolicy,
) -> MediaHostHooks {
    let retry_wb = workbench.clone();
    let on_open_failure_retry = Arc::new(
        move |_item_id, path: PathBuf, window: &mut Window, cx: &mut App| {
            let wb = retry_wb.clone();
            let router = Arc::clone(&open_router);
            window.defer(cx, move |window, cx| {
                let _ = wb.update(cx, |this, cx| {
                    let _ = this.open_path_via_router(
                        WorkspacePathOpen::new(
                            path,
                            None,
                            OpenEntryPoint::WorkspaceTree,
                            loading_policy,
                        ),
                        router.as_ref(),
                        window,
                        cx,
                    );
                });
            });
            Ok(())
        },
    );

    let on_svg_switch_to_source = Arc::new(
        move |request: gmark_plugin_media::SvgSourceSwitchRequest,
              window: &mut Window,
              cx: &mut App| {
            let Some(path) = request.path else {
                return;
            };
            let wb = workbench.clone();
            window.defer(cx, move |window, cx| {
                let _ = wb.update(cx, |this, cx| {
                    let mut open = DocumentOpenRequest::for_path(
                        FormatId::PLAIN_TEXT,
                        path,
                        OpenEntryPoint::WorkspaceTree,
                    );
                    open.view_state = Some(request.view_state);
                    let _ = this.open_document(open, None, window, cx);
                });
            });
        },
    );

    MediaHostHooks {
        system_actions: Arc::new(StdSystemActionPort),
        event_sink: Some(event_sink),
        on_svg_switch_to_source: Some(on_svg_switch_to_source),
        on_open_failure_retry: Some(on_open_failure_retry),
    }
}
