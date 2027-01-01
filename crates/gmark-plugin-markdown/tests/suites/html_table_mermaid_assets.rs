// @author kongweiguang

//! Secure HTML purification, GFM table editing and selection, Mermaid palette cache keys,
//! transparent image identification, and `RenderAssetManager` domain generation isolation testing.

use std::fs;
use std::path::PathBuf;

use gmark_plugin_markdown::{
    AssetError, AssetKey, AssetScopeGeneration, AssetState, AssetValue, HtmlSafetyClass,
    InlineTextTree, MermaidThemePalette, RenderAssetManager, SharedRenderAssetManager,
    TableCellPosition, TableCellRectangle, TableColumnAlignment, TableColumnLayout, TableData,
    decode_local_image, decode_local_svg, mermaid_cache_key, mermaid_display_cache_key,
    parse_html_document, parse_html_image_block, parse_root_table_region, parse_tsv_matrix,
    render_mermaid_raw_with_palette, serialize_table_markdown_lines,
};
use gmark_ui::theme::{ThemeAppearance, ThemeManager, ThemePalette};
use gpui::{EntityId, WindowAppearance};
use image::{ImageBuffer, Rgba};

fn write_synthetic_png(path: &PathBuf, alpha: u8) {
    let mut img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::new(2, 2);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        let a = if x == 0 && y == 0 { alpha } else { 255 };
        *pixel = Rgba([64, 128, 192, a]);
    }
    img.save(path).expect("synthetic PNG must encode");
}

fn theme_for(appearance: ThemeAppearance, palette: ThemePalette) -> gmark_ui::theme::Theme {
    let mut manager = ThemeManager::default();
    manager.set_theme_preference(appearance, palette, WindowAppearance::Light);
    manager.current().clone()
}

#[test]
fn safe_html_parser_distinguishes_semantic_nodes_and_blocks_unsafe_tags() {
    let safe =
        parse_html_document("<details open><summary>概要</summary><p>安全内容</p></details>");
    assert_eq!(safe.safety, HtmlSafetyClass::Semantic);
    assert!(safe.is_semantic());
    assert!(
        !safe.diagnostics.iter().any(|diag| matches!(
            diag.kind,
            gmark_markdown::HtmlDiagnosticKind::BlockedTag
                | gmark_markdown::HtmlDiagnosticKind::BlockedAttribute
                | gmark_markdown::HtmlDiagnosticKind::InvalidUrl
        )),
        "safe semantic HTML must not trigger security blocks: {:?}",
        safe.diagnostics
    );

    let parsed_img =
        parse_html_image_block("<img src=\"assets/logo.png\" width=\"40%\" alt=\"Logo\">")
            .expect("standalone HTML image tag must parse");
    assert_eq!(parsed_img.src, "assets/logo.png");
    assert_eq!(parsed_img.alt, "Logo");

    let unsafe_script = parse_html_document("<script>alert(1)</script><p>safe</p>");
    assert!(
        unsafe_script.diagnostics.iter().any(|diag| {
            diag.kind == gmark_markdown::HtmlDiagnosticKind::BlockedTag
                && diag.tag.as_deref() == Some("script")
        }),
        "unsafe script tag must emit BlockedTag diagnostic: {:?}",
        unsafe_script.diagnostics
    );
}

#[test]
fn table_parsing_editing_alignment_selection_and_tsv_matrix_work_consistently() {
    let lines = vec![
        "| 名称 | 数量 | 备注 |".to_owned(),
        "| :--- | ---: | :---: |".to_owned(),
        "| Apple | 10 | ok |".to_owned(),
    ];
    let mut data = parse_root_table_region(&lines).expect("valid GFM table must parse");
    assert_eq!(data.rows.len(), 1);
    assert_eq!(data.column_count(), 3);
    assert_eq!(data.alignments[1], TableColumnAlignment::Right);
    assert_eq!(data.alignments[2], TableColumnAlignment::Center);

    data.append_row();
    assert_eq!(data.rows.len(), 2);
    data.rows[1][0] = InlineTextTree::plain("Banana");
    data.rows[1][1] = InlineTextTree::plain("20");
    data.rows[1][2] = InlineTextTree::plain("fresh");

    data.append_column(TableColumnAlignment::Default);
    assert_eq!(data.column_count(), 4);
    data.header[3] = InlineTextTree::plain("状态");

    let serialized_lines = serialize_table_markdown_lines(&data);
    let reparsed =
        parse_root_table_region(&serialized_lines).expect("serialized table must reparse");
    assert_eq!(reparsed.rows.len(), 2);
    assert_eq!(reparsed.column_count(), 4);
    assert_eq!(reparsed.rows[1][0].visible_text(), "Banana");

    let mut layout = TableColumnLayout::equal(4);
    assert!(layout.resize_boundary(0, 40.0, 400.0, 40.0));
    assert!(layout.fraction(0) > 0.25);
    assert!(layout.fraction(1) < 0.25);

    let rect = TableCellRectangle {
        table_block_id: EntityId::from(1u64),
        anchor: TableCellPosition { row: 2, column: 3 },
        focus: TableCellPosition { row: 1, column: 1 },
    };
    assert_eq!(rect.rows(), 1..=2);
    assert_eq!(rect.columns(), 1..=3);
    assert!(rect.contains(TableCellPosition { row: 1, column: 2 }));
    assert!(!rect.contains(TableCellPosition { row: 0, column: 2 }));

    let matrix = parse_tsv_matrix("a\tb\nc\td\n").expect("valid TSV matrix");
    assert_eq!(matrix, vec![vec!["a", "b"], vec!["c", "d"]]);
}

#[test]
fn mermaid_theme_palette_derives_distinct_cache_keys_and_renders_svg() {
    let source = "flowchart LR\n  A[Input] --> B[Output]";
    let light_palette =
        MermaidThemePalette::from_theme(&theme_for(ThemeAppearance::Light, ThemePalette::Paper));
    let dark_palette =
        MermaidThemePalette::from_theme(&theme_for(ThemeAppearance::Dark, ThemePalette::Paper));
    let xcode_palette =
        MermaidThemePalette::from_theme(&theme_for(ThemeAppearance::Light, ThemePalette::Xcode));

    assert_ne!(light_palette, dark_palette);
    assert_ne!(light_palette, xcode_palette);

    assert_eq!(mermaid_cache_key(source), mermaid_cache_key(source));
    assert_ne!(
        mermaid_cache_key(source),
        mermaid_cache_key("flowchart TD\n  A --> C")
    );

    let display_light = mermaid_display_cache_key(source, 1.0, light_palette);
    let display_dark = mermaid_display_cache_key(source, 1.0, dark_palette);
    let display_xcode = mermaid_display_cache_key(source, 1.0, xcode_palette);
    assert_ne!(display_light, display_dark);
    assert_ne!(display_light, display_xcode);

    let svg = render_mermaid_raw_with_palette(source, light_palette)
        .expect("simple Mermaid flowchart must render to SVG");
    assert!(svg.contains("<svg"));
    assert!(svg.contains("</svg>"));

    // Even if `<style>` or `<defs>` appears before the background rectangle, the SVG should still
    // be properly transparented over the canvas background. At the same time, the complete
    // background SVG necessary for independent export should remain intact.
    let sample_with_defs = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 200 100\"><style>text{}</style><defs><marker id=\"m\"/></defs><rect x=\"0\" y=\"0\" width=\"200\" height=\"100\" fill=\"#181a1f\"/><rect x=\"10\" y=\"10\" width=\"80\" height=\"40\" fill=\"#22252c\"/></svg>";
    let (scaled_svg, size) =
        gmark_plugin_markdown::scale_mermaid_svg_for_display(sample_with_defs, 1.0)
            .expect("display SVG scaling must succeed");
    assert!(scaled_svg.contains("x=\"0\" y=\"0\" width=\"200\" height=\"100\" fill=\"none\""));
    assert!(scaled_svg.contains("fill=\"#22252c\""));
    assert!((size.width - 200.0).abs() < 0.5);

    // Uniform scaling for all images: Small images should not be enlarged excessively to 1.5x or more, otherwise it could lead to an imbalance in font size between small and large images.
    let small_scale =
        gmark_plugin_markdown::mermaid_display_scale(source, 260.0, 120.0, 760.0, 1280.0);
    let wide_scale =
        gmark_plugin_markdown::mermaid_display_scale(source, 900.0, 200.0, 760.0, 1280.0);
    assert!((1.0..=1.08).contains(&small_scale));
    assert!(wide_scale < 1.0 && wide_scale > 0.75);
}

#[test]
fn local_png_and_svg_decoding_discriminates_transparent_from_opaque_assets() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");

    let transparent_png = dir.path().join("transparent.png");
    let opaque_png = dir.path().join("opaque.png");
    write_synthetic_png(&transparent_png, 0);
    write_synthetic_png(&opaque_png, 255);

    let decoded_transparent =
        decode_local_image(&transparent_png, (64, 64)).expect("transparent PNG must decode");
    assert!(
        decoded_transparent.has_transparency(),
        "PNG with alpha < 255 must trigger transparency checkerboard backdrop"
    );
    assert!(decoded_transparent.pixel_size().is_some());

    let decoded_opaque = decode_local_image(&opaque_png, (64, 64)).expect("opaque PNG must decode");
    assert!(
        !decoded_opaque.has_transparency(),
        "opaque PNG must skip transparency checkerboard chrome"
    );

    let transparent_svg = dir.path().join("transparent.svg");
    let opaque_svg = dir.path().join("opaque.svg");
    fs::write(
        &transparent_svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><circle cx="16" cy="16" r="10" fill="#2563eb"/></svg>"##,
    )
    .expect("write transparent SVG");
    fs::write(
        &opaque_svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="32" height="32" fill="#ffffff"/><circle cx="16" cy="16" r="10" fill="#2563eb"/></svg>"##,
    )
    .expect("write opaque SVG");

    let svg_transparent =
        decode_local_svg(&transparent_svg, (64, 64)).expect("transparent SVG must rasterize");
    assert!(svg_transparent.has_transparency());

    let svg_opaque = decode_local_svg(&opaque_svg, (64, 64)).expect("opaque SVG must rasterize");
    assert!(!svg_opaque.has_transparency());
}

#[test]
fn render_asset_manager_rejects_stale_scope_generations_and_enforces_budget() {
    let shared = SharedRenderAssetManager::default();
    let scope_rev1 = AssetScopeGeneration::new(1, 1, 1);
    let scope_rev2 = AssetScopeGeneration::new(1, 1, 2);
    let scope_next_doc = AssetScopeGeneration::new(1, 2, 1);
    let other_editor_scope = AssetScopeGeneration::new(2, 1, 1);

    shared.activate_scope(scope_rev1);
    shared.activate_scope(other_editor_scope);

    let key_rev1 = scope_rev1.scoped_key("hero.png", "v1", 320, 180);
    let token_rev1 = shared.begin_load(key_rev1.clone());

    // The revision number has been updated to rev2. Late async callbacks from rev1 must be definitively rejected.
    shared.activate_scope(scope_rev2);
    let late_value = AssetValue::new(vec![1u8; 64]).expect("small payload");
    assert_eq!(
        shared.complete_for_scope(scope_rev1, &key_rev1, token_rev1, late_value.clone()),
        Err(AssetError::StaleScope {
            expected: scope_rev2,
            actual: scope_rev1,
        })
    );
    assert_eq!(
        shared.fail_for_scope(scope_rev1, &key_rev1, token_rev1, "late error"),
        Err(AssetError::StaleScope {
            expected: scope_rev2,
            actual: scope_rev1,
        })
    );

    // The newly revised normal writing mechanism does not affect the functionality of other editor scopes.
    let key_rev2 = scope_rev2.scoped_key("hero.png", "v2", 320, 180);
    let token_rev2 = shared.begin_load(key_rev2.clone());
    assert_eq!(
        shared.complete_for_scope(scope_rev2, &key_rev2, token_rev2, late_value.clone()),
        Ok(true)
    );
    assert!(matches!(shared.state(&key_rev2), AssetState::Ready(_)));

    let other_key = other_editor_scope.scoped_key("hero.png", "v1", 320, 180);
    let other_token = shared.begin_load(other_key.clone());
    assert_eq!(
        shared.complete_for_scope(
            other_editor_scope,
            &other_key,
            other_token,
            late_value.clone()
        ),
        Ok(true)
    );

    // When Editor 1 switches between document generations (document_epoch 1 -> 2), the cache of the old document is automatically reclaimed, but the cache of Editor 2 remains intact.
    shared.activate_scope(scope_next_doc);
    assert_eq!(shared.state(&key_rev2), AssetState::Idle);
    assert!(matches!(shared.state(&other_key), AssetState::Ready(_)));

    // For old tokens within the verification manager, rejected or failed attempts will still retain their "last_good" status, as well as being eligible for LRU removal.
    let mut manager = RenderAssetManager::with_budget(100);
    let k1 = AssetKey::new("doc/1/1/a.png", "v1", 10, 10);
    let k2 = AssetKey::new("doc/1/1/b.png", "v1", 10, 10);
    let t1 = manager.begin_load(k1.clone());
    let t1_newer = manager.begin_load(k1.clone());
    assert!(matches!(
        manager.complete(&k1, t1, AssetValue::new(vec![0u8; 60]).expect("v1")),
        Err(AssetError::StaleGeneration { .. })
    ));
    let v1_good = AssetValue::new(vec![7u8; 60]).expect("v1 good");
    assert_eq!(manager.complete(&k1, t1_newer, v1_good.clone()), Ok(true));

    // Even after the refresh attempt fails, the "last_good" data is still retained.
    let t1_refresh = manager.begin_load(k1.clone());
    assert_eq!(manager.fail(&k1, t1_refresh, "decode timeout"), Ok(true));
    assert_eq!(manager.state(&k1).last_good(), Some(&v1_good));

    // Writing 60 bytes of data to k2 exceeded the 100-byte limit. As a result, LRU automatically evicted k1.
    let t2 = manager.begin_load(k2.clone());
    assert_eq!(
        manager.complete(&k2, t2, AssetValue::new(vec![9u8; 60]).expect("v2")),
        Ok(true)
    );
    assert!(manager.resident_bytes() <= manager.budget_bytes());
    assert_eq!(manager.state(&k1), AssetState::Idle);
    assert!(matches!(manager.state(&k2), AssetState::Ready(_)));
}

#[test]
fn table_data_preserves_minimum_body_row_and_column_invariants() {
    let mut table = TableData::new_empty(1, 1);
    assert_eq!(table.rows.len(), 1);
    assert_eq!(table.column_count(), 1);
    table.rows[0][0] = InlineTextTree::plain("V1");
    table.remove_body_row(0);
    // The table can be reduced to a table with only the table header remaining; at this point, the table header or unique columns cannot be deleted anymore.
    assert_eq!(table.rows.len(), 0);
    assert!(!table.remove_header_row());
    table.remove_column(0);
    assert_eq!(table.column_count(), 1);
}
