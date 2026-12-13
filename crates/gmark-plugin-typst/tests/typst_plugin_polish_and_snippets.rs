// @author kongweiguang

//! Headless GPUI integration tests for `gmark-plugin-typst`:
//! - `TypstPluginFactory` registration, existing file & untitled opening, session restore
//! - Single-lease invariant & split-pane forking
//! - Three-mode switching (`Source` / `Split` / `Preview`) + rejecting `"live"`
//! - `export_payload` (`ExportPayload::Typst` full doc vs `ExportPayload::PlainText` selection)
//! - Zero white-screen on syntax error + diagnostic jump-to-source
//! - Real-time Typst outline contribution & outline jump updating both preview and source
//! - Localized (`en-US` / `zh-CN`) top-level Typst menu & status bar segments

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gmark_application::OpenEntryPoint;
use gmark_config::{VisualAccessibilityPreferences, WorkspaceSessionPaneViewState};
use gmark_document_core::{DocumentCapabilities, DocumentMode, FormatId, SourceSelection};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentMenuEntry, DocumentOpenRequest,
    DocumentPluginFactory as _, ExportPayload, PaneItemEvent,
};
use gmark_plugin_typst::{
    TypstCompileCadence, TypstDefaultFit, TypstDocumentView, TypstFitMode, TypstHostHooks,
    TypstPluginFactory, TypstRuntimePreferences, TypstSandboxPolicy, TypstViewMode,
    TypstWorkerEvent, build_typst_menu_contribution,
};
use gmark_typst::{
    TypstDiagnostic, TypstDiagnosticSeverity, TypstPreviewTone, TypstWorldMode, compile_document,
};
use gmark_ui::{
    i18n::I18nManager, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gpui::{EntityInputHandler as _, Focusable as _, TestAppContext};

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
fn polish_regressions_empty_state_doc_info_snippets_multifile_and_live_events(
    cx: &mut TestAppContext,
) {
    init_test_app(cx, "en-US");
    let dir = tempfile::tempdir().expect("tempdir");
    let sub_dir = dir.path().join("chapters");
    std::fs::create_dir_all(&sub_dir).expect("create chapters dir");
    let typ_path = sub_dir.join("ch1.typ");
    std::fs::write(&typ_path, SAMPLE_TYPST).expect("write ch1.typ");

    let a11y_events = Arc::new(AtomicUsize::new(0));
    let a11y_events_clone = Arc::clone(&a11y_events);
    let hooks = TypstHostHooks {
        workspace_root: Some(dir.path().to_path_buf()),
        event_sink: Some(Arc::new(move |ev, _window, _cx| {
            if matches!(ev, PaneItemEvent::AccessibilityChanged { .. }) {
                a11y_events_clone.fetch_add(1, Ordering::SeqCst);
            }
        })),
        ..TypstHostHooks::default()
    };
    let factory = TypstPluginFactory::with_hooks(hooks);

    // 1. Brand-new empty untitled .typ file enters empty state (no fake "1 page" status).
    let (_, visual_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);
    let untitled = visual_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::new_untitled(FormatId::TYPST),
                window,
                cx,
            )
            .expect("open untitled")
    });
    visual_cx.update(|window, cx| {
        let doc = untitled
            .view()
            .downcast::<TypstDocumentView>()
            .expect("TypstDocumentView");
        assert!(doc.read(cx).preview_view().read(cx).is_source_empty());
        let status = untitled.status_bar_contribution(cx);
        assert!(
            !status.custom_segments.iter().any(|s| s.id == "typst-pages"),
            "empty untitled .typ must not report '1 page'"
        );
        let outline = untitled.outline_contribution(cx);
        assert!(
            outline
                .entries
                .iter()
                .any(|e| e.id == "info:pages" && e.title.contains("0"))
        );

        // ShowDocumentInfo returns Unsupported so Workbench opens fallback Document Info modal.
        assert!(matches!(
            untitled.dispatch_command(DocumentCommand::ShowDocumentInfo, window, cx),
            CommandDispatchResult::Unsupported(_)
        ));

        // Insert snippet mutates source directly and leaves empty state.
        assert_eq!(
            untitled.dispatch_command(
                DocumentCommand::Custom("typst.insert.display_math".to_owned()),
                window,
                cx
            ),
            CommandDispatchResult::Handled
        );
        let text = doc.read(cx).read_full_source(cx).expect("source");
        assert_eq!(text, "$ E = m c^2 $");

        // Opening a saved .typ file directly in Source mode still triggers initial background compile
        // so the Outline sidebar populates Typst headings immediately.
        let mut src_req = DocumentOpenRequest::for_path(
            FormatId::TYPST,
            typ_path.clone(),
            OpenEntryPoint::WorkspaceTree,
        );
        src_req.view_state = Some(WorkspaceSessionPaneViewState {
            view_mode: Some("source".to_owned()),
            ..WorkspaceSessionPaneViewState::default()
        });
        let source_opened = factory
            .create_item(src_req, window, cx)
            .expect("open in source mode");
        assert_eq!(source_opened.active_mode(cx), Some(DocumentMode::Source));
        let source_doc = source_opened
            .view()
            .downcast::<TypstDocumentView>()
            .expect("TypstDocumentView");
        assert!(
            source_doc.read(cx).preview_view().read(cx).is_compiling()
                || source_doc
                    .read(cx)
                    .preview_view()
                    .read(cx)
                    .last_compiled_revision()
                    .is_some(),
            "opening directly in Source mode must kick off initial compile for Outline"
        );
    });

    // 2. Saved file in chapters/ch1.typ resolves workspace_root for export_payload,
    //    emits live AccessibilityChanged on compile & scroll, protects against sub-file jumps,
    //    and exposes full Typst menu + Insert/Preview submenus.
    let saved_item = visual_cx.update(|window, cx| {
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
            .expect("open ch1.typ")
    });

    let doc_entity = saved_item
        .view()
        .downcast::<TypstDocumentView>()
        .expect("TypstDocumentView");

    // Mount TypstDocumentView inside a window so render() runs on notify.
    struct DocHost(gpui::Entity<TypstDocumentView>);
    impl gpui::Render for DocHost {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use gpui::{ParentElement as _, Styled as _};
            gpui::div().size_full().child(self.0.clone())
        }
    }

    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("refresh");
    doc_cx.run_until_parked();

    let compiled = compile_document(SAMPLE_TYPST, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("sample compiles"));

    let before_compile = a11y_events.load(Ordering::SeqCst);
    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            // Export payload uses resolved workspace_root (dir.path()), not just chapters/.
            match view.export_payload(false, cx) {
                Some(ExportPayload::Typst {
                    main_path,
                    root_dir,
                    ..
                }) => {
                    assert_eq!(main_path.as_deref(), Some(typ_path.as_path()));
                    assert_eq!(root_dir.as_deref(), Some(dir.path()));
                }
                other => panic!("expected ExportPayload::Typst, got {other:?}"),
            }

            // Feed compiled pages + mixed sub-file / main-file diagnostics.
            view.preview_view().update(cx, |prev, cx| {
                prev.sync_canvas_bounds(
                    gpui::Bounds::new(
                        gpui::point(gpui::px(0.0), gpui::px(0.0)),
                        gpui::size(gpui::px(800.0), gpui::px(700.0)),
                    ),
                    1.0,
                );
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: 10,
                        document: Some(Arc::clone(&doc_arc)),
                        pages: compiled.pages.clone(),
                        outline: compiled.outline.clone(),
                        diagnostics: vec![
                            TypstDiagnostic {
                                severity: TypstDiagnosticSeverity::Error,
                                message: "error in included template".to_owned(),
                                hints: vec!["check template.typ".to_owned()],
                                path: Some(
                                    dir.path()
                                        .join("template.typ")
                                        .to_string_lossy()
                                        .into_owned(),
                                ),
                                is_main_file: false,
                                line: Some(99),
                                col: Some(1),
                                span_range: None,
                            },
                            TypstDiagnostic {
                                severity: TypstDiagnosticSeverity::Warning,
                                message: "warning in ch1".to_owned(),
                                hints: vec!["hint one".to_owned(), "hint two".to_owned()],
                                path: Some(typ_path.to_string_lossy().into_owned()),
                                is_main_file: true,
                                line: Some(5),
                                col: Some(2),
                                span_range: None,
                            },
                        ],
                    }],
                    cx,
                );
            });

            // typst.next_error MUST skip the external template.typ diagnostic (line 99) and jump to ch1.typ line 5!
            assert_eq!(
                view.dispatch_document_command(
                    DocumentCommand::Custom("typst.next_error".to_owned()),
                    window,
                    cx
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    doc_cx.refresh().expect("refresh");
    doc_cx.run_until_parked();

    assert!(
        a11y_events.load(Ordering::SeqCst) > before_compile,
        "compiling must emit PaneItemEvent::AccessibilityChanged via event_sink"
    );

    let after_compile = a11y_events.load(Ordering::SeqCst);
    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            assert_eq!(
                view.source_view().read(cx).cursor_line_and_column().0,
                5,
                "typst.next_error must jump to main-file line 5, never included file line 99"
            );

            // Changing preview page emits another AccessibilityChanged event after render.
            view.preview_view().update(cx, |prev, cx| prev.go_to_page(1, cx));

            // Live runtime preferences update debounce, fit mode, preview appearance, and sandbox cleanly.
            view.apply_runtime_preferences(
                TypstRuntimePreferences {
                    compile_cadence: TypstCompileCadence::Balanced,
                    default_fit: TypstDefaultFit::FitPage,
                    sandbox: TypstSandboxPolicy::CurrentFileOnly,
                    allow_package_downloads: false,
                    preview_appearance:
                        gmark_plugin_typst::hooks::TypstPreviewAppearancePolicy::OriginalPaper,
                },
                cx,
            );
            assert_eq!(
                view.preview_view().read(cx).layout().fit_mode(),
                TypstFitMode::Page
            );
            assert_eq!(
                view.preview_view().read(cx).preview_appearance(),
                gmark_plugin_typst::hooks::TypstPreviewAppearancePolicy::OriginalPaper
            );
            assert_eq!(
                view.preview_view().read(cx).preview_tone(),
                TypstPreviewTone::Paper
            );
            match view.export_payload(false, cx) {
                Some(ExportPayload::Typst { root_dir, .. }) => {
                    assert_eq!(
                        root_dir, None,
                        "CurrentFileOnly sandbox must forbid all external disk reads (root_dir = None)"
                    );
                }
                other => panic!("expected CurrentFileOnly root_dir == None, got {other:?}"),
            }

            // Execute save on the SAME path must still trigger recompile (even without path change).
            view.execute_save(&typ_path, false, window, cx)
                .expect("save same path");
            assert!(view.preview_view().read(cx).is_compiling());
        });
    });
    doc_cx.refresh().expect("refresh");
    doc_cx.run_until_parked();

    assert!(
        a11y_events.load(Ordering::SeqCst) > after_compile,
        "page navigation must emit PaneItemEvent::AccessibilityChanged via event_sink"
    );

    // Verify enriched top-level Typst menu has Recompile, Next Error, Insert & Preview submenus, and Export Markdown.
    doc_cx.update(|_window, cx| {
        let menu = saved_item
            .document_menu_contribution(cx)
            .expect("Typst menu");
        let has_action = |entries: &[DocumentMenuEntry], target_cmd: &DocumentCommand| {
            entries.iter().any(|entry| match entry {
                DocumentMenuEntry::Action { command, .. } => command == target_cmd,
                _ => false,
            })
        };
        assert!(has_action(
            &menu.items,
            &DocumentCommand::Custom("typst.recompile".to_owned())
        ));
        assert!(has_action(
            &menu.items,
            &DocumentCommand::Custom("typst.jump_to_preview".to_owned())
        ));
        assert!(has_action(
            &menu.items,
            &DocumentCommand::Custom("typst.next_error".to_owned())
        ));
        assert!(has_action(&menu.items, &DocumentCommand::ExportMarkdown));

        let insert_items = menu
            .items
            .iter()
            .find_map(|entry| match entry {
                DocumentMenuEntry::Submenu { id, items, .. }
                    if id.as_ref() == "menu.format.typst_insert" =>
                {
                    Some(items.as_slice())
                }
                _ => None,
            })
            .expect("Insert submenu");
        assert!(has_action(
            insert_items,
            &DocumentCommand::Custom("typst.insert.heading".to_owned())
        ));
        assert!(has_action(
            insert_items,
            &DocumentCommand::Custom("typst.insert.table".to_owned())
        ));
        assert!(has_action(
            insert_items,
            &DocumentCommand::Custom("typst.insert.pagebreak".to_owned())
        ));

        let preview_items = menu
            .items
            .iter()
            .find_map(|entry| match entry {
                DocumentMenuEntry::Submenu { id, items, .. }
                    if id.as_ref() == "menu.format.typst_preview" =>
                {
                    Some(items.as_slice())
                }
                _ => None,
            })
            .expect("Zoom & Page submenu");
        assert!(has_action(
            preview_items,
            &DocumentCommand::Custom("typst.zoom_in".to_owned())
        ));
        assert!(has_action(
            preview_items,
            &DocumentCommand::Custom("typst.next_page".to_owned())
        ));
    });
}

#[gpui::test]
fn typst_menu_preview_mode_and_zoom_page_submenu_labels_are_distinct(cx: &mut TestAppContext) {
    init_test_app(cx, "en-US");
    let caps = DocumentCapabilities::typst_document();

    for (lang, expected_preview_mode, expected_zoom_submenu) in [
        ("en-US", "Preview", "Zoom & Page"),
        ("zh-CN", "预览", "缩放与翻页"),
    ] {
        cx.update(|cx| {
            I18nManager::init_with_language_id(cx, lang);
            let menu = build_typst_menu_contribution(TypstViewMode::Split, true, false, caps, cx);

            let mut seen_labels = HashSet::new();
            let mut mode_preview_label = None;
            let mut zoom_submenu_label = None;

            for entry in &menu.items {
                match entry {
                    DocumentMenuEntry::Action { id, label, .. } => {
                        assert!(
                            seen_labels.insert(label.to_string()),
                            "duplicate top-level Typst menu label '{label}' in {lang}"
                        );
                        if id.as_ref() == "menu.format.typst_mode_preview" {
                            mode_preview_label = Some(label.to_string());
                        }
                    }
                    DocumentMenuEntry::Submenu { id, label, .. } => {
                        assert!(
                            seen_labels.insert(label.to_string()),
                            "duplicate top-level Typst menu label '{label}' in {lang}"
                        );
                        if id.as_ref() == "menu.format.typst_preview" {
                            zoom_submenu_label = Some(label.to_string());
                        }
                    }
                    DocumentMenuEntry::Separator => {}
                }
            }

            assert_eq!(
                mode_preview_label.as_deref(),
                Some(expected_preview_mode),
                "mode preview label mismatch in {lang}"
            );
            assert_eq!(
                zoom_submenu_label.as_deref(),
                Some(expected_zoom_submenu),
                "zoom/page submenu label mismatch in {lang}"
            );
        });
    }
}

struct TypstDocTestHost(gpui::Entity<TypstDocumentView>);

impl gpui::Render for TypstDocTestHost {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{ParentElement as _, Styled as _};
        gpui::div().size_full().child(self.0.clone())
    }
}

#[gpui::test]
fn typst_insert_snippets_preserve_placeholder_selection_and_line_focus(cx: &mut TestAppContext) {
    init_test_app(cx, "en-US");

    let factory = TypstPluginFactory::new();
    let (_, init_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);
    let item = init_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::new_untitled(FormatId::TYPST),
                window,
                cx,
            )
            .expect("create untitled typst")
    });
    let doc_entity = item
        .view()
        .downcast::<TypstDocumentView>()
        .expect("TypstDocumentView");

    let (_, doc_cx) = cx.add_window_view(|_window, _cx| TypstDocTestHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");

    // 1. `typst.insert.bold` inserts `*bold*`, preserves selection `1..5` ("bold"), and keeps
    // keyboard focus on the active `SourceLine` rather than the outer `SourceSurfaceView`.
    doc_cx.update(|window, cx| {
        let res = doc_entity.update(cx, |view, cx| {
            view.dispatch_document_command(
                DocumentCommand::Custom("typst.insert.bold".to_owned()),
                window,
                cx,
            )
        });
        assert_eq!(res, CommandDispatchResult::Handled);

        let view = doc_entity.read(cx);
        assert_eq!(view.read_full_source(cx).as_deref(), Some("*bold*"));

        let source_entity = view.source_view().clone();
        let src = source_entity.read(cx);
        assert_eq!(
            src.document().selection().range(),
            1..5,
            "typst.insert.bold must preserve placeholder selection range 1..5"
        );
        assert_eq!(src.selected_text_snapshot(cx).as_deref(), Some("bold"));

        let line0 = src.mounted_line(0).expect("mounted line 0");
        assert_eq!(
            line0.read(cx).selected_range(),
            1..5,
            "active SourceLine must hold placeholder selection 1..5"
        );
        assert!(
            line0.read(cx).focus_handle(cx).is_focused(window),
            "active SourceLine must retain keyboard/IME focus after snippet insertion"
        );
        assert!(
            !source_entity.focus_handle(cx).is_focused(window),
            "outer SourceSurfaceView container must not steal focus from active SourceLine"
        );

        // Immediate typing replaces the selected placeholder cleanly.
        line0.update(cx, |line, cx| {
            line.replace_text_in_range(None, "Typst", window, cx);
        });
    });
    doc_cx.run_until_parked();
    doc_cx.update(|_window, cx| {
        assert_eq!(
            doc_entity.read(cx).read_full_source(cx).as_deref(),
            Some("*Typst*")
        );
    });

    // 2. `typst.insert.inline_math` at end of line inserts `$x$`, selects `x` (`8..9`), and
    // accepts immediate replacement typing.
    doc_cx.update(|window, cx| {
        let source_entity = doc_entity.read(cx).source_view().clone();
        source_entity.update(cx, |src, cx| {
            let _ = src
                .document()
                .set_selection(SourceSelection::from_range(7..7, false));
            src.focus_active_selection_line_preserving_selection(window, cx);
        });

        let res = doc_entity.update(cx, |view, cx| {
            view.dispatch_document_command(
                DocumentCommand::Custom("typst.insert.inline_math".to_owned()),
                window,
                cx,
            )
        });
        assert_eq!(res, CommandDispatchResult::Handled);

        let view = doc_entity.read(cx);
        assert_eq!(view.read_full_source(cx).as_deref(), Some("*Typst*$x$"));

        let src = view.source_view().read(cx);
        assert_eq!(
            src.document().selection().range(),
            8..9,
            "typst.insert.inline_math must preserve placeholder selection range 8..9"
        );
        let line0 = src.mounted_line(0).expect("mounted line 0");
        assert_eq!(line0.read(cx).selected_range(), 8..9);
        assert!(line0.read(cx).focus_handle(cx).is_focused(window));

        line0.update(cx, |line, cx| {
            line.replace_text_in_range(None, "alpha", window, cx);
        });
    });
    doc_cx.run_until_parked();
    doc_cx.update(|_window, cx| {
        assert_eq!(
            doc_entity.read(cx).read_full_source(cx).as_deref(),
            Some("*Typst*$alpha$")
        );
    });
}

#[gpui::test]
fn same_basename_included_file_diagnostic_does_not_jump_main_buffer(cx: &mut TestAppContext) {
    init_test_app(cx, "en-US");

    let dir = tempfile::tempdir().expect("tempdir");
    let chapters = dir.path().join("chapters");
    std::fs::create_dir_all(&chapters).expect("mkdir chapters");
    let main_path = chapters.join("main.typ");
    let root_main_path = dir.path().join("main.typ");
    let content = "= Nested Chapter\n\nLine three\nLine four\nLine five\n";
    std::fs::write(&main_path, content).expect("write chapters/main.typ");
    std::fs::write(&root_main_path, "= Root Main\n").expect("write root main.typ");

    let hooks = TypstHostHooks {
        workspace_root: Some(dir.path().to_path_buf()),
        ..TypstHostHooks::default()
    };
    let factory = TypstPluginFactory::with_hooks(hooks);
    let (_, init_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);
    let item = init_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::for_path(
                    FormatId::TYPST,
                    main_path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                window,
                cx,
            )
            .expect("open nested chapters/main.typ")
    });
    let doc_entity = item
        .view()
        .downcast::<TypstDocumentView>()
        .expect("TypstDocumentView");

    let compiled = compile_document(content, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("compiled doc"));

    let (_, doc_cx) = cx.add_window_view(|_window, _cx| TypstDocTestHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");

    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            assert_eq!(view.source_view().read(cx).cursor_line_and_column().0, 1);

            view.preview_view().update(cx, |prev, cx| {
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: 20,
                        document: Some(Arc::clone(&doc_arc)),
                        pages: compiled.pages.clone(),
                        outline: compiled.outline.clone(),
                        diagnostics: vec![TypstDiagnostic {
                            severity: TypstDiagnosticSeverity::Error,
                            message: "error in workspace-root main.typ".to_owned(),
                            hints: vec![],
                            path: Some("main.typ".to_owned()),
                            is_main_file: false,
                            line: Some(4),
                            col: Some(1),
                            span_range: None,
                        }],
                    }],
                    cx,
                );
            });

            assert_eq!(
                view.dispatch_document_command(
                    DocumentCommand::Custom("typst.next_error".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
        });
    });
    doc_cx.refresh().expect("post-next-error refresh");
    doc_cx.run_until_parked();

    doc_cx.update(|_window, cx| {
        let view = doc_entity.read(cx);
        assert!(
            view.preview_view().read(cx).is_diagnostics_expanded(),
            "typst.next_error should still expand the diagnostic bar for included-file errors"
        );
        assert_eq!(
            view.source_view().read(cx).cursor_line_and_column().0,
            1,
            "diagnostic with path='main.typ' and is_main_file=false must NOT jump nested chapters/main.typ"
        );
    });
}
