// @author kongweiguang

//! End-to-end GPUI tests for Typst forward source-to-preview sync (`typst.jump_to_preview`)
//! and preview-only paper tone cycling (`typst.cycle_preview_tone`).

use std::sync::Arc;

use gmark_application::OpenEntryPoint;
use gmark_config::VisualAccessibilityPreferences;
use gmark_document_core::{FormatId, SourceSelection};
use gmark_plugin_sdk::{
    CommandDispatchResult, DocumentCommand, DocumentOpenRequest, DocumentPluginFactory as _,
};
use gmark_plugin_typst::hooks::{TypstCompileCadence, TypstHostHooks, TypstRuntimePreferences};
use gmark_plugin_typst::{
    CanvasSyncOutcome, PAGE_MARGIN, TypstDocumentView, TypstPluginFactory, TypstViewMode,
    TypstWorkerEvent,
};
use gmark_typst::{
    TypstDiagnostic, TypstDiagnosticSeverity, TypstPreviewTone, TypstWorldMode, compile_document,
};
use gmark_ui::{
    actions::typst_jump_to_preview_shortcut_display, i18n::I18nManager, theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{
    BorrowAppContext as _, Bounds, Focusable as _, Modifiers, MouseButton, TestAppContext, point,
    px, size,
};

const MULTIPAGE_TYPST: &str = r#"= Chapter One

Introductory paragraph for Typst preview.

#pagebreak()

== Chapter Two

Details on the second page.
"#;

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

fn init_test_app(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        ThemeManager::init(cx);
        I18nManager::init_with_language_id(cx, "en-US");
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        gmark_ui::actions::init(cx);
    });
}

#[gpui::test]
fn forward_jump_to_preview_and_cycle_preview_tone_work_end_to_end(cx: &mut TestAppContext) {
    init_test_app(cx);
    let dir = tempfile::tempdir().expect("tempdir");
    let typ_path = dir.path().join("sync.typ");
    std::fs::write(&typ_path, MULTIPAGE_TYPST).expect("write sync.typ");

    let factory = TypstPluginFactory::new();
    let (_, init_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);
    let item = init_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::for_path(
                    FormatId::TYPST,
                    typ_path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                window,
                cx,
            )
            .expect("open sync.typ")
    });
    let doc_entity = item
        .view()
        .downcast::<TypstDocumentView>()
        .expect("TypstDocumentView");

    let compiled = compile_document(MULTIPAGE_TYPST, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("sample compiles"));

    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");

    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            let current_rev = view.source_view().read(cx).document().revision();
            view.preview_view().update(cx, |prev, cx| {
                prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(700.0))),
                    1.0,
                );
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: current_rev,
                        document: Some(Arc::clone(&doc_arc)),
                        pages: compiled.pages.clone(),
                        outline: compiled.outline.clone(),
                        diagnostics: Vec::new(),
                    }],
                    cx,
                );
            });

            // Place source cursor inside "Chapter Two" (page 2) while in Source-only mode.
            let ch2_offset = MULTIPAGE_TYPST.find("Chapter Two").expect("Chapter Two") as u64;
            view.source_view().update(cx, |src, _cx| {
                src.document()
                    .set_selection(SourceSelection::from_range(ch2_offset..ch2_offset, false))
                    .expect("set cursor");
            });
            view.set_mode(TypstViewMode::Source, Some(window), cx);
            assert_eq!(view.mode(), TypstViewMode::Source);

            // Dispatch typst.jump_to_preview -> smoothly enters Split, scrolls to page 1 (0-based),
            // and activates transient jump_highlight on page 1.
            assert_eq!(
                view.dispatch_document_command(
                    DocumentCommand::Custom("typst.jump_to_preview".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Handled
            );
            assert_eq!(view.mode(), TypstViewMode::Split);
            let prev = view.preview_view().read(cx);
            assert_eq!(prev.layout().current_page(), 1);
            assert!(
                prev.jump_highlight()
                    .is_some_and(|(page, y)| page == 1 && y >= 0.0),
                "expected active jump highlight on page 1, got {:?}",
                prev.jump_highlight()
            );

            // Under default `FollowTheme`, preview tone tracks ThemeManager Light <-> Dark live!
            assert_eq!(
                prev.preview_appearance(),
                gmark_plugin_typst::hooks::TypstPreviewAppearancePolicy::FollowTheme
            );
            assert_eq!(prev.preview_tone(), TypstPreviewTone::Paper);
        });
    });

    // Switching global ThemeManager to Dark automatically flips FollowTheme preview to DarkInvert!
    doc_cx.update(|_window, cx| {
        cx.update_global::<ThemeManager, _>(|mgr, _| {
            mgr.set_theme_preference(
                gmark_ui::theme::ThemeAppearance::Dark,
                gmark_ui::theme::ThemePalette::GMark,
                gpui::WindowAppearance::Dark,
            );
        });
    });
    doc_cx.run_until_parked();
    doc_cx.update(|_window, cx| {
        assert_eq!(
            doc_entity.read(cx).preview_view().read(cx).preview_tone(),
            TypstPreviewTone::DarkInvert,
            "FollowTheme must automatically switch preview to DarkInvert under dark app theme"
        );

        // Switching policy to OriginalPaper forces pure Paper even while app theme remains Dark.
        doc_entity.update(cx, |view, cx| {
            view.preview_view().update(cx, |prev, cx| {
                prev.set_preview_appearance(
                    gmark_plugin_typst::hooks::TypstPreviewAppearancePolicy::OriginalPaper,
                    cx,
                );
            });
        });
        assert_eq!(
            doc_entity.read(cx).preview_view().read(cx).preview_tone(),
            TypstPreviewTone::Paper,
            "OriginalPaper must keep white print paper even in dark app theme"
        );
    });
}

fn open_sync_document(
    content: &str,
    hooks: TypstHostHooks,
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, gpui::Entity<TypstDocumentView>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let typ_path = dir.path().join("sync.typ");
    std::fs::write(&typ_path, content).expect("write sync.typ");
    let factory = TypstPluginFactory::with_hooks(hooks);
    let (_, init_cx) = cx.add_window_view(|_window, _cx| gpui::EmptyView);
    let item = init_cx.update(|window, cx| {
        factory
            .create_item(
                DocumentOpenRequest::for_path(
                    FormatId::TYPST,
                    typ_path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                window,
                cx,
            )
            .expect("open sync.typ")
    });
    let doc_entity = item
        .view()
        .downcast::<TypstDocumentView>()
        .expect("TypstDocumentView");
    (dir, doc_entity)
}

#[gpui::test]
fn source_to_split_jump_replays_after_viewport_measurement_and_top_of_page(
    cx: &mut TestAppContext,
) {
    init_test_app(cx);
    let (_dir, doc_entity) = open_sync_document(MULTIPAGE_TYPST, TypstHostHooks::default(), cx);
    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");
    let compiled = compile_document(MULTIPAGE_TYPST, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("sample compiles"));

    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            let current_rev = view.source_view().read(cx).document().revision();
            // Stay in Source mode with an unmeasured (0x0) preview viewport.
            view.set_mode(TypstViewMode::Source, Some(window), cx);
            view.preview_view().update(cx, |prev, cx| {
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: current_rev,
                        document: Some(Arc::clone(&doc_arc)),
                        pages: compiled.pages.clone(),
                        outline: compiled.outline.clone(),
                        diagnostics: Vec::new(),
                    }],
                    cx,
                );
            });

            // Jump to "Chapter Two" (page 1, top of page where y_pt <= 72.0).
            let ch2_offset = MULTIPAGE_TYPST.find("Chapter Two").expect("Chapter Two") as u64;
            view.source_view().update(cx, |src, _cx| {
                src.document()
                    .set_selection(SourceSelection::from_range(ch2_offset..ch2_offset, false))
                    .expect("set cursor");
            });
            assert!(view.jump_preview_to_cursor(window, cx));
            assert_eq!(view.mode(), TypstViewMode::Split);
            assert!(
                view.preview_view().read(cx).has_pending_page_jump(),
                "jump from unmeasured viewport must queue pending_page_jump"
            );

            // First real prepaint measures the Split preview pane at 500x700 -> replays jump.
            view.preview_view().update(cx, |prev, _cx| {
                prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(500.0), px(700.0))),
                    1.0,
                );
                assert!(!prev.has_pending_page_jump());
                let page_rect = prev.layout().page_rect(1).expect("page 1 rect");
                let expected_y =
                    (page_rect.y - f64::from(PAGE_MARGIN)).clamp(0.0, prev.layout().max_scroll_y());
                assert_eq!(prev.layout().current_page(), 1);
                assert!(
                    (prev.layout().scroll_y() - expected_y).abs() < 2.0,
                    "expected top-of-page scroll_y {expected_y}, got {}",
                    prev.layout().scroll_y()
                );
            });

            // Now hide preview back to Source, place caret at page 0 top ("Chapter One", y_pt <= 72.0),
            // jump before re-measurement, then re-measure at 500x700 -> must land cleanly at scroll_y = 0.0.
            view.set_mode(TypstViewMode::Source, Some(window), cx);
            let ch1_offset = MULTIPAGE_TYPST.find("Chapter One").expect("Chapter One") as u64;
            view.source_view().update(cx, |src, _cx| {
                src.document()
                    .set_selection(SourceSelection::from_range(ch1_offset..ch1_offset, false))
                    .expect("set cursor");
            });
            assert!(view.jump_preview_to_cursor(window, cx));
            assert!(view.preview_view().read(cx).has_pending_page_jump());
            view.preview_view().update(cx, |prev, _cx| {
                prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(500.0), px(700.0))),
                    1.0,
                );
                assert!(!prev.has_pending_page_jump());
                assert_eq!(prev.layout().current_page(), 0);
                assert!(
                    prev.layout().scroll_y() < 8.0,
                    "expected top-of-page 0 scroll_y near 0.0, got {}",
                    prev.layout().scroll_y()
                );
            });
        });
    });
}

#[gpui::test]
fn jump_while_stale_flushes_compile_and_executes_on_compiled_event(cx: &mut TestAppContext) {
    init_test_app(cx);
    let hooks = TypstHostHooks {
        runtime_preferences: TypstRuntimePreferences {
            compile_cadence: TypstCompileCadence::OnSave,
            ..TypstRuntimePreferences::default()
        },
        ..TypstHostHooks::default()
    };
    let (_dir, doc_entity) = open_sync_document(MULTIPAGE_TYPST, hooks, cx);
    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");
    let initial_compiled = compile_document(MULTIPAGE_TYPST, TypstWorldMode::untitled_workspace());
    let initial_doc = Arc::new(initial_compiled.document.expect("initial compiles"));

    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            let initial_rev = view.source_view().read(cx).document().revision();
            view.preview_view().update(cx, |prev, cx| {
                prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(640.0), px(700.0))),
                    1.0,
                );
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: initial_rev,
                        document: Some(Arc::clone(&initial_doc)),
                        pages: initial_compiled.pages.clone(),
                        outline: initial_compiled.outline.clone(),
                        diagnostics: Vec::new(),
                    }],
                    cx,
                );
            });

            // Edit source in OnSave mode so preview becomes stale, then jump to "Chapter Two".
            let doc_len = view.source_view().read(cx).document().len();
            assert!(view.source_view().update(cx, |src, cx| {
                src.replace_document_range(doc_len..doc_len, "\nUpdated line.\n", cx)
            }));
            let updated_source = view.read_full_source(cx).expect("updated source");
            let updated_rev = view.source_view().read(cx).document().revision();
            assert!(updated_rev > initial_rev);

            let ch2_offset = updated_source.find("Chapter Two").expect("Chapter Two") as u64;
            view.source_view().update(cx, |src, _cx| {
                src.document()
                    .set_selection(SourceSelection::from_range(ch2_offset..ch2_offset, false))
                    .expect("set cursor");
            });
            assert!(view.jump_preview_to_cursor(window, cx));
            {
                let prev = view.preview_view().read(cx);
                assert!(
                    prev.is_compiling(),
                    "stale jump must flush immediate compile"
                );
                assert!(
                    prev.has_pending_source_jump(),
                    "stale jump must queue pending_source_jump"
                );
            }

            // Deliver fresh Compiled event -> queued jump executes automatically.
            let updated_compiled =
                compile_document(&updated_source, TypstWorldMode::untitled_workspace());
            let updated_doc = Arc::new(updated_compiled.document.expect("updated compiles"));
            view.preview_view().update(cx, |prev, cx| {
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: updated_rev,
                        document: Some(updated_doc),
                        pages: updated_compiled.pages,
                        outline: updated_compiled.outline,
                        diagnostics: Vec::new(),
                    }],
                    cx,
                );
                assert!(!prev.has_pending_source_jump());
                assert_eq!(prev.last_compiled_revision(), Some(updated_rev));
                assert_eq!(prev.layout().current_page(), 1);
                assert!(
                    prev.jump_highlight()
                        .is_some_and(|(page, y)| page == 1 && y >= 0.0),
                    "expected highlight on page 1 after deferred compile jump"
                );
            });
        });
    });
}

#[gpui::test]
fn typst_source_context_menu_contains_jump_to_preview_with_shortcut(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (_dir, doc_entity) = open_sync_document(MULTIPAGE_TYPST, TypstHostHooks::default(), cx);
    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");
    let expected_shortcut = typst_jump_to_preview_shortcut_display();
    assert!(!expected_shortcut.is_empty());

    doc_cx.update(|_window, cx| {
        let source = doc_entity.read(cx).source_view().clone();
        let entries = source.read(cx).build_context_menu_entries(cx);
        let entry = entries
            .iter()
            .find(|item| item.id.as_ref() == "typst-ctx-jump-to-preview")
            .expect("typst-ctx-jump-to-preview entry");
        assert!(!entry.disabled);
        assert_eq!(entry.shortcut.as_deref(), Some(expected_shortcut.as_str()));
        assert_eq!(
            entry.command,
            Some(DocumentCommand::Custom("typst.jump_to_preview".to_owned()))
        );

        // Must not panic even when called under an exclusive `&mut` borrow of `SourceSurfaceView`.
        let entries_mut = source.update(cx, |src, cx| src.build_context_menu_entries(cx));
        assert!(
            entries_mut
                .iter()
                .any(|item| item.id.as_ref() == "typst-ctx-jump-to-preview")
        );
    });
}

#[gpui::test]
fn typst_ctrl_click_on_source_row_jumps_preview_without_panic(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (_dir, doc_entity) = open_sync_document(MULTIPAGE_TYPST, TypstHostHooks::default(), cx);
    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");
    let compiled = compile_document(MULTIPAGE_TYPST, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("sample compiles"));

    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            let current_rev = view.source_view().read(cx).document().revision();
            view.set_mode(TypstViewMode::Source, Some(window), cx);
            view.preview_view().update(cx, |prev, cx| {
                prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(640.0), px(700.0))),
                    1.0,
                );
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: current_rev,
                        document: Some(Arc::clone(&doc_arc)),
                        pages: compiled.pages.clone(),
                        outline: compiled.outline.clone(),
                        diagnostics: Vec::new(),
                    }],
                    cx,
                );
            });
        });
    });
    doc_cx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    doc_cx.run_until_parked();

    // Line 6 (0-based) is "== Chapter Two" on page 2.
    let click_pos = doc_cx.update(|window, cx| {
        window.activate_window();
        let source = doc_entity.read(cx).source_view().clone();
        let line_entity = source.read(cx).mounted_line(6).expect("mounted line 6");
        let handle = line_entity.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        let bounds = line_entity
            .read(cx)
            .last_bounds()
            .expect("painted bounds for line 6");
        bounds.center()
    });
    doc_cx.simulate_mouse_down(click_pos, MouseButton::Left, Modifiers::control());
    doc_cx.simulate_mouse_up(click_pos, MouseButton::Left, Modifiers::control());
    doc_cx.run_until_parked();

    doc_cx.update(|_window, cx| {
        let view = doc_entity.read(cx);
        assert_eq!(view.mode(), TypstViewMode::Split);
        assert!(
            view.source_view().read(cx).pointer_drag_session().is_none(),
            "Ctrl+Click jump must consume capture-phase mouse-down without starting drag"
        );
        let prev = view.preview_view().read(cx);
        assert_eq!(prev.layout().current_page(), 1);
        assert!(
            prev.jump_highlight()
                .is_some_and(|(page, y)| page == 1 && y >= 0.0),
            "expected highlight on page 1 after Ctrl+Click jump"
        );
    });
}

#[gpui::test]
fn failed_compile_jump_expands_diagnostics_instead_of_using_stale_doc(cx: &mut TestAppContext) {
    init_test_app(cx);
    let hooks = TypstHostHooks {
        runtime_preferences: TypstRuntimePreferences {
            compile_cadence: TypstCompileCadence::OnSave,
            ..TypstRuntimePreferences::default()
        },
        ..TypstHostHooks::default()
    };
    let (_dir, doc_entity) = open_sync_document(MULTIPAGE_TYPST, hooks, cx);
    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");
    let compiled = compile_document(MULTIPAGE_TYPST, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("initial compiles"));

    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            let rev1 = view.source_view().read(cx).document().revision();
            view.preview_view().update(cx, |prev, cx| {
                prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(640.0), px(700.0))),
                    1.0,
                );
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: rev1,
                        document: Some(Arc::clone(&doc_arc)),
                        pages: compiled.pages.clone(),
                        outline: compiled.outline.clone(),
                        diagnostics: Vec::new(),
                    }],
                    cx,
                );
                assert_eq!(prev.last_compiled_revision(), Some(rev1));
                assert_eq!(prev.last_compiled_doc_revision(), Some(rev1));
            });

            // Edit source to rev2 in OnSave mode and jump to "Chapter Two".
            let doc_len = view.source_view().read(cx).document().len();
            assert!(view.source_view().update(cx, |src, cx| {
                src.replace_document_range(doc_len..doc_len, "\n#unknown_fn()\n", cx)
            }));
            let updated_source = view.read_full_source(cx).expect("updated source");
            let rev2 = view.source_view().read(cx).document().revision();
            assert!(rev2 > rev1);
            let ch2_offset = updated_source.find("Chapter Two").expect("Chapter Two") as u64;
            view.source_view().update(cx, |src, _cx| {
                src.document()
                    .set_selection(SourceSelection::from_range(ch2_offset..ch2_offset, false))
                    .expect("set cursor");
            });

            assert!(view.jump_preview_to_cursor(window, cx));
            // Calling again while rev2 is already in flight queues cleanly without error.
            assert!(view.jump_preview_to_cursor(window, cx));
            {
                let prev = view.preview_view().read(cx);
                assert!(prev.is_compiling());
                assert_eq!(prev.latest_submitted_revision(), Some(rev2));
                assert!(prev.has_pending_source_jump());
            }

            // Rev2 fails compilation while rev1 document remains retained for zero white-screen.
            view.preview_view().update(cx, |prev, cx| {
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: rev2,
                        document: None,
                        pages: Vec::new(),
                        outline: Vec::new(),
                        diagnostics: vec![TypstDiagnostic {
                            severity: TypstDiagnosticSeverity::Error,
                            message: "unknown variable: unknown_fn".to_owned(),
                            hints: Vec::new(),
                            path: Some("sync.typ".to_owned()),
                            is_main_file: true,
                            line: Some(10),
                            col: Some(2),
                            span_range: None,
                        }],
                    }],
                    cx,
                );
                assert!(!prev.has_pending_source_jump());
                assert_eq!(prev.last_compiled_revision(), Some(rev2));
                assert_eq!(prev.last_compiled_doc_revision(), Some(rev1));
                assert!(prev.compiled_document().is_some());
                assert!(prev.jump_highlight().is_none());
                assert!(
                    prev.is_diagnostics_expanded(),
                    "failed compile jump must expand diagnostics instead of jumping against stale rev1"
                );
            });

            // Jumping again on already-failed rev2 also expands diagnostics and returns false.
            assert!(!view.jump_preview_to_cursor(window, cx));
            let prev = view.preview_view().read(cx);
            assert!(prev.is_diagnostics_expanded());
            assert!(prev.jump_highlight().is_none());
        });
    });
}

#[gpui::test]
fn preview_mode_disables_forward_jump_and_embedded_flag(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (_dir, doc_entity) = open_sync_document(MULTIPAGE_TYPST, TypstHostHooks::default(), cx);
    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");
    let compiled = compile_document(MULTIPAGE_TYPST, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("sample compiles"));

    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            let current_rev = view.source_view().read(cx).document().revision();
            view.preview_view().update(cx, |prev, cx| {
                prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(800.0), px(700.0))),
                    1.0,
                );
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: current_rev,
                        document: Some(Arc::clone(&doc_arc)),
                        pages: compiled.pages.clone(),
                        outline: compiled.outline.clone(),
                        diagnostics: Vec::new(),
                    }],
                    cx,
                );
            });

            assert!(view.preview_view().read(cx).is_embedded_in_split());
            view.set_mode(TypstViewMode::Preview, Some(window), cx);
            assert!(
                !view.preview_view().read(cx).is_embedded_in_split(),
                "Preview mode must clear embedded_in_split so the Jump toolbar button is hidden"
            );
            assert!(!view.jump_preview_to_cursor(window, cx));
            assert_eq!(view.mode(), TypstViewMode::Preview);
            assert!(view.preview_view().read(cx).jump_highlight().is_none());
            assert!(matches!(
                view.dispatch_document_command(
                    DocumentCommand::Custom("typst.jump_to_preview".to_owned()),
                    window,
                    cx,
                ),
                CommandDispatchResult::Unsupported(_)
            ));

            view.set_mode(TypstViewMode::Split, Some(window), cx);
            assert!(view.preview_view().read(cx).is_embedded_in_split());
        });
    });
}

#[gpui::test]
fn sync_canvas_bounds_reports_chrome_changed_and_replayed_jump(cx: &mut TestAppContext) {
    init_test_app(cx);
    let (_dir, doc_entity) = open_sync_document(MULTIPAGE_TYPST, TypstHostHooks::default(), cx);
    let (_, doc_cx) = cx.add_window_view(|_window, _cx| DocHost(doc_entity.clone()));
    doc_cx.refresh().expect("initial refresh");
    let compiled = compile_document(MULTIPAGE_TYPST, TypstWorldMode::untitled_workspace());
    let doc_arc = Arc::new(compiled.document.expect("sample compiles"));

    doc_cx.update(|window, cx| {
        doc_entity.update(cx, |view, cx| {
            let current_rev = view.source_view().read(cx).document().revision();
            view.set_mode(TypstViewMode::Source, Some(window), cx);
            view.preview_view().update(cx, |prev, cx| {
                prev.apply_worker_events(
                    vec![TypstWorkerEvent::Compiled {
                        revision: current_rev,
                        document: Some(Arc::clone(&doc_arc)),
                        pages: compiled.pages.clone(),
                        outline: compiled.outline.clone(),
                        diagnostics: Vec::new(),
                    }],
                    cx,
                );
            });

            let ch2_offset = MULTIPAGE_TYPST.find("Chapter Two").expect("Chapter Two") as u64;
            view.source_view().update(cx, |src, _cx| {
                src.document()
                    .set_selection(SourceSelection::from_range(ch2_offset..ch2_offset, false))
                    .expect("set cursor");
            });
            assert!(view.jump_preview_to_cursor(window, cx));
            assert!(view.preview_view().read(cx).has_pending_page_jump());

            view.preview_view().update(cx, |prev, _cx| {
                let first = prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(500.0), px(700.0))),
                    1.0,
                );
                assert_eq!(
                    first,
                    CanvasSyncOutcome {
                        replayed_jump: true,
                        chrome_changed: true,
                    }
                );

                let unchanged = prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(500.0), px(700.0))),
                    1.0,
                );
                assert_eq!(unchanged, CanvasSyncOutcome::default());

                // Narrowing across 430px switches Compact -> Narrow tier.
                let narrowed = prev.sync_canvas_bounds(
                    Bounds::new(point(px(0.0), px(0.0)), size(px(360.0), px(700.0))),
                    1.0,
                );
                assert_eq!(
                    narrowed,
                    CanvasSyncOutcome {
                        replayed_jump: false,
                        chrome_changed: true,
                    }
                );
            });
        });
    });
}
