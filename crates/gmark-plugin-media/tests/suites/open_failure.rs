// @author kongweiguang

//! Tests for `OpenFailureView`: error classification, real tab hosting, isolated local action
//! errors, stable keyboard focus order, and non-reentrant close/retry/system actions.

#[allow(dead_code)]
use crate::common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::bail;
use gmark_application::{OpenEntryPoint, OpenRouteOutcome};
use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_plugin_media::{
    MediaHostHooks, MediaPluginFactory, MediaRouteOpenResult, OpenFailureKind, OpenFailureView,
};
use gmark_workbench::{
    PaneItemEvent, PaneItemHandle, PaneItemId, PluginFactoryRegistry, Workbench,
};
use gpui::{TestAppContext, px, size};

#[test]
fn failure_classifier_distinguishes_missing_permission_binary_corrupted_and_oversized() {
    assert_eq!(
        OpenFailureKind::classify("No such file or directory", None),
        OpenFailureKind::NotFound
    );
    assert_eq!(
        OpenFailureKind::classify("Permission denied (os error 13)", None),
        OpenFailureKind::PermissionDenied
    );
    assert_eq!(
        OpenFailureKind::classify("Access is denied. (os error 5)", None),
        OpenFailureKind::PermissionDenied
    );
    assert_eq!(
        OpenFailureKind::classify(
            "file is binary or uses an unsupported text encoding",
            Some("bin".to_owned())
        ),
        OpenFailureKind::BinaryUnsupported {
            extension: Some("bin".to_owned())
        }
    );
    assert_eq!(
        OpenFailureKind::classify(
            "failed to decode image: invalid PNG header",
            Some("png".to_owned())
        ),
        OpenFailureKind::Corrupted
    );
    assert_eq!(
        OpenFailureKind::classify(
            "image contains 999999999 pixels, exceeding the preview limit",
            None
        ),
        OpenFailureKind::Oversized
    );
}

#[gpui::test]
async fn open_failure_covers_binary_missing_permission_and_corrupted_branches_in_real_tabs(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let zip_path = dir.path().join("archive.zip");
    let missing_png = dir.path().join("missing.png");
    let corrupted_png = dir.path().join("corrupted.png");
    let restricted_path = dir.path().join("secret.md");
    std::fs::write(&zip_path, b"PK\x03\x04binary").expect("write zip");
    std::fs::write(&corrupted_png, b"not-a-valid-png").expect("write corrupted png");

    let system_actions = Arc::new(common::RecordingSystemActionPort::default());
    let retried: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
    let retried_cb = Arc::clone(&retried);
    let closed_items: Arc<Mutex<Vec<PaneItemId>>> = Arc::new(Mutex::new(Vec::new()));
    let closed_cb = Arc::clone(&closed_items);

    let hooks = MediaHostHooks {
        system_actions: system_actions.clone(),
        event_sink: Some(Arc::new(move |event, _window, _cx| {
            if let PaneItemEvent::RequestClose { item_id } = event
                && let Ok(mut guard) = closed_cb.lock()
            {
                guard.push(item_id);
            }
        })),
        on_open_failure_retry: Some(Arc::new(move |_item_id, path, _window, _cx| {
            if let Ok(mut guard) = retried_cb.lock() {
                guard.push(path);
            }
            bail!("still inaccessible on disk")
        })),
        on_acquire_svg_lease: None,
        on_svg_switch_to_source: None,
        ..MediaHostHooks::default()
    };

    let factory = Arc::new(MediaPluginFactory::with_hooks(hooks));
    let mut registry = PluginFactoryRegistry::new();
    registry
        .register(factory.clone())
        .expect("register media factory");
    let (workbench, visual) =
        cx.add_window_view(move |_window, cx| Workbench::with_factories(Arc::new(registry), cx));
    visual.simulate_resize(size(px(960.0), px(640.0)));

    let router = common::build_test_open_router(None);
    let policy = LoadingPolicy::default();

    // 1. Known binary container (.zip) -> OpenFailureView (BinaryUnsupported)
    let zip_outcome = router.prepare_open_for(OpenEntryPoint::WorkspaceTree, &zip_path, policy);
    assert!(matches!(zip_outcome, OpenRouteOutcome::Unsupported { .. }));

    // 2. Missing image (.png) -> OpenFailureView (NotFound)
    let missing_outcome =
        router.prepare_open_for(OpenEntryPoint::WorkspaceTree, &missing_png, policy);
    assert!(matches!(missing_outcome, OpenRouteOutcome::Failed { .. }));

    let (zip_view, permission_view, corrupted_view) = visual.update(|_window, cx| {
        let MediaRouteOpenResult::Opened(zip_handle) =
            factory.open_from_route(zip_outcome, None, None, cx)
        else {
            panic!("zip should produce OpenFailure");
        };
        let MediaRouteOpenResult::Opened(missing_handle) =
            factory.open_from_route(missing_outcome, None, None, cx)
        else {
            panic!("missing png should produce OpenFailure");
        };
        let permission_handle = factory.create_open_failure(
            restricted_path.clone(),
            OpenFailureKind::PermissionDenied,
            "Permission denied while opening file".to_owned(),
            None,
            cx,
        );
        let corrupted_handle = factory.create_open_failure(
            corrupted_png.clone(),
            OpenFailureKind::Corrupted,
            "failed to decode image: invalid PNG signature".to_owned(),
            None,
            cx,
        );

        assert_eq!(zip_handle.format_id(), FormatId::OPEN_FAILURE);
        assert_eq!(missing_handle.format_id(), FormatId::OPEN_FAILURE);
        assert!(zip_handle.capabilities(cx).read_only_forced);
        assert!(zip_handle.accessibility_snapshot(cx).error.is_some());

        let zip_view = zip_handle.open_failure_view().expect("zip view").clone();
        let permission_view = permission_handle
            .open_failure_view()
            .expect("permission view")
            .clone();
        let corrupted_view = corrupted_handle
            .open_failure_view()
            .expect("corrupted view")
            .clone();

        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(zip_handle.into_any_item(), cx)
                .expect("open zip failure tab");
            wb.open_item_in_focused_pane(missing_handle.into_any_item(), cx)
                .expect("open missing failure tab");
            wb.open_item_in_focused_pane(permission_handle.into_any_item(), cx)
                .expect("open permission failure tab");
            wb.open_item_in_focused_pane(corrupted_handle.into_any_item(), cx)
                .expect("open corrupted failure tab");
        });
        (zip_view, permission_view, corrupted_view)
    });

    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(visual.debug_bounds("file-open-failure").is_some());
    assert!(visual.debug_bounds("file-open-failure-retry").is_some());
    assert!(
        visual
            .debug_bounds("file-open-failure-open-system")
            .is_some()
    );
    assert!(visual.debug_bounds("file-open-failure-reveal").is_some());
    assert!(visual.debug_bounds("file-open-failure-close").is_some());

    // Confirm all 4 failure tabs coexist cleanly and failure kinds match.
    assert_eq!(
        workbench.read_with(visual, |wb, _| {
            wb.pane_tree()
                .pane(wb.focused_pane_id())
                .expect("leaf")
                .tabs()
                .len()
        }),
        4
    );
    assert!(matches!(
        zip_view.read_with(visual, |v, _| v.kind().clone()),
        OpenFailureKind::BinaryUnsupported { .. }
    ));
    assert_eq!(
        permission_view.read_with(visual, |v, _| v.kind().clone()),
        OpenFailureKind::PermissionDenied
    );
    assert_eq!(
        corrupted_view.read_with(visual, |v, _| v.kind().clone()),
        OpenFailureKind::Corrupted
    );

    // Trigger Retry (configured to fail) on corrupted_view; error stays strictly local to that view.
    visual.update(|window, cx| {
        corrupted_view.update(cx, |v, cx| v.trigger_retry(window, cx));
    });
    visual.run_until_parked();
    assert_eq!(
        corrupted_view.read_with(visual, |v, _| v.action_error().map(str::to_owned)),
        Some("still inaccessible on disk".to_owned())
    );
    assert_eq!(
        permission_view.read_with(visual, |v, _| v.action_error().map(str::to_owned)),
        None,
        "local action error must not pollute sibling tabs"
    );
    assert!(
        workbench.read_with(visual, |wb, _| wb.last_notice().is_none()),
        "local failure action error must not pollute global workbench notice"
    );

    // Trigger system open, reveal, and close actions.
    visual.update(|window, cx| {
        corrupted_view.update(cx, |v, cx| v.trigger_open_with_system(cx));
        corrupted_view.update(cx, |v, cx| v.trigger_reveal_in_file_manager(cx));
        corrupted_view.update(cx, |v, cx| v.trigger_close(window, cx));
    });
    visual.run_until_parked();

    assert_eq!(
        retried.lock().expect("retried").as_slice(),
        std::slice::from_ref(&corrupted_png)
    );
    assert_eq!(
        system_actions.opened.lock().expect("opened").as_slice(),
        std::slice::from_ref(&corrupted_png)
    );
    assert_eq!(
        system_actions.revealed.lock().expect("revealed").as_slice(),
        std::slice::from_ref(&corrupted_png)
    );
    assert_eq!(closed_items.lock().expect("closed").len(), 1);
}

#[gpui::test]
async fn open_failure_keyboard_focus_order_is_stable(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    let system_actions = Arc::new(common::RecordingSystemActionPort::default());
    let hooks = MediaHostHooks {
        system_actions: system_actions.clone(),
        ..MediaHostHooks::default()
    };
    let path = PathBuf::from("broken.bin");
    let (view, visual) = cx.add_window_view({
        let path = path.clone();
        move |_window, cx| {
            OpenFailureView::new(
                PaneItemId::new(),
                path,
                OpenFailureKind::BinaryUnsupported {
                    extension: Some("bin".to_owned()),
                },
                "Unsupported binary file".to_owned(),
                hooks,
                cx,
            )
        }
    });
    visual.simulate_resize(size(px(800.0), px(600.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));

    let handles = view.read_with(visual, |v, _| v.action_focus_handles().clone());
    visual.update(|window, cx| {
        for (idx, handle) in handles.iter().enumerate() {
            window.focus(handle, cx);
            assert!(
                handle.is_focused(window),
                "open failure button handle {idx} must be focusable"
            );
        }
    });

    // Activate OpenWithSystem (index 1) via Enter and Reveal (index 2) via Space.
    visual.update(|window, cx| window.focus(&handles[1], cx));
    visual.simulate_keystrokes("enter");
    visual.update(|window, cx| window.focus(&handles[2], cx));
    visual.simulate_keystrokes("space");
    visual.run_until_parked();

    assert_eq!(
        system_actions.opened.lock().expect("opened").as_slice(),
        std::slice::from_ref(&path)
    );
    assert_eq!(
        system_actions.revealed.lock().expect("revealed").as_slice(),
        std::slice::from_ref(&path)
    );
}
