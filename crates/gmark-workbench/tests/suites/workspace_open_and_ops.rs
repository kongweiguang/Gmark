// @author kongweiguang

//! `S2-WB-Workspace` core GPUI integration tests (file open-routing BUG-03, zero-byte file creation, blank-area right-click isolation, and outline dispatch).

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::Result;
use gmark_application::{
    BoundedFileProbePort, DocumentEncoding, DocumentPluginDescriptor, DocumentPluginRegistry,
    DocumentProbePort, DocumentService, OpenEntryPoint, OpenRouteOutcome, OpenedHostRoute,
    OpenedMarkdown, OpenedMarkdownRoute, ResidentMarkdownSource,
};
use gmark_document_core::{
    DEFAULT_LOADING_LIMITS, DocumentCapabilities, FormatId, FormatRegistry, LoadingPolicy,
    OpenPolicyResolver, TextEncoding,
};
use gmark_document_runtime::DocumentLease;
use gmark_workbench::{
    AnyPaneItem, CommandDispatchResult, DetachGuard, DetachedPaneState, DiscardOutcome,
    DocumentCommand, DocumentOpenRequest, DocumentPluginFactory, OutlineContribution,
    PaneItemHandle, PaneItemId, PaneSplitDirection, PluginFactoryRegistry, PreparedSave, SaveMode,
    StatusBarContribution, Workbench,
    workspace::{
        WorkspaceContextMenuItem, WorkspaceOpenResult, WorkspaceOpenRouter, WorkspacePathOpen,
        WorkspaceSidebarSlot, WorkspaceSidebarView, normalize_workspace_path, paths_match,
    },
};
use gpui::{App, AppContext as _, SharedString, TestAppContext, Window, point, px};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

struct ServiceBackedRouter {
    formats: FormatRegistry,
    service: DocumentService,
}

impl ServiceBackedRouter {
    fn new(service: DocumentService) -> Self {
        Self {
            formats: FormatRegistry::builtin_default(),
            service,
        }
    }
}

impl WorkspaceOpenRouter for ServiceBackedRouter {
    fn prepare_open_for(
        &self,
        _entry_point: OpenEntryPoint,
        path: &Path,
        policy: LoadingPolicy,
    ) -> OpenRouteOutcome {
        let descriptor = self
            .formats
            .resolve_by_path(path)
            .or_else(|| self.formats.get(FormatId::PLAIN_TEXT))
            .cloned()
            .expect("format descriptor");
        let probe = self
            .service
            .probe_file(path, policy, |p, l| {
                BoundedFileProbePort.probe_with_policy(p, l)
            })
            .expect("probe");
        let plan = OpenPolicyResolver.resolve_for_format(policy, &probe.profile(), &descriptor);
        let mk_opened = |p: &Path, limits| -> Result<OpenedMarkdown> {
            Ok(OpenedMarkdown {
                text: fs::read_to_string(p)?,
                encoding: DocumentEncoding::Utf8,
                text_encoding: TextEncoding::Utf8 { bom: false },
                file_identity: None,
                loading_limits: limits,
            })
        };
        if descriptor.id == FormatId::MARKDOWN {
            let open = self
                .service
                .open_resident_file(path, policy, |p, _| {
                    mk_opened(p, plan.limits).map(|o| ResidentMarkdownSource::from_opened(p, o))
                })
                .expect("open md");
            OpenRouteOutcome::Markdown(OpenedMarkdownRoute {
                open,
                format_id: descriptor.id,
                plan,
                capabilities: descriptor.default_capabilities,
            })
        } else {
            let open = self
                .service
                .open_resident_text_host(path, probe, policy, |p, _probe, limits| {
                    mk_opened(p, limits)
                })
                .expect("open host");
            OpenRouteOutcome::StructuredOrSource(OpenedHostRoute {
                open,
                format_id: descriptor.id,
                plan,
                capabilities: descriptor.default_capabilities,
            })
        }
    }
}

#[derive(Clone)]
struct LeasedPaneItem {
    inner: MockPaneItem,
    _lease: Arc<Mutex<Option<DocumentLease>>>,
}

impl PaneItemHandle for LeasedPaneItem {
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

struct LeasedFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    service: DocumentService,
}

impl DocumentPluginFactory for LeasedFactory {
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
        let path = open
            .path
            .clone()
            .ok_or_else(|| anyhow::anyhow!("missing path"))?;
        let text = fs::read_to_string(&path)?;
        let shared = self.service.open_resident_file(
            &path,
            LoadingPolicy::default(),
            |p, _| -> Result<_> {
                Ok(ResidentMarkdownSource::from_opened(
                    p,
                    OpenedMarkdown {
                        text: text.clone(),
                        encoding: DocumentEncoding::Utf8,
                        text_encoding: TextEncoding::Utf8 { bom: false },
                        file_identity: None,
                        loading_limits: DEFAULT_LOADING_LIMITS,
                    },
                ))
            },
        )?;
        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "doc".to_owned());
        let doc = MockDocData::new(&title, &text, Some(normalize_workspace_path(&path)), false);
        let inner = MockPaneItem::create(
            open.format_id,
            self.descriptor.capabilities,
            doc,
            "live",
            open.item_id,
            cx,
        );
        Ok(AnyPaneItem::new(LeasedPaneItem {
            inner,
            _lease: Arc::new(Mutex::new(Some(shared.lease))),
        }))
    }
}

struct TestEnv {
    service: DocumentService,
    router: Arc<dyn WorkspaceOpenRouter>,
    factories: Arc<PluginFactoryRegistry>,
}

fn build_env() -> TestEnv {
    let service = DocumentService::new();
    let router: Arc<dyn WorkspaceOpenRouter> = Arc::new(ServiceBackedRouter::new(service.clone()));
    let mut registry = PluginFactoryRegistry::new();
    for desc in DocumentPluginRegistry::builtin_default().all() {
        let format_ids = desc.formats.iter().map(|f| f.id.clone()).collect();
        registry
            .register(Arc::new(LeasedFactory {
                descriptor: desc.clone(),
                format_ids,
                service: service.clone(),
            }))
            .expect("register factory");
    }
    TestEnv {
        service,
        router,
        factories: Arc::new(registry),
    }
}

fn create_sidebar(
    workbench: &gpui::Entity<Workbench>,
    router: &Arc<dyn WorkspaceOpenRouter>,
    root: &Path,
    cx: &mut App,
) -> gpui::Entity<WorkspaceSidebarView> {
    let sidebar = cx.new(WorkspaceSidebarView::new);
    let sink = Workbench::workspace_action_sink(
        workbench.downgrade(),
        Arc::clone(router),
        LoadingPolicy::default(),
    );
    sidebar.update(cx, |view, cx| {
        view.set_action_sink(sink);
        view.set_workbench(workbench.downgrade(), cx);
        view.scan_root_sync(root.to_path_buf(), cx).expect("scan");
    });
    sidebar
}

#[gpui::test]
fn bug03_workspace_click_enter_and_drop_reuse_tab_with_single_watcher(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let note_path = temp.path().join("note.md");
    let json_path = temp.path().join("data.json");
    let drop_path = temp.path().join("dropped.txt");
    fs::write(&note_path, "# Note").expect("write note");
    fs::write(&json_path, "{\"k\": 1}").expect("write json");
    fs::write(&drop_path, "plain drop").expect("write drop");

    let TestEnv {
        service,
        router,
        factories,
    } = build_env();
    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));

    let (pane_left, pane_right, note_tab, sidebar) = visual_cx.update(|window, cx| {
        let sidebar = create_sidebar(&workbench, &router, temp.path(), cx);
        let slot = Box::new(WorkspaceSidebarSlot::new(sidebar.clone(), cx));
        let (left, right, tab) = workbench.update(cx, |wb, cx| {
            wb.set_workspace_slot(slot, cx);
            let left = wb.focused_pane_id();
            let opened = wb
                .open_path_via_router(
                    WorkspacePathOpen::new(
                        note_path.clone(),
                        Some(left),
                        OpenEntryPoint::NewWindow,
                        LoadingPolicy::default(),
                    ),
                    router.as_ref(),
                    window,
                    cx,
                )
                .expect("open note");
            let tab = match opened {
                WorkspaceOpenResult::OpenedNew { tab_id, .. } => tab_id,
                other => panic!("expected OpenedNew, got {other:?}"),
            };
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split right");
            (left, right, tab)
        });
        (left, right, tab, sidebar)
    });
    assert_eq!(service.watcher_count(), 1);

    // 1. With focus on the right pane, clicking the already-open note.md reuses the original tab in the left pane without creating a new watcher.
    visual_cx.update(|window, cx| {
        let row = sidebar
            .read(cx)
            .visible_rows(cx)
            .into_iter()
            .find(|r| r.label == "note.md")
            .expect("note row");
        sidebar.update(cx, |view, cx| view.activate_row(&row, window, cx));
    });
    visual_cx.run_until_parked();
    visual_cx.update(|window, cx| {
        workbench.read_with(cx, |wb, _| {
            assert_eq!(wb.focused_pane_id(), pane_left);
            assert_eq!(wb.pane_tree().all_tabs().len(), 1);
            assert_eq!(
                wb.pane_tree()
                    .pane(pane_left)
                    .and_then(|l| l.active_tab_id()),
                Some(note_tab)
            );
        });
        // 2. Switch back to the right pane and open data.json via keyboard move + Enter, going through the unified OpenRouter.
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_right, window, cx).expect("focus right");
        });
        sidebar.update(cx, |view, cx| {
            view.move_selection(-10, cx);
            while !view
                .selected_path()
                .is_some_and(|p| paths_match(p, &json_path))
            {
                view.move_selection(1, cx);
            }
            view.activate_selected(window, cx);
        });
    });
    visual_cx.run_until_parked();
    assert_eq!(service.watcher_count(), 2);

    // 3. External drop of [note.md, dropped.txt]: note.md reuses the existing tab, dropped.txt opens via the OpenRouter.
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.handle_external_drop(vec![note_path.clone(), drop_path.clone()], window, cx);
        });
    });
    visual_cx.run_until_parked();
    visual_cx.update(|_window, cx| {
        workbench.read_with(cx, |wb, _| {
            assert_eq!(wb.pane_tree().all_tabs().len(), 3);
            assert_eq!(
                wb.focused_item().map(|item| item.format_id()),
                Some(FormatId::PLAIN_TEXT)
            );
        });
    });
    assert_eq!(service.watcher_count(), 3);
}

#[gpui::test]
fn new_zero_byte_file_and_blank_area_right_click_isolation(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let docs_dir = temp.path().join("docs");
    fs::create_dir_all(&docs_dir).expect("create docs");
    let guide = docs_dir.join("guide.md");
    fs::write(&guide, "# Guide").expect("write guide");

    let TestEnv {
        router, factories, ..
    } = build_env();
    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(factories, cx));

    let sidebar =
        visual_cx.update(|_window, cx| create_sidebar(&workbench, &router, temp.path(), cx));

    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| {
            view.open_node_context_menu(guide.clone(), false, point(px(10.0), px(12.0)), cx);
            assert!(view.selected_path().is_some_and(|p| paths_match(p, &guide)));
            // Blank-area right-click: the stale file selection is explicitly cleared, and the target is BlankArea (no Rename/Move/Delete).
            view.open_blank_area_context_menu(point(px(30.0), px(200.0)), cx);
            assert!(view.selected_path().is_none());
            let menu = view.context_menu().expect("blank menu");
            assert!(menu.target.is_blank_area());
            assert!(!menu.items.contains(&WorkspaceContextMenuItem::Rename));
            assert!(!menu.items.contains(&WorkspaceContextMenuItem::Move));
            assert!(!menu.items.contains(&WorkspaceContextMenuItem::Delete));
            view.trigger_context_menu_item(WorkspaceContextMenuItem::NewFile, window, cx);
            let dialog = view.operation_dialog().expect("new file dialog");
            dialog.input.update(cx, |i, cx| i.set_text("fresh.md", cx));
            view.submit_operation_dialog(window, cx);
        });
    });
    visual_cx.run_until_parked();

    let created = temp.path().join("fresh.md");
    assert!(created.is_file());
    assert!(!docs_dir.join("fresh.md").exists());
    assert_eq!(fs::metadata(&created).expect("meta").len(), 0);
    visual_cx.update(|window, cx| {
        workbench.read_with(cx, |wb, cx| {
            let item = wb.focused_item().expect("created item");
            assert!(
                item.file_path(cx)
                    .is_some_and(|p| paths_match(&p, &created))
            );
            assert!(item.focus_handle(cx).is_focused(window));
        });
    });
}
