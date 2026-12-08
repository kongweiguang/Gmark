// @author kongweiguang

//! Headless GPUI integration tests for `gmark-plugin-typst`:
//! - `TypstPluginFactory` registration, existing file & untitled opening, session restore
//! - Single-lease invariant & split-pane forking
//! - Three-mode switching (`Source` / `Split` / `Preview`) + rejecting `"live"`
//! - `export_payload` (`ExportPayload::Typst` full doc vs `ExportPayload::PlainText` selection)
//! - Zero white-screen on syntax error + diagnostic jump-to-source
//! - Real-time Typst outline contribution & outline jump updating both preview and source
//! - Localized (`en-US` / `zh-CN`) top-level Typst menu & status bar segments

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_config::{VisualAccessibilityPreferences, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentMode, FormatId, SourceSelection};
use gmark_plugin_sdk::workspace_commands::build_outline_jump_command;
use gmark_plugin_sdk::{
    CommandDispatchResult, DetachGuard, DocumentCommand, DocumentMenuEntry, DocumentOpenRequest,
    DocumentPluginFactory as _, ExportPayload, PluginFactoryRegistry, SPLIT_VIEW_DEFAULT_RATIO,
    SPLIT_VIEW_MAX_RATIO,
};
use gmark_plugin_typst::{
    TYPST_PLUGIN_ID, TypstDocumentView, TypstFitMode, TypstHostHooks, TypstPluginFactory,
    TypstViewMode, TypstViewState, TypstWorkerEvent, encode_view_state,
};
use gmark_typst::{TypstDiagnostic, TypstDiagnosticSeverity, TypstWorldMode, compile_document};
use gmark_ui::{
    i18n::I18nManager, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gpui::{AppContext as _, TestAppContext};

const SAMPLE_TYPST: &str = r#"= Chapter One

Introductory paragraph for Typst preview.

#pagebreak()

== Chapter Two

Details on the second page.
"#;

fn init_test_app(cx: &mut TestAppContext, lang: &str) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        ThemeManager::init(cx);
        I18nManager::init_with_language_id(cx, lang);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
fn factory_registration_single_lease_modes_export_and_session_restore(cx: &mut TestAppContext) {
    init_test_app(cx, "en-US");
    let dir = tempfile::tempdir().expect("tempdir");
    let typ_path = dir.path().join("paper.typ");
    std::fs::write(&typ_path, SAMPLE_TYPST).expect("write typst file");

    let factory = TypstPluginFactory::new().into_arc();
    assert_eq!(factory.descriptor().id.as_ref(), TYPST_PLUGIN_ID);
    assert_eq!(factory.format_ids(), &[FormatId::TYPST]);

    let mut registry = PluginFactoryRegistry::new();
    let dyn_factory: Arc<dyn gmark_plugin_sdk::DocumentPluginFactory> = factory.clone();
    registry
        .register(dyn_factory)
        .expect("register TypstPluginFactory");

    let (_, visual_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);

    // 1. Open existing .typ file -> defaults to Split mode with ratio 0.50 and single lease.
    let item = visual_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::for_path(
                    FormatId::TYPST,
                    typ_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                window,
                cx,
            )
            .expect("open typst document")
    });

    visual_cx.update(|window, cx| {
        assert_eq!(item.format_id(), FormatId::TYPST);
        assert_eq!(item.active_mode(cx), Some(DocumentMode::Split));
        assert_eq!(item.can_detach(cx), DetachGuard::Allowed);

        let modes: Vec<DocumentMode> = item
            .available_modes(cx)
            .into_iter()
            .map(|opt| opt.mode)
            .collect();
        assert_eq!(
            modes,
            vec![
                DocumentMode::Source,
                DocumentMode::Split,
                DocumentMode::Preview,
            ]
        );

        let doc_entity = item
            .view()
            .downcast::<TypstDocumentView>()
            .expect("TypstDocumentView");

        // Single-lease invariant: exactly 1 active lease on the underlying DocumentController.
        assert_eq!(
            doc_entity
                .read(cx)
                .source_view()
                .read(cx)
                .document()
                .lease_count(),
            1
        );
        assert!((doc_entity.read(cx).split_ratio(cx) - SPLIT_VIEW_DEFAULT_RATIO).abs() < 0.001);

        // Reject "live" mode cleanly.
        assert!(matches!(
            item.dispatch_command(DocumentCommand::SetViewMode("live".to_owned()), window, cx),
            CommandDispatchResult::Unsupported(_)
        ));
        assert_eq!(item.active_mode(cx), Some(DocumentMode::Split));

        // Full-document export payload returns ExportPayload::Typst with main_path & root_dir.
        match item.export_payload(false, cx) {
            Some(ExportPayload::Typst {
                source,
                main_path,
                root_dir,
            }) => {
                assert_eq!(source, SAMPLE_TYPST);
                assert_eq!(main_path.as_deref(), Some(typ_path.as_path()));
                assert_eq!(root_dir.as_deref(), Some(dir.path()));
            }
            other => panic!("expected ExportPayload::Typst, got {other:?}"),
        }

        // Empty selection returns None for selection_only; non-empty selection returns PlainText.
        assert_eq!(item.export_payload(true, cx), None);
        let source_entity = doc_entity.read(cx).source_view().clone();
        source_entity.update(cx, |src, _cx| {
            src.document()
                .set_selection(SourceSelection::from_range(0..13, false))
                .expect("select heading");
        });
        assert_eq!(
            item.export_payload(true, cx),
            Some(ExportPayload::PlainText("= Chapter One".to_owned()))
        );

        // Switching to Preview disables editing and selection export, but keeps full Typst export.
        assert_eq!(
            item.dispatch_command(
                DocumentCommand::SetViewMode("preview".to_owned()),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(item.active_mode(cx), Some(DocumentMode::Preview));
        assert!(!item.capabilities(cx).editable);
        assert!(item.capabilities(cx).can_export_pdf());
        assert!(item.capabilities(cx).can_export_image());
        assert!(item.capabilities(cx).can_export_svg());
        assert!(!item.capabilities(cx).can_export_html());
        assert_eq!(item.export_payload(true, cx), None);
        assert!(matches!(
            item.export_payload(false, cx),
            Some(ExportPayload::Typst { .. })
        ));

        // Split ratio clamping & session serialization.
        assert_eq!(
            item.dispatch_command(DocumentCommand::SetViewMode("split".to_owned()), window, cx),
            CommandDispatchResult::Handled
        );
        doc_entity.update(cx, |doc, cx| {
            doc.set_split_ratio(0.95, cx);
            assert!((doc.split_ratio(cx) - SPLIT_VIEW_MAX_RATIO).abs() < 0.001);
            doc.set_split_ratio(0.60, cx);
        });
        let saved_state = item.serialize_view_state(cx);
        assert_eq!(saved_state.view_mode.as_deref(), Some("split"));
        assert!((saved_state.split_ratio.expect("ratio") - 0.60).abs() < 0.001);

        // Forking shares DocumentId (lease_count == 2) with independent per-view mode.
        let forked = item.fork_view(window, cx).expect("fork typst view");
        assert_eq!(forked.shared_document_id(cx), item.shared_document_id(cx));
        assert_eq!(
            doc_entity
                .read(cx)
                .source_view()
                .read(cx)
                .document()
                .lease_count(),
            2
        );
        assert_eq!(
            forked.dispatch_command(
                DocumentCommand::SetViewMode("source".to_owned()),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        assert_eq!(forked.active_mode(cx), Some(DocumentMode::Source));
        assert_eq!(item.active_mode(cx), Some(DocumentMode::Split));
    });

    // 2. Untitled new .typ tab + session restoration + workspace_root sandbox check.
    let ws_factory = TypstPluginFactory::with_hooks(TypstHostHooks {
        workspace_root: Some(dir.path().to_path_buf()),
        ..TypstHostHooks::default()
    });
    let mut restored_state = encode_view_state(&TypstViewState::new(
        1,
        1.25,
        TypstFitMode::Manual,
        0.0,
        100.0,
    ));
    restored_state.view_mode = Some("preview".to_owned());
    restored_state.split_ratio = Some(0.42);
    let untitled = visual_cx.update(|window, cx| {
        let mut req = DocumentOpenRequest::new_untitled(FormatId::TYPST);
        req.view_state = Some(restored_state);
        ws_factory
            .create_item(req, window, cx)
            .expect("open untitled typst")
    });
    visual_cx.update(|_window, cx| {
        assert_eq!(untitled.file_path(cx), None);
        assert_eq!(untitled.title(cx).as_ref(), "Untitled.typ");
        assert_eq!(untitled.active_mode(cx), Some(DocumentMode::Preview));
        // Untitled tab MUST emit main_path: None and root_dir: None even when workspace_root is configured.
        match untitled.export_payload(false, cx) {
            Some(ExportPayload::Typst {
                main_path,
                root_dir,
                ..
            }) => {
                assert_eq!(main_path, None);
                assert_eq!(root_dir, None);
            }
            other => panic!(
                "expected untitled ExportPayload::Typst with main_path/root_dir None, got {other:?}"
            ),
        }
        let doc_entity = untitled
            .view()
            .downcast::<TypstDocumentView>()
            .expect("TypstDocumentView");
        assert!((doc_entity.read(cx).split_ratio(cx) - 0.42).abs() < 0.001);
        assert_eq!(doc_entity.read(cx).mode(), TypstViewMode::Preview);
    });
}

#[gpui::test]
fn zero_white_screen_on_error_outline_jump_and_localized_menus(cx: &mut TestAppContext) {
    init_test_app(cx, "zh-CN");
    let dir = tempfile::tempdir().expect("tempdir");
    let typ_path = dir.path().join("notes.typ");
    std::fs::write(&typ_path, SAMPLE_TYPST).expect("write typst");

    let factory = TypstPluginFactory::new();
    let (_, visual_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);

    let item = visual_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::for_path(
                    FormatId::TYPST,
                    typ_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                window,
                cx,
            )
            .expect("open typst")
    });

    // Compile SAMPLE_TYPST synchronously via gmark_typst and feed Compiled event deterministically.
    let compiled = compile_document(SAMPLE_TYPST, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("sample typst compiles"));
    let page_count = compiled.pages.len();
    assert_eq!(page_count, 2);
    assert_eq!(compiled.outline.len(), 2);

    visual_cx.update(|window, cx| {
        let doc_entity = item
            .view()
            .downcast::<TypstDocumentView>()
            .expect("TypstDocumentView");
        let preview_entity = doc_entity.read(cx).preview_view().clone();

        preview_entity.update(cx, |prev, cx| {
            prev.sync_canvas_bounds(
                gpui::Bounds::new(
                    gpui::point(gpui::px(0.0), gpui::px(0.0)),
                    gpui::size(gpui::px(800.0), gpui::px(700.0)),
                ),
                1.0,
            );
            prev.apply_worker_events(
                vec![TypstWorkerEvent::Compiled {
                    revision: 1,
                    document: Some(Arc::clone(&doc_arc)),
                    pages: compiled.pages.clone(),
                    outline: compiled.outline.clone(),
                    diagnostics: Vec::new(),
                }],
                cx,
            );
        });

        // Outline contribution contains both headings.
        let outline = item.outline_contribution(cx);
        assert_eq!(outline.entries.len(), 2);
        assert_eq!(outline.entries[0].title.as_ref(), "Chapter One");
        assert_eq!(outline.entries[1].title.as_ref(), "Chapter Two");
        assert!(outline.entries[1].source_line >= 5);

        // Dispatching outline jump updates BOTH preview page AND source active line!
        let jump_cmd = build_outline_jump_command(&outline.entries[1]);
        assert_eq!(
            item.dispatch_command(jump_cmd, window, cx),
            CommandDispatchResult::Handled
        );
        assert_eq!(preview_entity.read(cx).layout().current_page(), 1);
        assert_eq!(
            doc_entity.read(cx).source_view().read(cx).active_line() + 1,
            outline.entries[1].source_line
        );

        // Now feed a failed compile with syntax error -> last good 2 pages MUST remain visible!
        preview_entity.update(cx, |prev, cx| {
            prev.apply_worker_events(
                vec![TypstWorkerEvent::Compiled {
                    revision: 2,
                    document: None,
                    pages: Vec::new(),
                    outline: Vec::new(),
                    diagnostics: vec![TypstDiagnostic {
                        severity: TypstDiagnosticSeverity::Error,
                        message: "unclosed delimiter".to_owned(),
                        hints: vec!["close the parenthesis".to_owned()],
                        path: Some("notes.typ".to_owned()),
                        is_main_file: true,
                        line: Some(7),
                        col: Some(4),
                        span_range: None,
                    }],
                }],
                cx,
            );
        });

        assert_eq!(preview_entity.read(cx).layout().page_count(), 2);
        assert_eq!(preview_entity.read(cx).diagnostic_counts(), (1, 0));

        // Status bar shows page count AND error badge.
        let status = item.status_bar_contribution(cx);
        assert_eq!(status.language_label.as_deref(), Some("Typst"));
        assert!(status.custom_segments.iter().any(|s| s.id == "typst-pages"));
        assert!(
            status
                .custom_segments
                .iter()
                .any(|s| s.id == "typst-diagnostics" && s.label.contains("1"))
        );

        // Clicking a diagnostic jumps left SourceSurfaceView to exact line/col.
        doc_entity.update(cx, |doc, cx| {
            doc.jump_source_to_line_col(7, 4, window, cx);
        });
        assert_eq!(
            doc_entity
                .read(cx)
                .source_view()
                .read(cx)
                .cursor_line_and_column()
                .0,
            7
        );

        // Localized zh-CN top-level Typst menu contains View Modes + Export PDF/PNG/SVG/Selection.
        let menu = item
            .document_menu_contribution(cx)
            .expect("Typst menu contribution");
        assert_eq!(menu.id.as_ref(), "menu.format.typst");
        assert_eq!(menu.label.as_ref(), "Typst");

        let commands: Vec<&DocumentCommand> = menu
            .items
            .iter()
            .filter_map(|entry| match entry {
                DocumentMenuEntry::Action { command, .. } => Some(command),
                _ => None,
            })
            .collect();
        assert!(commands.contains(&&DocumentCommand::SetViewMode("split".to_owned())));
        assert!(commands.contains(&&DocumentCommand::SetViewMode("source".to_owned())));
        assert!(commands.contains(&&DocumentCommand::SetViewMode("preview".to_owned())));
        assert!(commands.contains(&&DocumentCommand::ExportPdf));
        assert!(commands.contains(&&DocumentCommand::ExportImage));
        assert!(commands.contains(&&DocumentCommand::ExportSvg));
        assert!(commands.contains(&&DocumentCommand::ExportSelection));

        let labels: Vec<&str> = menu
            .items
            .iter()
            .filter_map(|entry| match entry {
                DocumentMenuEntry::Action { label, .. } => Some(label.as_ref()),
                _ => None,
            })
            .collect();
        assert!(labels.iter().any(|l| l.contains("分屏")));
        assert!(labels.iter().any(|l| l.contains("导出为 PDF")));

        // Verify empty default WorkspaceSessionPaneViewState decodes cleanly.
        let _ = WorkspaceSessionPaneViewState::default();
    });
}

#[test]
fn preview_scale_clamping_keeps_oversized_auto_height_pages_within_render_limits() {
    use gmark_typst::{
        MAX_PREVIEW_RENDER_EDGE, MAX_PREVIEW_RENDER_PIXELS, clamp_preview_render_scale,
    };

    // A very tall `height: auto` page (595pt x 12000pt) zoomed to 400% on 2x HiDPI (~10.67 px/pt)
    // must clamp cleanly below MAX_PREVIEW_RENDER_EDGE and MAX_PREVIEW_RENDER_PIXELS.
    let scale = clamp_preview_render_scale(595.0, 12_000.0, 10.67);
    let px_w = (scale * 595.0).round() as u64;
    let px_h = (scale * 12_000.0).round() as u64;
    assert!(px_w <= u64::from(MAX_PREVIEW_RENDER_EDGE));
    assert!(px_h <= u64::from(MAX_PREVIEW_RENDER_EDGE));
    assert!(px_w * px_h <= MAX_PREVIEW_RENDER_PIXELS);
    assert!(scale > 0.5, "clamped scale should remain readable: {scale}");
}

#[gpui::test]
fn stale_worker_compiled_event_cannot_regress_revision_after_empty_reset(cx: &mut TestAppContext) {
    init_test_app(cx, "en-US");
    let preview =
        cx.update(|cx| cx.new(|cx| gmark_plugin_typst::TypstPreviewView::new(None, None, cx)));
    let compiled = compile_document("= Rev 5\n", TypstWorldMode::offline_empty());
    let doc = Arc::new(compiled.document.expect("compile rev 5"));

    cx.update(|cx| {
        preview.update(cx, |prev, cx| {
            // User cleared buffer at rev 6, then typed at rev 7 (source_empty becomes false).
            prev.schedule_compile(6, String::new(), None, None, cx);
            prev.schedule_compile(7, "= Rev 7\n".to_owned(), None, None, cx);
            // Stale worker result for rev 5 arrives late: must be dropped without regressing rev 6.
            prev.apply_worker_events(
                vec![TypstWorkerEvent::Compiled {
                    revision: 5,
                    document: Some(Arc::clone(&doc)),
                    pages: compiled.pages.clone(),
                    outline: compiled.outline.clone(),
                    diagnostics: vec![],
                }],
                cx,
            );
            assert_eq!(
                prev.layout().page_count(),
                0,
                "stale rev 5 must not flash pages"
            );
        });
    });
}
