// @author kongweiguang

use super::{
    DEFINITION_PICKER_MAX_WIDTH, definition_picker_content_width,
    definition_picker_layout_with_width,
};
use crate::contracts::DocumentCommand;
use crate::overlay::{
    DefinitionPickerItem, DefinitionPickerKind, DefinitionPickerOverlay, OverlayArrowDirection,
};
use gmark_plugin_sdk::SymbolNavigationAnchor;
use gpui::SharedString;

fn candidate(preview: &str) -> DefinitionPickerItem {
    DefinitionPickerItem {
        language_badge: SharedString::from("RS"),
        file_name: SharedString::from("main.rs"),
        relative_path: SharedString::from("src/main.rs"),
        line: 7,
        column: 1,
        preview: SharedString::from(preview),
        match_range: None,
        command: DocumentCommand::Custom("test".to_owned()),
    }
}

fn picker(previews: &[&str]) -> DefinitionPickerOverlay {
    DefinitionPickerOverlay {
        symbol: SharedString::from("target"),
        kind: DefinitionPickerKind::Definition,
        origin_display_path: Some(SharedString::from("src/main.rs")),
        candidates: previews.iter().map(|preview| candidate(preview)).collect(),
        selected_index: 0,
        anchor: None,
        generation: 1,
    }
}

fn anchor(x: i32, y: i32) -> Option<SymbolNavigationAnchor> {
    Some(SymbolNavigationAnchor {
        x,
        y,
        line_height: 20,
    })
}

#[test]
fn content_adaptive_width_hugs_short_rows_and_clamps_long_rows() {
    let short = picker(&["fn target() {}"]);
    let short_width = definition_picker_content_width(&short, true, 800.0);
    assert!((320.0..420.0).contains(&short_width));

    let long_preview = "x".repeat(160);
    let long = picker(&[long_preview.as_str()]);
    let long_width = definition_picker_content_width(&long, true, 800.0);
    assert!(long_width > short_width);
    assert_eq!(long_width, DEFINITION_PICKER_MAX_WIDTH);
    assert_eq!(definition_picker_content_width(&long, true, 300.0), 276.0);
}

#[test]
fn picker_placement_left_aligns_and_clamps_to_the_viewport() {
    let layout =
        definition_picker_layout_with_width(anchor(400, 100), Some((800.0, 600.0)), 100.0, 320.0);
    assert_eq!(layout.x, 384.0);
    assert_eq!(layout.y, 124.0);
    assert_eq!(layout.arrow, OverlayArrowDirection::None);

    let right =
        definition_picker_layout_with_width(anchor(790, 100), Some((800.0, 600.0)), 100.0, 320.0);
    assert_eq!(right.x, 468.0);
    assert!(right.x + right.width <= 788.0);

    let narrow =
        definition_picker_layout_with_width(anchor(10, 10), Some((300.0, 240.0)), 100.0, 320.0);
    assert_eq!(narrow.width, 276.0);
    assert_eq!(narrow.x, 12.0);
}

#[test]
fn picker_flips_above_only_when_bottom_overflows_and_above_has_more_room() {
    let flipped =
        definition_picker_layout_with_width(anchor(400, 570), Some((800.0, 600.0)), 200.0, 320.0);
    assert_eq!(flipped.y, 366.0);
    assert_eq!(flipped.arrow, OverlayArrowDirection::None);

    let below =
        definition_picker_layout_with_width(anchor(400, 100), Some((800.0, 600.0)), 200.0, 320.0);
    assert_eq!(below.y, 124.0);
}
