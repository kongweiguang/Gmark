// @author kongweiguang

use std::collections::HashMap;
use std::fs;
use std::thread;
use std::time::Duration;

use gmark_typst::{
    TypstCompilerSession, TypstPreviewTone, TypstWorldMode, compile_document, jump_from_click,
    jump_from_cursor, premultiplied_rgba_to_straight_bgra_with_tone,
    render_page_straight_bgra_with_tone,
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

    // Mid-UTF-8 byte offset clamps backward onto page 2; out-of-range offset must never panic.
    let mid_utf8_loc = jump_from_cursor(&doc, p2_offset + 1).expect("mid-utf8 page 2 jump");
    assert_eq!(mid_utf8_loc.page_index, 1);
    let max_loc = jump_from_cursor(&doc, usize::MAX).expect("max offset jump");
    assert_eq!(max_loc.page_index, 1);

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

#[test]
fn jump_from_cursor_same_page_outline_targets_body_heading() {
    let source = concat!(
        "#outline()\n\n",
        "= Alpha Section\n\nBody alpha.\n\n",
        "= Beta Section\n\nBody beta.\n",
    );
    let res = compile_document(source, TypstWorldMode::offline_empty());
    let doc = res.document.expect("compile should succeed");
    assert_eq!(doc.page_count(), 1);
    assert!(res.outline.len() >= 2);

    let outline_offset = source.find("#outline()").expect("outline offset");
    let outline_loc = jump_from_cursor(&doc, outline_offset).expect("jump to outline");

    let alpha_offset = source.find("Alpha Section").expect("alpha offset");
    let alpha_loc = jump_from_cursor(&doc, alpha_offset).expect("jump to alpha heading");
    let beta_offset = source.find("Beta Section").expect("beta offset");
    let beta_loc = jump_from_cursor(&doc, beta_offset).expect("jump to beta heading");

    assert_eq!(alpha_loc.page_index, 0);
    assert_eq!(beta_loc.page_index, 0);
    assert!(
        alpha_loc.y_pt > outline_loc.y_pt + 10.0,
        "expected body Alpha heading ({}) below outline ({})",
        alpha_loc.y_pt,
        outline_loc.y_pt
    );
    assert!(
        alpha_loc.y_pt >= res.outline[0].y_pt && alpha_loc.y_pt <= res.outline[0].y_pt + 20.0,
        "expected visually centered Alpha heading jump y_pt ({}) within [outline, outline + 20] ({})",
        alpha_loc.y_pt,
        res.outline[0].y_pt
    );
    assert!(
        beta_loc.y_pt > alpha_loc.y_pt,
        "expected Beta heading ({}) below Alpha heading ({})",
        beta_loc.y_pt,
        alpha_loc.y_pt
    );
}

#[test]
fn jump_from_cursor_handles_syntax_constructs_and_fallback_positions() {
    let source = concat!(
        "#set text(size: 11pt)\n",
        "#let greeting = \"hello\"\n\n",
        "= Heading One\n\n",
        "// A standalone comment\n",
        "    Indented *bold* and `inline_raw` with #text(\"literal string\").\n\n",
        "- First bullet\n",
        "+ First enum\n\n",
        "```\n\tfenced_tab_code\n```\n\n",
        "Math ops: $ a + b = c $ and idents: $ alpha + beta $.\n\n",
        "#rect(width: 60pt, height: 24pt, fill: luma(200))\n\n",
        "#table(columns: 2, [A1], [B1])\n\n",
        "#figure(rect(width: 40pt, height: 20pt), caption: [Sample Figure])\n\n",
        "#pagebreak()\n\n",
        "Trailing page text.\n",
    );
    let res = compile_document(source, TypstWorldMode::offline_empty());
    let doc = res
        .document
        .unwrap_or_else(|| panic!("compile failed: {:?}", res.diagnostics));
    assert_eq!(doc.page_count(), 2);

    let assert_valid_loc = |label: &str, offset: usize| {
        let loc = jump_from_cursor(&doc, offset)
            .unwrap_or_else(|| panic!("expected jump location for {label} at byte {offset}"));
        assert!(loc.x_pt.is_finite() && loc.x_pt >= 0.0, "{label}: bad x_pt");
        assert!(loc.y_pt.is_finite() && loc.y_pt >= 0.0, "{label}: bad y_pt");
        loc
    };

    // Preamble #set / #let and blank lines.
    let set_loc = assert_valid_loc("#set preamble", source.find("#set").expect("set"));
    assert_eq!(set_loc.page_index, 0);
    let let_loc = assert_valid_loc("#let preamble", source.find("#let").expect("let"));
    assert_eq!(let_loc.page_index, 0);
    let blank_loc = assert_valid_loc(
        "blank line",
        source.find("\n\n= Heading").expect("blank") + 1,
    );
    assert_eq!(blank_loc.page_index, 0);

    // Indentation, comment, delimiters, list/enum markers.
    let indent_loc = assert_valid_loc(
        "leading indent",
        source.find("    Indented").expect("indent") + 2,
    );
    assert_eq!(indent_loc.page_index, 0);
    let comment_loc = assert_valid_loc(
        "line comment",
        source.find("// A standalone").expect("comment") + 3,
    );
    assert_eq!(comment_loc.page_index, 0);
    let bold_loc = assert_valid_loc("bold delimiter", source.find("*bold*").expect("bold"));
    assert_eq!(bold_loc.page_index, 0);
    assert!(bold_loc.y_pt >= comment_loc.y_pt);
    let bullet_loc = assert_valid_loc(
        "list marker",
        source.find("- First bullet").expect("bullet"),
    );
    let enum_loc = assert_valid_loc("enum marker", source.find("+ First enum").expect("enum"));
    assert_eq!(bullet_loc.page_index, 0);
    assert_eq!(enum_loc.page_index, 0);
    assert!(enum_loc.y_pt > bullet_loc.y_pt);

    // Inline raw, tabbed fenced code block, and string literal.
    let inline_raw_loc = assert_valid_loc(
        "inline raw",
        source.find("`inline_raw`").expect("inline raw") + 3,
    );
    assert_eq!(inline_raw_loc.page_index, 0);
    let fenced_tab_loc = assert_valid_loc(
        "tabbed fenced code",
        source.find("\tfenced_tab_code").expect("fenced tab"),
    );
    assert_eq!(fenced_tab_loc.page_index, 0);
    assert!(fenced_tab_loc.y_pt > inline_raw_loc.y_pt);
    let string_loc = assert_valid_loc(
        "string literal",
        source.find("\"literal string\"").expect("string literal") + 2,
    );
    assert_eq!(string_loc.page_index, 0);

    // Math operator and MathIdent.
    let math_expr = "$ a + b = c $";
    let math_start = source.find(math_expr).expect("math expr");
    let plus_loc = assert_valid_loc(
        "math operator +",
        math_start + math_expr.find('+').expect("plus"),
    );
    assert_eq!(plus_loc.page_index, 0);
    assert!(plus_loc.y_pt > fenced_tab_loc.y_pt);
    let alpha_math_loc = assert_valid_loc(
        "MathIdent alpha",
        source.find("alpha + beta").expect("math ident") + 2,
    );
    assert_eq!(alpha_math_loc.page_index, 0);

    // Shapes, tables, figures.
    let rect_loc = assert_valid_loc(
        "rect shape",
        source.find("#rect(width: 60pt").expect("rect") + 1,
    );
    let table_loc = assert_valid_loc("table", source.find("#table(").expect("table") + 1);
    let figure_loc = assert_valid_loc("figure", source.find("#figure(").expect("figure") + 1);
    assert_eq!(rect_loc.page_index, 0);
    assert_eq!(table_loc.page_index, 0);
    assert_eq!(figure_loc.page_index, 0);
    assert!(table_loc.y_pt > rect_loc.y_pt);
    assert!(figure_loc.y_pt > table_loc.y_pt);

    // Pagebreak and EOF.
    let pb_loc = assert_valid_loc("pagebreak", source.find("#pagebreak()").expect("pagebreak"));
    assert!(pb_loc.page_index <= 1);
    let eof_loc = assert_valid_loc("EOF", source.len());
    assert_eq!(eof_loc.page_index, 1);
}

#[test]
fn jump_from_cursor_tracks_line_wrap_inside_long_paragraph() {
    let sentence = "Typst paragraph wrapping verifies byte-level anchor selection accurately. ";
    let source = sentence.repeat(12);
    let res = compile_document(&source, TypstWorldMode::offline_empty());
    let doc = res.document.expect("compile should succeed");

    let start_loc = jump_from_cursor(&doc, 4).expect("start of paragraph");
    let end_loc =
        jump_from_cursor(&doc, source.len().saturating_sub(12)).expect("end of paragraph");

    assert_eq!(start_loc.page_index, 0);
    assert_eq!(end_loc.page_index, 0);
    assert!(
        end_loc.y_pt > start_loc.y_pt + 10.0,
        "expected end of wrapped paragraph ({}) strictly below start ({})",
        end_loc.y_pt,
        start_loc.y_pt
    );
}

#[test]
fn jump_from_click_resolves_links_refs_and_expanding_unicode_transforms() {
    let source = concat!(
        "#set heading(numbering: \"1.\")\n\n",
        "= Target Heading <target>\n\n",
        "Visit #link(\"https://example.com\")[Click me] right here.\n\n",
        "Reference check: @target.\n\n",
        "Transformed glyph: #upper[ß] done.\n",
    );
    let res = compile_document(source, TypstWorldMode::offline_empty());
    let doc = res
        .document
        .unwrap_or_else(|| panic!("compile failed: {:?}", res.diagnostics));

    let link_offset = source.find("Click me").expect("link text") + 2;
    let link_pos = jump_from_cursor(&doc, link_offset).expect("cursor pos on link");
    let link_hit = jump_from_click(&doc, link_pos.page_index, link_pos.x_pt, link_pos.y_pt)
        .expect("click on #link must resolve to source instead of being shadowed");
    assert!(link_hit.is_main_file);
    assert_eq!(
        link_hit.line, 5,
        "expected click on #link to map to line 5, got {link_hit:?}"
    );

    let ref_offset = source.find("@target").expect("ref") + 1;
    let ref_pos = jump_from_cursor(&doc, ref_offset).expect("cursor pos on @target");
    let ref_hit = jump_from_click(&doc, ref_pos.page_index, ref_pos.x_pt, ref_pos.y_pt)
        .expect("click on @ref must resolve to source instead of being shadowed");
    assert!(ref_hit.is_main_file);
    assert_eq!(
        ref_hit.line, 7,
        "expected click on @target to map to line 7, got {ref_hit:?}"
    );

    let upper_offset = source.find('ß').expect("sharp s");
    let upper_pos = jump_from_cursor(&doc, upper_offset).expect("cursor pos on #upper[ß]");
    let upper_hit = jump_from_click(&doc, upper_pos.page_index, upper_pos.x_pt, upper_pos.y_pt)
        .expect("click on #upper[ß] must resolve cleanly");
    assert!(upper_hit.is_main_file);
    assert!(source.is_char_boundary(upper_hit.byte_offset));
    assert_eq!(
        upper_hit.line, 9,
        "expected click on #upper[ß] to map to line 9, got {upper_hit:?}"
    );
}

#[test]
fn jump_from_cursor_multipage_block_and_table_interior_stay_on_page_two() {
    let source = concat!(
        "#set page(width: 240pt, height: 180pt, margin: 20pt)\n",
        "#block[\n",
        "  Page one block text.\n",
        "  #v(130pt)\n",
        "  Page two intro.\n",
        "\n",
        "  // Page two comment inside block\n",
        "  Page two block text.\n",
        "]\n",
        "\n",
        "#pagebreak()\n",
        "\n",
        "#table(\n",
        "  columns: 1,\n",
        "  [Row one #v(130pt)],\n",
        "  [Row two],\n",
        "  [Row three],\n",
        ")\n",
    );
    let res = compile_document(source, TypstWorldMode::offline_empty());
    let doc = res
        .document
        .unwrap_or_else(|| panic!("compile failed: {:?}", res.diagnostics));
    assert!(doc.page_count() >= 4, "got {} pages", doc.page_count());

    let block_p2_offset = source.find("Page two block text").expect("block p2 text");
    let block_p2_page = jump_from_cursor(&doc, block_p2_offset + 2)
        .expect("block p2 text")
        .page_index;
    assert_eq!(block_p2_page, 1, "expected block p2 text on page 1");

    let block_blank = source
        .find("Page two intro.\n\n  // Page two comment")
        .expect("block blank")
        + "Page two intro.\n".len();
    let block_comment = source.find("// Page two comment").expect("block comment") + 4;
    assert_eq!(
        jump_from_cursor(&doc, block_blank)
            .expect("block blank")
            .page_index,
        block_p2_page
    );
    assert_eq!(
        jump_from_cursor(&doc, block_comment)
            .expect("block comment")
            .page_index,
        block_p2_page
    );

    let row2_offset = source.find("[Row two]").expect("row two");
    let row2_page = jump_from_cursor(&doc, row2_offset + 1)
        .expect("row two text")
        .page_index;
    let comma_after_row2 = source
        .find("[Row two],\n  [Row three]")
        .expect("comma after row two")
        + "[Row two]".len();
    let comma_loc = jump_from_cursor(&doc, comma_after_row2).expect("table comma");
    assert_eq!(
        comma_loc.page_index, row2_page,
        "table comma on page {row2_page} must not be hijacked to an earlier page"
    );
}

#[test]
fn jump_from_cursor_repeated_header_footer_preamble_targets_first_page() {
    let source = concat!(
        "#set page(header: [Running Header], footer: [Running Footer])\n",
        "\n",
        "// Preamble comment\n",
        "= Chapter One\n",
        "Body one.\n",
        "#pagebreak()\n",
        "= Chapter Two\n",
        "Body two.\n",
        "#pagebreak()\n",
        "= Chapter Three\n",
        "Body three.\n",
    );
    let res = compile_document(source, TypstWorldMode::offline_empty());
    let doc = res
        .document
        .unwrap_or_else(|| panic!("compile failed: {:?}", res.diagnostics));
    assert_eq!(doc.page_count(), 3);

    let blank = source.find("\n\n// Preamble").expect("preamble blank") + 1;
    let comment = source
        .find("// Preamble comment")
        .expect("preamble comment")
        + 3;
    assert_eq!(
        jump_from_cursor(&doc, blank)
            .expect("preamble blank jump")
            .page_index,
        0
    );
    assert_eq!(
        jump_from_cursor(&doc, comment)
            .expect("preamble comment jump")
            .page_index,
        0
    );
}

#[test]
fn jump_from_cursor_disambiguates_same_line_headings_and_inline_outline() {
    let same_line_headings = "#heading[First]; #heading[Second]\n";
    let res1 = compile_document(same_line_headings, TypstWorldMode::offline_empty());
    let doc1 = res1
        .document
        .unwrap_or_else(|| panic!("compile failed: {:?}", res1.diagnostics));
    let first_loc = jump_from_cursor(&doc1, same_line_headings.find("First").expect("First") + 1)
        .expect("first heading");
    let second_loc = jump_from_cursor(
        &doc1,
        same_line_headings.find("Second").expect("Second") + 1,
    )
    .expect("second heading");
    assert!(
        second_loc.y_pt > first_loc.y_pt,
        "expected Second ({}) below First ({})",
        second_loc.y_pt,
        first_loc.y_pt
    );

    let inline_outline = "#outline(); = Real\n\nBody paragraph.\n";
    let res2 = compile_document(inline_outline, TypstWorldMode::offline_empty());
    let doc2 = res2
        .document
        .unwrap_or_else(|| panic!("compile failed: {:?}", res2.diagnostics));
    let outline_loc = jump_from_cursor(
        &doc2,
        inline_outline.find("#outline()").expect("outline") + 2,
    )
    .expect("inline outline");
    let real_loc =
        jump_from_cursor(&doc2, inline_outline.find("Real").expect("Real") + 1).expect("real");
    assert!(
        real_loc.y_pt > outline_loc.y_pt + 10.0,
        "expected Real ({}) strictly below inline #outline() ({})",
        real_loc.y_pt,
        outline_loc.y_pt
    );
}

#[test]
fn jump_from_click_outline_entry_is_consistent_across_title_dots_and_page_num() {
    let source = concat!(
        "#outline()\n\n",
        "= Target Chapter\n\n",
        "Chapter body text.\n",
    );
    let res = compile_document(source, TypstWorldMode::offline_empty());
    let doc = res
        .document
        .unwrap_or_else(|| panic!("compile failed: {:?}", res.diagnostics));
    let (page_w, _) = doc.page_size_pt(0).expect("page size");
    let outline_pos = jump_from_cursor(&doc, 2).expect("outline pos");

    let mut hits = Vec::new();
    // Sample left title, middle dot leader, and right page number along the first TOC entry row.
    for x_ratio in [0.2_f32, 0.55, 0.85] {
        let x = page_w * x_ratio;
        for dy in [16.0_f32, 20.0, 24.0, 28.0, 32.0, 36.0, 40.0, 44.0] {
            if let Some(loc) = jump_from_click(&doc, 0, x, outline_pos.y_pt + dy)
                && loc.is_main_file
            {
                hits.push(loc);
                break;
            }
        }
    }
    assert!(
        hits.len() >= 2,
        "expected hits across TOC entry components, got {hits:?}"
    );
    let first = &hits[0];
    for hit in &hits[1..] {
        assert_eq!(
            (hit.line, hit.col),
            (first.line, first.col),
            "expected all TOC entry hits to resolve consistently, got {hits:?}"
        );
    }
}

#[test]
fn jump_from_cursor_50_page_latency_smoke() {
    let mut source = String::new();
    for i in 0..50 {
        source.push_str(&format!("= Section {i}\n\n"));
        source.push_str(
            &"Cached sync index keeps cursor jumps fast across long documents. ".repeat(10),
        );
        source.push_str("\n\n#pagebreak()\n\n");
    }
    let res = compile_document(&source, TypstWorldMode::offline_empty());
    let doc = res
        .document
        .unwrap_or_else(|| panic!("compile failed: {:?}", res.diagnostics));
    assert_eq!(doc.page_count(), 51);

    // Warm the lazy SyncIndex once, then verify repeated jumps are fast and accurate.
    let _ = jump_from_cursor(&doc, 0);
    let start = std::time::Instant::now();
    for i in 0..50 {
        let needle = format!("= Section {i}\n");
        let off = source.find(&needle).expect("section offset") + 2;
        let loc = jump_from_cursor(&doc, off).expect("section jump");
        assert_eq!(loc.page_index, i);
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "expected 50 cached jumps to finish quickly, took {elapsed:?}"
    );
}

#[test]
fn jump_from_cursor_handles_rotated_empty_crlf_and_included_files() {
    // Rotated group must produce finite non-negative coordinates.
    let rotated = "Before\n\n#rotate(90deg)[Rotated text]\n\nAfter\n";
    let rot_doc = compile_document(rotated, TypstWorldMode::offline_empty())
        .document
        .expect("rotated compile");
    let rot_loc = jump_from_cursor(&rot_doc, rotated.find("Rotated").expect("rotated") + 2)
        .expect("rotated jump");
    assert!(rot_loc.x_pt.is_finite() && rot_loc.x_pt >= 0.0);
    assert!(rot_loc.y_pt.is_finite() && rot_loc.y_pt >= 0.0);

    // Empty document must return None cleanly without panicking.
    let empty_doc = compile_document("", TypstWorldMode::offline_empty())
        .document
        .expect("empty compile");
    assert!(jump_from_cursor(&empty_doc, 0).is_none());

    // CRLF line endings must preserve accurate page/line mapping.
    let crlf = "= Title\r\n\r\nLine one\r\n\r\n#pagebreak()\r\n\r\nLine two\r\n";
    let crlf_doc = compile_document(crlf, TypstWorldMode::offline_empty())
        .document
        .expect("crlf compile");
    let crlf_p2 = jump_from_cursor(&crlf_doc, crlf.find("Line two").expect("line two") + 2)
        .expect("crlf jump");
    assert_eq!(crlf_p2.page_index, 1);

    // Included non-main file spans must not poison main-file cursor jumps.
    let temp = tempfile::tempdir().expect("tempdir");
    let main_path = temp.path().join("main.typ");
    let child_path = temp.path().join("child.typ");
    fs::write(&child_path, "= Child Heading\n\nChild content.\n").expect("write child");
    let main_src = "= Main Title\n\n#include \"child.typ\"\n\nAfter include.\n";
    fs::write(&main_path, main_src).expect("write main");
    let inc_doc = compile_document(
        main_src,
        TypstWorldMode::WorkspaceFile {
            root_dir: Some(temp.path().to_path_buf()),
            main_path: Some(main_path),
        },
    )
    .document
    .expect("include compile");
    let after_loc = jump_from_cursor(&inc_doc, main_src.find("After include").expect("after") + 2)
        .expect("after include jump");
    assert_eq!(after_loc.page_index, 0);
}
