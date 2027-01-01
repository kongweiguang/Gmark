// @author kongweiguang

//! Integration tests for workspace file rename/move/delete syncing the entire `PaneTree`, plus safety-boundary and isolated recycle-bin behavior.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use gmark_application::{
    BoundedFileProbePort, DocumentEncoding, DocumentPluginDescriptor, DocumentPluginRegistry,
    DocumentProbePort, DocumentService, OpenEntryPoint, OpenRouteOutcome, OpenedMarkdown,
    OpenedMarkdownRoute, ResidentMarkdownSource,
};
use gmark_document_core::{
    DocumentCapabilities, FormatId, FormatRegistry, LoadingPolicy, OpenPolicyResolver, TextEncoding,
};
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentOpenRequest, DocumentPluginFactory, OutlineContribution,
    PaneItemHandle, PaneItemId, PaneSplitDirection, PluginFactoryRegistry, PreparedSave, SaveMode,
    StatusBarContribution, Workbench,
    workspace::{
        DirectoryTrashPort, UnconfiguredTrashPort, WorkspaceContextMenuItem, WorkspaceCreateKind,
        WorkspaceOpenRouter, WorkspacePathOpen, WorkspaceSidebarView, normalize_workspace_path,
        parse_path_deleted_command, parse_path_renamed_command, paths_match, plan_workspace_create,
        plan_workspace_delete, plan_workspace_move, plan_workspace_rename,
    },
};
use gpui::{App, AppContext as _, Pixels, Point, SharedString, TestAppContext, Window};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

#[derive(Clone)]
struct SyncAwarePaneItem {
    inner: MockPaneItem,
}

impl PaneItemHandle for SyncAwarePaneItem {
    fn item_id(&self) -> PaneItemId {
        self.inner.item_id()
    }
    fn format_id(&self) -> FormatId {
        self.inner.format_id()
    }
    fn file_path(&self, cx: &App) -> Option<PathBuf> {
        self.inner.file_path(cx)
    }
    fn shared_document_id(&self, cx: &App) -> Option<gmark_document_runtime::DocumentId> {
        self.inner.shared_document_id(cx)
    }
    fn title(&self, cx: &App) -> SharedString {
        self.inner.title(cx)
    }
    fn is_dirty(&self, cx: &App) -> bool {
        self.inner.is_dirty(cx)
    }
    fn capabilities(&self, cx: &App) -> DocumentCapabilities {
        self.inner.capabilities(cx)
    }
    fn dispatch_command(
        &self,
        cmd: DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        if let Some((_, to)) = parse_path_renamed_command(&cmd) {
            if let Ok(mut doc) = self.inner.doc.lock() {
                doc.file_path = Some(to);
            }
            return CommandDispatchResult::Handled;
        }
        if parse_path_deleted_command(&cmd).is_some() {
            return CommandDispatchResult::Handled;
        }
        self.inner.dispatch_command(cmd, window, cx)
    }
    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.inner.can_detach(cx)
    }
    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        self.inner.detach_state(cx)
    }
    fn fork_view(&self, window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        self.inner.fork_view(window, cx)
    }
    fn prepare_save(&self, m: SaveMode, w: &mut Window, cx: &mut App) -> Result<PreparedSave> {
        self.inner.prepare_save(m, w, cx)
    }
    fn discard_unsaved(&self, e: usize, cx: &mut App) -> Result<DiscardOutcome> {
        self.inner.discard_unsaved(e, cx)
    }
    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.inner.checkpoint_discarded_recovery(cx)
    }
    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.inner.reload_from_disk(cx)
    }
    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        self.inner.status_bar_contribution(cx)
    }
    fn outline_contribution(&self, cx: &App) -> OutlineContribution {
        self.inner.outline_contribution(cx)
    }
    fn accessibility_snapshot(
        &self,
        cx: &App,
    ) -> gmark_ui::accessibility::PaneAccessibilitySnapshot {
        self.inner.accessibility_snapshot(cx)
    }
    fn dispatch_accessibility_action(
        &self,
        a: gmark_ui::accessibility::PaneAccessibilityAction,
        w: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.inner.dispatch_accessibility_action(a, w, cx)
    }
    fn serialize_view_state(&self, cx: &App) -> gmark_config::WorkspaceSessionPaneViewState {
        self.inner.serialize_view_state(cx)
    }
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.inner.focus_handle(cx)
    }
    fn view(&self) -> gpui::AnyView {
        self.inner.view()
    }
}

struct SyncFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    created: Arc<Mutex<Vec<SyncAwarePaneItem>>>,
}

impl DocumentPluginFactory for SyncFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }
    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }
    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _window: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let path = open.path.clone().map(|p| normalize_workspace_path(&p));
        let title = path
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "doc".to_owned());
        let doc = MockDocData::new(&title, "", path, false);
        let item = SyncAwarePaneItem {
            inner: MockPaneItem::create(
                open.format_id,
                self.descriptor.capabilities,
                doc,
                "live",
                open.item_id,
                cx,
            ),
        };
        if let Ok(mut list) = self.created.lock() {
            list.push(item.clone());
        }
        Ok(AnyPaneItem::new(item))
    }
}

struct MdRouter {
    service: DocumentService,
}

impl WorkspaceOpenRouter for MdRouter {
    fn prepare_open_for(
        &self,
        _entry_point: OpenEntryPoint,
        path: &Path,
        policy: LoadingPolicy,
    ) -> OpenRouteOutcome {
        let formats = FormatRegistry::builtin_default();
        let descriptor = formats
            .resolve_by_path(path)
            .or_else(|| formats.get(FormatId::MARKDOWN))
            .cloned()
            .expect("descriptor");
        let probe = self
            .service
            .probe_file(path, policy, |p, l| {
                BoundedFileProbePort.probe_with_policy(p, l)
            })
            .expect("probe");
        let plan = OpenPolicyResolver.resolve_for_format(policy, &probe.profile(), &descriptor);
        let open = self
            .service
            .open_resident_file(path, policy, |p, _| -> Result<_> {
                Ok(ResidentMarkdownSource::from_opened(
                    p,
                    OpenedMarkdown {
                        text: fs::read_to_string(p)?,
                        encoding: DocumentEncoding::Utf8,
                        text_encoding: TextEncoding::Utf8 { bom: false },
                        file_identity: None,
                        loading_limits: plan.limits,
                    },
                ))
            })
            .expect("open");
        OpenRouteOutcome::Markdown(OpenedMarkdownRoute {
            open,
            format_id: descriptor.id,
            plan,
            capabilities: descriptor.default_capabilities,
        })
    }
}

#[gpui::test]
fn rename_delete_notify_full_pane_tree_and_block_dirty_deletion(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let trash_dir = TempDir::new().expect("isolated trash");
    let docs_dir = temp.path().join("docs");
    fs::create_dir_all(&docs_dir).expect("create docs");
    let alpha = docs_dir.join("alpha.md");
    let beta = docs_dir.join("beta.md");
    let other = temp.path().join("other.md");
    fs::write(&alpha, "# Alpha").expect("alpha");
    fs::write(&beta, "# Beta").expect("beta");
    fs::write(&other, "# Other").expect("other");

    let created = Arc::new(Mutex::new(Vec::new()));
    let mut registry = PluginFactoryRegistry::new();
    for desc in DocumentPluginRegistry::builtin_default().all() {
        let format_ids = desc.formats.iter().map(|f| f.id.clone()).collect();
        registry
            .register(Arc::new(SyncFactory {
                descriptor: desc.clone(),
                format_ids,
                created: Arc::clone(&created),
            }))
            .expect("register");
    }
    let router: Arc<dyn WorkspaceOpenRouter> = Arc::new(MdRouter {
        service: DocumentService::new(),
    });
    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::new(registry), cx));

    let (pane_left, pane_right, sidebar) = visual_cx.update(|window, cx| {
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let sink = Workbench::workspace_action_sink(
            workbench.downgrade(),
            Arc::clone(&router),
            LoadingPolicy::default(),
        );
        sidebar.update(cx, |view, cx| {
            view.set_action_sink(sink);
            view.set_workbench(workbench.downgrade(), cx);
            view.set_trash_port(Arc::new(DirectoryTrashPort::new(
                trash_dir.path().to_path_buf(),
            )));
            view.scan_root_sync(temp.path().to_path_buf(), cx)
                .expect("scan");
        });
        let (left, right) = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            for p in [&beta, &alpha] {
                wb.open_path_via_router(
                    WorkspacePathOpen::new(
                        p.clone(),
                        Some(left),
                        OpenEntryPoint::WorkspaceTree,
                        LoadingPolicy::default(),
                    ),
                    router.as_ref(),
                    window,
                    cx,
                )
                .expect("open left");
            }
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            wb.open_path_via_router(
                WorkspacePathOpen::new(
                    other.clone(),
                    Some(right),
                    OpenEntryPoint::WorkspaceTree,
                    LoadingPolicy::default(),
                ),
                router.as_ref(),
                window,
                cx,
            )
            .expect("open right");
            (left, right)
        });
        (left, right, sidebar)
    });

    // Renaming directory docs -> notes: all tabs in the unfocused left pane (including inactive beta.md) synchronously receive the new path.
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_node_context_menu(docs_dir.clone(), true, Point::<Pixels>::default(), cx);
            view.trigger_context_menu_item(WorkspaceContextMenuItem::Rename, window, cx);
            let dialog = view.operation_dialog().expect("rename dialog");
            dialog.input.update(cx, |i, cx| i.set_text("notes", cx));
            view.submit_operation_dialog(window, cx);
        });
    });
    visual_cx.run_until_parked();

    let renamed_alpha = temp.path().join("notes").join("alpha.md");
    let renamed_beta = temp.path().join("notes").join("beta.md");
    visual_cx.update(|_window, cx| {
        workbench.read_with(cx, |wb, cx| {
            let left_paths: Vec<PathBuf> = wb
                .pane_tree()
                .pane(pane_left)
                .expect("left")
                .tabs()
                .iter()
                .filter_map(|e| e.item.file_path(cx))
                .collect();
            assert!(left_paths.iter().any(|p| paths_match(p, &renamed_alpha)));
            assert!(left_paths.iter().any(|p| paths_match(p, &renamed_beta)));
            let right_paths: Vec<PathBuf> = wb
                .pane_tree()
                .pane(pane_right)
                .expect("right")
                .tabs()
                .iter()
                .filter_map(|e| e.item.file_path(cx))
                .collect();
            assert!(right_paths.iter().any(|p| paths_match(p, &other)));
        });
    });

    // Deleting notes/beta.md via the isolated recycle bin: the clean tab in the unfocused pane closes along with it.
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_delete_dialog(renamed_beta.clone(), window, cx)
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| view.confirm_delete_operation(window, cx));
    });
    visual_cx.run_until_parked();

    assert!(!renamed_beta.exists());
    assert_eq!(fs::read_dir(trash_dir.path()).expect("trash").count(), 1);
    visual_cx.update(|_window, cx| {
        workbench.read_with(cx, |wb, cx| {
            assert_eq!(wb.pane_tree().all_tabs().len(), 2);
            assert!(
                !wb.pane_tree()
                    .all_tabs()
                    .into_iter()
                    .filter_map(|(_, e)| e.item.file_path(cx))
                    .any(|p| paths_match(&p, &renamed_beta))
            );
        });
    });

    // Whenever any pane holds a dirty document, delete planning must intercept it and preserve the original file.
    {
        let list = created.lock().expect("created");
        let alpha_item = list
            .iter()
            .find(|item| {
                item.inner
                    .doc
                    .lock()
                    .ok()
                    .and_then(|d| d.file_path.clone())
                    .is_some_and(|p| paths_match(&p, &renamed_alpha))
            })
            .expect("alpha item");
        alpha_item.inner.doc.lock().expect("lock").dirty = true;
    }
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_delete_dialog(renamed_alpha.clone(), window, cx)
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        sidebar.read_with(cx, |view, _| {
            let dialog = view.operation_dialog().expect("dirty dialog");
            assert!(dialog.pending_delete.is_none());
            assert!(dialog.error.is_some());
        });
    });
    assert!(renamed_alpha.exists());
}

#[test]
fn file_ops_enforce_root_boundary_and_unconfigured_trash_safety() {
    let workspace = TempDir::new().expect("workspace");
    let outside = TempDir::new().expect("outside");
    let inside = workspace.path().join("a.md");
    fs::write(&inside, "hi").expect("write");

    assert!(
        plan_workspace_create(
            workspace.path(),
            workspace.path(),
            "../escape.md",
            WorkspaceCreateKind::File
        )
        .is_err()
    );
    assert!(plan_workspace_rename(workspace.path(), &inside, "sub/b.md").is_err());
    assert!(plan_workspace_move(workspace.path(), &inside, &outside.path().join("x.md")).is_err());
    assert!(plan_workspace_delete(workspace.path(), workspace.path()).is_err());

    let delete_plan = plan_workspace_delete(workspace.path(), &inside).expect("plan delete");
    assert!(delete_plan.execute(&UnconfiguredTrashPort).is_err());
    assert!(inside.exists());
}
