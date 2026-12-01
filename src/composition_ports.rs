// @author kongweiguang

//! 桌面组合根使用的原生端口适配器、Chrome 插槽组装与更新浮层桥接。

use std::path::Path;
use std::rc::Rc;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::Result;
use gmark_application::{DocumentEncoding, DocumentProbePort, DocumentReaderPort, OpenedMarkdown};
use gmark_document_core::{LoadingLimits, LoadingPolicy};
use gmark_infrastructure::document_io::LocalDocumentIo;
use gmark_paged_document::OpenProbe;
use gmark_workbench::chrome::{
    MenuBarView, ShellChromeAction, StandardChromeSlot, TitleBarCallbacks, TitleBarConfig,
    UpdatePanelAction, UpdatePanelState, UpdatePanelView, WorkbenchChromeSlot,
};
use gmark_workbench::workspace::{WorkspaceSidebarView, WorkspaceTrashPort};
use gmark_workbench::{
    ChromeSnapshot, CommandPaletteOverlay, QuickOpenOverlay, TransientOverlayState, Workbench,
};
use gpui::{
    AnyElement, App, AppContext as _, ClipboardItem, Entity, IntoElement as _, ParentElement as _,
    SharedString, Styled as _, WeakEntity, Window, div,
};

use crate::net::update_v2::{CheckOrigin, SystemTrust};
use crate::updater::{UpdateCoordinator, UpdateState};

/// 接入原生 `trash` crate 的工作区回收站端口；由侧栏后台任务调用以保持窗口响应。
pub(super) struct SystemTrashPort;

impl WorkspaceTrashPort for SystemTrashPort {
    fn move_to_trash(&self, path: &Path) -> Result<()> {
        trash::delete(path).map_err(|error| {
            anyhow::anyhow!("failed to move '{}' to trash: {error}", path.display())
        })
    }
}

/// 将根包带性能埋点的探测函数适配为 `OpenRouter` 的 `DocumentProbePort`。
pub(super) struct CompositionProbePort;

impl DocumentProbePort for CompositionProbePort {
    fn probe_with_policy(&self, path: &Path, policy: LoadingPolicy) -> Result<OpenProbe> {
        crate::document_io::probe_document_with_policy(path, policy)
    }
}

/// 将 `gmark_infrastructure::document_io::LocalDocumentIo` 适配为 `DocumentReaderPort`。
pub(super) struct CompositionReaderPort;

impl DocumentReaderPort for CompositionReaderPort {
    fn read_resident_from_probe(
        &self,
        path: &Path,
        probe: &OpenProbe,
        limits: LoadingLimits,
    ) -> Result<OpenedMarkdown> {
        let opened = LocalDocumentIo.read_resident_from_probe(path, probe, limits)?;
        Ok(OpenedMarkdown {
            text: opened.text,
            encoding: match opened.encoding {
                gmark_infrastructure::document_io::DocumentEncoding::Utf8 => DocumentEncoding::Utf8,
                gmark_infrastructure::document_io::DocumentEncoding::Legacy(label) => {
                    DocumentEncoding::Legacy(label)
                }
            },
            text_encoding: opened.text_encoding,
            file_identity: opened.file_identity,
            loading_limits: opened.loading_limits,
        })
    }

    fn check_file_readable(&self, path: &Path) -> Result<()> {
        LocalDocumentIo.check_file_readable(path)
    }
}

/// 包装 `StandardChromeSlot`、动态文档侧栏开关与绑定到 `UpdateCoordinator` 的更新浮层。
pub(super) struct DesktopChromeSlot {
    pub(super) inner: StandardChromeSlot,
    pub(super) document_sidebar_open: Arc<AtomicBool>,
    pub(super) update_panel: Entity<UpdatePanelView>,
}

impl WorkbenchChromeSlot for DesktopChromeSlot {
    fn render_titlebar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        self.inner.render_titlebar(snapshot, window, cx)
    }

    fn render_status_bar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let status_bar = self.inner.render_status_bar(snapshot, window, cx)?;
        if !self.update_panel.read(cx).state().is_visible() {
            return Some(status_bar);
        }
        Some(
            div()
                .relative()
                .w_full()
                .child(status_bar)
                .child(self.update_panel.clone())
                .into_any_element(),
        )
    }

    fn render_document_sidebar(
        &self,
        snapshot: &ChromeSnapshot,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if !self.document_sidebar_open.load(Ordering::Acquire) {
            return None;
        }
        self.inner.render_document_sidebar(snapshot, window, cx)
    }

    fn document_sidebar_width(&self) -> Option<f32> {
        self.inner.document_sidebar_width()
    }

    fn document_sidebar_open(&self) -> Option<bool> {
        Some(self.document_sidebar_open.load(Ordering::Acquire))
    }
}

/// 构造嵌入标题栏的自绘菜单栏视图并绑定外壳动作。
pub(super) fn build_menu_bar(
    weak_wb: WeakEntity<Workbench>,
    weak_sidebar: WeakEntity<WorkspaceSidebarView>,
    doc_sidebar_open: Arc<AtomicBool>,
    cx: &mut App,
) -> Entity<MenuBarView> {
    cx.new(|cx| {
        let mut bar = MenuBarView::new(weak_wb.clone(), cx);
        let wb_for_shell = weak_wb;
        bar.set_on_shell_action(Arc::new(move |action, _window, cx| match action {
            ShellChromeAction::ToggleWorkspaceSidebar => {
                let _ = weak_sidebar.update(cx, |view, cx| {
                    view.set_open(!view.is_open(), cx);
                });
                let _ = wb_for_shell.update(cx, |_, cx| cx.notify());
            }
            ShellChromeAction::ToggleDocumentSidebar => {
                let prev = doc_sidebar_open.load(Ordering::Acquire);
                doc_sidebar_open.store(!prev, Ordering::Release);
                let _ = wb_for_shell.update(cx, |_, cx| cx.notify());
            }
            ShellChromeAction::OpenQuickOpen => {
                let _ = wb_for_shell.update(cx, |wb, cx| {
                    let _ = wb.open_transient(
                        TransientOverlayState::QuickOpen(QuickOpenOverlay {
                            query: SharedString::default(),
                            selected_index: 0,
                            candidates: Vec::new(),
                        }),
                        cx,
                    );
                });
            }
            ShellChromeAction::CheckUpdates => {
                if cx.try_global::<UpdateCoordinator>().is_some() {
                    UpdateCoordinator::check(CheckOrigin::Manual, cx);
                }
            }
            ShellChromeAction::SplitRight
            | ShellChromeAction::SplitDown
            | ShellChromeAction::BalancePanes
            | ShellChromeAction::Custom(_) => {}
        }));
        bar
    })
}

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

/// 构造装配完标题栏回调、状态栏与更新浮层的桌面 Chrome 插槽。
pub(super) fn build_chrome_slot(
    weak_wb: WeakEntity<Workbench>,
    menu_bar: Entity<MenuBarView>,
    doc_sidebar_open: Arc<AtomicBool>,
    update_panel: Entity<UpdatePanelView>,
) -> DesktopChromeSlot {
    let mut standard = StandardChromeSlot::for_workbench(weak_wb.clone())
        .with_menu_bar(menu_bar)
        .with_document_sidebar(true, 240.0);
    standard.titlebar_config = TitleBarConfig {
        enabled: true,
        app_name: "Gmark".into(),
        show_window_controls: cfg!(not(target_os = "macos")),
        update_available_badge: false,
    };
    let quick_open_wb = weak_wb.clone();
    let palette_wb = weak_wb.clone();
    let sidebar_wb = weak_wb.clone();
    let sidebar_flag = Arc::clone(&doc_sidebar_open);
    let close_wb = weak_wb;
    standard.titlebar_callbacks = TitleBarCallbacks {
        on_open_quick_open: Some(Rc::new(move |_window, cx| {
            let _ = quick_open_wb.update(cx, |wb, cx| {
                let _ = wb.open_transient(
                    TransientOverlayState::QuickOpen(QuickOpenOverlay {
                        query: SharedString::default(),
                        selected_index: 0,
                        candidates: Vec::new(),
                    }),
                    cx,
                );
            });
        })),
        on_open_command_palette: Some(Rc::new(move |_window, cx| {
            let _ = palette_wb.update(cx, |wb, cx| {
                let _ = wb.open_transient(
                    TransientOverlayState::CommandPalette(CommandPaletteOverlay {
                        query: SharedString::default(),
                        selected_index: 0,
                        commands: Vec::new(),
                    }),
                    cx,
                );
            });
        })),
        on_toggle_document_sidebar: Some(Rc::new(move |_window, cx| {
            let prev = sidebar_flag.load(Ordering::Acquire);
            sidebar_flag.store(!prev, Ordering::Release);
            let _ = sidebar_wb.update(cx, |_, cx| cx.notify());
        })),
        on_check_updates: Some(Rc::new(move |_window, cx| {
            if cx.try_global::<UpdateCoordinator>().is_some() {
                UpdateCoordinator::check(CheckOrigin::Manual, cx);
            }
        })),
        on_minimize_window: Some(Rc::new(|window, _cx| window.minimize_window())),
        on_toggle_maximize_window: Some(Rc::new(|window, _cx| window.zoom_window())),
        on_close_window: Some(Rc::new(move |window, cx| {
            if let Some(wb) = close_wb.upgrade() {
                let _ = wb.update(cx, |wb, cx| wb.request_close_window(window, cx));
            }
        })),
    };
    DesktopChromeSlot {
        inner: standard,
        document_sidebar_open: doc_sidebar_open,
        update_panel,
    }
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
