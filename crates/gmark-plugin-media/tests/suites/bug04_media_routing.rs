// @author kongweiguang

//! BUG-04 closed-loop regression tests: `OpenRouter` + `MediaPluginFactory` + `Workbench`.
//!
//! Verifies `.svg` and `.png` open as `SvgPreviewView` / `ImagePreviewView` (never plain text)
//! across new open, `WorkspaceSession` v10 serialize/restore (with `WorkspaceSessionStore`
//! normalization), close + reopen closed tab, `fork_view`, and >16 MiB SVG paged delegation.

#[allow(dead_code)]
use crate::common;

use std::sync::Arc;

use anyhow::Result;
use gmark_application::{
    DocumentPluginDescriptor, DocumentPluginRegistry, OpenEntryPoint, OpenRouteOutcome,
};
use gmark_config::{AppDirs, WorkspaceSession, WorkspaceSessionStore};
use gmark_document_core::{DocumentBackendKind, DocumentViewId, FormatId, LoadingPolicy};
use gmark_plugin_media::{
    MEDIA_FORMAT_IDS, MEDIA_PLUGIN_ID, MediaPluginFactory, MediaRouteOpenResult, MediaRouteRequest,
    MediaViewKind, MediaViewState, OPEN_FAILURE_PLUGIN_ID, OpenFailurePluginFactory,
};
use gmark_workbench::{
    AnyPaneItem, CloseRequestOutcome, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory,
    PaneItemHandle, PaneSplitDirection, PluginFactoryRegistry, Workbench,
};
use gpui::{App, AppContext as _, TestAppContext, Window, px, size};

struct StubNonMediaFactory {
    descriptor: DocumentPluginDescriptor,
    format_ids: Vec<FormatId>,
}

impl StubNonMediaFactory {
    fn new(descriptor: DocumentPluginDescriptor) -> Self {
        let format_ids = descriptor
            .formats
            .iter()
            .map(|fmt| fmt.id.clone())
            .collect();
        Self {
            descriptor,
            format_ids,
        }
    }
}

impl DocumentPluginFactory for StubNonMediaFactory {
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
        _cx: &mut App,
    ) -> Result<AnyPaneItem> {
        anyhow::bail!(
            "BUG-04 regression: non-media stub should never receive media format '{}'",
            open.format_id
        )
    }
}

#[test]
fn media_plugin_factory_registers_and_validates_with_builtin_registry() {
    let descriptors = DocumentPluginRegistry::builtin_default();
    let mut registry = PluginFactoryRegistry::new();
    let media_factory = Arc::new(MediaPluginFactory::new());
    let open_failure_factory = Arc::new(OpenFailurePluginFactory::new());
    assert_eq!(MEDIA_FORMAT_IDS, [FormatId::IMAGE, FormatId::SVG]);
    assert_eq!(
        open_failure_factory.descriptor().id.as_ref(),
        OPEN_FAILURE_PLUGIN_ID
    );
    registry
        .register(media_factory)
        .expect("register MediaPluginFactory");
    registry
        .register(open_failure_factory)
        .expect("register OpenFailurePluginFactory");
    for descriptor in descriptors.all() {
        if descriptor.id == MEDIA_PLUGIN_ID || descriptor.id == OPEN_FAILURE_PLUGIN_ID {
            continue;
        }
        registry
            .register(Arc::new(StubNonMediaFactory::new(descriptor.clone())))
            .expect("register stub sibling factory");
    }
    registry
        .validate_content_factories(&descriptors)
        .expect("validate factories");
    assert!(registry.factory_for(FormatId::IMAGE).is_some());
    assert!(registry.factory_for(FormatId::SVG).is_some());
    assert!(registry.factory_for(FormatId::OPEN_FAILURE).is_some());
}

#[gpui::test]
async fn bug04_svg_and_png_preserve_media_views_across_open_session_restore_and_reopen(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let svg_path = dir.path().join("architecture.svg");
    let png_path = dir.path().join("transparent.png");
    std::fs::write(&svg_path, common::transparent_svg_bytes()).expect("write svg");
    common::write_transparent_png(&png_path);

    let router = common::build_test_open_router(None);
    let policy = LoadingPolicy::default();

    let mut factory_registry = PluginFactoryRegistry::new();
    let media_factory = Arc::new(MediaPluginFactory::new());
    factory_registry
        .register(media_factory.clone())
        .expect("register media factory");
    let factories = Arc::new(factory_registry);

    let (workbench, visual) = cx.add_window_view({
        let factories = Arc::clone(&factories);
        move |_window, cx| Workbench::with_factories(factories, cx)
    });
    visual.simulate_resize(size(px(1024.0), px(720.0)));

    // 1. New open via OpenRouter + MediaPluginFactory: both SVG and PNG route to media views.
    let svg_outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, &svg_path, policy);
    let png_outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, &png_path, policy);

    let (pane_id, svg_tab_id, png_tab_id, shared_svg_doc_id) = visual.update(|window, cx| {
        let MediaRouteOpenResult::Opened(svg_handle) =
            media_factory.open_from_route(svg_outcome, None, None, cx)
        else {
            panic!(".svg must open via MediaPluginFactory as SvgPreviewView");
        };
        assert_eq!(svg_handle.format_id(), FormatId::SVG);
        let shared_doc_id = svg_handle
            .shared_document_id(cx)
            .expect("resident SVG opened via OpenRouter preserves shared DocumentId");
        svg_handle
            .svg_view()
            .expect("svg view")
            .update(cx, |v, cx| v.set_zoom(2.25, cx));

        let MediaRouteRequest::Request(png_request) = MediaPluginFactory::request_for_route(
            png_outcome,
            OpenEntryPoint::WorkspaceTree,
            None,
            None,
        ) else {
            panic!(".png must produce a media DocumentOpenRequest");
        };
        let png_request = *png_request;
        assert_eq!(png_request.format_id, FormatId::IMAGE);
        assert_eq!(
            png_request.initial_view,
            Some(DocumentViewId::image_preview())
        );

        workbench.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            let svg_tab = wb
                .open_item_in_pane(pane, svg_handle.into_any_item(), true, cx)
                .expect("open svg item");
            let (_, png_tab) = wb
                .open_document(png_request, Some(pane), window, cx)
                .expect("open png document");
            // Zoom the PNG view independently to 1.75 via command + explicit zoom check.
            let png_item = wb.focused_item().expect("focused png");
            assert_eq!(png_item.format_id(), FormatId::IMAGE);
            assert!(png_item.capabilities(cx).read_only_forced);
            let _ = wb.dispatch_document_command(
                DocumentCommand::Custom("media.zoom_in".to_owned()),
                window,
                cx,
            );
            (pane, svg_tab, png_tab, shared_doc_id)
        })
    });

    // 2. Fork SVG view into a split pane: shares DocumentId, keeps independent zoom.
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            wb.set_active_tab(pane_id, svg_tab_id, window, cx)
                .expect("activate svg");
            let (split_pane, split_tab) = wb
                .split_focused(PaneSplitDirection::Right, true, None, window, cx)
                .expect("split fork svg");
            assert!(split_tab.is_some());
            let forked = wb.focused_item().expect("forked svg");
            assert_eq!(forked.format_id(), FormatId::SVG);
            assert_eq!(forked.shared_document_id(cx), Some(shared_svg_doc_id));
            let forked_state = MediaViewState::from_session_view_state(
                MediaViewKind::SvgPreview,
                Some(&forked.serialize_view_state(cx)),
            );
            assert!((forked_state.zoom - 2.25).abs() < 1e-3);
            // Close the forked split so session persistence focuses on the main pane tabs.
            assert_eq!(
                wb.request_close_tab(split_pane, split_tab.expect("split tab"), window, cx),
                CloseRequestOutcome::ClosedImmediately
            );
        });
    });

    // 3. Serialize WorkspaceSession through both serde_json AND WorkspaceSessionStore v10 normalization.
    let expected_png_zoom = workbench.read_with(visual, |wb, cx| {
        let leaf = wb.pane_tree().pane(pane_id).expect("pane");
        let entry = leaf
            .tabs()
            .iter()
            .find(|t| t.tab_id == png_tab_id)
            .expect("png tab");
        MediaViewState::from_session_view_state(
            MediaViewKind::ImagePreview,
            Some(&entry.item.serialize_view_state(cx)),
        )
        .zoom
    });
    assert!(expected_png_zoom > 1.0);

    let session = workbench.read_with(visual, |wb, cx| wb.serialize_session(cx));
    let state_dir = dir.path().join("state");
    let store = WorkspaceSessionStore::new(AppDirs::from_root(state_dir));
    store.upsert(&session).expect("persist v10 session");
    let loaded_sessions: Vec<WorkspaceSession> = store.read().expect("read persisted v10 session");
    assert_eq!(loaded_sessions.len(), 1);
    let persisted = &loaded_sessions[0];

    // 4. Restore via Workbench::restore_from_session + MediaPluginFactory::request_for_session_tab.
    let restored = visual.update(|window, cx| {
        cx.new(|cx| {
            Workbench::restore_from_session(
                persisted,
                Arc::clone(&factories),
                |tab| MediaPluginFactory::request_for_session_tab(tab, &router, policy),
                window,
                cx,
            )
            .expect("restore workbench with media tabs")
        })
    });

    visual.update(|window, cx| {
        restored.read_with(cx, |wb, cx| {
            let leaf = wb
                .pane_tree()
                .pane(wb.focused_pane_id())
                .expect("restored leaf");
            assert_eq!(leaf.tabs().len(), 2);
            let svg_entry = leaf
                .tabs()
                .iter()
                .find(|t| {
                    t.item
                        .file_path(cx)
                        .and_then(|p| p.file_name().map(|n| n.to_os_string()))
                        == svg_path.file_name().map(|n| n.to_os_string())
                })
                .expect("restored svg tab");
            let png_entry = leaf
                .tabs()
                .iter()
                .find(|t| {
                    t.item
                        .file_path(cx)
                        .and_then(|p| p.file_name().map(|n| n.to_os_string()))
                        == png_path.file_name().map(|n| n.to_os_string())
                })
                .expect("restored png tab");

            assert_eq!(svg_entry.item.format_id(), FormatId::SVG);
            assert_eq!(png_entry.item.format_id(), FormatId::IMAGE);
            // Restored SVG uses native 3-mode SvgDocumentView in Preview (read-only preview with mode switching).
            assert!(!svg_entry.item.capabilities(cx).editable);
            assert!(svg_entry.item.capabilities(cx).supports_view_modes);
            assert!(png_entry.item.capabilities(cx).read_only_forced);

            let restored_svg = MediaViewState::from_session_view_state(
                MediaViewKind::SvgPreview,
                Some(&svg_entry.item.serialize_view_state(cx)),
            );
            let restored_png = MediaViewState::from_session_view_state(
                MediaViewKind::ImagePreview,
                Some(&png_entry.item.serialize_view_state(cx)),
            );
            assert!((restored_svg.zoom - 2.25).abs() < 1e-3);
            assert!((restored_png.zoom - expected_png_zoom).abs() < 1e-3);
        });

        // 5. Close both tabs and reopen via OpenEntryPoint::ReopenClosedTab: never degrades to plain text.
        restored.update(cx, |wb, cx| {
            let pane = wb.focused_pane_id();
            let tab_ids: Vec<_> = wb
                .pane_tree()
                .pane(pane)
                .expect("leaf")
                .tabs()
                .iter()
                .map(|t| t.tab_id)
                .collect();
            for tab_id in tab_ids {
                assert_eq!(
                    wb.request_close_tab(pane, tab_id, window, cx),
                    CloseRequestOutcome::ClosedImmediately
                );
            }
            let closed = wb.closed_tabs().to_vec();
            assert_eq!(closed.len(), 2);
            for record in closed {
                let request = MediaPluginFactory::request_for_closed_tab(&record, &router, policy);
                assert_ne!(
                    request.format_id,
                    FormatId::PLAIN_TEXT,
                    "reopened media tab must never degrade to plain text"
                );
                wb.open_document(request, Some(pane), window, cx)
                    .expect("reopen media tab");
            }
            let reopened = wb.pane_tree().pane(pane).expect("reopened leaf");
            assert_eq!(reopened.tabs().len(), 2);
            assert!(
                reopened
                    .tabs()
                    .iter()
                    .any(|t| t.item.format_id() == FormatId::SVG)
            );
            assert!(
                reopened
                    .tabs()
                    .iter()
                    .any(|t| t.item.format_id() == FormatId::IMAGE)
            );
        });
    });
}

#[gpui::test]
async fn oversized_svg_over_16_mib_degrades_via_open_router_to_paged_source_delegation(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let huge_svg = dir.path().join("huge.svg");
    std::fs::write(&huge_svg, common::transparent_svg_bytes()).expect("write huge svg stub");

    let over_16_mib = 16 * 1024 * 1024 + 1;
    let router = common::build_test_open_router(Some(over_16_mib));
    let outcome = router.prepare_open_for(
        OpenEntryPoint::WorkspaceTree,
        &huge_svg,
        LoadingPolicy::default(),
    );

    let factory = MediaPluginFactory::new();
    cx.update(|cx| {
        let MediaRouteOpenResult::Delegated(outcome) =
            factory.open_from_route(outcome, None, None, cx)
        else {
            panic!(
                ">16 MiB SVG must degrade to OpenRouteOutcome::Paged and delegate to plugin-source"
            );
        };
        let OpenRouteOutcome::Paged(paged) = *outcome else {
            panic!(
                ">16 MiB SVG must degrade to OpenRouteOutcome::Paged and delegate to plugin-source"
            );
        };
        assert_eq!(paged.format_id, FormatId::SVG);
        assert_eq!(paged.plan.backend, DocumentBackendKind::Paged);
        assert_eq!(paged.plan.initial_view, DocumentViewId::source());
    });
}

#[gpui::test]
async fn cross_lane_ico_routing_and_svg_preview_split_commands_and_status_hints(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let ico_path = dir.path().join("app.ico");
    let svg_path = dir.path().join("diagram.svg");
    let ico_img = image::ImageBuffer::from_pixel(16, 16, image::Rgba([0x25u8, 0x63, 0xeb, 0xff]));
    ico_img
        .save_with_format(&ico_path, image::ImageFormat::Ico)
        .expect("write valid ico");
    std::fs::write(&svg_path, common::transparent_svg_bytes()).expect("write svg");

    let router = common::build_test_open_router(None);
    let factory = MediaPluginFactory::new();
    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(1024.0), px(720.0)));

    // 1. `.ico` through OpenRouter -> MediaPluginFactory -> ImagePreviewView + 4-mode status hints
    let ico_outcome = router.prepare_open_for(
        OpenEntryPoint::WorkspaceTree,
        &ico_path,
        LoadingPolicy::default(),
    );
    assert!(matches!(ico_outcome, OpenRouteOutcome::Image(_)));
    let ico_handle =
        visual.update(
            |_window, cx| match factory.open_from_route(ico_outcome, None, None, cx) {
                MediaRouteOpenResult::Opened(handle) => handle,
                MediaRouteOpenResult::Delegated(_) => panic!(".ico must open in ImagePreviewView"),
            },
        );
    assert!(ico_handle.image_view().is_some());

    let svg_outcome = router.prepare_open_for(
        OpenEntryPoint::WorkspaceTree,
        &svg_path,
        LoadingPolicy::default(),
    );
    let svg_handle =
        visual.update(
            |_window, cx| match factory.open_from_route(svg_outcome, None, None, cx) {
                MediaRouteOpenResult::Opened(handle) => handle,
                MediaRouteOpenResult::Delegated(_) => {
                    panic!("small .svg must open in SvgDocumentView")
                }
            },
        );
    assert!(svg_handle.svg_document_view().is_some());

    let strings = gmark_ui::i18n::I18nStrings::zh_cn();
    workbench.update(visual, |wb, cx| {
        let pane = wb.focused_pane_id();
        wb.open_item_in_pane(pane, ico_handle.into_any_item(), true, cx)
            .expect("open ico item");
        let ico_snap = wb.chrome_snapshot(cx);
        assert_eq!(ico_snap.format_id, Some(FormatId::IMAGE));
        assert_eq!(ico_snap.status_bar.language_label.as_deref(), Some("ICO"));
        let ico_picker =
            gmark_workbench::chrome::build_view_mode_picker_overlay_localized(&ico_snap, &strings);
        assert_eq!(ico_picker.options.len(), 4);
        assert!(ico_picker.options[0].disabled && ico_picker.options[1].disabled);
        assert!(ico_picker.options[2].disabled && !ico_picker.options[3].disabled);
        assert!(ico_picker.option_tooltips[0].is_some());

        wb.open_item_in_pane(pane, svg_handle.into_any_item(), true, cx)
            .expect("open svg item");
        let svg_preview_snap = wb.chrome_snapshot(cx);
        let svg_picker = gmark_workbench::chrome::build_view_mode_picker_overlay_localized(
            &svg_preview_snap,
            &strings,
        );
        assert_eq!(svg_picker.options.len(), 4);
        assert!(svg_picker.options[0].disabled);
        assert!(
            svg_picker.option_tooltips[0]
                .as_deref()
                .is_some_and(|tip| tip.contains("SVG"))
        );
        assert!(!svg_picker.options[1].disabled);
        assert!(!svg_picker.options[2].disabled);
        assert!(!svg_picker.options[3].disabled);
    });

    // 2. Preview-mode conflict/encoding commands pass through to SourceSurfaceView, and Split hints work
    visual.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            for raw in [
                "document:keep_original_encoding",
                "document:convert_encoding_utf8",
                "document:overwrite_disk",
            ] {
                let res = wb.dispatch_document_command(
                    DocumentCommand::Custom(raw.to_owned()),
                    window,
                    cx,
                );
                assert!(
                    matches!(res, gmark_workbench::CommandDispatchResult::Handled),
                    "SvgDocumentView Preview mode must forward '{raw}' to SourceSurfaceView, got {res:?}"
                );
            }
            let split_res = wb.dispatch_document_command(
                DocumentCommand::SetViewMode("split".to_owned()),
                window,
                cx,
            );
            assert!(matches!(
                split_res,
                gmark_workbench::CommandDispatchResult::Handled
            ));
            let split_snap = wb.chrome_snapshot(cx);
            let split_picker = gmark_workbench::chrome::build_view_mode_picker_overlay_localized(
                &split_snap,
                &strings,
            );
            assert!(split_picker.options[0].disabled && split_picker.option_tooltips[0].is_some());
            assert!(!split_picker.options[2].disabled);
        });
    });
}
