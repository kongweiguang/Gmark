// @author kongweiguang

//! Regression tests for export base_dir normalization, percent-decoded / `.ico` / bounded local
//! image inlining, and locale-aware HTML resource status badges.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gmark_export::{
    ExportLocale, ExportMediaDisplay, ExportMediaMode, ExportOptions, ExportTheme,
    normalize_export_base_dir, prepare_html_resources_with_locale, render_html_with_base_dir,
    render_html_with_locale,
};
use uuid::Uuid;

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gmark-{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn normalize_export_base_dir_resolves_document_file_paths_to_parent_directory() {
    let dir = TempTestDir::new("norm-base");
    let doc = dir.path().join("notes.md");
    fs::write(&doc, "# Hello\n").expect("write md");

    assert_eq!(normalize_export_base_dir(Some(dir.path())), Some(dir.path()));
    assert_eq!(normalize_export_base_dir(Some(doc.as_path())), Some(dir.path()));

    let unsaved = dir.path().join("draft.md");
    assert_eq!(
        normalize_export_base_dir(Some(unsaved.as_path())),
        Some(dir.path())
    );
    assert_eq!(normalize_export_base_dir(None), None);
}

#[test]
fn local_image_inlining_supports_percent_decoded_cjk_spaces_and_ico_and_rejects_oversized() {
    let dir = TempTestDir::new("inline-img");
    let png_bytes = [
        0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, b'I', b'D', b'A', b'T', 0x78, 0x9c, 0x63, 0x60,
        0x00, 0x02, 0x00, 0x00, 0x05, 0x00, 0x01, 0xe9, 0xfa, 0xdc, 0xd8, 0x00, 0x00, 0x00, 0x00,
        b'I', b'E', b'N', b'D', 0xae, 0x42, 0x60, 0x82,
    ];
    fs::write(dir.path().join("my photo.png"), png_bytes).expect("write spaced png");
    fs::write(dir.path().join("图标.png"), png_bytes).expect("write cjk png");
    fs::write(dir.path().join("favicon.ico"), [0u8, 0, 1, 0, 1, 0, 1, 1]).expect("write ico");

    // 33 MiB oversized image must be rejected instead of read into memory.
    let huge = dir.path().join("huge.bmp");
    let file = fs::File::create(&huge).expect("create huge bmp");
    file.set_len(33 * 1024 * 1024).expect("set huge len");

    let markdown = concat!(
        "![Spaced](my%20photo.png)\n\n",
        "![CJK](%E5%9B%BE%E6%A0%87.png)\n\n",
        "![Icon](favicon.ico)\n\n",
        "![Huge](huge.bmp)\n",
    );
    let html = render_html_with_base_dir(markdown, &ExportTheme::default(), "Test", Some(dir.path()));
    assert!(
        html.contains("alt=\"Spaced\"") && html.matches("data:image/png;base64,").count() == 2,
        "percent-decoded spaced and CJK PNG paths must both inline: {html}"
    );
    assert!(
        html.contains("data:image/x-icon;base64,"),
        "ICO images must inline with image/x-icon MIME: {html}"
    );
    assert!(
        html.contains("src=\"huge.bmp\"") && !html.contains("data:image/bmp;base64,"),
        "images larger than 32 MiB must not be inlined: {html}"
    );
}

#[test]
fn html_resource_export_uses_localized_status_badges_for_en_us_and_zh_cn() {
    let dir = TempTestDir::new("locale-res");
    fs::write(dir.path().join("spec.pdf"), b"%PDF-1.4\n").expect("write pdf");
    let export_out = dir.path().join("out.html");
    let options = ExportOptions {
        media_display: ExportMediaDisplay {
            image: ExportMediaMode::Inline,
            video_audio: ExportMediaMode::Card,
            file: ExportMediaMode::Card,
        },
    };
    let md = "[Spec](./spec.pdf)\n\n[Missing](./missing.pdf)\n\n[Bad](vbscript:msgbox(1) \"gmark:resource\")\n";
    let cancel = AtomicBool::new(false);

    let prepared_en = prepare_html_resources_with_locale(
        md,
        Some(dir.path()),
        &export_out,
        &cancel,
        None,
        &options,
        ExportLocale::EnUs,
    )
    .expect("prepare en resources");
    let html_en = render_html_with_locale(
        &prepared_en.markdown,
        &ExportTheme::default(),
        "Doc",
        Some(dir.path()),
        &options,
        ExportLocale::EnUs,
    );
    assert!(
        html_en.contains("href=\"./out.assets/spec.pdf\""),
        "prepared card must carry copied href: {html_en}"
    );
    assert!(html_en.contains(">Ready<"), "en-US status must say Ready: {html_en}");
    assert!(html_en.contains(">Missing<"), "en-US status must say Missing: {html_en}");
    assert!(
        html_en.contains(">Unsupported protocol<"),
        "en-US unsafe status must say Unsupported protocol: {html_en}"
    );
    prepared_en.cleanup_created();
    assert!(!dir.path().join("out.assets").exists());
}
