// @author kongweiguang

//! Regression tests for unified four-mode labels, Paged routing, error surfacing,
//! folder drag-and-drop, `OPEN_FAILURE` reason passthrough, `UpdatePanel` Escape/auto-dismiss,
//! and `.svg` workspace file tree icon.

#[allow(dead_code)]
use crate::common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use gmark_document::{
    DocumentCapabilities, DocumentMode, DocumentModeOption, FormatId, FormatRegistry,
    LoadingPolicy, OpenPolicyResolver, TextEncoding,
};
use gmark_session::{
    BoundedFileProbePort, DocumentEncoding, DocumentPluginDescriptor, DocumentPluginRegistry,
    DocumentProbePort, DocumentService, OpenEntryPoint, OpenRouteOutcome, OpenedHostRoute,
    OpenedMarkdown, UnsupportedReason,
};
use gmark_ui::i18n::I18nStrings;
use gmark_workbench::{
    AnyPaneItem, ChromeSnapshot, DocumentOpenRequest, DocumentPluginFactory, GlobalLoadingPolicy,
    NoticeLevel, OverlayDismissOutcome, PluginFactoryRegistry, StatusBarContribution, Workbench,
    chrome::{
        MenuBarItem, StandardChromeSlot, UpdatePanelState, UpdatePanelView,
        build_format_top_level_menu, summarize_status_bar_localized,
    },
    workspace::{
        WorkspaceAction, WorkspaceOpenResult, WorkspaceOpenRouter, WorkspacePathOpen,
        render::workspace_file_icon_for_path,
    },
};
use gpui::{App, AppContext as _, TestAppContext, Window, px, size};
use tempfile::TempDir;

use common::{MockDocData, MockPaneItem, init_test_app};

struct RecordingFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
    requests: Arc<Mutex<Vec<DocumentOpenRequest>>>,
    fail_with: Option<&'static str>,
}

impl DocumentPluginFactory for RecordingFactory {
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
        if let Ok(mut guard) = self.requests.lock() {
            guard.push(open.clone());
        }
        if let Some(err) = self.fail_with {
            anyhow::bail!("{err}");
        }
        let doc = MockDocData::new("routed", "", open.path.clone(), false);
        Ok(MockPaneItem::create(
            open.format_id,
            self.descriptor.capabilities,
            doc,
            "source",
            open.item_id,
            cx,
        )
        .into_any())
    }
}

struct PagedTestRouter {
    service: DocumentService,
}

impl WorkspaceOpenRouter for PagedTestRouter {
    fn prepare_open_for(
        &self,
        _entry_point: OpenEntryPoint,
        path: &Path,
        policy: LoadingPolicy,
    ) -> OpenRouteOutcome {
        let formats = FormatRegistry::builtin_default();
        let descriptor = formats
            .resolve_by_path(path)
            .or_else(|| formats.get(FormatId::PLAIN_TEXT))
            .cloned()
            .expect("descriptor");
        let probe = self
            .service
            .probe_file(path, LoadingPolicy::default(), |p, l| {
                BoundedFileProbePort.probe_with_policy(p, l)
            })
            .expect("probe");
        let plan = OpenPolicyResolver.resolve_for_format(policy, &probe.profile(), &descriptor);
        let open = self
            .service
            .open_resident_text_host(
                path,
                probe,
                LoadingPolicy::default(),
                |p, _, limits| -> Result<OpenedMarkdown> {
                    Ok(OpenedMarkdown {
                        text: std::fs::read_to_string(p)?,
                        encoding: DocumentEncoding::Utf8,
                        text_encoding: TextEncoding::Utf8 { bom: false },
                        file_identity: None,
                        loading_limits: limits,
                    })
                },
            )
            .expect("open host");
        OpenRouteOutcome::Paged(OpenedHostRoute {
            open,
            format_id: descriptor.id,
            plan,
            capabilities: descriptor.default_capabilities,
        })
    }
}

type OutcomeFactory = Arc<dyn Fn(&Path, LoadingPolicy) -> OpenRouteOutcome + Send + Sync>;

struct StubRouter {
    outcome_factory: OutcomeFactory,
}

impl WorkspaceOpenRouter for StubRouter {
    fn prepare_open_for(
        &self,
        _entry_point: OpenEntryPoint,
        path: &Path,
        policy: LoadingPolicy,
    ) -> OpenRouteOutcome {
        (self.outcome_factory)(path, policy)
    }
}

#[test]
fn format_menus_and_status_summary_enforce_canonical_four_mode_names_and_svg_tree_icon() {
    let zh = I18nStrings::zh_cn();
    let en = I18nStrings::en_us();

    for format in [
        FormatId::JSON,
        FormatId::JSON_LINES,
        FormatId::CSV,
        FormatId::TSV,
    ] {
        let zh_menu = build_format_top_level_menu(Some(format.clone()), None, &zh).expect("zh");
        let en_menu = build_format_top_level_menu(Some(format), None, &en).expect("en");
        let zh_labels: Vec<&str> = zh_menu
            .items
            .iter()
            .filter_map(|item| match item {
                MenuBarItem::Action { label, .. } => Some(label.as_ref()),
                _ => None,
            })
            .collect();
        let en_labels: Vec<&str> = en_menu
            .items
            .iter()
            .filter_map(|item| match item {
                MenuBarItem::Action { label, .. } => Some(label.as_ref()),
                _ => None,
            })
            .collect();
        assert!(zh_labels.contains(&"实时编辑"));
        assert!(!zh_labels.contains(&"结构视图"));
        assert!(!zh_labels.contains(&"表格视图"));
        assert!(!zh_labels.contains(&"记录视图"));
        assert!(!zh_labels.contains(&"JSON 图谱"));
        assert!(en_labels.contains(&"Live"));
        assert!(!en_labels.contains(&"Structure View"));
    }

    for (raw, expected_zh, expected_en) in [
        ("JSON 图谱", "实时编辑", "Live"),
        ("分屏 · JSON 图谱", "分屏", "Split"),
        ("源码与预览", "分屏", "Split"),
        ("实时渲染", "实时编辑", "Live"),
        ("SVG Preview", "预览", "Preview"),
        ("Image", "预览", "Preview"),
        ("Paged Source", "分页源码", "Paged Source"),
    ] {
        let snap = ChromeSnapshot {
            format_id: Some(FormatId::JSON),
            capabilities: DocumentCapabilities::structured(),
            available_modes: vec![DocumentModeOption::new(DocumentMode::Live, "Live")],
            status_bar: StatusBarContribution {
                mode_label: Some(raw.into()),
                ..StatusBarContribution::default()
            },
            ..ChromeSnapshot::default()
        };
        assert_eq!(
            summarize_status_bar_localized(&snap, &zh)
                .mode_label
                .as_deref(),
            Some(expected_zh)
        );
        assert_eq!(
            summarize_status_bar_localized(&snap, &en)
                .mode_label
                .as_deref(),
            Some(expected_en)
        );
    }

    assert_eq!(
        workspace_file_icon_for_path(Path::new("diagram.svg")),
        "icon/ui/image.svg"
    );
    assert_eq!(
        workspace_file_icon_for_path(Path::new("photo.png")),
        "icon/ui/image.svg"
    );
    assert_eq!(
        workspace_file_icon_for_path(Path::new("README.md")),
        "icon/workspace/markdown.svg"
    );
}

#[gpui::test]
fn paged_routing_uses_plain_text_fallback_and_open_failure_preserves_reason(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let huge_md = dir.path().join("huge.md");
    let zip_file = dir.path().join("archive.zip");
    std::fs::write(&huge_md, "# Huge Markdown\n".repeat(12)).expect("write");
    std::fs::write(&zip_file, b"PK\x03\x04").expect("write");

    let recorded = Arc::new(Mutex::new(Vec::<DocumentOpenRequest>::new()));
    let builtin = DocumentPluginRegistry::builtin_default();
    let mut registry = PluginFactoryRegistry::new();
    registry
        .register(Arc::new(RecordingFactory {
            descriptor: builtin.get("gmark.source").expect("source desc").clone(),
            format_ids: vec![FormatId::PLAIN_TEXT],
            requests: Arc::clone(&recorded),
            fail_with: None,
        }))
        .expect("register source");
    let mut media_desc = builtin.get("gmark.media").expect("media desc").clone();
    if let Some(mut open_failure_fmt) = media_desc.formats.first().cloned() {
        open_failure_fmt.id = FormatId::OPEN_FAILURE;
        media_desc.formats.push(open_failure_fmt);
    }
    registry
        .register(Arc::new(RecordingFactory {
            descriptor: media_desc,
            format_ids: vec![FormatId::OPEN_FAILURE],
            requests: Arc::clone(&recorded),
            fail_with: None,
        }))
        .expect("register open_failure");

    let real_router = PagedTestRouter {
        service: DocumentService::new(),
    };
    let fail_router = StubRouter {
        outcome_factory: Arc::new(|path, _| OpenRouteOutcome::Unsupported {
            path: path.to_path_buf(),
            extension: "zip".to_owned(),
            reason: UnsupportedReason::KnownBinaryContainer,
        }),
    };

    let (wb, vcx) =
        cx.add_window_view(|_window, cx| Workbench::with_factories(Arc::new(registry), cx));
    let tiny_resident_policy = LoadingPolicy {
        max_resident_bytes: Some(32),
        force_safe_source: false,
    };

    vcx.update(|window, cx| {
        wb.update(cx, |this, cx| {
            let paged_open = WorkspacePathOpen::new(huge_md.clone(), None, OpenEntryPoint::WorkspaceTree, tiny_resident_policy);
            let opened = this
                .open_path_via_router(paged_open, &real_router, window, cx)
                .expect("paged md must open via PLAIN_TEXT factory instead of failing");
            assert!(matches!(
                opened,
                WorkspaceOpenResult::OpenedNew { ref format_id, .. } if *format_id == FormatId::PLAIN_TEXT
            ));

            let fail_open = WorkspacePathOpen::new(zip_file.clone(), None, OpenEntryPoint::WorkspaceTree, LoadingPolicy::default());
            let failed = this
                .open_path_via_router(fail_open, &fail_router, window, cx)
                .expect("unsupported opens failure tab");
            assert!(matches!(failed, WorkspaceOpenResult::OpenedFailureTab { .. }));
        });
    });

    let reqs = recorded.lock().expect("lock");
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].format_id, FormatId::PLAIN_TEXT);
    assert_eq!(
        reqs[0].initial_view.as_ref().map(|v| v.as_str()),
        Some("paged-source")
    );
    assert_eq!(reqs[1].format_id, FormatId::OPEN_FAILURE);
    let payload = reqs[1]
        .view_state
        .as_ref()
        .and_then(|s| s.table_layout.as_ref())
        .expect("open_failure payload");
    assert_eq!(
        payload.get("failure_message").and_then(|v| v.as_str()),
        Some("Unsupported binary file type '.zip'")
    );
}

#[gpui::test]
fn workspace_action_sink_surfaces_errors_and_reads_live_loading_policy(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let broken_path = dir.path().join("broken.txt");
    std::fs::write(&broken_path, "hello").expect("write");

    let observed_bytes = Arc::new(Mutex::new(Vec::<u64>::new()));
    let observed_ref = Arc::clone(&observed_bytes);
    let router: Arc<dyn WorkspaceOpenRouter> = Arc::new(StubRouter {
        outcome_factory: Arc::new(move |path, policy| {
            observed_ref
                .lock()
                .expect("lock")
                .push(policy.effective_limits().max_resident_bytes);
            OpenRouteOutcome::Failed {
                path: path.to_path_buf(),
                format_id: FormatId::PLAIN_TEXT,
                message: "disk I/O exploded".to_owned(),
            }
        }),
    });

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    let sink = Workbench::workspace_action_sink_with_policy_provider(
        wb.downgrade(),
        router,
        Arc::new(GlobalLoadingPolicy::current),
    );

    vcx.update(|window, cx| {
        GlobalLoadingPolicy::set(
            LoadingPolicy {
                max_resident_bytes: Some(2 * 1024 * 1024),
                force_safe_source: false,
            },
            cx,
        );
        sink(
            WorkspaceAction::OpenPath {
                path: broken_path.clone(),
                target_pane: None,
            },
            window,
            cx,
        );
    });
    vcx.run_until_parked();

    vcx.read(|cx| {
        let snap = wb.read(cx).chrome_snapshot(cx);
        let (level, msg) = snap.notice.expect("error notice must not be swallowed");
        assert_eq!(level, NoticeLevel::Error);
        assert!(msg.contains("disk I/O exploded"));
    });
    assert_eq!(*observed_bytes.lock().expect("lock"), vec![2 * 1024 * 1024]);
}

#[gpui::test]
fn folder_drop_routes_to_workspace_without_drop_replace_modal(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let dropped_dirs = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let dropped_files = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let dirs_ref = Arc::clone(&dropped_dirs);
    let files_ref = Arc::clone(&dropped_files);

    let (wb, vcx) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    vcx.update(|window, cx| {
        let dirty_doc = MockDocData::new("dirty.md", "unsaved", None, true);
        let item = MockPaneItem::create(
            FormatId::MARKDOWN,
            DocumentCapabilities::markdown(),
            dirty_doc,
            "live",
            None,
            cx,
        );
        wb.update(cx, |this, cx| {
            this.open_item_in_focused_pane(item.into_any(), cx)
                .expect("open dirty tab");
            this.set_on_external_folder_drop(Arc::new(move |dirs, _w, _cx| {
                dirs_ref.lock().expect("lock").extend(dirs);
            }));
            this.set_on_external_drop(Arc::new(move |files, _, _, _, _w, _cx| {
                files_ref.lock().expect("lock").extend(files);
            }));
            this.handle_external_drop(vec![dir.path().to_path_buf()], window, cx);
            assert!(
                !this.overlays().has_modal(),
                "folder drop must never trigger DropReplaceModal even on dirty tabs"
            );
        });
    });

    assert_eq!(
        *dropped_dirs.lock().expect("lock"),
        vec![dir.path().to_path_buf()]
    );
    assert!(dropped_files.lock().expect("lock").is_empty());
}

#[gpui::test]
async fn update_panel_dismisses_on_escape_close_button_and_auto_dismiss(cx: &mut TestAppContext) {
    init_test_app(cx);
    let mut panel_out = None;
    let (wb, vcx) = cx.add_window_view(|_window, cx| {
        let mut wb = Workbench::new(cx);
        let panel = cx.new(UpdatePanelView::new);
        panel_out = Some(panel.clone());
        let slot =
            StandardChromeSlot::for_workbench(cx.entity().downgrade()).with_update_panel(panel);
        wb.set_chrome_slot(Box::new(slot), cx);
        wb
    });
    let panel = panel_out.expect("panel");
    vcx.simulate_resize(size(px(1024.0), px(680.0)));

    // 1. Escape on Workbench dismisses visible UpdatePanel.
    vcx.update(|window, cx| {
        panel.update(cx, |view, cx| {
            view.set_auto_dismiss_delay_in(Duration::from_secs(60), cx);
            view.set_state(UpdatePanelState::UnconfiguredDevBuild, cx);
        });
        assert!(panel.read(cx).state().is_visible());
        wb.update(cx, |this, cx| {
            assert_eq!(
                this.dismiss_escape(window, cx),
                OverlayDismissOutcome::DismissedTransient
            );
        });
        assert!(!panel.read(cx).state().is_visible());
    });

    // 2. Auto-dismiss hides informational state automatically, while Available stays open.
    let auto_dismissed = Arc::new(Mutex::new(false));
    let auto_ref = Arc::clone(&auto_dismissed);
    vcx.update(|_window, cx| {
        panel.update(cx, |view, cx| {
            view.set_on_auto_dismiss(Arc::new(move |_cx| {
                *auto_ref.lock().expect("lock") = true;
            }));
            view.set_auto_dismiss_delay_in(Duration::from_millis(20), cx);
            view.set_state(UpdatePanelState::UnconfiguredDevBuild, cx);
        });
    });
    vcx.background_executor
        .advance_clock(Duration::from_millis(50));
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(!panel.read(cx).state().is_visible());
        assert!(*auto_dismissed.lock().expect("lock"));
    });

    vcx.update(|_window, cx| {
        panel.update(cx, |view, cx| {
            view.set_state(
                UpdatePanelState::Available {
                    version: "9.9.9".into(),
                    notes: "release".into(),
                    can_self_install: true,
                    unsigned: false,
                },
                cx,
            );
        });
    });
    vcx.background_executor
        .advance_clock(Duration::from_millis(50));
    vcx.run_until_parked();
    vcx.read(|cx| {
        assert!(
            panel.read(cx).state().is_visible(),
            "actionable Available state must not auto-dismiss"
        );
    });
}
