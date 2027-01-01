// @author kongweiguang

//! Regression tests for `gmark-plugin-structured`:
//! - Canonical four-mode naming (`Live`/`Source`/`Split`/`Preview` and localized equivalents)
//!   with zero format-specific labels (`JSON Graph`/`Table`/`JSONL` or localized equivalents) leaked as view modes;
//! - Seamless keyboard focus transfer on mode switches (`Source`/`Split` -> `source_surface`,
//!   `Live`/`Preview` -> structured surface root).

#[allow(dead_code)]
use crate::common;

use gmark_application::OpenEntryPoint;
use gmark_document_core::{DocumentMode, FormatId};
use gmark_plugin_structured::{StructuredOpenOptions, StructuredPluginFactory, StructuredViewMode};
use gmark_ui::i18n::I18nManager;
use gmark_workbench::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, PaneItemHandle as _,
};
use gpui::{Focusable as _, TestAppContext};
use tempfile::TempDir;

use common::init_test_app;

#[gpui::test]
fn structured_formats_use_canonical_four_mode_names_in_zh_and_en(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("sample.json");
    let jsonl_path = dir.path().join("events.jsonl");
    let csv_path = dir.path().join("rows.csv");
    std::fs::write(&json_path, "{\"ok\":true}\n").expect("write json");
    std::fs::write(&jsonl_path, "{\"id\":1}\n{\"id\":2}\n").expect("write jsonl");
    std::fs::write(&csv_path, "name,value\na,1\n").expect("write csv");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    visual_cx.update(|window, cx| {
        let handles = [
            factory
                .create_structured_handle(
                    DocumentOpenRequest::for_path(
                        FormatId::JSON,
                        json_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    cx,
                )
                .expect("json"),
            factory
                .create_structured_handle(
                    DocumentOpenRequest::for_path(
                        FormatId::JSON_LINES,
                        jsonl_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    cx,
                )
                .expect("jsonl"),
            factory
                .create_structured_handle(
                    DocumentOpenRequest::for_path(
                        FormatId::CSV,
                        csv_path.clone(),
                        OpenEntryPoint::WorkspaceTree,
                    ),
                    cx,
                )
                .expect("csv"),
        ];

        let locales = [
            ("zh-CN", ["实时编辑", "源码", "分屏", "预览"]),
            ("en-US", ["Live", "Source", "Split", "Preview"]),
        ];
        let modes = [
            (DocumentMode::Live, "live"),
            (DocumentMode::Source, "source"),
            (DocumentMode::Split, "split"),
            (DocumentMode::Preview, "preview"),
        ];

        for (lang, expected) in locales {
            I18nManager::init_with_language_id(cx, lang);
            for handle in &handles {
                let options: Vec<(DocumentMode, String)> = handle
                    .available_modes(cx)
                    .into_iter()
                    .map(|opt| (opt.mode, opt.label.into_owned()))
                    .collect();
                assert_eq!(
                    options,
                    vec![
                        (DocumentMode::Live, expected[0].to_owned()),
                        (DocumentMode::Source, expected[1].to_owned()),
                        (DocumentMode::Split, expected[2].to_owned()),
                        (DocumentMode::Preview, expected[3].to_owned()),
                    ],
                    "available_modes must strictly match canonical four modes in {lang}"
                );

                for ((_, cmd_mode), expected_label) in modes.iter().zip(expected.iter()) {
                    assert_eq!(
                        handle.dispatch_command(
                            DocumentCommand::SetViewMode((*cmd_mode).to_owned()),
                            window,
                            cx,
                        ),
                        CommandDispatchResult::Handled
                    );
                    let status = handle.status_bar_contribution(cx);
                    assert_eq!(
                        status.mode_label.as_deref(),
                        Some(*expected_label),
                        "status_bar mode_label must be canonical '{expected_label}' in {lang}"
                    );
                }
            }
        }
    });
}

#[gpui::test]
fn structured_mode_switch_transfers_keyboard_focus_to_active_surface(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = TempDir::new().expect("tempdir");
    let json_path = dir.path().join("focus.json");
    std::fs::write(&json_path, "{\"title\":\"gmark\",\"count\":42}\n").expect("write json");

    let factory = StructuredPluginFactory::new(StructuredOpenOptions::default());
    let (_, visual_cx) = cx.add_window_view(|_, _| gpui::EmptyView);

    visual_cx.update(|window, cx| {
        let handle = factory
            .create_structured_handle(
                DocumentOpenRequest::for_path(
                    FormatId::JSON,
                    json_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open json");
        let source_focus = handle
            .surface()
            .read(cx)
            .source_surface()
            .read(cx)
            .focus_handle(cx);

        // Live -> Source transfers focus into embedded source_surface.
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::SetViewMode("source".to_owned()),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(
            handle.surface().read(cx).view_mode(),
            StructuredViewMode::Source
        );
        assert!(source_focus.is_focused(window));

        // Source -> Live returns focus to structured surface root handle.
        assert_eq!(
            handle.dispatch_command(DocumentCommand::SetViewMode("live".to_owned()), window, cx),
            CommandDispatchResult::Handled
        );
        let live_focus = handle.surface().read(cx).focus_handle(cx);
        assert!(live_focus.is_focused(window));

        // Live -> Split transfers focus into source_surface so typing/navigation works immediately.
        assert_eq!(
            handle.dispatch_command(DocumentCommand::SetViewMode("split".to_owned()), window, cx),
            CommandDispatchResult::Handled
        );
        assert!(source_focus.is_focused(window));

        // Split -> Preview returns focus to structured surface root handle.
        assert_eq!(
            handle.dispatch_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx,
            ),
            CommandDispatchResult::Handled
        );
        let preview_focus = handle.surface().read(cx).focus_handle(cx);
        assert!(preview_focus.is_focused(window));
    });
}
