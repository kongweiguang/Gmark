// @author kongweiguang

//! End-to-end GPUI integration tests for workspace sidebar full-text search and cross-file replacement:
//! verifying grouped rendering, confirmation-bar protection, automatic `reload_from_disk` for clean tabs, never overwriting dirty tabs, and UI control layout.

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
    PaneItemHandle, PaneItemId, PluginFactoryRegistry, PreparedSave, SaveMode,
    StatusBarContribution, Workbench,
    workspace::{
        WorkspaceOpenRouter, WorkspaceSidebarSlot, WorkspaceSidebarTab, WorkspaceSidebarView,
        normalize_workspace_path,
    },
};
use gpui::{App, AppContext as _, SharedString, TestAppContext, Window};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

#[derive(Clone)]
struct ReloadTrackingPaneItem {
    inner: MockPaneItem,
    reload_count: Arc<Mutex<usize>>,
}

impl ReloadTrackingPaneItem {
    fn new(path: PathBuf, content: &str, dirty: bool, cx: &mut App) -> Self {
        let title = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "doc.md".to_owned());
        let doc = MockDocData::new(
            &title,
            content,
            Some(normalize_workspace_path(&path)),
            dirty,
        );
        let inner = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        Self {
            inner,
            reload_count: Arc::new(Mutex::new(0)),
        }
    }

    fn reload_count(&self) -> usize {
        self.reload_count.lock().map(|c| *c).unwrap_or(0)
    }

    fn content(&self) -> String {
        self.inner
            .doc
            .lock()
            .map(|d| d.content.clone())
            .unwrap_or_default()
    }
}

impl PaneItemHandle for ReloadTrackingPaneItem {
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
        w: &mut Window,
        cx: &mut App,
    ) -> CommandDispatchResult {
        self.inner.dispatch_command(cmd, w, cx)
    }
    fn can_detach(&self, cx: &App) -> DetachGuard {
        self.inner.can_detach(cx)
    }
    fn detach_state(&self, cx: &App) -> DetachedPaneState {
        self.inner.detach_state(cx)
    }
    fn fork_view(&self, w: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        self.inner.fork_view(w, cx)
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
    fn reload_from_disk(&self, _cx: &mut App) -> Result<()> {
        let mut doc = self
            .inner
            .doc
            .lock()
            .map_err(|_| anyhow::anyhow!("lock poisoned"))?;
        if let Some(path) = doc.file_path.as_ref() {
            doc.content = fs::read_to_string(path)?;
        }
        drop(doc);
        if let Ok(mut count) = self.reload_count.lock() {
            *count += 1;
        }
        Ok(())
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

struct TestOpenRouter {
    service: DocumentService,
}

impl WorkspaceOpenRouter for TestOpenRouter {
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

struct TestFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
}

impl DocumentPluginFactory for TestFactory {
    fn format_ids(&self) -> &[FormatId] {
        &self.format_ids
    }
    fn descriptor(&self) -> &DocumentPluginDescriptor {
        &self.descriptor
    }
    fn create_item(
        &self,
        open: DocumentOpenRequest,
        _w: &mut Window,
        cx: &mut App,
    ) -> Result<AnyPaneItem> {
        let path = open.path.unwrap_or_else(|| PathBuf::from("untitled.md"));
        let item = ReloadTrackingPaneItem::new(path, "", false, cx);
        Ok(AnyPaneItem::new(item))
    }
}

#[gpui::test]
fn workspace_replace_reloads_open_clean_tabs_skips_dirty_tabs_and_renders_controls(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    let clean_path = root.join("clean.md");
    let dirty_path = root.join("dirty.md");
    let closed_path = root.join("notes/closed.md");
    fs::create_dir_all(closed_path.parent().expect("parent")).expect("mkdir");
    fs::write(&clean_path, "# Clean\nlegacy_token here\n").expect("clean");
    fs::write(&dirty_path, "# Dirty\nlegacy_token on disk\n").expect("dirty");
    fs::write(&closed_path, "# Closed\nlegacy_token twice legacy_token\n").expect("closed");

    let mut registry = PluginFactoryRegistry::new();
    for desc in DocumentPluginRegistry::builtin_default().all() {
        let format_ids = desc.formats.iter().map(|f| f.id.clone()).collect();
        registry
            .register(Arc::new(TestFactory {
                descriptor: desc.clone(),
                format_ids,
            }))
            .expect("register");
    }
    let router: Arc<dyn WorkspaceOpenRouter> = Arc::new(TestOpenRouter {
        service: DocumentService::new(),
    });

    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::new(registry), cx));

    let (sidebar, clean_item, dirty_item) = visual_cx.update(|_window, cx| {
        let clean_item = ReloadTrackingPaneItem::new(
            clean_path.clone(),
            "# Clean\nlegacy_token here\n",
            false,
            cx,
        );
        let dirty_item = ReloadTrackingPaneItem::new(
            dirty_path.clone(),
            "# Dirty\nunsaved in-memory edit\n",
            true,
            cx,
        );

        let sidebar = cx.new(WorkspaceSidebarView::new);
        let sink = Workbench::workspace_action_sink(
            workbench.downgrade(),
            Arc::clone(&router),
            LoadingPolicy::default(),
        );
        sidebar.update(cx, |view, cx| {
            view.set_action_sink(sink);
            view.set_workbench(workbench.downgrade(), cx);
            view.scan_root_sync(root.to_path_buf(), cx).expect("scan");
        });
        let slot = Box::new(WorkspaceSidebarSlot::new(sidebar.clone(), cx));
        workbench.update(cx, |wb, cx| {
            let pane_id = wb.focused_pane_id();
            wb.open_item_in_pane(pane_id, AnyPaneItem::new(clean_item.clone()), true, cx)
                .expect("open clean");
            wb.open_item_in_pane(pane_id, AnyPaneItem::new(dirty_item.clone()), false, cx)
                .expect("open dirty");
            wb.set_workspace_slot(slot, cx);
        });
        (sidebar, clean_item, dirty_item)
    });

    // Switch to the search page, expand the replace and filter sections, and run the search.
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_active_tab(WorkspaceSidebarTab::Search, cx);
            view.toggle_replace_expanded(cx);
            view.toggle_filters_expanded(cx);
            view.search_input()
                .update(cx, |input, cx| input.set_text("legacy_token", cx));
            view.replace_input()
                .update(cx, |input, cx| input.set_text("modern_token", cx));
        });
    });
    visual_cx.run_until_parked();

    assert!(
        visual_cx
            .debug_bounds("wb-workspace-search-input")
            .is_some()
    );
    assert!(visual_cx.debug_bounds("wb-search-replace-row").is_some());
    assert!(visual_cx.debug_bounds("wb-search-filters-row").is_some());
    assert!(visual_cx.debug_bounds("wb-search-summary").is_some());

    // Clicking Replace All only produces a pending-confirmation plan, never touching the disk directly.
    visual_cx.update(|_window, cx| {
        let groups = sidebar.read(cx).search_groups().len();
        assert_eq!(groups, 3);
        sidebar.update(cx, |view, cx| view.request_replace_all(cx));
    });
    visual_cx.run_until_parked();

    assert!(
        visual_cx
            .debug_bounds("wb-search-replace-confirm-dialog")
            .is_some()
    );
    assert_eq!(
        fs::read_to_string(&clean_path).expect("read clean before confirm"),
        "# Clean\nlegacy_token here\n"
    );
    visual_cx.update(|_window, cx| {
        let plan = sidebar
            .read(cx)
            .pending_replace_plan()
            .expect("pending plan");
        assert_eq!(plan.targets.len(), 2);
        assert_eq!(plan.total_matches, 3);
        assert_eq!(plan.skipped_dirty.len(), 1);
    });

    // Confirm the replacement: atomic disk write + reload clean tabs + protect dirty tabs + auto-rerun the search.
    visual_cx.update(|window, cx| {
        sidebar.update(cx, |view, cx| view.confirm_pending_replace(window, cx));
    });
    visual_cx.run_until_parked();

    assert!(visual_cx.debug_bounds("wb-search-replace-report").is_some());
    assert_eq!(
        fs::read_to_string(&clean_path).expect("clean after"),
        "# Clean\nmodern_token here\n"
    );
    assert_eq!(
        fs::read_to_string(&closed_path).expect("closed after"),
        "# Closed\nmodern_token twice modern_token\n"
    );
    assert_eq!(
        fs::read_to_string(&dirty_path).expect("dirty untouched"),
        "# Dirty\nlegacy_token on disk\n"
    );

    // Clean open tabs have automatically called reload_from_disk, syncing in-memory content; dirty tabs were not reloaded and keep in-memory edits.
    assert_eq!(clean_item.reload_count(), 1);
    assert_eq!(clean_item.content(), "# Clean\nmodern_token here\n");
    assert_eq!(dirty_item.reload_count(), 0);
    assert_eq!(dirty_item.content(), "# Dirty\nunsaved in-memory edit\n");

    // The search auto-refreshes after replacement, leaving only the skipped dirty file still hitting the old term.
    visual_cx.update(|_window, cx| {
        let view = sidebar.read(cx);
        let report = view.last_replace_report().expect("report");
        assert_eq!(report.replaced_files.len(), 2);
        assert_eq!(report.total_replacements, 3);
        assert_eq!(report.skipped_dirty.len(), 1);
        assert_eq!(view.search_groups().len(), 1);
        assert_eq!(view.search_groups()[0].file_name, "dirty.md");
    });
}
