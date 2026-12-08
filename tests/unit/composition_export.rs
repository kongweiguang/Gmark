// @author kongweiguang

//! Wave B 跨 crate 终局收尾回归测试：
//! - 偏好初始化与保存同步全量透传 `MarkdownEditorSettings`（含 `image_paste_behavior`）、
//!   `SourceEditorSettings` 与 `GlobalEditorSettings`；
//! - `ExportSelection` 在 `SourceSurfaceView` / `StructuredSurfaceView` 上支持纯文本选区导出与无选区提示。

use gmark_application::OpenEntryPoint;
use gmark_config::{
    AppPreferences, AttachmentDisplayMode, ImageDisplayMode, ImagePasteBehavior,
    MediaDisplayPreferences, VisualAccessibilityPreferences,
};
use gmark_document_core::{FormatId, LoadingPolicy, SourceSelection};
use gmark_plugin_markdown::MarkdownEditorSettings;
use gmark_plugin_source::{SourceEditorSettings, SourceSurfaceView};
use gmark_plugin_structured::StructuredSurfaceView;
use gmark_ui::{theme::ThemeManager, visual_preferences::VisualPreferencesManager};
use gmark_workbench::{DocumentCommand, DocumentOpenRequest, GlobalEditorSettings, NoticeLevel};
use gpui::{TestAppContext, WindowOptions};

use super::{
    ExportContent, ExportKind, ExportPayload, ExportTaskOutcome, execute_export_task_with_theme,
    existing_paths, extract_export_payload, format_export_completed_target,
    needs_normalized_overwrite_confirmation, normalize_export_target_path,
    resolve_typst_export_root, run_export_task, run_export_task_with_theme, typst_svg_page_paths,
    write_typst_svg_pages_cancellable,
};
use crate::adapters::export::{ExportOptions, export_options_from_media_display};
use crate::composition::DesktopComposition;
use crate::config::EditorSettings;
use crate::i18n::I18nManager;

#[gpui::test]
fn preferences_init_and_sync_propagate_to_markdown_source_and_workbench(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let initial = AppPreferences {
            editor_font_family: "JetBrains Mono".to_owned(),
            code_folding: false,
            format_on_save: true,
            spell_check: true,
            show_hidden_files: true,
            image_paste_behavior: ImagePasteBehavior::CopyToNamedAssetsFolder,
            ..AppPreferences::default()
        };
        EditorSettings::init_from_preferences(cx, &initial);

        assert_eq!(
            MarkdownEditorSettings::image_paste_behavior(cx),
            ImagePasteBehavior::CopyToNamedAssetsFolder
        );
        assert_eq!(
            MarkdownEditorSettings::editor_font_family(cx).as_deref(),
            Some("JetBrains Mono")
        );
        assert!(MarkdownEditorSettings::spell_check(cx));

        let src_settings = &cx.global::<SourceEditorSettings>().0;
        assert_eq!(src_settings.editor_font_family, "JetBrains Mono");
        assert!(!src_settings.code_folding);
        assert!(src_settings.format_on_save);

        assert!(GlobalEditorSettings::current(cx).show_hidden_files);

        let updated = AppPreferences {
            editor_font_family: "Cascadia Code".to_owned(),
            code_folding: true,
            format_on_save: false,
            spell_check: false,
            show_hidden_files: false,
            image_paste_behavior: ImagePasteBehavior::CopyToDocumentFolder,
            ..AppPreferences::default()
        };
        EditorSettings::sync_from_preferences(cx, &updated);

        assert_eq!(
            MarkdownEditorSettings::image_paste_behavior(cx),
            ImagePasteBehavior::CopyToDocumentFolder
        );
        assert_eq!(
            MarkdownEditorSettings::editor_font_family(cx).as_deref(),
            Some("Cascadia Code")
        );
        assert!(!MarkdownEditorSettings::spell_check(cx));

        let src_updated = &cx.global::<SourceEditorSettings>().0;
        assert_eq!(src_updated.editor_font_family, "Cascadia Code");
        assert!(src_updated.code_folding);
        assert!(!src_updated.format_on_save);
        assert!(!GlobalEditorSettings::current(cx).show_hidden_files);
    });
}

#[gpui::test]
async fn export_selection_exports_plain_text_for_source_and_structured_views(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let txt_path = dir.path().join("notes.txt");
    std::fs::write(&txt_path, "你好世界\nplain line\n").expect("write txt");
    let csv_path = dir.path().join("people.csv");
    std::fs::write(&csv_path, "name,score\nAlice,95\n").expect("write csv");

    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        EditorSettings::init_from_preferences(cx, &AppPreferences::default());
        DesktopComposition::init(cx);
    });

    let open_txt = txt_path.clone();
    let open_csv = csv_path.clone();
    let window_handle = cx
        .update(|cx| {
            let composition = DesktopComposition::ensure(cx);
            composition.open_workbench_window(
                cx,
                WindowOptions::default(),
                LoadingPolicy::default(),
                move |wb, window, cx| {
                    wb.open_document(
                        DocumentOpenRequest::for_path(
                            FormatId::PLAIN_TEXT,
                            open_txt,
                            OpenEntryPoint::NewWindow,
                        ),
                        None,
                        window,
                        cx,
                    )
                    .expect("open txt");
                    wb.open_document(
                        DocumentOpenRequest::for_path(
                            FormatId::CSV,
                            open_csv,
                            OpenEntryPoint::NewWindow,
                        ),
                        None,
                        window,
                        cx,
                    )
                    .expect("open csv");
                },
            )
        })
        .expect("open workbench window");

    // 1. StructuredSurfaceView (CSV): 默认选中首个数据单元格时导出纯文本选区，绝不包裹 HTML。
    cx.update(|cx| {
        window_handle
            .update(cx, |wb, _window, cx| {
                let item = wb.focused_item().expect("focused csv item");
                assert!(item.view().downcast::<StructuredSurfaceView>().is_ok());
                match extract_export_payload(&item, true, cx) {
                    ExportPayload::PlainText(text) => assert_eq!(text, "Alice"),
                    ExportPayload::EmptySelection => {
                        panic!("expected default CSV cell selection")
                    }
                    ExportPayload::Markdown(_)
                    | ExportPayload::Typst { .. }
                    | ExportPayload::Unsupported => {
                        panic!("CSV selection must export as plain text")
                    }
                }
            })
            .expect("verify csv selection payload");
    });

    // 2. 切回 SourceSurfaceView (TXT)：无选区时返回 EmptySelection 并弹中文提示；选中后导出 UTF-8 纯文本。
    let export_out = dir.path().join("notes.selection.txt");
    cx.update(|cx| {
        window_handle
            .update(cx, |wb, window, cx| {
                let pane_id = wb.focused_pane_id();
                let txt_tab_id = wb
                    .pane_tree()
                    .pane(pane_id)
                    .expect("pane")
                    .tabs()
                    .first()
                    .expect("txt tab")
                    .tab_id;
                wb.set_active_tab(pane_id, txt_tab_id, window, cx)
                    .expect("activate txt tab");

                let item = wb.focused_item().expect("focused txt item");
                assert!(matches!(
                    extract_export_payload(&item, true, cx),
                    ExportPayload::EmptySelection
                ));

                // 无选区触发 ExportSelection 应经 `window.defer` 安全发出本地化警告提示（绝不重入 panic）。
                let _ = wb.dispatch_document_command(DocumentCommand::ExportSelection, window, cx);
            })
            .expect("dispatch empty selection export");
    });
    cx.run_until_parked();

    cx.update(|cx| {
        window_handle
            .update(cx, |wb, _window, cx| {
                let expected = cx
                    .global::<I18nManager>()
                    .strings()
                    .shell
                    .export_selection_empty
                    .clone();
                assert_eq!(
                    wb.chrome_snapshot(cx).notice,
                    Some((NoticeLevel::Warning, expected.into()))
                );

                // 选中 “你好” 后再提取并落盘纯文本。
                let item = wb.focused_item().expect("focused txt item");
                let src = item
                    .view()
                    .downcast::<SourceSurfaceView>()
                    .expect("source view");
                src.update(cx, |view, _cx| {
                    view.document()
                        .set_selection(SourceSelection::from_range(0..("你好".len() as u64), false))
                        .expect("select cjk text");
                });
                let ExportPayload::PlainText(selected) = extract_export_payload(&item, true, cx)
                else {
                    panic!("source selection must yield PlainText payload");
                };
                assert_eq!(selected, "你好");
                assert_eq!(
                    ExportKind::Selection.default_filename("notes", true),
                    "notes.selection.txt"
                );
                let theme = cx.global::<ThemeManager>().current_arc();
                let cancel = std::sync::atomic::AtomicBool::new(false);
                run_export_task(
                    ExportKind::Selection,
                    ExportContent::PlainText(&selected),
                    &theme,
                    "notes",
                    Some(&txt_path),
                    &export_out,
                    &ExportOptions::default(),
                    &cancel,
                )
                .expect("write plain text selection");
            })
            .expect("verify source selection export");
    });

    assert_eq!(
        std::fs::read_to_string(&export_out).expect("read exported selection"),
        "你好"
    );
}

#[gpui::test]
async fn export_payload_routes_markdown_svg_and_image_via_pane_item_contract(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let md_path = dir.path().join("doc.md");
    std::fs::write(&md_path, "# Heading\n\nBody text\n").expect("write md");
    let svg_path = dir.path().join("icon.svg");
    std::fs::write(
        &svg_path,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\"></svg>\n",
    )
    .expect("write svg");

    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "en-US");
        ThemeManager::init(cx);
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        EditorSettings::init_from_preferences(cx, &AppPreferences::default());
        DesktopComposition::init(cx);
    });

    let open_md = md_path.clone();
    let open_svg = svg_path.clone();
    let window_handle = cx
        .update(|cx| {
            let composition = DesktopComposition::ensure(cx);
            composition.open_workbench_window(
                cx,
                WindowOptions::default(),
                LoadingPolicy::default(),
                move |wb, window, cx| {
                    wb.open_document(
                        DocumentOpenRequest::for_path(
                            FormatId::MARKDOWN,
                            open_md,
                            OpenEntryPoint::NewWindow,
                        ),
                        None,
                        window,
                        cx,
                    )
                    .expect("open md");
                    wb.open_document(
                        DocumentOpenRequest::for_path(
                            FormatId::SVG,
                            open_svg,
                            OpenEntryPoint::NewWindow,
                        ),
                        None,
                        window,
                        cx,
                    )
                    .expect("open svg");
                },
            )
        })
        .expect("open workbench window");

    cx.update(|cx| {
        window_handle
            .update(cx, |wb, window, cx| {
                // Active tab is SVG (default Preview mode) -> full & selection export unsupported.
                let svg_item = wb.focused_item().expect("svg item");
                assert_eq!(svg_item.format_id(), FormatId::SVG);
                assert!(matches!(
                    extract_export_payload(&svg_item, false, cx),
                    ExportPayload::Unsupported
                ));
                assert!(matches!(
                    extract_export_payload(&svg_item, true, cx),
                    ExportPayload::Unsupported
                ));

                // Switch SVG to Source -> empty selection yields EmptySelection; selecting yields PlainText.
                let _ = wb.dispatch_document_command(
                    DocumentCommand::SetViewMode("source".to_owned()),
                    window,
                    cx,
                );
                assert!(matches!(
                    extract_export_payload(&svg_item, true, cx),
                    ExportPayload::EmptySelection
                ));

                // Switch to Markdown tab -> full export yields Markdown payload cleanly via trait.
                let pane_id = wb.focused_pane_id();
                let md_tab_id = wb
                    .pane_tree()
                    .pane(pane_id)
                    .expect("pane")
                    .tabs()
                    .first()
                    .expect("md tab")
                    .tab_id;
                wb.set_active_tab(pane_id, md_tab_id, window, cx)
                    .expect("activate md tab");
                let md_item = wb.focused_item().expect("md item");
                match extract_export_payload(&md_item, false, cx) {
                    ExportPayload::Markdown(body) => assert!(body.contains("# Heading")),
                    _ => panic!("expected Markdown full export payload"),
                }
            })
            .expect("verify export payload routing");
    });
}

#[gpui::test]
fn preferences_init_applies_custom_theme_style_and_html_export_media_display(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().expect("create tempdir");
    let doc_path = dir.path().join("demo.md");
    std::fs::write(dir.path().join("spec.pdf"), b"%PDF-1.4\n").expect("write spec.pdf");
    let html_out = dir.path().join("demo.html");
    let markdown = "![Cover](./cover.png)\n\n[Spec](./spec.pdf)\n\n[Demo](./demo.mp4)\n";

    cx.update(|cx| {
        ThemeManager::init_with_preference(
            cx,
            gmark_config::ThemeAppearance::Dark,
            gmark_config::ThemePalette::Paper,
        );
        VisualPreferencesManager::init(cx, VisualAccessibilityPreferences::default());
        let prefs = AppPreferences {
            custom_theme_id: Some("nord-dark".to_owned()),
            markdown_style_id: "editorial".to_owned(),
            media_display: MediaDisplayPreferences {
                image_mode: ImageDisplayMode::Link,
                video_audio_mode: AttachmentDisplayMode::Link,
                file_mode: AttachmentDisplayMode::Card,
            },
            ..AppPreferences::default()
        };
        EditorSettings::init_from_preferences(cx, &prefs);

        let tm = cx.global::<ThemeManager>();
        assert_eq!(tm.current_theme_id(), "nord-dark");
        assert_eq!(tm.current_markdown_style_id(), "editorial");

        let export_options = export_options_from_media_display(EditorSettings::media_display(cx));
        let cancel = std::sync::atomic::AtomicBool::new(false);
        run_export_task(
            ExportKind::Html,
            ExportContent::Markdown(markdown),
            &tm.current_arc(),
            "Demo",
            Some(&doc_path),
            &html_out,
            &export_options,
            &cancel,
        )
        .expect("export html with media display prefs");
    });

    let html = std::fs::read_to_string(&html_out).expect("read exported html");
    assert!(
        !html.contains("<img"),
        "image_mode=Link must not emit inline <img>: {html}"
    );
    assert!(
        html.contains("gmark-resource-card") && html.contains("<small>spec.pdf</small>"),
        "file_mode=Card must render file link as resource card: {html}"
    );
    assert!(
        html.contains("<a href=\"./demo.mp4\"") && !html.contains("<video"),
        "video_audio_mode=Link must emit hyperlink instead of video card: {html}"
    );
    // 默认导出使用纸张浅色主题，即使编辑器在暗色主题下也输出浅色页面。
    assert!(
        html.contains("color-scheme: light;")
            && html.contains("--vlt-bg: rgba(255,255,255,1.000);"),
        "default HTML export must use paper-light theme even when editor is dark"
    );
}

#[test]
fn normalize_export_target_path_appends_missing_extensions_and_preserves_valid_ones() {
    use std::path::PathBuf;

    assert_eq!(
        normalize_export_target_path(PathBuf::from("report"), ExportKind::Pdf, false),
        PathBuf::from("report.pdf")
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("report.v2"), ExportKind::Pdf, false),
        PathBuf::from("report.v2.pdf")
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("report.pdf"), ExportKind::Pdf, false),
        PathBuf::from("report.pdf")
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("page.htm"), ExportKind::Html, false),
        PathBuf::from("page.htm")
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("notes"), ExportKind::Typst, false),
        PathBuf::from("notes.typ")
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("diagram"), ExportKind::Svg, false),
        PathBuf::from("diagram.svg")
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("excerpt.md"), ExportKind::Selection, false),
        PathBuf::from("excerpt.md")
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("excerpt"), ExportKind::Selection, true),
        PathBuf::from("excerpt.txt")
    );
}

#[test]
fn html_export_respects_follow_editor_theme_and_editor_font_family() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let dark = crate::theme::Theme::gmark_dark();
    let cancel = std::sync::atomic::AtomicBool::new(false);

    let follow_out = dir.path().join("dark.html");
    let dark_export = crate::theme::resolve_export_theme(
        &dark,
        true,
        Some("JetBrains Mono, PingFang SC".to_owned()),
    );
    run_export_task_with_theme(
        ExportKind::Html,
        ExportContent::Markdown("# Dark Export\n"),
        &dark_export,
        "Dark Export",
        None,
        &follow_out,
        &ExportOptions::default(),
        &cancel,
    )
    .expect("export html following dark editor theme");

    let html = std::fs::read_to_string(&follow_out).expect("read dark html");
    assert!(html.contains("color-scheme: dark;"));
    assert!(html.contains("\"JetBrains Mono\", \"PingFang SC\""));
}

#[test]
fn typst_export_routes_markdown_to_typ_and_native_typst_to_pdf_png_svg() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let theme = crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
    let cancel = std::sync::atomic::AtomicBool::new(false);

    // 1. Markdown -> .typ source
    let md_typ_out = dir.path().join("notes.typ");
    run_export_task_with_theme(
        ExportKind::Typst,
        ExportContent::Markdown("# Typst Source\n\nHello *world*.\n"),
        &theme,
        "Typst Source",
        None,
        &md_typ_out,
        &ExportOptions::default(),
        &cancel,
    )
    .expect("export markdown to typst source");
    let typ_text = std::fs::read_to_string(&md_typ_out).expect("read .typ");
    assert!(typ_text.contains("#heading(level: 1)[Typst Source]"));

    // 2. Native Typst -> PDF, PNG, SVG, Markdown
    let typst_doc = "= Report\n\nHello from GMark Typst.\n";
    let main_typ = dir.path().join("report.typ");
    let pdf_out = dir.path().join("report.pdf");
    run_export_task_with_theme(
        ExportKind::Pdf,
        ExportContent::Typst {
            source: typst_doc,
            main_path: Some(&main_typ),
            root_dir: Some(dir.path()),
        },
        &theme,
        "Report",
        None,
        &pdf_out,
        &ExportOptions::default(),
        &cancel,
    )
    .expect("export native typst to pdf");
    assert!(
        std::fs::read(&pdf_out)
            .expect("read pdf")
            .starts_with(b"%PDF-")
    );

    let png_out = dir.path().join("report.png");
    run_export_task_with_theme(
        ExportKind::Image,
        ExportContent::Typst {
            source: typst_doc,
            main_path: Some(&main_typ),
            root_dir: Some(dir.path()),
        },
        &theme,
        "Report",
        None,
        &png_out,
        &ExportOptions::default(),
        &cancel,
    )
    .expect("export native typst to png");
    assert!(
        std::fs::read(&png_out)
            .expect("read png")
            .starts_with(b"\x89PNG\r\n\x1a\n")
    );

    let svg_out = dir.path().join("report.svg");
    run_export_task_with_theme(
        ExportKind::Svg,
        ExportContent::Typst {
            source: typst_doc,
            main_path: Some(&main_typ),
            root_dir: Some(dir.path()),
        },
        &theme,
        "Report",
        None,
        &svg_out,
        &ExportOptions::default(),
        &cancel,
    )
    .expect("export native typst to svg");
    let svg = std::fs::read_to_string(&svg_out).expect("read svg");
    assert!(svg.contains("<svg"));

    let md_out = dir.path().join("report.md");
    run_export_task_with_theme(
        ExportKind::Markdown,
        ExportContent::Typst {
            source: "= Report\n\nHello *Typst* with `code`.\n",
            main_path: Some(&main_typ),
            root_dir: Some(dir.path()),
        },
        &theme,
        "Report",
        None,
        &md_out,
        &ExportOptions::default(),
        &cancel,
    )
    .expect("export native typst to markdown");
    let md_text = std::fs::read_to_string(&md_out).expect("read exported md");
    assert!(md_text.contains("# Report"), "md={md_text}");
    assert!(md_text.contains("**Typst**"), "md={md_text}");
    assert!(md_text.contains("`code`"), "md={md_text}");
}

#[test]
fn markdown_selection_export_to_txt_writes_raw_utf8_not_html() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let theme = crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let txt_out = dir.path().join("excerpt.txt");

    run_export_task_with_theme(
        ExportKind::Selection,
        ExportContent::Markdown("# Selected\n\nBody text"),
        &theme,
        "Selected",
        None,
        &txt_out,
        &ExportOptions::default(),
        &cancel,
    )
    .expect("export markdown selection to txt");

    let text = std::fs::read_to_string(&txt_out).expect("read txt");
    assert_eq!(text, "# Selected\n\nBody text");
    assert!(!text.contains("<!doctype html>"));
}

#[test]
fn workspace_allowed_root_inlines_parent_relative_images_and_paper_size_propagates() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let docs = dir.path().join("docs");
    let assets = dir.path().join("assets");
    std::fs::create_dir_all(&docs).expect("create docs");
    std::fs::create_dir_all(&assets).expect("create assets");
    std::fs::write(assets.join("pic.png"), [137, 80, 78, 71, 13, 10, 26, 10]).expect("write png");

    let doc_path = docs.join("guide.md");
    let html_out = dir.path().join("guide.html");
    let typ_out = dir.path().join("guide.typ");
    let theme = crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let options = ExportOptions {
        allowed_root: Some(dir.path().to_path_buf()),
        paper_size: gmark_export::TypstPaperSize::Letter,
        ..ExportOptions::default()
    };

    run_export_task_with_theme(
        ExportKind::Html,
        ExportContent::Markdown("![Pic](../assets/pic.png)\n"),
        &theme,
        "Guide",
        Some(&doc_path),
        &html_out,
        &options,
        &cancel,
    )
    .expect("export html with allowed_root");
    let html = std::fs::read_to_string(&html_out).expect("read html");
    assert!(
        html.contains("data:image/png;base64,"),
        "../assets/pic.png inside allowed_root must inline: {html}"
    );

    run_export_task_with_theme(
        ExportKind::Typst,
        ExportContent::Markdown("# Letter Doc\n"),
        &theme,
        "Letter Doc",
        Some(&doc_path),
        &typ_out,
        &options,
        &cancel,
    )
    .expect("export typst with paper size");
    let typ = std::fs::read_to_string(&typ_out).expect("read typ");
    assert!(typ.contains("paper: \"us-letter\""), "typ={typ}");
}

#[test]
fn overwrite_guards_multipage_svg_fanout_cleanup_and_notice_formatting() {
    use gmark_config::TypstSandboxMode;
    use gmark_export::ExportLocale;
    use std::path::{Path, PathBuf};

    assert!(needs_normalized_overwrite_confirmation(
        Path::new("report"),
        Path::new("report.pdf")
    ));
    assert!(!needs_normalized_overwrite_confirmation(
        Path::new("report.pdf"),
        Path::new("report.pdf")
    ));

    let dir = tempfile::tempdir().expect("create tempdir");
    let target = dir.path().join("slides.svg");
    let page1 = dir.path().join("slides-1.svg");
    let page2 = dir.path().join("slides-2.svg");
    assert_eq!(typst_svg_page_paths(&target, 2), vec![page1.clone(), page2.clone()]);

    // Pre-existing page-2 triggers NeedsSvgFanoutOverwrite without modifying disk!
    std::fs::write(&page2, "EXISTING-PAGE-2").expect("seed existing page 2");
    assert_eq!(existing_paths(&[page1.clone(), page2.clone()]), vec![page2.clone()]);

    let theme = crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let two_page_typst = "= Page 1\n#pagebreak()\n= Page 2\n";
    let outcome = execute_export_task_with_theme(
        ExportKind::Svg,
        ExportContent::Typst {
            source: two_page_typst,
            main_path: None,
            root_dir: None,
        },
        &theme,
        "Slides",
        None,
        &target,
        &ExportOptions::default(),
        &cancel,
    )
    .expect("compile multipage svg");
    match outcome {
        ExportTaskOutcome::NeedsSvgFanoutOverwrite { pages, conflicts } => {
            assert_eq!(pages.len(), 2);
            assert_eq!(conflicts, vec![page2.clone()]);
            assert!(!page1.exists(), "must not write page 1 before confirmation");
            assert_eq!(
                std::fs::read_to_string(&page2).expect("read existing"),
                "EXISTING-PAGE-2"
            );

            // Cancelled write removes newly-created pages and leaves pre-existing files untouched.
            let pre_cancelled = std::sync::atomic::AtomicBool::new(true);
            assert!(write_typst_svg_pages_cancellable(&target, &pages, &pre_cancelled).is_err());
            assert!(!page1.exists());
            assert_eq!(
                std::fs::read_to_string(&page2).expect("read existing after cancel"),
                "EXISTING-PAGE-2"
            );

            // Confirmed write succeeds and returns exact page paths for accurate completion notice.
            let written = write_typst_svg_pages_cancellable(&target, &pages, &cancel)
                .expect("write multipage svg");
            assert_eq!(written, vec![page1.clone(), page2.clone()]);
            let en_notice = format_export_completed_target(&written, ExportLocale::EnUs);
            assert!(en_notice.contains("slides-1.svg") && en_notice.contains("slides-2.svg"));
            assert!(en_notice.contains("2 pages"), "en_notice={en_notice}");
            let zh_notice = format_export_completed_target(&written, ExportLocale::ZhCn);
            assert!(zh_notice.contains("共 2 页"), "zh_notice={zh_notice}");
        }
        ExportTaskOutcome::Completed(_) => panic!("expected overwrite confirmation for existing slides-2.svg"),
    }

    // Typst sandbox root resolution: untitled & CurrentFileOnly strictly return None.
    let ws = dir.path().to_path_buf();
    let nested = ws.join("sub").join("doc.typ");
    assert_eq!(
        resolve_typst_export_root(None, Some(&ws), Some(&ws), TypstSandboxMode::Workspace),
        None
    );
    assert_eq!(
        resolve_typst_export_root(
            Some(&nested),
            Some(&ws),
            Some(&ws),
            TypstSandboxMode::CurrentFileOnly
        ),
        None
    );
    assert_eq!(
        resolve_typst_export_root(
            Some(&nested),
            None,
            Some(&ws),
            TypstSandboxMode::Workspace
        ),
        Some(ws)
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("doc"), ExportKind::Markdown, false),
        PathBuf::from("doc.md")
    );
}
