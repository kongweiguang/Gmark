// @author kongweiguang

//! Document-outline sidebar container, file-tree scan/filter, full-text search, and `WorkspaceSidebarSlot` integration tests.

use crate::common;

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, atomic::AtomicBool};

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
    OutlineEntryContribution, PaneItemHandle, PaneItemId, PaneSplitDirection,
    PluginFactoryRegistry, PreparedSave, SaveMode, StatusBarContribution, Workbench,
    chrome::StandardChromeSlot,
    workspace::{
        OutlineJumpTarget, OutlineSidebarState, WorkspaceAction, WorkspaceOpenRouter,
        WorkspaceScanOptions, WorkspaceSidebarSlot, WorkspaceSidebarTab, WorkspaceSidebarView,
        build_outline_hierarchy, flatten_outline_rows, normalize_workspace_path,
        parse_jump_line_command, parse_outline_jump_command, render_outline_sidebar_panel,
        scan_workspace,
    },
};
use gpui::{
    App, AppContext as _, Context, IntoElement, Render, SharedString, TestAppContext, Window, px,
    size,
};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

/// Minimal outline-panel host view: exists only to mount `render_outline_sidebar_panel` into a real window for layout regression tests.
struct OutlineLayoutTestView {
    contribution: OutlineContribution,
    state: OutlineSidebarState,
}

impl Render for OutlineLayoutTestView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        render_outline_sidebar_panel(
            &self.contribution,
            &self.state,
            "Outline",
            Rc::new(|_, _, _| {}),
            None,
            cx,
        )
    }
}

#[derive(Clone)]
struct OutlinePaneItem {
    inner: MockPaneItem,
    outline: Arc<Mutex<OutlineContribution>>,
}

impl OutlinePaneItem {
    fn new(
        format_id: FormatId,
        title: &str,
        entries: Vec<OutlineEntryContribution>,
        cx: &mut App,
    ) -> Self {
        let doc = MockDocData::new(title, "", None, false);
        let inner = MockPaneItem::create(
            format_id,
            DocumentCapabilities::markdown(),
            doc,
            "live",
            None,
            cx,
        );
        Self {
            inner,
            outline: Arc::new(Mutex::new(OutlineContribution {
                entries,
                active_entry_id: None,
            })),
        }
    }
}

impl PaneItemHandle for OutlinePaneItem {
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
    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.inner.reload_from_disk(cx)
    }
    fn status_bar_contribution(&self, cx: &App) -> StatusBarContribution {
        self.inner.status_bar_contribution(cx)
    }
    fn outline_contribution(&self, _cx: &App) -> OutlineContribution {
        self.outline.lock().map(|o| o.clone()).unwrap_or_default()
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

struct MarkdownSearchRouter {
    service: DocumentService,
}

impl WorkspaceOpenRouter for MarkdownSearchRouter {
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

struct SimpleFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    items: Arc<Mutex<Vec<MockPaneItem>>>,
}

impl SimpleFactory {
    fn new(descriptor: DocumentPluginDescriptor, items: Arc<Mutex<Vec<MockPaneItem>>>) -> Self {
        let format_ids = descriptor.formats.iter().map(|f| f.id.clone()).collect();
        Self {
            descriptor,
            format_ids,
            items,
        }
    }
}

impl DocumentPluginFactory for SimpleFactory {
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
        let path = open.path.clone().map(|p| normalize_workspace_path(&p));
        let doc = MockDocData::new("hit", "", path, false);
        let item = MockPaneItem::create(
            open.format_id,
            self.descriptor.capabilities,
            doc,
            "live",
            open.item_id,
            cx,
        );
        if let Ok(mut list) = self.items.lock() {
            list.push(item.clone());
        }
        Ok(item.into_any())
    }
}

#[gpui::test]
fn outline_sidebar_consumes_markdown_and_json_contributions_independently(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (workbench, visual_cx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual_cx.update(|_window, cx| {
        let weak_wb = workbench.downgrade();
        workbench.update(cx, |wb, cx| {
            let chrome =
                StandardChromeSlot::for_workbench(weak_wb).with_document_sidebar(true, 260.0);
            wb.set_chrome_slot(Box::new(chrome), cx);
        });
    });

    let md_entries = vec![
        OutlineEntryContribution {
            id: "md-h1".into(),
            title: "Architecture".into(),
            level: 1,
            source_line: 1,
        },
        OutlineEntryContribution {
            id: "md-h2".into(),
            title: "Workspace".into(),
            level: 2,
            source_line: 14,
        },
    ];
    let json_entries = vec![
        OutlineEntryContribution {
            id: "json-root".into(),
            title: "server".into(),
            level: 1,
            source_line: 2,
        },
        OutlineEntryContribution {
            id: "json-port".into(),
            title: "port: 8080".into(),
            level: 2,
            source_line: 5,
        },
    ];

    let (pane_left, pane_right, md_item, json_item) = visual_cx.update(|window, cx| {
        let md_item = OutlinePaneItem::new(FormatId::MARKDOWN, "arch.md", md_entries.clone(), cx);
        let json_item =
            OutlinePaneItem::new(FormatId::JSON, "config.json", json_entries.clone(), cx);
        let (left, right) = workbench.update(cx, |wb, cx| {
            let left = wb.focused_pane_id();
            wb.open_item_in_pane(left, AnyPaneItem::new(md_item.clone()), true, cx)
                .expect("md");
            let (right, _) = wb
                .split_focused(PaneSplitDirection::Right, false, None, window, cx)
                .expect("split");
            wb.open_item_in_pane(right, AnyPaneItem::new(json_item.clone()), true, cx)
                .expect("json");
            (left, right)
        });
        (left, right, md_item, json_item)
    });

    let mut state = OutlineSidebarState::default();
    let json_tree = build_outline_hierarchy(&json_entries);
    state.toggle_collapsed(&SharedString::from("json-root"));
    assert_eq!(flatten_outline_rows(&json_tree, &state.collapsed).len(), 1);
    state.toggle_collapsed(&SharedString::from("json-root"));
    assert_eq!(flatten_outline_rows(&json_tree, &state.collapsed).len(), 2);

    let router = MarkdownSearchRouter {
        service: DocumentService::new(),
    };

    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.focus_pane(pane_right, window, cx).expect("focus right");
            let snapshot = wb.chrome_snapshot(cx);
            assert_eq!(snapshot.outline.entries, json_entries);
            let _panel = render_outline_sidebar_panel(
                &snapshot.outline,
                &state,
                "Outline",
                Rc::new(|_, _, _| {}),
                None,
                cx,
            );
            wb.handle_workspace_action(
                WorkspaceAction::JumpToOutline(json_entries[1].clone()),
                &router,
                LoadingPolicy::default(),
                window,
                cx,
            )
            .expect("jump json");

            wb.focus_pane(pane_left, window, cx).expect("focus left");
            assert_eq!(wb.chrome_snapshot(cx).outline.entries, md_entries);
            wb.handle_workspace_action(
                WorkspaceAction::JumpToOutline(md_entries[1].clone()),
                &router,
                LoadingPolicy::default(),
                window,
                cx,
            )
            .expect("jump md");
        });
    });

    assert_eq!(
        json_item
            .inner
            .state
            .lock()
            .expect("lock")
            .received_commands
            .iter()
            .find_map(parse_outline_jump_command),
        Some(OutlineJumpTarget {
            entry_id: "json-port".into(),
            source_line: 5
        })
    );
    assert_eq!(
        md_item
            .inner
            .state
            .lock()
            .expect("lock")
            .received_commands
            .iter()
            .find_map(parse_outline_jump_command),
        Some(OutlineJumpTarget {
            entry_id: "md-h2".into(),
            source_line: 14
        })
    );
}

#[gpui::test]
fn tree_filter_search_and_sidebar_slot_session_metadata_work_end_to_end(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    fs::create_dir_all(temp.path().join(".git")).expect(".git");
    fs::write(
        temp.path().join(".git").join("HEAD"),
        "ref: refs/heads/main\n",
    )
    .expect("HEAD");
    fs::write(temp.path().join(".env"), "SECRET=needle\n").expect(".env");
    fs::write(temp.path().join("binary.dat"), [0u8, 1, 2, 0, b'n', b'e']).expect("binary");
    fs::write(
        temp.path().join("README.md"),
        "# Intro\nline two has needle token\n",
    )
    .expect("readme");

    let default_scan = scan_workspace(
        temp.path(),
        &WorkspaceScanOptions::default(),
        &AtomicBool::new(false),
    )
    .expect("scan");
    assert!(default_scan.all_files.iter().any(|p| p.ends_with(".env")));
    assert!(!default_scan.all_files.iter().any(|p| p.ends_with("HEAD")));
    let hidden_off_scan = scan_workspace(
        temp.path(),
        &WorkspaceScanOptions {
            show_hidden_files: false,
            ..WorkspaceScanOptions::default()
        },
        &AtomicBool::new(false),
    )
    .expect("hidden off scan");
    assert!(
        !hidden_off_scan
            .all_files
            .iter()
            .any(|p| p.ends_with("HEAD") || p.ends_with(".env"))
    );

    let created = Arc::new(Mutex::new(Vec::new()));
    let mut registry = PluginFactoryRegistry::new();
    for desc in DocumentPluginRegistry::builtin_default().all() {
        registry
            .register(Arc::new(SimpleFactory::new(
                desc.clone(),
                Arc::clone(&created),
            )))
            .expect("register");
    }
    let router: Arc<dyn WorkspaceOpenRouter> = Arc::new(MarkdownSearchRouter {
        service: DocumentService::new(),
    });
    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::new(registry), cx));

    let sidebar = visual_cx.update(|_window, cx| {
        let sidebar = cx.new(WorkspaceSidebarView::new);
        let sink = Workbench::workspace_action_sink(
            workbench.downgrade(),
            Arc::clone(&router),
            LoadingPolicy::default(),
        );
        sidebar.update(cx, |view, cx| {
            view.set_action_sink(sink);
            view.set_width(300.0, cx);
            view.scan_root_sync(temp.path().to_path_buf(), cx)
                .expect("scan");
        });
        let slot = Box::new(WorkspaceSidebarSlot::new(sidebar.clone(), cx));
        workbench.update(cx, |wb, cx| wb.set_workspace_slot(slot, cx));
        sidebar
    });

    visual_cx.update(|_window, cx| {
        workbench.read_with(cx, |wb, cx| {
            let session = wb.serialize_session(cx);
            assert!(session.workspace_root.is_some());
            assert_eq!(session.workspace_panel_width, Some(300.0));
            assert_eq!(session.workspace_docked_open, Some(true));
        });
        sidebar.update(cx, |view, cx| {
            let rows = view.visible_rows(cx);
            assert!(rows.iter().any(|r| r.label == ".env"));
            assert!(rows.iter().any(|r| r.label == "README.md"));
            assert!(rows.iter().any(|r| r.label == "binary.dat"));
            view.set_active_tab(WorkspaceSidebarTab::Search, cx);
            view.search_input()
                .update(cx, |input, cx| input.set_text("needle", cx));
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|window, cx| {
        let hits = sidebar.read(cx).search_results().to_vec();
        assert_eq!(hits.len(), 2);
        let readme_hit = hits
            .iter()
            .find(|h| h.path.ends_with("README.md"))
            .expect("README.md hit");
        assert_eq!(readme_hit.line, 2);
        sidebar.update(cx, |view, cx| {
            view.open_search_match(readme_hit, window, cx)
        });
    });
    visual_cx.run_until_parked();

    let items = created.lock().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0]
            .state
            .lock()
            .expect("state")
            .received_commands
            .iter()
            .find_map(parse_jump_line_command),
        Some(2)
    );
}

/// P1-5 regression: in a 200px narrow sidebar, all controls of the search-result file-group header are fully visible,
/// and at 700px sidebar width the file name breaks free of the rigid 140px cap and expands freely.
#[gpui::test]
fn search_group_header_narrow_and_wide_layout_regression(cx: &mut TestAppContext) {
    init_test_app(cx);
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();

    // Deep directories + extra-long file names ensure that at narrow widths the file name/directory subtitle must compress rather than squeeze the controls.
    let deep_dir = root.join("very_long_directory_name_for_layout_testing");
    fs::create_dir_all(&deep_dir).expect("mkdir");
    fs::write(
        deep_dir.join("a_very_long_file_name_that_needs_truncation_at_narrow_width.md"),
        "# Title\nneedle token here\nmore needle content\n",
    )
    .expect("write");

    let (sidebar, visual_cx) = cx.add_window_view(|_window, cx| {
        let mut view = WorkspaceSidebarView::new(cx);
        view.scan_root_sync(root.to_path_buf(), cx).expect("scan");
        view
    });

    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| {
            view.set_active_tab(WorkspaceSidebarTab::Search, cx);
            view.search_input()
                .update(cx, |input, cx| input.set_text("needle", cx));
        });
    });
    visual_cx.run_until_parked();

    visual_cx.update(|_window, cx| {
        assert!(
            !sidebar.read(cx).search_groups().is_empty(),
            "search must produce at least one file group"
        );
    });

    // === Narrow sidebar 200px: all controls must land strictly within the sidebar's right edge ===
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.set_width(200.0, cx));
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    let sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("sidebar bounds");
    assert!((f32::from(sidebar_bounds.size.width) - 200.0).abs() <= 1.0);

    for selector in [
        "wb-search-group-header-0",
        "wb-search-group-filename-0",
        "wb-search-group-count-0",
    ] {
        let bounds = visual_cx
            .debug_bounds(selector)
            .expect("group header element must render");
        assert!(
            bounds.left() >= sidebar_bounds.left() && bounds.right() <= sidebar_bounds.right(),
            "element {selector} must stay inside 200px sidebar: elem={bounds:?} sidebar={sidebar_bounds:?}"
        );
    }

    // Match lines must not overflow horizontally either.
    let hit_bounds = visual_cx
        .debug_bounds("wb-search-hit-row-0")
        .expect("match row bounds");
    assert!(
        hit_bounds.right() <= sidebar_bounds.right(),
        "match row must stay inside 200px sidebar: hit={hit_bounds:?} sidebar={sidebar_bounds:?}"
    );

    // === Wide sidebar 700px: the file name must break past the rigid 140px cap ===
    visual_cx.update(|_window, cx| {
        sidebar.update(cx, |view, cx| view.set_width(700.0, cx));
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    let wide_sidebar_bounds = visual_cx
        .debug_bounds("wb-workspace-sidebar")
        .expect("wide sidebar bounds");
    assert!((f32::from(wide_sidebar_bounds.size.width) - 700.0).abs() <= 1.0);

    let filename_bounds = visual_cx
        .debug_bounds("wb-search-group-filename-0")
        .expect("filename bounds at 700px");
    let filename_width = f32::from(filename_bounds.size.width);
    assert!(
        filename_width > 140.0,
        "filename must expand beyond the old 140px cap at 700px width, got {filename_width}px"
    );
    assert!(
        filename_bounds.right() <= wide_sidebar_bounds.right(),
        "filename must stay inside 700px sidebar: elem={filename_bounds:?} sidebar={wide_sidebar_bounds:?}"
    );
}

/// P1-6 regression: at the 160px minimum width, depth=6 deep outline rows have bounded indentation,
/// the row itself does not overflow the sidebar's right edge, and the title label keeps >= 50px of readable width.
#[gpui::test]
fn outline_deep_indent_preserves_label_width_at_min_width_regression(cx: &mut TestAppContext) {
    init_test_app(cx);

    // Build 7 levels of nested headings; the deepest level=7 corresponds to flattened depth=6.
    let entries: Vec<OutlineEntryContribution> = (1..=7)
        .map(|level| OutlineEntryContribution {
            id: format!("deep-h{level}").into(),
            title: format!("Level {level} Heading With A Long Descriptive Title").into(),
            level,
            source_line: level as usize,
        })
        .collect();
    let contribution = OutlineContribution {
        entries,
        active_entry_id: None,
    };
    let state = OutlineSidebarState {
        width: 160.0,
        ..OutlineSidebarState::default()
    };

    let (_view, visual_cx) = cx.add_window_view(|_window, _cx| OutlineLayoutTestView {
        contribution,
        state,
    });
    visual_cx.simulate_resize(size(px(1280.0), px(800.0)));
    visual_cx.update(|window, cx| window.draw(cx).clear(cx));

    let outline_bounds = visual_cx
        .debug_bounds("wb-outline-sidebar")
        .expect("outline sidebar bounds");
    assert!((f32::from(outline_bounds.size.width) - 160.0).abs() <= 1.0);

    // The depth=6 row (level=7) must land fully inside the sidebar.
    let deep_row_bounds = visual_cx
        .debug_bounds("wb-outline-row-deep-h7")
        .expect("deep outline row bounds");
    assert!(
        deep_row_bounds.left() >= outline_bounds.left()
            && deep_row_bounds.right() <= outline_bounds.right(),
        "deep outline row must stay inside 160px sidebar: row={deep_row_bounds:?} sidebar={outline_bounds:?}"
    );

    // The title label must keep a readable width (>= 50px) and must not collapse to 0.
    let label_bounds = visual_cx
        .debug_bounds("wb-outline-label-deep-h7")
        .expect("deep outline label bounds");
    let label_width = f32::from(label_bounds.size.width);
    assert!(
        label_width >= 50.0,
        "deep outline label must preserve >= 50px readable width at 160px, got {label_width}px"
    );
    assert!(
        label_bounds.right() <= outline_bounds.right(),
        "deep outline label must stay inside sidebar: label={label_bounds:?} sidebar={outline_bounds:?}"
    );
}
