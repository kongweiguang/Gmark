// @author kongweiguang

use super::*;

/// Use real preferences to simulate the process of removing rights from another window, thereby avoiding reliance on network speed or the timing of save dialog boxes.
#[gpui::test]
fn typst_export_revocation_keeps_existing_output_and_allows_retry(cx: &mut TestAppContext) {
    use gmark_config::TypstSandboxMode;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let dir = tempfile::tempdir().expect("workspace");
    let main = dir.path().join("main.typ");
    let output = dir.path().join("report.pdf");
    std::fs::write(&main, "= Report").expect("main");
    std::fs::write(&output, b"original").expect("existing export");
    let theme =
        crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
    let render = |cancel: &Arc<AtomicBool>| {
        execute_export_task_with_theme(
            ExportKind::Pdf,
            ExportContent::Typst {
                source: "= Report",
                main_path: Some(&main),
                root_dir: Some(dir.path()),
                shadows: None,
            },
            &theme,
            "Report",
            None,
            &output,
            &ExportOptions::default(),
            cancel,
            Some(Arc::clone(cancel)),
        )
    };
    let mut prefs = AppPreferences::default();
    prefs.typst.allow_package_downloads = true;
    cx.update(|cx| EditorSettings::init_from_preferences(cx, &prefs));
    for strict in [false, true] {
        let cancel = Arc::new(AtomicBool::new(false));
        let _observer =
            cx.update(|cx| super::super::observe_typst_export_policy(cx, Arc::clone(&cancel)));
        prefs.editor_font_size += 1;
        cx.update(|cx| EditorSettings::sync_from_preferences(cx, &prefs));
        assert!(!cancel.load(Ordering::Acquire));
        if strict {
            prefs.typst.sandbox_mode = TypstSandboxMode::CurrentFileOnly;
        } else {
            prefs.typst.allow_package_downloads = false;
        }
        cx.update(|cx| EditorSettings::sync_from_preferences(cx, &prefs));
        prefs.typst.sandbox_mode = TypstSandboxMode::Workspace;
        prefs.typst.allow_package_downloads = true;
        cx.update(|cx| EditorSettings::sync_from_preferences(cx, &prefs));
        assert!(cancel.load(Ordering::Acquire));
        assert!(render(&cancel).is_err());
        assert_eq!(std::fs::read(&output).expect("original"), b"original");
    }
    render(&Arc::new(AtomicBool::new(false))).expect("fresh export");
    assert!(std::fs::read(output).expect("pdf").starts_with(b"%PDF-"));
}

#[test]
fn typst_export_routes_markdown_to_typ_and_native_typst_to_pdf_png_svg() {
    let dir = tempfile::tempdir().expect("create tempdir");
    let theme =
        crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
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
            shadows: None,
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
            shadows: None,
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
            shadows: None,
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
            shadows: None,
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
    let theme =
        crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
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
    let theme =
        crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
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

/// For multi-page exports, no pages should be written before the overwrite operation is confirmed. Offline testing does not grant download permissions.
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
    assert_eq!(
        typst_svg_page_paths(&target, 2),
        vec![page1.clone(), page2.clone()]
    );

    // Pre-existing page-2 triggers NeedsSvgFanoutOverwrite without modifying disk!
    std::fs::write(&page2, "EXISTING-PAGE-2").expect("seed existing page 2");
    assert_eq!(
        existing_paths(&[page1.clone(), page2.clone()]),
        vec![page2.clone()]
    );

    let theme =
        crate::theme::resolve_export_theme(&crate::theme::Theme::gmark_light(), false, None);
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let two_page_typst = "= Page 1\n#pagebreak()\n= Page 2\n";
    let outcome = execute_export_task_with_theme(
        ExportKind::Svg,
        ExportContent::Typst {
            source: two_page_typst,
            main_path: None,
            root_dir: None,
            shadows: None,
        },
        &theme,
        "Slides",
        None,
        &target,
        &ExportOptions::default(),
        &cancel,
        None,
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
        ExportTaskOutcome::Completed(_) => {
            panic!("expected overwrite confirmation for existing slides-2.svg")
        }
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
        resolve_typst_export_root(Some(&nested), None, Some(&ws), TypstSandboxMode::Workspace),
        Some(ws)
    );
    assert_eq!(
        normalize_export_target_path(PathBuf::from("doc"), ExportKind::Markdown, false),
        PathBuf::from("doc.md")
    );
}
