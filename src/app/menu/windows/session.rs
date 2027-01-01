// @author kongweiguang

//! Workspace-session v10 restoration into `Entity<Workbench>` via `OpenRouter`.

use super::open::{
    default_loading_policy, open_editor_window, retire_placeholder_if_suppressed,
    retire_untouched_placeholder_window, window_options_for, window_title,
};
use super::open_flow::{plugin_disabled_request_for_path, request_from_open_route_ref};
use super::*;

use std::collections::BTreeMap;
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
use uuid::Uuid;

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
    /// Exact open requests precomputed by background `OpenRouter` (indexed by `tab.id`),
    /// for direct consumption on the main thread, preventing extension-based re-inference and bypassing plugin-disabled policy.
    requests: BTreeMap<Uuid, DocumentOpenRequest>,
    /// Background-warmed `OpenRouteOutcome` (including shared leases) held for all files,
    /// until the main thread finishes rebuilding all panes via `restore_pane_tree_session` before releasing them all together.
    leases: Vec<OpenRouteOutcome>,
}

fn prepare_workspace_session(
    router: Arc<OpenRouter>,
    recovery_dir: Option<PathBuf>,
    session: WorkspaceSession,
    loading: LoadingPolicy,
    cancellation: SessionCancellation,
) -> anyhow::Result<PreparedWorkspaceSession> {
    cancellation.check()?;
    let mut tabs = Vec::new();
    collect_workspace_session_tabs(&session.root, &session.panes, &mut tabs);

    // Read recovery journal metadata in the background only when the session actually contains recovery tabs, avoiding redundant disk IO for ordinary sessions.
    let has_recovery = tabs
        .iter()
        .any(|tab| matches!(tab.document, WorkspaceSessionDocumentRef::Recovery(_)));
    let recovery_meta = if has_recovery {
        load_recovery_format_metadata(recovery_dir.as_deref(), router.formats())
    } else {
        BTreeMap::new()
    };

    let mut requests = BTreeMap::new();
    let mut leases = Vec::with_capacity(tabs.len());
    for tab in &tabs {
        cancellation.check()?;
        match &tab.document {
            WorkspaceSessionDocumentRef::File(path) => {
                let outcome =
                    router.prepare_open_for(OpenEntryPoint::SessionRestore, path, loading);
                let request = request_from_open_route_ref(
                    &outcome,
                    OpenEntryPoint::SessionRestore,
                    Some(tab.state.clone()),
                    Some(PaneItemId::from_uuid(tab.id)),
                );
                requests.insert(tab.id, request);
                leases.push(outcome);
            }
            WorkspaceSessionDocumentRef::Recovery(recovery_id) => {
                let request = build_recovery_session_request(
                    tab,
                    *recovery_id,
                    recovery_meta.get(recovery_id),
                    &router,
                );
                requests.insert(tab.id, request);
            }
        }
    }
    Ok(PreparedWorkspaceSession {
        session,
        requests,
        leases,
    })
}

/// Start background session preparation and return immediately, letting the caller first show a drawable first frame.
pub(crate) fn open_workspace_session_window(cx: &mut App, session: WorkspaceSession) -> bool {
    open_workspace_session_window_with_suppression(cx, session, None)
}

/// Starts session restoration with an optional external-open suppression generation.
fn open_workspace_session_window_with_suppression(
    cx: &mut App,
    session: WorkspaceSession,
    suppress_if: Option<Arc<AtomicBool>>,
) -> bool {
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
    let composition = DesktopComposition::ensure(cx);
    let router = composition.open_router();
    let recovery_dir = composition.recovery_dir();
    let loading = default_loading_policy();
    let cancellation = SessionCancellation::default();
    cx.spawn(async move |cx| {
        let worker_cancellation = cancellation.clone();
        let prepared = match select(
            cx.background_spawn(async move {
                prepare_workspace_session(
                    router,
                    recovery_dir,
                    session,
                    loading,
                    worker_cancellation,
                )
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
        cx.update(move |cx| {
            if retire_placeholder_if_suppressed(cx, first_frame, &suppress_if) {
                return;
            }
            match prepared {
                Ok(prepared) => {
                    if install_prepared_workspace_session(cx, prepared, loading) {
                        let _ = retire_untouched_placeholder_window(cx, Some(first_frame));
                    }
                }
                Err(error) => eprintln!("failed to prepare workspace session: {error:#}"),
            }
        });
    })
    .detach();
    true
}

impl DesktopComposition {
    /// Startup-facing session restoration with shared external-open suppression.
    pub(crate) fn open_workspace_session_window_with_suppression(
        cx: &mut App,
        session: WorkspaceSession,
        suppress_if: Option<Arc<AtomicBool>>,
    ) -> bool {
        open_workspace_session_window_with_suppression(cx, session, suppress_if)
    }
}

fn load_recovery_format_metadata(
    recovery_dir: Option<&Path>,
    formats: &gmark_document_core::FormatRegistry,
) -> BTreeMap<Uuid, (FormatId, Option<PathBuf>)> {
    let mut map = BTreeMap::new();
    let Some(dir) = recovery_dir else {
        return map;
    };
    let Ok(records) = crate::recovery::load_recovery_documents(dir) else {
        return map;
    };
    for rec in records {
        let Ok(id) = Uuid::parse_str(&rec.document_id) else {
            continue;
        };
        let format_id = rec
            .format_id
            .as_deref()
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .map(|raw| FormatId::from(raw.to_owned()))
            .or_else(|| {
                rec.file_path
                    .as_deref()
                    .and_then(|path| formats.resolve_by_path(path))
                    .map(|desc| desc.id.clone())
            })
            .unwrap_or(FormatId::PLAIN_TEXT);
        map.insert(id, (format_id, rec.file_path));
    }
    map
}

fn infer_recovery_format_from_tab_state(tab: &WorkspaceSessionTab) -> FormatId {
    let layout = tab.state.table_layout.as_ref();
    if layout.and_then(|v| v.get("kind")).and_then(|v| v.as_str()) == Some("open_failure") {
        return FormatId::OPEN_FAILURE;
    }
    if let Some(plugin) = layout
        .and_then(|v| v.get("plugin"))
        .and_then(|v| v.as_str())
    {
        match plugin {
            gmark_plugin_typst::TYPST_PLUGIN_ID => return FormatId::TYPST,
            gmark_plugin_media::MEDIA_PLUGIN_ID => return FormatId::SVG,
            "gmark.markdown" => return FormatId::MARKDOWN,
            _ => {}
        }
    }
    if tab.state.markdown_fold.is_some() || !tab.state.markdown_folds.is_empty() {
        return FormatId::MARKDOWN;
    }
    // When both metadata and view state cannot prove the original format, safely fall back to plain text rather than forcing Markdown parsing.
    FormatId::PLAIN_TEXT
}

fn build_recovery_session_request(
    tab: &WorkspaceSessionTab,
    recovery_id: Uuid,
    metadata: Option<&(FormatId, Option<PathBuf>)>,
    router: &OpenRouter,
) -> DocumentOpenRequest {
    let raw_format = metadata
        .map(|(fmt, _)| fmt.clone())
        .unwrap_or_else(|| infer_recovery_format_from_tab_state(tab));
    let recovery_path = metadata.and_then(|(_, path)| path.clone());
    let Some(effective_format) = router.effective_format_for_plugin_format(&raw_format) else {
        let plugin_id = plugin_id_hint_for_format(&raw_format);
        return plugin_disabled_request_for_path(
            recovery_path,
            Some(recovery_id),
            plugin_id,
            &raw_format,
            OpenEntryPoint::SessionRestore,
            Some(PaneItemId::from_uuid(tab.id)),
        );
    };
    DocumentOpenRequest {
        format_id: effective_format,
        path: recovery_path,
        recovery_id: Some(recovery_id),
        initial_view: None,
        view_state: Some(tab.state.clone()),
        entry_point: OpenEntryPoint::SessionRestore,
        item_id: Some(PaneItemId::from_uuid(tab.id)),
    }
}

fn plugin_id_hint_for_format(format_id: &FormatId) -> &'static str {
    match format_id.as_str() {
        "svg" | "image" => gmark_plugin_media::MEDIA_PLUGIN_ID,
        "typst" => gmark_plugin_typst::TYPST_PLUGIN_ID,
        "pdf" => "gmark.pdf",
        "json" | "json_lines" | "jsonl" | "csv" | "tsv" => "gmark.structured",
        _ => "gmark.source",
    }
}

fn fallback_session_request(tab: &WorkspaceSessionTab, router: &OpenRouter) -> DocumentOpenRequest {
    match &tab.document {
        WorkspaceSessionDocumentRef::File(path) => {
            let raw = router
                .formats()
                .resolve_by_path(path)
                .map(|desc| desc.id.clone())
                .unwrap_or(FormatId::PLAIN_TEXT);
            let Some(effective) = router.effective_format_for_plugin_format(&raw) else {
                return plugin_disabled_request_for_path(
                    Some(path.clone()),
                    None,
                    plugin_id_hint_for_format(&raw),
                    &raw,
                    OpenEntryPoint::SessionRestore,
                    Some(PaneItemId::from_uuid(tab.id)),
                );
            };
            DocumentOpenRequest {
                format_id: effective,
                path: Some(path.clone()),
                recovery_id: None,
                initial_view: None,
                view_state: Some(tab.state.clone()),
                entry_point: OpenEntryPoint::SessionRestore,
                item_id: Some(PaneItemId::from_uuid(tab.id)),
            }
        }
        WorkspaceSessionDocumentRef::Recovery(id) => {
            build_recovery_session_request(tab, *id, None, router)
        }
    }
}

fn install_prepared_workspace_session(
    cx: &mut App,
    prepared: PreparedWorkspaceSession,
    loading: LoadingPolicy,
) -> bool {
    let PreparedWorkspaceSession {
        session,
        mut requests,
        leases,
    } = prepared;
    let composition = DesktopComposition::ensure(cx);
    let router = composition.open_router();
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
                |tab| {
                    let request = requests
                        .remove(&tab.id)
                        .unwrap_or_else(|| fallback_session_request(tab, &router));
                    super::open_flow::enforce_live_plugin_policy(request, router.as_ref())
                },
                window,
                cx,
            )
            .unwrap_or_else(|error| {
                eprintln!("failed to restore canonical workspace panes: {error:#}");
                Workbench::with_factories(factories, cx)
            });
            // Keep background-warmed shared leases alive until the entire PaneTree finishes mounting.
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
    // The document sidebar width must be written only after the production `DesktopChromeSlot` is installed, avoiding loss on a `NoopChromeSlot`.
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
    panes: &BTreeMap<gmark_config::WorkspaceSessionPaneId, gmark_config::WorkspaceSessionPane>,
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
