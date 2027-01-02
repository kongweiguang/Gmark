// @author kongweiguang

//! The update overlay of the desktop combination root (`UpdatePanelView`) is connected to the global `UpdateCoordinator` for bidirectional status/action communication.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock, RwLock};

use gmark_config::{OPEN_FAILURE_PLUGIN_ID, WorkspaceSessionPaneViewState};
use gmark_document::{DocumentViewId, FormatId, LoadingPolicy};
use gmark_plugin_media::{
    MediaViewState, OpenFailureKind, OpenFailureRetryCallback, SvgLeaseAcquireCallback,
};
use gmark_session::{OpenEntryPoint, OpenRouteOutcome, OpenRouter, UnsupportedReason};
use gmark_workbench::chrome::{
    TitleBarCallbacks, UpdatePanelAction, UpdatePanelState, UpdatePanelView,
};
use gmark_workbench::workspace::{WorkspaceSidebarTab, WorkspaceSidebarView};
use gmark_workbench::{
    DocumentOpenRequest, ExternalFolderDropHandler, GlobalLoadingPolicy, PaneItemId, Workbench,
};
use gpui::{App, AppContext as _, ClipboardItem, Entity, Focusable as _, WeakEntity, Window};

use crate::i18n::I18nManager;
use crate::updater::{UpdateCoordinator, UpdateState};
use gmark_updater::transport::SystemTrust;

static LIVE_LOADING_POLICY: OnceLock<RwLock<Option<LoadingPolicy>>> = OnceLock::new();

/// Refresh the hierarchical loading mechanism for the latest large files that are shared within the process. This ensures that changes take effect immediately in all open windows.
pub(super) fn update_live_loading_policy(policy: LoadingPolicy) {
    let lock = LIVE_LOADING_POLICY.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = Some(policy);
    }
}

/// Read the latest `LoadingPolicy` value in the current running state (give priority to GPUI `GlobalLoadingPolicy`, then prefer the cache value, and finally use the default strategy).
pub(super) fn current_live_loading_policy(cx: &App) -> LoadingPolicy {
    if let Some(policy) = GlobalLoadingPolicy::try_current(cx) {
        return policy;
    }
    cached_live_loading_policy_or_default()
}

/// Read the latest cached `LoadingPolicy` in the callback without the GPUI `App` context.
pub(super) fn cached_live_loading_policy_or_default() -> LoadingPolicy {
    LIVE_LOADING_POLICY
        .get()
        .and_then(|lock| lock.read().ok().and_then(|guard| *guard))
        .unwrap_or_else(crate::app_menu::default_loading_policy)
}

/// Construct an external folder drag-and-drop callback: The first directory is directly mounted to the current window's workspace and the file tree on the left side is expanded. Other directories will be opened in a new window.
pub(super) fn build_external_folder_drop_handler(
    workbench: WeakEntity<Workbench>,
    workspace_sidebar: WeakEntity<WorkspaceSidebarView>,
) -> ExternalFolderDropHandler {
    Arc::new(
        move |dirs: Vec<PathBuf>, window: &mut Window, cx: &mut App| {
            let wb = workbench.clone();
            let sidebar = workspace_sidebar.clone();
            window.defer(cx, move |window, cx| {
                let mut iter = dirs.into_iter().filter(|dir| dir.is_dir());
                if let Some(primary) = iter.next() {
                    if let Some(view) = sidebar.upgrade() {
                        let focus_handle = view.update(cx, |v, cx| {
                            v.set_root(primary.clone(), cx);
                            v.set_open(true, cx);
                            v.set_active_tab(WorkspaceSidebarTab::Files, cx);
                            v.focus_handle(cx)
                        });
                        window.set_window_title(&crate::app_menu::folder_window_title(&primary));
                        window.focus(&focus_handle, cx);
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

/// Construct a window-level `UpdatePanelView` component, and assign its actions to the global `UpdateCoordinator`.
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

/// Synchronize the global `UpdateCoordinator` state with the window-level `UpdatePanelView` state.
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

/// Constructed `OpenFailureView` retry callback: Reroute according to the latest `OpenPolicySnapshot`, and replace the original tag where `item_id` was located.
///
/// `OpenFailureView::trigger_retry` is responsible for scheduling `window.defer`. In case of
/// failure, `Result<()>` will be returned directly, so that the reason for the failure can be
/// clearly displayed in the inline error message area. Additionally, when the target tag is
/// disabled, the process will terminate quietly, without requiring the creation of a new tag.
pub(super) fn build_open_failure_retry_hook(
    workbench: WeakEntity<Workbench>,
    open_router: Arc<OpenRouter>,
) -> OpenFailureRetryCallback {
    Arc::new(
        move |item_id: PaneItemId, path: PathBuf, window: &mut Window, cx: &mut App| {
            let zh = cx
                .try_global::<I18nManager>()
                .is_some_and(|m| m.current_language_id().starts_with("zh"));
            if path.as_os_str().is_empty() {
                anyhow::bail!(if zh {
                    "该标签没有可重试的文件路径。"
                } else {
                    "This tab does not have a file path to retry."
                });
            }
            let loading_policy = current_live_loading_policy(cx);
            let mut opened_path_for_recent = None;
            let update_result: anyhow::Result<()> = workbench.update(cx, |this, cx| {
                let Some((pane_id, tab_id)) = this.pane_tree().find_item(item_id) else {
                    // The target failure page has been closed. Retry attempts will be terminated quietly to avoid accidentally reopening the file again.
                    return Ok(());
                };
                let is_still_failure = this
                    .pane_tree()
                    .tab(pane_id, tab_id)
                    .is_some_and(|entry| entry.item.format_id() == FormatId::OPEN_FAILURE);
                if !is_still_failure {
                    return Ok(());
                }
                let replaced = retry_replace_item_in_place(
                    this,
                    pane_id,
                    tab_id,
                    item_id,
                    &path,
                    loading_policy,
                    open_router.as_ref(),
                    zh,
                    window,
                    cx,
                )?;
                if replaced {
                    opened_path_for_recent = Some(path.clone());
                }
                Ok(())
            })?;
            update_result?;
            if let Some(recent_path) = opened_path_for_recent {
                crate::app_menu::record_recent_file_and_refresh(&recent_path, cx);
            }
            Ok(())
        },
    )
}

fn retry_replace_item_in_place(
    workbench: &mut Workbench,
    pane_id: gmark_workbench::PaneId,
    tab_id: gmark_workbench::TabId,
    item_id: PaneItemId,
    path: &Path,
    loading_policy: LoadingPolicy,
    router: &OpenRouter,
    zh: bool,
    window: &mut Window,
    cx: &mut gpui::Context<Workbench>,
) -> anyhow::Result<bool> {
    // Ensure that `outcome` (and shared `DocumentLease`) remains active until the factory creation is complete, thereby preventing any need for repeated disk reads.
    let outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, path, loading_policy);
    if let OpenRouteOutcome::Unsupported {
        reason: UnsupportedReason::PluginDisabled { plugin_id, .. },
        ..
    } = &outcome
    {
        anyhow::bail!(if zh {
            format!("插件「{plugin_id}」仍处于禁用状态，请先在「设置 › 插件与扩展」中启用。")
        } else {
            format!(
                "Plugin '{plugin_id}' is still disabled. Enable it in Settings > Plugins & Extensions first."
            )
        });
    }
    let request = build_retry_request_from_outcome(&outcome, item_id);
    let succeeded = request.format_id != FormatId::OPEN_FAILURE;
    let new_item = workbench.factories().create_item(request, window, cx)?;
    let _previous = workbench.replace_tab_item(pane_id, tab_id, new_item, window, cx)?;
    drop(outcome);
    Ok(succeeded)
}

fn build_retry_request_from_outcome(
    outcome: &OpenRouteOutcome,
    item_id: PaneItemId,
) -> DocumentOpenRequest {
    let entry_point = OpenEntryPoint::WorkspaceTree;
    let id = Some(item_id);
    let make = |format_id, path, initial_view, view_state| DocumentOpenRequest {
        format_id,
        path: Some(path),
        recovery_id: None,
        initial_view: Some(initial_view),
        view_state,
        entry_point,
        item_id: id,
    };
    match outcome {
        OpenRouteOutcome::Markdown(r) => make(
            r.format_id.clone(),
            r.open.file_path.clone(),
            r.plan.initial_view.clone(),
            None,
        ),
        OpenRouteOutcome::StructuredOrSource(r) => make(
            r.format_id.clone(),
            r.open.file_path.clone(),
            r.plan.initial_view.clone(),
            None,
        ),
        OpenRouteOutcome::Svg(r) => make(
            r.format_id.clone(),
            r.open.file_path.clone(),
            r.plan.initial_view.clone(),
            None,
        ),
        OpenRouteOutcome::Paged(r) => make(
            FormatId::PLAIN_TEXT,
            r.open.file_path.clone(),
            DocumentViewId::new("paged-source"),
            None,
        ),
        OpenRouteOutcome::Image(r) => make(
            r.format_id.clone(),
            r.path.clone(),
            r.plan.initial_view.clone(),
            None,
        ),
        OpenRouteOutcome::Pdf(r) => make(
            r.format_id.clone(),
            r.path.clone(),
            r.plan.initial_view.clone(),
            None,
        ),
        OpenRouteOutcome::Unsupported {
            path,
            extension,
            reason,
        } => {
            let view_state = match reason {
                UnsupportedReason::PluginDisabled { plugin_id, .. } => {
                    let payload = serde_json::json!({
                        "plugin": OPEN_FAILURE_PLUGIN_ID,
                        "version": 1,
                        "kind": "open_failure",
                        "failure_kind": { "plugin_disabled": { "plugin_id": plugin_id } },
                        "failure_message": "",
                    });
                    WorkspaceSessionPaneViewState {
                        view_mode: Some("preview".to_owned()),
                        table_layout: Some(payload),
                        ..WorkspaceSessionPaneViewState::default()
                    }
                }
                other => {
                    let ext = (!extension.is_empty()).then(|| extension.clone());
                    MediaViewState::open_failure(
                        OpenFailureKind::BinaryUnsupported { extension: ext },
                        other.message(),
                    )
                    .to_session_view_state()
                }
            };
            make(
                FormatId::OPEN_FAILURE,
                path.clone(),
                DocumentViewId::open_failure(),
                Some(view_state),
            )
        }
        OpenRouteOutcome::Failed { path, message, .. } => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_ascii_lowercase);
            let state = MediaViewState::open_failure(
                OpenFailureKind::classify(message, ext),
                message.clone(),
            )
            .to_session_view_state();
            make(
                FormatId::OPEN_FAILURE,
                path.clone(),
                DocumentViewId::open_failure(),
                Some(state),
            )
        }
    }
}

/// Construct a tab collection for the desktop heading: connect to the window's three-key function, manually check for updates, and access the exclusive "Settings" tab.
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

/// Response to the top bar update icon click: Only opens/overwrites existing update panels (triggers retry only in cases where the attempt failed). Never overwrite the existing Available/Ready status with `check(Manual)`.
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

/// Construct an SVG-based shared lease mechanism to enable `MediaPluginFactory::create_item` to dynamically retrieve the latest `LoadingPolicy` data.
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

/// Create a callback for the Typst plugin, which retrieves the shared `DocumentLease` through `OpenRouter`.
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
