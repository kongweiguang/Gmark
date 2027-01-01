// @author kongweiguang

//! Regression tests for `render_typst_doc_markdown`, `TypstPaperSize`, multi-file
//! `main_path` native `.typ` export, and `allowed_root` + symlink security on HTML resource copy.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gmark_export::{
    ExportLocale, ExportOptions, ExportRequest, ExportTheme, TypstPaperSize,
    prepare_html_resources_with_options, render_pdf_request, render_typst_doc_markdown,
    render_typst_doc_pdf, render_typst_doc_png, render_typst_doc_svg, render_typst_source,
};
use uuid::Uuid;

/// Even with downloads enabled, unsaved and strictly sandboxed documents must not trigger package access because of export.
#[test]
fn typst_export_download_permission_does_not_relax_isolated_documents() {
    let source = "#import \"@preview/gmark-isolation-test:0.0.1\": *";
    let shadows = std::collections::HashMap::new();
    let cancelled = AtomicBool::new(false);
    let dir = TempDir::new("package-isolation");
    let saved = dir.path().join("main.typ");
    fs::write(&saved, "").expect("save main document");
    for (root, main) in [(None, Some(saved.as_path())), (Some(dir.path()), None)] {
        let results = [
            gmark_export::render_typst_doc_pdf_with_package_policy(
                source,
                root,
                main,
                &shadows,
                Some(Arc::new(AtomicBool::new(false))),
                &cancelled,
            )
            .map(|_| ()),
            gmark_export::render_typst_doc_png_with_package_policy(
                source,
                root,
                main,
                &shadows,
                Some(Arc::new(AtomicBool::new(false))),
                &cancelled,
            )
            .map(|_| ()),
            gmark_export::render_typst_doc_svg_with_package_policy(
                source,
                root,
                main,
                &shadows,
                Some(Arc::new(AtomicBool::new(false))),
                &cancelled,
            )
            .map(|_| ()),
        ];
        for result in results {
            let error = result.expect_err("isolated document must reject package imports");
            assert!(
                format!("{error:#}").contains("Save the document and use Workspace sandbox"),
                "unexpected error: {error:#}"
            );
        }
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("gmark-export-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn render_typst_doc_markdown_converts_typst_source() {
    let md = render_typst_doc_markdown(
        "#set page(paper: \"a4\")\n= Hello\n\n*Bold* and _italic_ with $a/b$.\n",
    );
    assert!(md.contains("# Hello"));
    assert!(md.contains("**Bold** and *italic*"));
    assert!(md.contains("$\\frac{a}{b}$"));
    assert!(!md.contains("#set page"));
}

#[test]
fn export_options_paper_size_propagates_to_typst_source_and_pdf() {
    let theme = ExportTheme::default();
    let cancel = AtomicBool::new(false);

    for (paper, expected) in [
        (TypstPaperSize::A4, "paper: \"a4\""),
        (TypstPaperSize::Letter, "paper: \"us-letter\""),
        (TypstPaperSize::A5, "paper: \"a5\""),
    ] {
        let request =
            ExportRequest::new("# Paper Test\n\nBody.", &theme, "Paper").with_paper_size(paper);
        let typ_src = render_typst_source(&request, &cancel).expect("typst source");
        assert!(
            typ_src.contains(expected),
            "missing {expected} in:\n{typ_src}"
        );
        let pdf = render_pdf_request(&request, &cancel).expect("pdf bytes");
        assert!(pdf.starts_with(b"%PDF-"));
    }
}

#[test]
fn native_typst_export_resolves_parent_relative_includes_using_real_main_path() {
    let workspace = TempDir::new("typst-main-path");
    let chapters = workspace.path().join("chapters");
    let shared = workspace.path().join("shared");
    fs::create_dir_all(&chapters).expect("chapters");
    fs::create_dir_all(&shared).expect("shared");

    fs::write(shared.join("header.typ"), "= Shared Workspace Header\n").expect("write header.typ");
    let main_path = chapters.join("ch1.typ");
    let source = "#include \"../shared/header.typ\"\n\nChapter one body.\n";
    fs::write(&main_path, source).expect("write ch1.typ");

    let cancel = AtomicBool::new(false);

    // Passing BOTH workspace root AND real main_path succeeds for PDF, PNG, and SVG.
    let pdf = render_typst_doc_pdf(source, Some(workspace.path()), Some(&main_path), &cancel)
        .expect("multi-file native PDF");
    assert!(pdf.starts_with(b"%PDF-"));

    let png = render_typst_doc_png(source, Some(workspace.path()), Some(&main_path), &cancel)
        .expect("multi-file native PNG");
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

    let svgs = render_typst_doc_svg(source, Some(workspace.path()), Some(&main_path), &cancel)
        .expect("multi-file native SVG");
    assert_eq!(svgs.len(), 1);
    assert!(svgs[0].contains("<svg"));

    // Untitled document (`root_dir: None`) must still forbid disk reads.
    assert!(render_typst_doc_pdf(source, None, None, &cancel).is_err());
}

#[test]
fn html_resource_copy_enforces_allowed_root_and_rejects_escape_and_symlinks() {
    let outer = TempDir::new("resource-root");
    let workspace = outer.path().join("workspace");
    let docs = workspace.join("docs");
    let shared = workspace.join("shared");
    fs::create_dir_all(&docs).expect("docs");
    fs::create_dir_all(&shared).expect("shared");

    fs::write(shared.join("ok.pdf"), b"%PDF-1.4 ok").expect("write ok.pdf");
    fs::write(outer.path().join("secret.pdf"), b"%PDF-1.4 secret").expect("write secret.pdf");

    let cancel = AtomicBool::new(false);

    // 1. Without `allowed_root`, `../shared/ok.pdf` MUST be rejected (not copied).
    let out_no_root = docs.join("no_root.html");
    let opts_no_root = ExportOptions::default().with_locale(ExportLocale::EnUs);
    let prepared_no_root = prepare_html_resources_with_options(
        "[Spec](../shared/ok.pdf \"gmark:resource\")",
        Some(&docs),
        &out_no_root,
        &cancel,
        None,
        &opts_no_root,
    )
    .expect("prepare without allowed_root");
    assert!(prepared_no_root.created_files.is_empty());
    assert!(prepared_no_root.markdown.contains(">Missing<"));
    assert!(!docs.join("no_root.assets").exists());

    // 2. With `allowed_root = Some(workspace)`, `../shared/ok.pdf` succeeds while `../../secret.pdf` is rejected!
    let out_with_root = docs.join("with_root.html");
    let opts_with_root = ExportOptions::default()
        .with_locale(ExportLocale::EnUs)
        .with_allowed_root(Some(workspace.clone()));
    let md = "[Spec](../shared/ok.pdf \"gmark:resource\")\n[Secret](../../secret.pdf \"gmark:resource\")";
    let prepared_with_root = prepare_html_resources_with_options(
        md,
        Some(&docs),
        &out_with_root,
        &cancel,
        None,
        &opts_with_root,
    )
    .expect("prepare with allowed_root");
    assert_eq!(prepared_with_root.created_files.len(), 1);
    assert!(docs.join("with_root.assets/ok.pdf").is_file());
    assert!(!docs.join("with_root.assets/secret.pdf").exists());
    assert!(prepared_with_root.markdown.contains(">Ready<"));
    assert!(prepared_with_root.markdown.contains(">Missing<"));
    prepared_with_root.cleanup_created();

    // 3. Symlink/junction directory pointing outside workspace MUST be rejected even inside `docs`.
    let link_dir = docs.join("linked_outside");
    if create_dir_link(&link_dir, outer.path()).is_ok() {
        let out_link = docs.join("link_test.html");
        let prepared_link = prepare_html_resources_with_options(
            "[Leaked](./linked_outside/secret.pdf \"gmark:resource\")",
            Some(&docs),
            &out_link,
            &cancel,
            None,
            &opts_with_root,
        )
        .expect("prepare with symlink dir");
        assert!(
            prepared_link.created_files.is_empty(),
            "symlink/junction source must never be copied"
        );
        assert!(prepared_link.markdown.contains(">Missing<"));
        let _ = remove_dir_link(&link_dir);
    }
}

#[cfg(unix)]
fn create_dir_link(link: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_dir_link(link: &Path, target: &Path) -> std::io::Result<()> {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("mklink /J failed"))
    }
}

#[cfg(unix)]
fn remove_dir_link(link: &Path) -> std::io::Result<()> {
    fs::remove_file(link)
}

#[cfg(windows)]
fn remove_dir_link(link: &Path) -> std::io::Result<()> {
    fs::remove_dir(link)
}

#[test]
fn external_markdown_outside_workspace_resolves_sibling_image_but_rejects_parent_escape() {
    let workspace = TempDir::new("workspace");
    let external = TempDir::new("external");
    let outer_parent = external.path().parent().expect("parent");
    let sibling_img = external.path().join("diagram.svg");
    fs::write(
        &sibling_img,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"></svg>"#,
    )
    .expect("write sibling svg");
    let _ = outer_parent;

    // Even if `allowed_root` points to a different open workspace, an external file's own
    // same-directory image must still resolve via strict `base_dir` fallback.
    let resolved = gmark_export::resolve_local_image_path_with_root(
        "./diagram.svg",
        Some(external.path()),
        Some(workspace.path()),
    );
    assert!(
        resolved.is_some(),
        "external file sibling image must resolve when allowed_root belongs to another workspace"
    );

    // Parent traversal (`..`) must remain strictly forbidden outside `allowed_root`.
    let escaped = gmark_export::resolve_local_image_path_with_root(
        "../outside.svg",
        Some(external.path()),
        Some(workspace.path()),
    );
    assert!(escaped.is_none());
}

#[test]
fn native_typst_shadow_export_applies_unsaved_sibling_only_when_workspace_root_is_open() {
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;

    let ws = TempDir::new("typst-shadow");
    let main_typ = ws.path().join("main.typ");
    let chapter_typ = ws.path().join("chapter.typ");
    fs::write(&main_typ, "#include \"chapter.typ\"\n").expect("write main");
    fs::write(&chapter_typ, "= Disk Heading\n").expect("write disk chapter");

    let mut shadows = HashMap::new();
    shadows.insert(chapter_typ.clone(), "= Shadow Live Edit\n".to_owned());
    let cancel = AtomicBool::new(false);

    // With workspace root enabled, export uses the unsaved sibling shadow buffer.
    let svg_pages = gmark_export::render_typst_doc_svg_with_shadows(
        "#include \"chapter.typ\"\n",
        Some(ws.path()),
        Some(&main_typ),
        &shadows,
        &cancel,
    )
    .expect("workspace shadow export should succeed");
    assert_eq!(svg_pages.len(), 1);

    // With `root_dir: None` (CurrentFileOnly / untitled sandbox), shadow files MUST NOT bypass sandbox.
    let sandbox_err = gmark_export::render_typst_doc_svg_with_shadows(
        "#include \"chapter.typ\"\n",
        None,
        Some(&main_typ),
        &shadows,
        &cancel,
    );
    assert!(
        sandbox_err.is_err(),
        "CurrentFileOnly/untitled sandbox must reject #include even when shadow map is populated"
    );
}

#[test]
fn html_and_typst_export_handle_raw_code_urls_and_unclosed_inline_html_safely() {
    use std::sync::atomic::AtomicBool;

    let theme = ExportTheme::default();
    let cancel = AtomicBool::new(false);

    // Raw HTML `<code>https://example.com</code>` must NOT be turned into an `<a>` link in HTML export.
    let html = gmark_export::render_html(
        "Literal <code>https://example.com/raw</code> and live https://example.com/live",
        &theme,
        "Raw Code URL Test",
    );
    assert!(
        !html.contains("<code><a "),
        "raw inline <code> URL must not become a link: {html}"
    );
    assert!(
        html.contains("href=\"https://example.com/live\""),
        "normal bare URL must still autolink: {html}"
    );

    // Unclosed or crossed inline HTML inside Markdown inline spans must still compile to valid Typst PDF.
    let malformed = concat!(
        "**bold <code>unclosed**\n\n",
        "**<kbd>Ctrl**\n\n",
        "[link <code>foo](https://example.com)\n\n",
        "<code>**crossed</code>**\n",
    );
    let request = ExportRequest::new(malformed, &theme, "Malformed Inline HTML");
    let backend = gmark_export::TypstExportBackend;
    let pdf = gmark_export::ExportBackend::render_pdf(&backend, &request, &cancel)
        .expect("unclosed/crossed inline HTML must never break Typst PDF compilation");
    assert!(pdf.starts_with(b"%PDF-"));
}
