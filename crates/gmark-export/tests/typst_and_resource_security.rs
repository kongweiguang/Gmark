// @author kongweiguang

//! Regression tests for `render_typst_doc_markdown`, `TypstPaperSize`, multi-file
//! `main_path` native `.typ` export, and `allowed_root` + symlink security on HTML resource copy.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gmark_export::{
    ExportLocale, ExportOptions, ExportRequest, ExportTheme, TypstPaperSize,
    prepare_html_resources_with_options, render_pdf_request, render_typst_doc_markdown,
    render_typst_doc_pdf, render_typst_doc_png, render_typst_doc_svg, render_typst_source,
};
use uuid::Uuid;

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
        let request = ExportRequest::new("# Paper Test\n\nBody.", &theme, "Paper")
            .with_paper_size(paper);
        let typ_src = render_typst_source(&request, &cancel).expect("typst source");
        assert!(typ_src.contains(expected), "missing {expected} in:\n{typ_src}");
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
