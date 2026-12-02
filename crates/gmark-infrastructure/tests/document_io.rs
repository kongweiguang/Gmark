// @author kongweiguang

use gmark_document_core::{LoadingPolicy, TextEncoding};
use gmark_infrastructure::document_io::{
    DocumentEncoding, DocumentOpenPolicy, LocalDocumentIo, OpenedDocument, decode_markdown_bytes,
    document_open_policy, is_image_path, is_svg_path, open_document_with_policy,
    read_resident_text_from_probe,
};

fn open_default(path: &std::path::Path) -> anyhow::Result<OpenedDocument> {
    open_document_with_policy(path, LoadingPolicy::default())
}

#[test]
fn decodes_utf8_bom_utf16_and_detected_legacy_text() {
    let utf8 = decode_markdown_bytes(b"\xef\xbb\xbf# title\r\n").unwrap();
    assert_eq!(utf8.encoding, DocumentEncoding::Utf8);
    assert!(utf8.text.starts_with('\u{feff}'));

    let utf16le =
        decode_markdown_bytes(&[0xff, 0xfe, b'#', 0, b' ', 0, 0x2d, 0x4e, 0x87, 0x65]).unwrap();
    assert_eq!(utf16le.text, "# 中文");
    assert_eq!(
        utf16le.encoding,
        DocumentEncoding::Legacy("UTF-16LE".to_owned())
    );

    let windows_1252 = decode_markdown_bytes(&[b'c', b'a', b'f', 0xe9]).unwrap();
    assert_eq!(windows_1252.text, "caf\u{e9}");
    assert!(!windows_1252.encoding.is_utf8());
}

#[test]
fn rejects_malformed_utf16_and_binary_controls() {
    assert!(decode_markdown_bytes(&[0xff, 0xfe, 0x00]).is_err());
    assert!(decode_markdown_bytes(&[0x00, 0x01, 0x02, 0x03, 0xff]).is_err());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("binary-without-nul.txt");
    std::fs::write(&path, vec![0x01; 4_096]).unwrap();
    assert!(open_default(&path).is_err());
}

#[test]
fn known_non_text_extensions_are_rejected_before_file_io() {
    let missing = std::env::temp_dir().join("gmark-unsupported-file.exe");
    let error = open_default(&missing).unwrap_err().to_string();

    assert_eq!(error, "unsupported file type '.exe'");
}

#[test]
fn supported_raster_images_use_the_image_viewer_without_text_probing() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "preview.png",
        "preview.jpg",
        "preview.jpeg",
        "preview.gif",
        "preview.webp",
        "preview.bmp",
        "favicon.ico",
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, b"image bytes are decoded lazily by GPUI").unwrap();

        assert!(
            is_image_path(&path),
            "{name} should be recognized as an image"
        );
        assert!(matches!(
            open_default(&path).unwrap(),
            OpenedDocument::Image
        ));
    }

    assert!(!is_image_path(&dir.path().join("vector.svg")));
    assert!(!is_image_path(&dir.path().join("photo.png.txt")));
}

#[test]
fn svg_documents_use_the_resident_editor_for_source_preview_and_split_modes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vector.SVG");
    let source = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 60"><rect width="120" height="60"/></svg>"#;
    std::fs::write(&path, source).unwrap();

    assert!(is_svg_path(&path));
    assert!(!is_image_path(&path));
    let OpenedDocument::Resident(opened) = open_default(&path).unwrap() else {
        panic!("SVG must keep editable source instead of using the raster-only image viewer");
    };
    assert_eq!(opened.text, source);
}

#[test]
fn regular_non_markdown_formats_keep_resident_strategy_and_format_capabilities() {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in [
        ("small.json", "{\"ok\":true}"),
        ("small.jsonl", "{\"id\":1}\n"),
        ("small.csv", "name,score\nAda,10\n"),
        ("small.tsv", "name\tscore\nAda\t10\n"),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, text).unwrap();
        let OpenedDocument::ResidentFormat(probe) = open_default(&path).unwrap() else {
            panic!("structured text uses the format host");
        };
        assert_eq!(probe.strategy, gmark_paged_document::OpenStrategy::Resident);
    }

    for name in ["small.txt", "small.log", "small.rs", "README"] {
        let plain = dir.path().join(name);
        std::fs::write(&plain, "plain text").unwrap();
        let opened = open_default(&plain).unwrap();
        let OpenedDocument::ResidentFormat(probe) = opened else {
            panic!("plain text must use the Source host: {name}");
        };
        assert_eq!(probe.strategy, gmark_paged_document::OpenStrategy::Resident);
        assert_eq!(
            document_open_policy(&plain, &probe),
            DocumentOpenPolicy::ResidentFormat
        );
    }

    let utf16 = dir.path().join("small-utf16.md");
    std::fs::write(&utf16, [0xff, 0xfe, b'#', 0, b' ', 0, b'x', 0]).unwrap();
    let OpenedDocument::Resident(opened) = open_default(&utf16).unwrap() else {
        panic!("resident Markdown keeps regular Markdown modes regardless of text encoding");
    };
    assert_eq!(opened.text, "# x");
    assert_eq!(
        opened.encoding,
        DocumentEncoding::Legacy("UTF-16LE".to_owned())
    );
    assert_eq!(opened.text_encoding, TextEncoding::Utf16Le);
    assert!(opened.file_identity.is_some());
}

#[test]
fn resident_markdown_keeps_the_regular_editor_policy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("small.md");
    std::fs::write(&path, "# title\n").unwrap();

    assert!(matches!(
        open_default(&path).unwrap(),
        OpenedDocument::Resident(_)
    ));
}

#[test]
fn resident_markdown_freezes_limits_and_rejects_a_replaced_probe_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("policy.md");
    std::fs::write(&path, "# title\n").unwrap();
    let policy = LoadingPolicy {
        max_resident_bytes: Some(8),
        ..LoadingPolicy::default()
    };
    let OpenedDocument::Resident(opened) = open_document_with_policy(&path, policy).unwrap() else {
        panic!("exact byte threshold remains Resident");
    };
    assert_eq!(opened.loading_limits, policy.effective_limits());

    let io = LocalDocumentIo;
    io.check_file_readable(&path).unwrap();
    let stale_probe = io.probe_with_policy(&path, policy).unwrap();
    let replacement = dir.path().join("replacement.md");
    std::fs::write(&replacement, "# other\n").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(replacement, &path).unwrap();
    assert!(read_resident_text_from_probe(&path, &stale_probe, policy.effective_limits()).is_err());
    assert!(
        io.read_resident_from_probe(&path, &stale_probe, policy.effective_limits())
            .is_err()
    );
}

#[test]
fn loading_policy_can_force_safe_source_without_changing_global_preferences() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("small.md");
    std::fs::write(&path, "# title\n").unwrap();
    let opened = open_document_with_policy(
        &path,
        LoadingPolicy {
            force_safe_source: true,
            ..LoadingPolicy::default()
        },
    )
    .unwrap();
    let OpenedDocument::Paged(probe) = opened else {
        panic!("safe mode must force Paged Source");
    };
    assert!(probe.force_safe_source);
}

#[test]
fn resident_decode_rejects_mid_file_nul_and_preserves_actual_encoding_beyond_probe_window() {
    let dir = tempfile::tempdir().unwrap();

    // 1. >128 KiB file with ASCII head/tail and a NUL byte in the middle (>64 KiB):
    // probe_file only inspects head/tail 64 KiB, so Resident full decode must reject it.
    let nul_path = dir.path().join("mid_nul.md");
    let mut nul_bytes = vec![b'a'; 140 * 1024];
    nul_bytes[70 * 1024] = 0;
    std::fs::write(&nul_path, &nul_bytes).unwrap();
    assert!(decode_markdown_bytes(&nul_bytes).is_err());
    assert!(open_default(&nul_path).is_err());

    // 2. >128 KiB file with pure ASCII in the first 64 KiB (so probe guesses UTF-8)
    // and valid legacy non-UTF-8 bytes (Windows-1252 "café") past 64 KiB:
    // read_resident_text_from_probe must preserve the real decoded legacy TextEncoding.
    let legacy_path = dir.path().join("late_legacy.md");
    let mut legacy_bytes = vec![b'a'; 70 * 1024];
    legacy_bytes.extend_from_slice(&[b'\n', b'c', b'a', b'f', 0xe9, b'\n']);
    std::fs::write(&legacy_path, &legacy_bytes).unwrap();
    let OpenedDocument::Resident(opened) = open_default(&legacy_path).unwrap() else {
        panic!("expected resident markdown open");
    };
    assert!(
        !opened.encoding.is_utf8(),
        "real decoded encoding must be Legacy"
    );
    assert!(
        !matches!(opened.text_encoding, TextEncoding::Utf8 { .. }),
        "text_encoding must not be overwritten with 64 KiB UTF-8 probe guess: {:?}",
        opened.text_encoding
    );
}
