// @author kongweiguang

//! Session-restore resilience regression tests:
//! 1. When a single tab's factory errors in a multi-pane session, only that tab degrades in place to `OPEN_FAILURE` while keeping its original `tab.id`,
//!    and the remaining healthy panes and sibling tabs restore without loss;
//! 2. Pre-routed `DocumentOpenRequest` overrides extension inference by `tab.id` (e.g. `.json` stays `PLAIN_TEXT` when the plugin is disabled);
//! 3. Without a registered `OPEN_FAILURE` factory, broken tabs are safely skipped and `active_tab` is repaired;
//! 4. When a failing request already carrying a `plugin_disabled` payload degrades, that payload is fully preserved.

use crate::common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use gmark_application::{DocumentPluginDescriptor, DocumentPluginRegistry, OpenEntryPoint};
use gmark_config::{
    WorkspaceSession, WorkspaceSessionDocumentRef, WorkspaceSessionPane, WorkspaceSessionPaneId,
    WorkspaceSessionPaneNode, WorkspaceSessionPaneViewState, WorkspaceSessionSplitAxis,
    WorkspaceSessionTab,
};
use gmark_document_core::{
    DocumentCapabilities, DocumentViewId, FormatDescriptor, FormatId, FormatRegistry, StorageClass,
    ViewDescriptor,
};
use gmark_workbench::{
    AnyPaneItem, DocumentOpenRequest, DocumentPluginFactory, PaneItemId, PluginFactoryRegistry,
    TabId, restore_pane_tree_session,
};
use gpui::{App, Context, IntoElement, Render, TestAppContext, Window, div, px, size};
use uuid::Uuid;

use common::{MockDocData, MockPaneItem, init_test_app};

struct EmptyRoot;

impl Render for EmptyRoot {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

struct CapturedStateItem {
    inner: MockPaneItem,
    view_state: WorkspaceSessionPaneViewState,
}

impl gmark_workbench::PaneItemHandle for CapturedStateItem {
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
    fn title(&self, cx: &App) -> gpui::SharedString {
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
        cmd: gmark_workbench::DocumentCommand,
        window: &mut Window,
        cx: &mut App,
    ) -> gmark_workbench::CommandDispatchResult {
        self.inner.dispatch_command(cmd, window, cx)
    }
    fn can_detach(&self, cx: &App) -> gmark_workbench::DetachGuard {
        self.inner.can_detach(cx)
    }
    fn detach_state(&self, cx: &App) -> gmark_workbench::DetachedPaneState {
        self.inner.detach_state(cx)
    }
    fn fork_view(&self, window: &mut Window, cx: &mut App) -> Result<AnyPaneItem> {
        self.inner.fork_view(window, cx)
    }
    fn prepare_save(
        &self,
        mode: gmark_workbench::SaveMode,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<gmark_workbench::PreparedSave> {
        self.inner.prepare_save(mode, window, cx)
    }
    fn discard_unsaved(
        &self,
        expected_owned_leases: usize,
        cx: &mut App,
    ) -> Result<gmark_workbench::DiscardOutcome> {
        self.inner.discard_unsaved(expected_owned_leases, cx)
    }
    fn checkpoint_discarded_recovery(&self, cx: &mut App) -> Result<()> {
        self.inner.checkpoint_discarded_recovery(cx)
    }
    fn reload_from_disk(&self, cx: &mut App) -> Result<()> {
        self.inner.reload_from_disk(cx)
    }
    fn status_bar_contribution(&self, cx: &App) -> gmark_workbench::StatusBarContribution {
        self.inner.status_bar_contribution(cx)
    }
    fn outline_contribution(&self, cx: &App) -> gmark_workbench::OutlineContribution {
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
        action: gmark_ui::accessibility::PaneAccessibilityAction,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        self.inner.dispatch_accessibility_action(action, window, cx)
    }
    fn serialize_view_state(&self, _cx: &App) -> WorkspaceSessionPaneViewState {
        self.view_state.clone()
    }
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.inner.focus_handle(cx)
    }
    fn view(&self) -> gpui::AnyView {
        self.inner.view()
    }
}

struct ResilientMockFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    fail_on_filename: Option<String>,
}

impl ResilientMockFactory {
    fn from_plugin_id(plugin_id: &str, formats: Vec<FormatId>) -> Self {
        let descriptor = DocumentPluginRegistry::builtin_default()
            .get(plugin_id)
            .cloned()
            .expect("builtin plugin descriptor");
        Self {
            descriptor,
            format_ids: formats,
            fail_on_filename: None,
        }
    }

    fn open_failure_factory() -> Self {
        let desc = DocumentPluginDescriptor {
            id: std::borrow::Cow::Borrowed("gmark.open_failure"),
            display_name: std::borrow::Cow::Borrowed("Open Failure"),
            version: std::borrow::Cow::Borrowed("1.0.0"),
            description: std::borrow::Cow::Borrowed("Test open failure fallback factory"),
            formats: vec![FormatDescriptor {
                id: FormatId::OPEN_FAILURE,
                label: std::borrow::Cow::Borrowed("Open Failure"),
                extensions: std::borrow::Cow::Borrowed(&[]),
                priority: 0,
                storage_class: StorageClass::BinaryReadOnly,
                supports_paged_fallback: false,
                default_view: DocumentViewId::open_failure(),
                allowed_views: vec![ViewDescriptor::open_failure()],
                default_capabilities: DocumentCapabilities::read_only_media(),
                legacy_document_format: None,
            }],
            provided_views: vec![DocumentViewId::open_failure()],
            capabilities: DocumentCapabilities::read_only_media(),
            supports_recovery: false,
            supports_external_watch: false,
        };
        Self {
            descriptor: desc,
            format_ids: vec![FormatId::OPEN_FAILURE],
            fail_on_filename: None,
        }
    }
}

impl DocumentPluginFactory for ResilientMockFactory {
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
        if let Some(target) = self.fail_on_filename.as_deref()
            && open
                .path
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                == Some(target)
        {
            bail!("simulated factory failure for '{target}'");
        }
        let title = open
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled")
            .to_owned();
        let doc = MockDocData::new(&title, "", open.path, false);
        let item = MockPaneItem::create(
            open.format_id,
            self.descriptor.capabilities,
            doc,
            "preview",
            open.item_id,
            cx,
        );
        if let Some(state) = open.view_state {
            return Ok(AnyPaneItem::new(CapturedStateItem {
                inner: item,
                view_state: state,
            }));
        }
        Ok(item.into_any())
    }
}

fn build_multi_pane_session() -> (
    WorkspaceSession,
    WorkspaceSessionPaneId,
    WorkspaceSessionPaneId,
    Uuid,
    Uuid,
    Uuid,
) {
    let pane_a = WorkspaceSessionPaneId::new();
    let pane_b = WorkspaceSessionPaneId::new();
    let healthy_md = WorkspaceSessionTab::new(PathBuf::from("/tmp/readme.md"), false);
    let broken_md = WorkspaceSessionTab::new(PathBuf::from("/tmp/corrupt.md"), true);
    let json_tab = WorkspaceSessionTab::new(PathBuf::from("/tmp/data.json"), false);
    let healthy_id = healthy_md.id;
    let broken_id = broken_md.id;
    let json_id = json_tab.id;

    let mut panes = BTreeMap::new();
    panes.insert(
        pane_a,
        WorkspaceSessionPane::new(vec![broken_md, healthy_md], Some(broken_id)),
    );
    panes.insert(
        pane_b,
        WorkspaceSessionPane::new(vec![json_tab], Some(json_id)),
    );
    let session = WorkspaceSession {
        id: Uuid::new_v4(),
        root: WorkspaceSessionPaneNode::Split {
            axis: WorkspaceSessionSplitAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(WorkspaceSessionPaneNode::Leaf(pane_a)),
            second: Box::new(WorkspaceSessionPaneNode::Leaf(pane_b)),
        },
        panes,
        focused_pane: pane_a,
        workspace_root: None,
        window: None,
        workspace_panel_width: None,
        workspace_docked_open: None,
        document_sidebar_width: None,
        document_sidebar_docked_open: None,
        split_pane_ratio: None,
    };
    (session, pane_a, pane_b, healthy_id, broken_id, json_id)
}

#[gpui::test]
fn single_tab_factory_error_degrades_only_bad_tab_and_preserves_siblings_and_pre_routed_format(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (session, pane_a, pane_b, healthy_id, broken_id, json_id) = build_multi_pane_session();

    let mut md_factory =
        ResilientMockFactory::from_plugin_id("gmark.markdown", vec![FormatId::MARKDOWN]);
    md_factory.fail_on_filename = Some("corrupt.md".to_owned());

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(md_factory))
        .expect("register md");
    factories
        .register(Arc::new(ResilientMockFactory::from_plugin_id(
            "gmark.source",
            vec![FormatId::PLAIN_TEXT],
        )))
        .expect("register source");
    factories
        .register(Arc::new(ResilientMockFactory::from_plugin_id(
            "gmark.structured",
            vec![FormatId::from("json")],
        )))
        .expect("register structured");
    factories
        .register(Arc::new(ResilientMockFactory::open_failure_factory()))
        .expect("register open_failure");

    // The pre-routing table simulates the background OpenRouter: when gmark.structured is disabled, `.json` degrades to PLAIN_TEXT.
    let mut pre_routed = BTreeMap::new();
    pre_routed.insert(
        json_id,
        DocumentOpenRequest {
            format_id: FormatId::PLAIN_TEXT,
            path: Some(PathBuf::from("/tmp/data.json")),
            recovery_id: None,
            initial_view: Some(DocumentViewId::source()),
            view_state: Some(WorkspaceSessionPaneViewState::default()),
            entry_point: OpenEntryPoint::SessionRestore,
            item_id: Some(PaneItemId::from_uuid(json_id)),
        },
    );

    let formats = FormatRegistry::builtin_default();
    let _window = cx.open_window(size(px(900.), px(640.)), move |window, cx| {
        let tree = restore_pane_tree_session(
            &session,
            &factories,
            |tab| {
                if let Some(req) = pre_routed.get(&tab.id) {
                    return req.clone();
                }
                let fmt = match &tab.document {
                    WorkspaceSessionDocumentRef::File(path) => formats
                        .resolve_by_path(path)
                        .map(|d| d.id.clone())
                        .unwrap_or(FormatId::PLAIN_TEXT),
                    WorkspaceSessionDocumentRef::Recovery(_) => FormatId::PLAIN_TEXT,
                };
                DocumentOpenRequest {
                    format_id: fmt,
                    path: tab.document_path().map(PathBuf::from),
                    recovery_id: None,
                    initial_view: None,
                    view_state: Some(tab.state.clone()),
                    entry_point: OpenEntryPoint::SessionRestore,
                    item_id: Some(PaneItemId::from_uuid(tab.id)),
                }
            },
            window,
            cx,
        )
        .expect("single tab failure must not abort whole pane tree restore");

        assert_eq!(tree.pane_count(), 2);

        let leaf_a = tree.pane(pane_a.into()).expect("pane_a restored");
        assert_eq!(leaf_a.len(), 2);
        let bad_entry = leaf_a
            .tab(TabId::from_uuid(broken_id))
            .expect("bad tab preserved with original tab.id");
        assert_eq!(bad_entry.item.format_id(), FormatId::OPEN_FAILURE);
        assert!(bad_entry.pinned);
        assert_eq!(
            bad_entry.item.file_path(cx).as_deref(),
            Some(std::path::Path::new("/tmp/corrupt.md"))
        );
        let bad_state = bad_entry.item.serialize_view_state(cx);
        let failure_msg = bad_state
            .table_layout
            .as_ref()
            .and_then(|v| v.get("failure_message"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        assert!(
            failure_msg.contains("simulated factory failure"),
            "failure_msg={failure_msg}"
        );

        let good_entry = leaf_a
            .tab(TabId::from_uuid(healthy_id))
            .expect("healthy sibling tab restored");
        assert_eq!(good_entry.item.format_id(), FormatId::MARKDOWN);

        let leaf_b = tree.pane(pane_b.into()).expect("pane_b restored");
        let json_entry = leaf_b
            .tab(TabId::from_uuid(json_id))
            .expect("json tab restored");
        assert_eq!(
            json_entry.item.format_id(),
            FormatId::PLAIN_TEXT,
            "pre-routed PLAIN_TEXT must override .json extension inference"
        );

        EmptyRoot
    });
}

#[gpui::test]
fn missing_open_failure_factory_skips_bad_tab_and_repairs_active_tab(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (session, pane_a, pane_b, healthy_id, broken_id, json_id) = build_multi_pane_session();

    let mut md_factory =
        ResilientMockFactory::from_plugin_id("gmark.markdown", vec![FormatId::MARKDOWN]);
    md_factory.fail_on_filename = Some("corrupt.md".to_owned());

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(md_factory))
        .expect("register md");
    factories
        .register(Arc::new(ResilientMockFactory::from_plugin_id(
            "gmark.source",
            vec![FormatId::PLAIN_TEXT],
        )))
        .expect("register source");

    let _window = cx.open_window(size(px(900.), px(640.)), move |window, cx| {
        let tree = restore_pane_tree_session(
            &session,
            &factories,
            |tab| DocumentOpenRequest {
                format_id: if tab.id == json_id {
                    FormatId::PLAIN_TEXT
                } else {
                    FormatId::MARKDOWN
                },
                path: tab.document_path().map(PathBuf::from),
                recovery_id: None,
                initial_view: None,
                view_state: Some(tab.state.clone()),
                entry_point: OpenEntryPoint::SessionRestore,
                item_id: Some(PaneItemId::from_uuid(tab.id)),
            },
            window,
            cx,
        )
        .expect("restore must succeed by skipping unreadable tab");

        let leaf_a = tree.pane(pane_a.into()).expect("pane_a");
        assert_eq!(leaf_a.len(), 1);
        assert!(leaf_a.tab(TabId::from_uuid(broken_id)).is_none());
        assert_eq!(leaf_a.active_tab_id(), Some(TabId::from_uuid(healthy_id)));

        let leaf_b = tree.pane(pane_b.into()).expect("pane_b");
        assert_eq!(leaf_b.len(), 1);
        assert_eq!(
            leaf_b
                .tab(TabId::from_uuid(json_id))
                .expect("json tab")
                .item
                .format_id(),
            FormatId::PLAIN_TEXT
        );
        EmptyRoot
    });
}

#[gpui::test]
fn reopen_via_router_replaces_stale_open_failure_tab_in_place(cx: &mut TestAppContext) {
    use gmark_application::{OpenRouteOutcome, OpenedPdfRoute};
    use gmark_document_core::{DocumentBackendKind, LoadingPolicy, OpenPlan, OpenReason};
    use gmark_workbench::{
        Workbench,
        workspace::{WorkspaceOpenResult, WorkspaceOpenRouter, WorkspacePathOpen},
    };

    struct FixedPdfRouter;
    impl WorkspaceOpenRouter for FixedPdfRouter {
        fn prepare_open_for(
            &self,
            _entry_point: OpenEntryPoint,
            path: &std::path::Path,
            policy: LoadingPolicy,
        ) -> OpenRouteOutcome {
            OpenRouteOutcome::Pdf(OpenedPdfRoute {
                path: path.to_path_buf(),
                format_id: FormatId::PDF,
                plan: OpenPlan {
                    backend: DocumentBackendKind::Resident,
                    initial_view: DocumentViewId::pdf_preview(),
                    allowed_views: vec![ViewDescriptor::pdf_preview()],
                    reason: OpenReason::WithinResidentLimits,
                    limits: policy.effective_limits(),
                },
                capabilities: DocumentCapabilities::read_only_pdf(),
            })
        }
    }

    init_test_app(cx);
    let file_path = PathBuf::from("/tmp/recovered.pdf");

    let mut factories = PluginFactoryRegistry::new();
    factories
        .register(Arc::new(ResilientMockFactory::from_plugin_id(
            "gmark.pdf",
            vec![FormatId::PDF],
        )))
        .expect("register pdf");
    factories
        .register(Arc::new(ResilientMockFactory::open_failure_factory()))
        .expect("register open_failure");

    let router = FixedPdfRouter;
    let (workbench, visual_cx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::new(factories), cx));
    visual_cx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            let (pane_id, failure_tab_id) = wb
                .open_document(
                    DocumentOpenRequest::for_path(
                        FormatId::OPEN_FAILURE,
                        file_path.clone(),
                        OpenEntryPoint::SessionRestore,
                    ),
                    None,
                    window,
                    cx,
                )
                .expect("seed failure tab");
            assert_eq!(
                wb.pane_tree()
                    .tab(pane_id, failure_tab_id)
                    .expect("seeded tab")
                    .item
                    .format_id(),
                FormatId::OPEN_FAILURE
            );

            let outcome = wb
                .open_path_via_router(
                    WorkspacePathOpen::new(
                        file_path.clone(),
                        Some(pane_id),
                        OpenEntryPoint::WorkspaceTree,
                        LoadingPolicy::default(),
                    ),
                    &router,
                    window,
                    cx,
                )
                .expect("reopen via router");
            assert!(
                matches!(
                    outcome,
                    WorkspaceOpenResult::OpenedNew {
                        pane_id: out_pane,
                        tab_id: out_tab,
                        ref format_id,
                        ..
                    } if out_pane == pane_id
                        && out_tab == failure_tab_id
                        && *format_id == FormatId::PDF
                ),
                "expected in-place replacement of stale failure tab, got {outcome:?}"
            );
            assert_eq!(wb.pane_tree().pane(pane_id).expect("pane").len(), 1);
            assert_eq!(
                wb.pane_tree()
                    .tab(pane_id, failure_tab_id)
                    .expect("replaced tab")
                    .item
                    .format_id(),
                FormatId::PDF
            );
        });
    });
}
