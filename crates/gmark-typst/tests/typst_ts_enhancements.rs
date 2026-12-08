// @author kongweiguang

use std::collections::HashMap;
use std::fs;
use std::thread;
use std::time::Duration;

use gmark_typst::{
    TypstCompilerSession, TypstPreviewTone, TypstWorldMode, compile_document, jump_from_cursor,
    premultiplied_rgba_to_straight_bgra_with_tone, render_page_straight_bgra_with_tone,
};

#[test]
fn fine_grained_cache_avoids_rereading_unchanged_includes_and_reloads_on_change() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let main_path = root.join("main.typ");
    let chapter_path = root.join("chapter.typ");

    fs::write(&chapter_path, "Chapter Version Alpha\n").expect("write chapter");
    let initial_main = "= Title\n#include \"chapter.typ\"\n";
    fs::write(&main_path, initial_main).expect("write main");

    let session = TypstCompilerSession::new(
        initial_main,
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(root.to_path_buf()),
            main_path: Some(main_path.clone()),
        },
    );

    let first = session.compile();
    assert!(
        first.document.is_some(),
        "initial compile failed: {:?}",
        first.diagnostics
    );
    let reads_after_first = session.auxiliary_disk_reads();
    assert_eq!(
        reads_after_first, 1,
        "chapter.typ should be read once initially"
    );

    // Recompile after editing ONLY main source — chapter.typ must NOT be re-read from disk.
    let second = session.update_and_compile("= Updated Title\n#include \"chapter.typ\"\n");
    assert!(
        second.document.is_some(),
        "second compile failed: {:?}",
        second.diagnostics
    );
    assert_eq!(
        session.auxiliary_disk_reads(),
        reads_after_first,
        "unchanged #include must hit fine-grained DiskStamp cache with zero extra disk reads"
    );

    // Modify chapter.typ on disk (different length + later mtime) -> must detect and reload.
    thread::sleep(Duration::from_millis(20));
    fs::write(&chapter_path, "Chapter Version Beta with extra content\n").expect("rewrite chapter");
    let third = session.compile();
    assert!(
        third.document.is_some(),
        "third compile failed: {:?}",
        third.diagnostics
    );
    assert_eq!(
        session.auxiliary_disk_reads(),
        reads_after_first + 1,
        "modified #include must trigger a single disk reload"
    );
    assert_ne!(
        second.pages[0].content_hash, third.pages[0].content_hash,
        "page content hash must change when included file changes on disk"
    );
}

#[test]
fn shadow_overlay_updates_included_file_in_memory_and_respects_sandbox() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    let main_path = root.join("main.typ");
    let chapter_path = root.join("chapter.typ");
    let outside_dir = tempfile::tempdir().expect("outside tempdir");
    let outside_path = outside_dir.path().join("secret.typ");

    fs::write(&chapter_path, "== Disk Heading\nDisk Content\n").expect("write chapter");
    fs::write(&outside_path, "Outside Secret\n").expect("write outside");
    let main_source = "= Shadow Test\n#include \"chapter.typ\"\n";
    fs::write(&main_path, main_source).expect("write main");

    let session = TypstCompilerSession::new(
        main_source,
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(root.to_path_buf()),
            main_path: Some(main_path.clone()),
        },
    );

    let baseline = session.compile();
    assert!(baseline.document.is_some());
    assert!(
        baseline
            .outline
            .iter()
            .any(|item| item.title == "Disk Heading"),
        "expected Disk Heading in baseline outline: {:?}",
        baseline.outline
    );

    // Apply in-memory shadow overlay for chapter.typ (unsaved edit in another tab).
    let mut shadows = HashMap::new();
    shadows.insert(
        chapter_path.clone(),
        "== Live Shadow Heading\nLive Unsaved Shadow Content\n".to_owned(),
    );
    shadows.insert(outside_path.clone(), "Ignored Outside Shadow\n".to_owned());
    session.set_shadow_files(&shadows);

    let shadowed = session.compile();
    assert!(
        shadowed.document.is_some(),
        "shadow compile failed: {:?}",
        shadowed.diagnostics
    );
    assert!(
        shadowed
            .outline
            .iter()
            .any(|item| item.title == "Live Shadow Heading"),
        "in-memory shadow content must affect compiled preview without saving to disk: {:?}",
        shadowed.outline
    );
    assert!(
        !shadowed
            .outline
            .iter()
            .any(|item| item.title == "Disk Heading")
    );

    // Clearing shadow reverts seamlessly back to disk content.
    session.set_shadow_files(&HashMap::new());
    let reverted = session.compile();
    assert!(reverted.document.is_some());
    assert!(
        reverted
            .outline
            .iter()
            .any(|item| item.title == "Disk Heading"),
        "removing shadow must revert back to disk content: {:?}",
        reverted.outline
    );
    assert!(
        !reverted
            .outline
            .iter()
            .any(|item| item.title == "Live Shadow Heading")
    );

    // Untitled / CurrentFileOnly mode (`root_dir: None`) must strictly ignore shadow files.
    let isolated = TypstCompilerSession::new(
        "#include \"chapter.typ\"\n",
        TypstWorldMode::untitled_workspace(),
    );
    let mut isolated_shadows = HashMap::new();
    isolated_shadows.insert(chapter_path, "Should Never Be Readable\n".to_owned());
    isolated.set_shadow_files(&isolated_shadows);
    let isolated_res = isolated.compile();
    assert!(
        isolated_res.document.is_none(),
        "untitled / CurrentFileOnly session must reject external shadow reads"
    );
}

#[test]
fn jump_from_cursor_resolves_multipage_positions_and_handles_unicode_boundaries() {
    let source = "= First Page\n\nIntroductory paragraph on page one.\n\n#pagebreak()\n\n= 第二页标题\n\n中文内容段落测试。\n";
    let res = compile_document(source, TypstWorldMode::offline_empty());
    let doc = res.document.expect("compile should succeed");
    assert_eq!(doc.page_count(), 2);

    let p1_offset = source.find("Introductory").expect("p1 offset");
    let p2_offset = source.find("中文内容").expect("p2 offset");

    let loc1 = jump_from_cursor(&doc, p1_offset).expect("page 1 jump");
    assert_eq!(loc1.page_index, 0);
    assert!(loc1.y_pt > 0.0);

    let loc2 = jump_from_cursor(&doc, p2_offset).expect("page 2 jump");
    assert_eq!(loc2.page_index, 1);
    assert!(loc2.y_pt > 0.0);

    // Mid-UTF-8 byte offset and out-of-range offset must never panic.
    let _ = jump_from_cursor(&doc, p2_offset + 1);
    let _ = jump_from_cursor(&doc, usize::MAX);

    // When `#outline()` is present on page 1, jumping from a page-2 heading must land on the
    // real heading on page 2 (index 1) rather than its TOC duplicate on page 1 (index 0).
    let with_outline = concat!(
        "#outline()\n\n",
        "= First Section\n\nBody one.\n\n",
        "#pagebreak()\n\n",
        "= Second Section\n\nBody two.\n",
    );
    let outline_res = compile_document(with_outline, TypstWorldMode::offline_empty());
    let outline_doc = outline_res.document.expect("outline doc compiles");
    let h2_offset = with_outline.find("Second Section").expect("Second Section");
    let h2_loc = jump_from_cursor(&outline_doc, h2_offset).expect("jump to Second Section");
    assert_eq!(
        h2_loc.page_index, 1,
        "heading jump must target real page-2 heading, not front-matter #outline() entry on page 1"
    );
}

#[test]
fn preview_tones_soften_white_and_preserve_hue_on_dark_invert() {
    // Premultiplied RGBA pixels: [pure white, pure black, accent blue #1d5fc8]
    let pixels: [u8; 12] = [
        255, 255, 255, 255, // white paper
        0, 0, 0, 255, // black ink
        0x1d, 0x5f, 0xc8, 255, // blue accent
    ];

    let paper = premultiplied_rgba_to_straight_bgra_with_tone(&pixels, TypstPreviewTone::Paper);
    assert_eq!(&paper[0..4], &[255, 255, 255, 255]);
    assert_eq!(&paper[4..8], &[0, 0, 0, 255]);
    assert_eq!(&paper[8..12], &[0xc8, 0x5f, 0x1d, 255]); // BGRA

    let soft = premultiplied_rgba_to_straight_bgra_with_tone(&pixels, TypstPreviewTone::SoftPaper);
    // Warm paper: R > G > B and strictly softer than pure 255 white.
    assert!(soft[2] < 255 && soft[2] > soft[1] && soft[1] > soft[0]);
    // Pure black stays pure black.
    assert_eq!(&soft[4..8], &[0, 0, 0, 255]);

    let dark = premultiplied_rgba_to_straight_bgra_with_tone(&pixels, TypstPreviewTone::DarkInvert);
    // White paper -> dark charcoal (< 50), black ink -> bright soft white (> 220).
    assert!(
        dark[0] < 50 && dark[1] < 50 && dark[2] < 50,
        "white should invert to dark charcoal: {:?}",
        &dark[0..4]
    );
    assert!(
        dark[4] > 220 && dark[5] > 220 && dark[6] > 220,
        "black should invert to light ink: {:?}",
        &dark[4..8]
    );
    // Blue pixel (BGRA: B = dark[8], G = dark[9], R = dark[10]) must preserve blue dominance (not flip to orange!).
    assert!(
        dark[8] > dark[9] && dark[9] > dark[10],
        "dark invert must preserve blue hue (B > G > R), got BGRA {:?}",
        &dark[8..12]
    );

    // End-to-end raster sanity check with DarkInvert tone.
    let res = compile_document(
        "= Dark Preview\nHello world.",
        TypstWorldMode::offline_empty(),
    );
    let doc = res.document.expect("compile");
    let rendered = render_page_straight_bgra_with_tone(&doc, 0, 1.0, TypstPreviewTone::DarkInvert)
        .expect("render dark invert");
    assert!(rendered.width > 0 && rendered.height > 0);
    // Top-left corner background pixel should be dark charcoal.
    assert!(rendered.bgra[0] < 60 && rendered.bgra[1] < 60 && rendered.bgra[2] < 60);
}

#[test]
fn workspace_without_fonts_dir_loads_zero_local_fonts() {
    let temp = tempfile::tempdir().expect("tempdir");
    let session = TypstCompilerSession::new(
        "= No local fonts",
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(temp.path().to_path_buf()),
            main_path: Some(temp.path().join("main.typ")),
        },
    );
    assert_eq!(session.local_font_count(), 0);
    assert!(session.compile().document.is_some());
}
