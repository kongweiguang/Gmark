// @author kongweiguang

//! Regression tests for `gmark-plugin-source`:
//! - Large-font `source_row_height_px` scales with real font size (no 16px rem clipping at 24px);
//! - Explicit construction-time `config.folding_enabled == false` is preserved even when global
//!   `SourceEditorSettings` enables `code_folding`;
//! - `DocumentOpenRequest` tagged with `"paged-source"` opens via the Paged fallback backend.

#[allow(dead_code)]
use crate::common;

use gmark_application::OpenEntryPoint;
use gmark_config::EditorSettingsState;
use gmark_document::{DocumentBackendKind, DocumentViewId, FormatId, LoadingPolicy};
use gmark_plugin_source::{
    SourceEditorSettings, SourceOpenOptions, SourcePluginFactory, SourceSurfaceConfig,
    SourceSurfaceView, source_row_height_px,
};
use gmark_workbench::{DocumentOpenRequest, DocumentPluginFactory as _};
use gpui::TestAppContext;
use tempfile::TempDir;

#[test]
fn source_row_height_scales_with_actual_font_size_without_clipping() {
    let large_compact = source_row_height_px(24.0, 1.2);
    assert_eq!(large_compact, 29.0);
    assert!(large_compact >= 24.0);

    let default_height = source_row_height_px(16.0, 1.6);
    assert_eq!(default_height, 26.0);

    let min_clamped = source_row_height_px(12.0, 1.2);
    assert_eq!(min_clamped, 18.0);
}

#[gpui::test]
fn explicit_folding_disabled_in_config_survives_global_settings_updates(cx: &mut TestAppContext) {
    common::init_test_app(cx);
    cx.update(|cx| {
        SourceEditorSettings::set(
            EditorSettingsState {
                code_folding: true,
                ..EditorSettingsState::default()
            },
            cx,
        );
    });

    let (view, visual) = cx.add_window_view(|_window, cx| {
        SourceSurfaceView::new_untitled(
            FormatId::JSON,
            "{\n  \"nested\": {\n    \"ok\": true\n  }\n}\n",
            SourceSurfaceConfig {
                folding_enabled: false,
                ..SourceSurfaceConfig::default()
            },
            cx,
        )
        .expect("create untitled source view")
    });

    view.read_with(visual, |v, _cx| {
        assert!(!v.capabilities().supports_folding);
    });

    visual.update(|_window, cx| {
        SourceEditorSettings::set(
            EditorSettingsState {
                code_folding: true,
                editor_font_family: "Consolas".to_owned(),
                ..EditorSettingsState::default()
            },
            cx,
        );
    });
    visual.run_until_parked();

    view.read_with(visual, |v, _cx| {
        assert_eq!(v.editor_settings().editor_font_family, "Consolas");
        assert!(
            !v.capabilities().supports_folding,
            "explicit config.folding_enabled == false must not be overridden by global preference updates"
        );
    });
}

#[gpui::test]
fn paged_source_initial_view_request_forces_paged_backend_even_below_resident_limit(
    cx: &mut TestAppContext,
) {
    common::init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("huge.md");
    std::fs::write(&path, "# Title\nline 2\nline 3\n").expect("write md");

    let factory = SourcePluginFactory::new(SourceOpenOptions {
        loading_policy: LoadingPolicy::default(),
        ..SourceOpenOptions::default()
    });
    let (_, visual) = cx.add_window_view(|_, _| gpui::EmptyView);

    visual.update(|window, cx| {
        let mut request = DocumentOpenRequest::for_path(
            FormatId::PLAIN_TEXT,
            path.clone(),
            OpenEntryPoint::WorkspaceTree,
        );
        request.initial_view = Some(DocumentViewId::new("paged-source"));
        let item = factory
            .create_item(request, window, cx)
            .expect("open paged fallback item");
        assert_eq!(item.format_id(), FormatId::PLAIN_TEXT);
        let status = item.status_bar_contribution(cx);
        assert_eq!(status.mode_label.as_deref(), Some("Paged Source"));

        let handle = factory
            .create_paged_fallback_item(
                DocumentOpenRequest::for_path(
                    FormatId::PLAIN_TEXT,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("create paged handle");
        assert_eq!(
            handle.surface().read(cx).backend_kind(),
            DocumentBackendKind::Paged
        );
    });
}
