// @author kongweiguang

//! Tests for the separated `OpenFailurePluginFactory` (`gmark.open_failure`),
//! strict format separation from `MediaPluginFactory` (`gmark.media`), and
//! `OpenFailureView` parsing/rendering for `plugin_disabled` payloads.

#[allow(dead_code)]
use crate::common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use gmark_application::OpenEntryPoint;
use gmark_config::WorkspaceSessionPaneViewState;
use gmark_document_core::FormatId;
use gmark_plugin_media::{
    MEDIA_FORMAT_IDS, MEDIA_PLUGIN_ID, MediaHostHooks, MediaPluginFactory, OPEN_FAILURE_FORMAT_IDS,
    OPEN_FAILURE_PLUGIN_ID, OpenFailurePluginFactory, OpenFailureView, PluginDisabledInfo,
    media_plugin_descriptor, open_failure_plugin_descriptor, parse_plugin_disabled_payload,
};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{DocumentOpenRequest, DocumentPluginFactory, PaneItemId, Workbench};
use gpui::{TestAppContext, px, size};

#[test]
fn media_and_open_failure_factories_have_strictly_disjoint_formats_and_ids() {
    let media = MediaPluginFactory::new();
    let media_desc = media_plugin_descriptor();
    assert_eq!(media_desc.id.as_ref(), MEDIA_PLUGIN_ID);
    assert_eq!(MEDIA_FORMAT_IDS, [FormatId::IMAGE, FormatId::SVG]);
    assert_eq!(media.format_ids(), &[FormatId::IMAGE, FormatId::SVG]);
    assert!(
        media_desc
            .formats
            .iter()
            .all(|f| f.id != FormatId::OPEN_FAILURE)
    );

    let failure = OpenFailurePluginFactory::new();
    let failure_desc = open_failure_plugin_descriptor();
    assert_eq!(OPEN_FAILURE_PLUGIN_ID, gmark_config::OPEN_FAILURE_PLUGIN_ID);
    assert_eq!(OPEN_FAILURE_PLUGIN_ID, "gmark.open_failure");
    assert_eq!(failure_desc.id.as_ref(), "gmark.open_failure");
    assert_eq!(OPEN_FAILURE_FORMAT_IDS, [FormatId::OPEN_FAILURE]);
    assert_eq!(failure.format_ids(), &[FormatId::OPEN_FAILURE]);
    assert_eq!(failure_desc.formats.len(), 1);
    assert_eq!(failure_desc.formats[0].id, FormatId::OPEN_FAILURE);
}

#[test]
fn parse_plugin_disabled_payload_handles_object_string_and_tag_shapes() {
    let obj_state = WorkspaceSessionPaneViewState {
        view_mode: Some("preview".to_owned()),
        table_layout: Some(serde_json::json!({
            "plugin": "gmark.open_failure",
            "version": 1,
            "kind": "open_failure",
            "failure_kind": { "plugin_disabled": { "plugin_id": "gmark.pdf", "plugin_name": "PDF Reader" } },
            "failure_message": "PDF plugin is disabled",
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    assert_eq!(
        parse_plugin_disabled_payload(Some(&obj_state)),
        Some((
            PluginDisabledInfo {
                plugin_id: "gmark.pdf".to_owned(),
                plugin_name: Some("PDF Reader".to_owned()),
            },
            Some("PDF plugin is disabled".to_owned()),
        ))
    );

    let str_state = WorkspaceSessionPaneViewState {
        table_layout: Some(serde_json::json!({
            "plugin": "gmark.media",
            "kind": "open_failure",
            "failure_kind": { "plugin_disabled": "gmark.media" },
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    assert_eq!(
        parse_plugin_disabled_payload(Some(&str_state)),
        Some((
            PluginDisabledInfo {
                plugin_id: "gmark.media".to_owned(),
                plugin_name: None,
            },
            None,
        ))
    );

    let tag_state = WorkspaceSessionPaneViewState {
        table_layout: Some(serde_json::json!({
            "kind": "open_failure",
            "failure_kind": "plugin_disabled",
            "plugin_id": "gmark.typst",
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    assert_eq!(
        parse_plugin_disabled_payload(Some(&tag_state)),
        Some((
            PluginDisabledInfo {
                plugin_id: "gmark.typst".to_owned(),
                plugin_name: None,
            },
            None,
        ))
    );

    let other_state = WorkspaceSessionPaneViewState {
        table_layout: Some(serde_json::json!({
            "plugin": "gmark.media",
            "kind": "open_failure",
            "failure_kind": { "binary_unsupported": { "extension": "zip" } },
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    assert_eq!(parse_plugin_disabled_payload(Some(&other_state)), None);

    // Must never confuse envelope `plugin` field with the disabled plugin id when `plugin_id` is absent.
    let envelope_only_tag = WorkspaceSessionPaneViewState {
        table_layout: Some(serde_json::json!({
            "plugin": "gmark.open_failure",
            "kind": "open_failure",
            "failure_kind": "plugin_disabled",
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    assert_eq!(
        parse_plugin_disabled_payload(Some(&envelope_only_tag)),
        Some((
            PluginDisabledInfo {
                plugin_id: String::new(),
                plugin_name: None,
            },
            None,
        ))
    );
    let envelope_only_obj = WorkspaceSessionPaneViewState {
        table_layout: Some(serde_json::json!({
            "plugin": "gmark.open_failure",
            "kind": "open_failure",
            "failure_kind": { "plugin_disabled": { "plugin": "gmark.media" } },
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    assert_eq!(
        parse_plugin_disabled_payload(Some(&envelope_only_obj)),
        Some((
            PluginDisabledInfo {
                plugin_id: String::new(),
                plugin_name: None,
            },
            None,
        ))
    );
}

#[test]
fn open_failure_view_state_decodes_both_media_and_open_failure_envelopes() {
    use gmark_plugin_media::{MediaViewKind, MediaViewState, OpenFailureKind};

    let serialized =
        MediaViewState::open_failure(OpenFailureKind::NotFound, "missing file".to_owned())
            .to_session_view_state();
    assert_eq!(
        serialized
            .table_layout
            .as_ref()
            .and_then(|v| v.get("plugin"))
            .and_then(|v| v.as_str()),
        Some(OPEN_FAILURE_PLUGIN_ID)
    );
    let decoded_new =
        MediaViewState::from_session_view_state(MediaViewKind::OpenFailure, Some(&serialized));
    assert_eq!(decoded_new.failure_kind, Some(OpenFailureKind::NotFound));
    assert_eq!(decoded_new.failure_message.as_deref(), Some("missing file"));

    let legacy_state = WorkspaceSessionPaneViewState {
        view_mode: Some("preview".to_owned()),
        table_layout: Some(serde_json::json!({
            "plugin": "gmark.media",
            "version": 1,
            "kind": "open_failure",
            "failure_kind": "corrupted",
            "failure_message": "legacy failure",
        })),
        ..WorkspaceSessionPaneViewState::default()
    };
    let decoded_legacy =
        MediaViewState::from_session_view_state(MediaViewKind::OpenFailure, Some(&legacy_state));
    assert_eq!(
        decoded_legacy.failure_kind,
        Some(OpenFailureKind::Corrupted)
    );
    assert_eq!(
        decoded_legacy.failure_message.as_deref(),
        Some("legacy failure")
    );
}

#[test]
fn request_for_route_builds_canonical_plugin_disabled_payload() {
    use gmark_application::{OpenRouteOutcome, UnsupportedReason};
    use gmark_plugin_media::MediaRouteRequest;

    let outcome = OpenRouteOutcome::Unsupported {
        path: PathBuf::from("manual.pdf"),
        extension: "pdf".to_owned(),
        reason: UnsupportedReason::PluginDisabled {
            plugin_id: "gmark.pdf".to_owned(),
            format_id: FormatId::PDF,
        },
    };
    let MediaRouteRequest::Request(request) =
        MediaPluginFactory::request_for_route(outcome, OpenEntryPoint::WorkspaceTree, None, None)
    else {
        panic!("expected Request for PluginDisabled");
    };
    assert_eq!(request.format_id, FormatId::OPEN_FAILURE);
    let plugin = request
        .view_state
        .as_ref()
        .and_then(|s| s.table_layout.as_ref())
        .and_then(|v| v.get("plugin"))
        .and_then(|v| v.as_str());
    assert_eq!(plugin, Some(OPEN_FAILURE_PLUGIN_ID));
    assert_eq!(
        parse_plugin_disabled_payload(request.view_state.as_ref()),
        Some((
            PluginDisabledInfo {
                plugin_id: "gmark.pdf".to_owned(),
                plugin_name: None,
            },
            None,
        ))
    );
}

#[gpui::test]
async fn open_failure_factory_creates_plugin_disabled_item_and_media_rejects_it(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let media_factory = MediaPluginFactory::new();
    let failure_factory = OpenFailurePluginFactory::new();
    let expected_id = PaneItemId::new();
    let request = DocumentOpenRequest {
        format_id: FormatId::OPEN_FAILURE,
        path: Some(PathBuf::from("photo.png")),
        recovery_id: None,
        initial_view: None,
        view_state: Some(WorkspaceSessionPaneViewState {
            view_mode: Some("preview".to_owned()),
            table_layout: Some(serde_json::json!({
                "plugin": "gmark.media",
                "version": 1,
                "kind": "open_failure",
                "failure_kind": { "plugin_disabled": { "plugin_id": "gmark.media" } },
                "failure_message": "Media & SVG plugin is currently disabled.",
            })),
            ..WorkspaceSessionPaneViewState::default()
        }),
        entry_point: OpenEntryPoint::WorkspaceTree,
        item_id: Some(expected_id),
    };

    let (workbench, visual) = cx.add_window_view(|_window, cx| Workbench::new(cx));
    visual.simulate_resize(size(px(960.0), px(640.0)));
    visual.update(|window, cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        assert!(
            media_factory
                .create_item(request.clone(), window, cx)
                .is_err(),
            "MediaPluginFactory must reject FormatId::OPEN_FAILURE"
        );
        let item = failure_factory
            .create_item(request, window, cx)
            .expect("OpenFailurePluginFactory must accept FormatId::OPEN_FAILURE");
        assert_eq!(item.format_id(), FormatId::OPEN_FAILURE);
        assert_eq!(item.item_id(), expected_id);

        let serialized = item.serialize_view_state(cx);
        assert_eq!(
            serialized
                .table_layout
                .as_ref()
                .and_then(|v| v.get("plugin"))
                .and_then(|v| v.as_str()),
            Some(OPEN_FAILURE_PLUGIN_ID),
            "serialize_view_state must standardize envelope plugin to OPEN_FAILURE_PLUGIN_ID"
        );
        assert_eq!(
            parse_plugin_disabled_payload(Some(&serialized)),
            Some((
                PluginDisabledInfo {
                    plugin_id: "gmark.media".to_owned(),
                    plugin_name: None,
                },
                Some("Media & SVG plugin is currently disabled.".to_owned()),
            ))
        );

        let forked = item
            .fork_view(window, cx)
            .expect("fork plugin_disabled view");
        let forked_state = forked.serialize_view_state(cx);
        assert_eq!(
            parse_plugin_disabled_payload(Some(&forked_state)),
            Some((
                PluginDisabledInfo {
                    plugin_id: "gmark.media".to_owned(),
                    plugin_name: None,
                },
                Some("Media & SVG plugin is currently disabled.".to_owned()),
            ))
        );

        workbench.update(cx, |wb, cx| {
            wb.open_item_in_focused_pane(item, cx)
                .expect("open plugin_disabled failure tab");
        });
        window.draw(cx).clear(cx);
    });

    assert!(visual.debug_bounds("file-open-failure").is_some());
    assert!(visual.debug_bounds("file-open-failure-title").is_some());
    assert!(
        visual
            .debug_bounds("file-open-failure-plugin-disabled-hint")
            .is_some()
    );
    assert!(visual.debug_bounds("file-open-failure-retry").is_some());

    // Reject non-open-failure formats on OpenFailurePluginFactory.
    let img_request = DocumentOpenRequest::for_path(
        FormatId::IMAGE,
        PathBuf::from("a.png"),
        OpenEntryPoint::WorkspaceTree,
    );
    visual.update(|window, cx| {
        assert!(
            failure_factory
                .create_item(img_request, window, cx)
                .is_err()
        );
    });
}

#[gpui::test]
async fn open_failure_view_plugin_disabled_renders_both_locales_and_forwards_item_id_on_retry(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let retried: Arc<Mutex<Vec<(PaneItemId, PathBuf)>>> = Arc::new(Mutex::new(Vec::new()));
    let retried_cb = Arc::clone(&retried);
    let opened_settings: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let settings_cb = Arc::clone(&opened_settings);
    let hooks = MediaHostHooks {
        on_open_failure_retry: Some(Arc::new(move |item_id, path, _window, _cx| {
            retried_cb.lock().expect("retried").push((item_id, path));
            Ok(())
        })),
        on_open_plugin_settings: Some(Arc::new(move |plugin_id, _window, _cx| {
            settings_cb
                .lock()
                .expect("settings")
                .push(plugin_id.to_owned());
        })),
        ..MediaHostHooks::default()
    };

    let expected_id = PaneItemId::new();
    let target_path = PathBuf::from("report.pdf");
    let (view, visual) = cx.add_window_view({
        let target_path = target_path.clone();
        move |_window, cx| {
            I18nManager::init_with_language_id(cx, "zh-CN");
            OpenFailureView::with_plugin_disabled(
                expected_id,
                target_path,
                PluginDisabledInfo {
                    plugin_id: "gmark.pdf".to_owned(),
                    plugin_name: None,
                },
                "plugin 'gmark.pdf' is disabled for format 'pdf'".to_owned(),
                hooks,
                cx,
            )
        }
    });
    visual.simulate_resize(size(px(960.0), px(640.0)));
    visual.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        visual
            .debug_bounds("file-open-failure-open-settings")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("file-open-failure-plugin-disabled-hint")
            .is_some()
    );
    assert!(visual.debug_bounds("file-open-failure-retry").is_some());

    visual.update(|window, cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            assert_eq!(v.item_id(), expected_id);
            v.trigger_open_plugin_settings(window, cx);
            v.trigger_retry(window, cx);
        });
    });
    visual.run_until_parked();

    assert!(
        visual
            .debug_bounds("file-open-failure-open-settings")
            .is_some()
    );
    assert!(
        visual
            .debug_bounds("file-open-failure-plugin-disabled-hint")
            .is_some()
    );
    assert_eq!(
        opened_settings.lock().expect("settings").as_slice(),
        &["gmark.pdf".to_owned()]
    );
    assert_eq!(
        retried.lock().expect("retried").as_slice(),
        &[(expected_id, target_path)]
    );
}
