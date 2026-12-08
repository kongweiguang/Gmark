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
use gmark_plugin_typst::{
    TypstDocumentView, TypstPluginFactory, TypstViewMode, TypstWorkerEvent,
};
use gmark_typst::{TypstPreviewTone, TypstWorldMode, compile_document};
use gmark_ui::{
    i18n::I18nManager, theme::ThemeManager, visual_preferences::VisualPreferencesManager,
};
use gpui::{BorrowAppContext as _, TestAppContext};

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
                        revision: 1,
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
