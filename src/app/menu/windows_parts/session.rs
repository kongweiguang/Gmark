// @author kongweiguang

//! Workspace-session v10 restoration into `Entity<Workbench>` via `OpenRouter`.

use super::open::{default_loading_policy, open_editor_window, window_options_for, window_title};
use super::*;

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use futures::future::{Either, select};
use gmark_application::{OpenEntryPoint, OpenRouteOutcome, OpenRouter};
use gmark_config::{WorkspaceSession, WorkspaceSessionDocumentRef, WorkspaceSessionTab};
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_workbench::{DocumentOpenRequest, PaneItemId};

use crate::composition::DesktopComposition;

const SESSION_RESTORE_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Clone, Default)]
struct SessionCancellation {
    cancelled: Arc<AtomicBool>,
}

impl SessionCancellation {
    fn check(&self) -> anyhow::Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(anyhow::anyhow!("workspace session restore was cancelled"))
        } else {
            Ok(())
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct PreparedWorkspaceSession {
    session: WorkspaceSession,
    /// 后台预热并持有全部文件的 `OpenRouteOutcome`（含共享租约），
    /// 直至主线程通过 `restore_pane_tree_session` 完成所有窗格重建后再统一释放。
    leases: Vec<OpenRouteOutcome>,
}

fn prepare_workspace_session(
    router: Arc<OpenRouter>,
    session: WorkspaceSession,
    loading: LoadingPolicy,
    cancellation: SessionCancellation,
) -> anyhow::Result<PreparedWorkspaceSession> {
    cancellation.check()?;
    let mut tabs = Vec::new();
    collect_workspace_session_tabs(&session.root, &session.panes, &mut tabs);
    let mut leases = Vec::with_capacity(tabs.len());
    for tab in &tabs {
        cancellation.check()?;
        if let WorkspaceSessionDocumentRef::File(path) = &tab.document {
            let outcome = router.prepare_open_for(OpenEntryPoint::SessionRestore, path, loading);
            leases.push(outcome);
        }
    }
    Ok(PreparedWorkspaceSession { session, leases })
}

/// 启动后台会话准备并立即返回，让调用方先展示可绘制首帧。
pub(crate) fn open_workspace_session_window(cx: &mut App, session: WorkspaceSession) -> bool {
    if !session.has_tabs() {
        return false;
    }
    let first_frame = match open_editor_window(cx, String::new(), None) {
        Ok(handle) => handle,
        Err(error) => {
            eprintln!("failed to open workspace session first frame: {error}");
            return false;
        }
    };
    let router = DesktopComposition::ensure(cx).open_router();
    let loading = default_loading_policy();
    let cancellation = SessionCancellation::default();
    cx.spawn(async move |cx| {
        let worker_cancellation = cancellation.clone();
        let prepared = match select(
            cx.background_spawn(async move {
                prepare_workspace_session(router, session, loading, worker_cancellation)
            }),
            cx.background_executor().timer(SESSION_RESTORE_DEADLINE),
        )
        .await
        {
            Either::Left((prepared, _timer)) => prepared,
            Either::Right((_elapsed, _preparation)) => {
                cancellation.cancel();
                Err(anyhow::anyhow!("timed out restoring workspace session"))
            }
        };
        cx.update(move |cx| match prepared {
            Ok(prepared) => {
                if install_prepared_workspace_session(cx, prepared, loading) {
                    let _ = first_frame.update(cx, |_wb, window, _cx| window.remove_window());
                }
            }
            Err(error) => eprintln!("failed to prepare workspace session: {error:#}"),
        });
    })
    .detach();
    true
}

fn format_id_for_session_tab(
    tab: &WorkspaceSessionTab,
    formats: &gmark_document_core::FormatRegistry,
) -> FormatId {
    match &tab.document {
        WorkspaceSessionDocumentRef::File(path) => formats
            .resolve_by_path(path)
            .map(|desc| desc.id.clone())
            .unwrap_or(FormatId::PLAIN_TEXT),
        WorkspaceSessionDocumentRef::Recovery(_) => FormatId::MARKDOWN,
    }
}

fn build_session_open_request(
    tab: &WorkspaceSessionTab,
    formats: &gmark_document_core::FormatRegistry,
) -> DocumentOpenRequest {
    let format_id = format_id_for_session_tab(tab, formats);
    let (path, recovery_id) = match &tab.document {
        WorkspaceSessionDocumentRef::File(path) => (Some(path.clone()), None),
        WorkspaceSessionDocumentRef::Recovery(id) => (None, Some(*id)),
    };
    DocumentOpenRequest {
        format_id,
        path,
        recovery_id,
        initial_view: None,
        view_state: Some(tab.state.clone()),
        entry_point: OpenEntryPoint::SessionRestore,
        item_id: Some(PaneItemId::from_uuid(tab.id)),
    }
}

fn install_prepared_workspace_session(
    cx: &mut App,
    prepared: PreparedWorkspaceSession,
    loading: LoadingPolicy,
) -> bool {
    let PreparedWorkspaceSession { session, leases } = prepared;
    let composition = DesktopComposition::ensure(cx);
    let formats = composition.formats().clone();
    let window_bounds = session
        .window
        .as_ref()
        .map(|window| restored_window_bounds(window, cx));
    let first_path = session.panes.values().find_map(|pane| {
        pane.tabs.first().and_then(|tab| match &tab.document {
            WorkspaceSessionDocumentRef::File(path) => Some(path.clone()),
            WorkspaceSessionDocumentRef::Recovery(_) => None,
        })
    });
    let title = window_title(first_path.as_deref());
    let options = window_options_for(cx, title, window_bounds);
    let workspace_root = session.workspace_root.clone();
    let workspace_open = session.workspace_docked_open.unwrap_or(false);
    let workspace_width = session.workspace_panel_width;
    let document_sidebar_open = session.document_sidebar_docked_open.unwrap_or(false);
    let document_sidebar_width = session.document_sidebar_width;

    let handle = composition
        .open_workbench_window_with_builder(cx, options, loading, move |factories, window, cx| {
            let restored = Workbench::restore_from_session(
                &session,
                Arc::clone(&factories),
                |tab| build_session_open_request(tab, &formats),
                window,
                cx,
            )
            .unwrap_or_else(|error| {
                eprintln!("failed to restore canonical workspace panes: {error:#}");
                Workbench::with_factories(factories, cx)
            });
            // 保持后台预热的共享租约直至整棵 PaneTree 完成挂载。
            drop(leases);
            restored
        })
        .map_err(|error| {
            eprintln!("failed to open workspace session window: {error:#}");
            error
        });

    let Ok(handle) = handle else {
        return false;
    };

    if let Some(slots) = DesktopComposition::window_slots(handle.window_id(), cx) {
        slots
            .document_sidebar_open
            .store(document_sidebar_open, Ordering::Release);
        let _ = slots.workspace_sidebar.update(cx, |sidebar, cx| {
            if let Some(root) = workspace_root {
                sidebar.set_root(root, cx);
            }
            if let Some(width) = workspace_width {
                sidebar.set_width(width, cx);
            }
            sidebar.set_open(workspace_open, cx);
        });
    }
    // 文档侧栏宽度必须等生产 `DesktopChromeSlot` 安装后再写入，避免落到 `NoopChromeSlot` 上丢失。
    let _ = handle.update(cx, |wb, window, cx| {
        if let Some(width) = document_sidebar_width {
            wb.set_document_sidebar_width(width, cx);
        }
        window.activate_window();
    });
    true
}

fn collect_workspace_session_tabs(
    node: &gmark_config::WorkspaceSessionPaneNode,
    panes: &std::collections::BTreeMap<
        gmark_config::WorkspaceSessionPaneId,
        gmark_config::WorkspaceSessionPane,
    >,
    tabs: &mut Vec<WorkspaceSessionTab>,
) {
    match node {
        gmark_config::WorkspaceSessionPaneNode::Leaf(pane_id) => {
            if let Some(pane) = panes.get(pane_id) {
                tabs.extend(pane.tabs.iter().cloned());
            }
        }
        gmark_config::WorkspaceSessionPaneNode::Split { first, second, .. } => {
            collect_workspace_session_tabs(first, panes, tabs);
            collect_workspace_session_tabs(second, panes, tabs);
        }
    }
}
