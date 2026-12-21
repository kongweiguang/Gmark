// @author kongweiguang

//! Adaptive width estimation, anchor placement & clamping for anchored overlays.

use gmark_plugin_sdk::SymbolNavigationAnchor;

use super::super::{DefinitionPickerItem, DefinitionPickerOverlay};

pub(super) const VIEWPORT_GUTTER: f32 = 12.0;
pub(super) const POINTER_GAP: f32 = 6.0;
pub(super) const PICKER_ANCHOR_GAP: f32 = 4.0;
pub(super) const PICKER_ANCHOR_X_OFFSET: f32 = 16.0;
pub(super) const PICKER_HEADER_HEIGHT: f32 = 32.0;
pub(super) const PICKER_FOOTER_HEIGHT: f32 = 26.0;
pub(super) const PICKER_ROW_HEIGHT: f32 = 27.0;
pub(super) const NOT_FOUND_HEIGHT: f32 = 30.0;
pub(super) const PICKER_HORIZONTAL_PADDING: f32 = 12.0;
pub(super) const PICKER_ROW_GAP: f32 = 8.0;
pub(super) const PICKER_LANGUAGE_WIDTH: f32 = 24.0;
pub(super) const PICKER_CLOSE_SIZE: f32 = 20.0;
pub(super) const PICKER_RIGHT_BREATHING_ROOM: f32 = 20.0;
pub(super) const PICKER_SNIPPET_ADVANCE: f32 = 7.4;
pub(super) const PICKER_MATCH_HORIZONTAL_CHROME: f32 = 8.0;
pub(super) const PICKER_FILE_COLUMN_MIN: f32 = 95.0;
pub(super) const PICKER_FILE_COLUMN_MAX: f32 = 180.0;
pub(super) const PICKER_FILE_COLUMN_GAP: f32 = 6.0;
pub(super) const PICKER_FILE_TEXT_ADVANCE: f32 = 6.4;
pub(super) const PICKER_HEADER_TITLE_ADVANCE: f32 = 6.8;
pub(super) const PICKER_HEADER_SECONDARY_ADVANCE: f32 = 6.2;
pub(super) const PICKER_FOOTER_TEXT_ADVANCE: f32 = 6.4;
pub(super) const PICKER_BORDER_WIDTH: f32 = 1.0;

/// Minimum content-adaptive width of the anchored definition picker.
pub const DEFINITION_PICKER_MIN_WIDTH: f32 = 320.0;
/// Maximum content-adaptive width of the anchored definition picker.
pub const DEFINITION_PICKER_MAX_WIDTH: f32 = 620.0;
/// Legacy maximum-width alias for callers of the original layout API.
///
/// The renderer uses [`definition_picker_content_width`] instead of this constant so short
/// snippets hug their content and long snippets can expand up to this bound.
pub const DEFINITION_PICKER_WIDTH: f32 = DEFINITION_PICKER_MAX_WIDTH;
/// Maximum height of the scrolling candidate list in logical pixels.
pub const DEFINITION_PICKER_MAX_LIST_HEIGHT: f32 = 280.0;

/// Direction in which the small pointer arrow points toward the originating symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayArrowDirection {
    Up,
    Down,
    None,
}

/// Resolved window-space geometry shared by rendering and boundary regression tests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchoredOverlayLayout {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub arrow: OverlayArrowDirection,
    /// Horizontal arrow center relative to the overlay's left edge.
    pub arrow_offset: f32,
}

/// Resolves picker geometry using the legacy compact fallback width.
///
/// New rendering code should use [`definition_picker_layout_with_width`] together with
/// [`definition_picker_content_width`]; this wrapper remains for existing API consumers.
#[must_use]
pub fn definition_picker_layout(
    anchor: Option<SymbolNavigationAnchor>,
    viewport: Option<(f32, f32)>,
    content_height: f32,
) -> AnchoredOverlayLayout {
    definition_picker_layout_with_width(
        anchor,
        viewport,
        content_height,
        DEFINITION_PICKER_MIN_WIDTH,
    )
}

/// Resolves picker geometry with a content-provided width and symbol-left alignment.
///
/// The card sits four pixels below the symbol line. It flips above only when the below
/// placement overflows and the space above is both sufficient and larger than the space below.
#[must_use]
pub fn definition_picker_layout_with_width(
    anchor: Option<SymbolNavigationAnchor>,
    viewport: Option<(f32, f32)>,
    content_height: f32,
    requested_width: f32,
) -> AnchoredOverlayLayout {
    let (viewport_width, viewport_height) = sane_viewport(viewport, content_height);
    let width = clamp_picker_width(requested_width, viewport_width);
    let height = finite(content_height, NOT_FOUND_HEIGHT)
        .max(1.0)
        .min(available(viewport_height));
    let Some(anchor) = anchor else {
        return AnchoredOverlayLayout {
            x: centered(viewport_width, width),
            y: clamp_origin(viewport_height * 0.28, viewport_height, height),
            width,
            height,
            arrow: OverlayArrowDirection::None,
            arrow_offset: width * 0.5,
        };
    };

    let anchor_x = anchor.x as f32;
    let anchor_y = anchor.y as f32;
    let line_height = anchor.line_height.max(1) as f32;
    let below_y = anchor_y + line_height + PICKER_ANCHOR_GAP;
    let above_y = anchor_y - height - PICKER_ANCHOR_GAP;
    let below_overflows = below_y + height > viewport_height - VIEWPORT_GUTTER;
    let room_above = (anchor_y - VIEWPORT_GUTTER - PICKER_ANCHOR_GAP).max(0.0);
    let room_below = (viewport_height - VIEWPORT_GUTTER - below_y).max(0.0);
    let flip_above = below_overflows && above_y >= VIEWPORT_GUTTER && room_above > room_below;
    let desired_y = if flip_above { above_y } else { below_y };
    let x = clamp_origin(anchor_x - PICKER_ANCHOR_X_OFFSET, viewport_width, width);
    let y = clamp_origin(desired_y, viewport_height, height);
    AnchoredOverlayLayout {
        x,
        y,
        width,
        height,
        // The multi-definition card is a crisp anchored surface, not a notched tooltip.
        arrow: OverlayArrowDirection::None,
        arrow_offset: width * 0.5,
    }
}

/// Resolves the compact not-found bubble, preferring above the anchor and flipping below near the top.
#[must_use]
pub fn definition_not_found_layout(
    anchor: Option<SymbolNavigationAnchor>,
    viewport: Option<(f32, f32)>,
    content_size: (f32, f32),
) -> AnchoredOverlayLayout {
    let (viewport_width, viewport_height) = sane_viewport(viewport, content_size.1);
    let desired_width = finite(content_size.0, 240.0).clamp(160.0, 480.0);
    let width = desired_width.min(available(viewport_width));
    let height = finite(content_size.1, NOT_FOUND_HEIGHT)
        .max(1.0)
        .min(available(viewport_height));
    let Some(anchor) = anchor else {
        return AnchoredOverlayLayout {
            x: centered(viewport_width, width),
            y: clamp_origin(viewport_height * 0.28, viewport_height, height),
            width,
            height,
            arrow: OverlayArrowDirection::None,
            arrow_offset: width * 0.5,
        };
    };

    let anchor_x = anchor.x as f32;
    let anchor_y = anchor.y as f32;
    let line_height = anchor.line_height.max(1) as f32;
    let above_y = anchor_y - height - POINTER_GAP;
    let (desired_y, arrow) = if above_y >= VIEWPORT_GUTTER {
        (above_y, OverlayArrowDirection::Down)
    } else {
        (
            anchor_y + line_height + POINTER_GAP,
            OverlayArrowDirection::Up,
        )
    };
    let x = clamp_origin(anchor_x - width * 0.5, viewport_width, width);
    let y = clamp_origin(desired_y, viewport_height, height);
    AnchoredOverlayLayout {
        x,
        y,
        width,
        height,
        arrow,
        arrow_offset: clamp_arrow_offset(anchor_x - x, width),
    }
}

/// Computes the card width from its header, aligned rows, and footer before viewport clamping.
#[must_use]
pub fn definition_picker_content_width(
    picker: &DefinitionPickerOverlay,
    chinese: bool,
    viewport_width: f32,
) -> f32 {
    compute_picker_content_width(picker, chinese, viewport_width)
}

/// Measures stable row columns and the maximum content width without changing selection state.
fn compute_picker_content_width(
    picker: &DefinitionPickerOverlay,
    chinese: bool,
    viewport_width: f32,
) -> f32 {
    let file_column_width = picker_file_column_width(&picker.candidates);
    let longest_snippet = picker
        .candidates
        .iter()
        .map(|item| item.preview.chars().count())
        .fold(0usize, usize::max) as f32;
    let match_chrome = if picker
        .candidates
        .iter()
        .any(|item| item.match_range.is_some())
    {
        PICKER_MATCH_HORIZONTAL_CHROME
    } else {
        0.0
    };
    let row_width = PICKER_HORIZONTAL_PADDING * 2.0
        + PICKER_BORDER_WIDTH * 2.0
        + PICKER_LANGUAGE_WIDTH
        + file_column_width
        + PICKER_ROW_GAP * 2.0
        + longest_snippet * PICKER_SNIPPET_ADVANCE
        + match_chrome
        + PICKER_RIGHT_BREATHING_ROOM;

    let title = picker.title(chinese);
    let count = picker.count_label(chinese);
    let origin_width = picker.origin_display_path.as_ref().map_or(0.0, |path| {
        estimated_text_width(path.as_str(), PICKER_HEADER_SECONDARY_ADVANCE)
    });
    let header_width = estimated_text_width(title.as_str(), PICKER_HEADER_TITLE_ADVANCE)
        + origin_width
        + estimated_text_width(count.as_str(), PICKER_HEADER_SECONDARY_ADVANCE)
        + PICKER_CLOSE_SIZE
        + PICKER_ROW_GAP * 3.0
        + PICKER_HORIZONTAL_PADDING * 2.0
        + PICKER_BORDER_WIDTH * 2.0
        + PICKER_RIGHT_BREATHING_ROOM;
    let footer_width = picker
        .candidates
        .iter()
        .map(|item| estimated_text_width(&picker_footer_label(item), PICKER_FOOTER_TEXT_ADVANCE))
        .fold(0.0, f32::max)
        + PICKER_HORIZONTAL_PADDING * 2.0
        + PICKER_BORDER_WIDTH * 2.0
        + PICKER_RIGHT_BREATHING_ROOM;
    let computed_width = row_width.max(header_width).max(footer_width);
    clamp_picker_width(computed_width, viewport_width)
}

/// Returns one shared filename/line column width so every snippet starts at the same x coordinate.
pub(super) fn picker_file_column_width(candidates: &[DefinitionPickerItem]) -> f32 {
    candidates
        .iter()
        .map(|item| {
            estimated_text_width(item.file_name.as_str(), PICKER_FILE_TEXT_ADVANCE)
                + estimated_text_width(&format!(":{}", item.line), PICKER_FILE_TEXT_ADVANCE)
                + PICKER_FILE_COLUMN_GAP
        })
        .fold(0.0, f32::max)
        .clamp(PICKER_FILE_COLUMN_MIN, PICKER_FILE_COLUMN_MAX)
}

/// Formats the muted footer location for a candidate.
pub(super) fn picker_footer_label(item: &DefinitionPickerItem) -> String {
    format!("{}:{}", item.relative_path, item.line)
}

/// Estimates logical UI text width, giving non-ASCII glyphs their wider visual advance.
pub(super) fn estimated_text_width(text: &str, advance: f32) -> f32 {
    text.chars()
        .map(|character| {
            if character.is_ascii() {
                advance
            } else {
                advance * 1.8
            }
        })
        .sum()
}

/// Clamps a requested card width to the content and viewport bounds.
fn clamp_picker_width(requested_width: f32, viewport_width: f32) -> f32 {
    let viewport_width = finite(viewport_width, 800.0).max(1.0);
    let available_width = available(viewport_width);
    let min_width = DEFINITION_PICKER_MIN_WIDTH.min(available_width);
    let max_width = DEFINITION_PICKER_MAX_WIDTH.min(available_width);
    finite(requested_width, min_width).clamp(min_width, max_width)
}

/// Supplies finite fallback dimensions for headless rendering and invalid viewport inputs.
pub(super) fn sane_viewport(viewport: Option<(f32, f32)>, content_height: f32) -> (f32, f32) {
    let (width, height) = viewport.unwrap_or((800.0, 600.0));
    (
        finite(width, 800.0).max(1.0),
        finite(height, content_height.max(1.0) + 24.0).max(1.0),
    )
}

/// Returns the usable viewport extent after the two outer gutters.
pub(super) fn available(viewport: f32) -> f32 {
    (viewport - VIEWPORT_GUTTER * 2.0).max(1.0)
}

/// Centers an overlay while preserving the same boundary clamp as anchored placement.
fn centered(viewport: f32, size: f32) -> f32 {
    clamp_origin((viewport - size) * 0.5, viewport, size)
}

/// Clamps an origin to the twelve-pixel viewport gutter whenever geometry permits it.
fn clamp_origin(desired: f32, viewport: f32, size: f32) -> f32 {
    let desired = finite(desired, VIEWPORT_GUTTER);
    let upper = (viewport - size - VIEWPORT_GUTTER).max(VIEWPORT_GUTTER);
    desired.max(VIEWPORT_GUTTER).min(upper)
}

/// Keeps the pointer within the overlay's rounded body instead of its corners.
fn clamp_arrow_offset(offset: f32, width: f32) -> f32 {
    let lower = VIEWPORT_GUTTER.min(width * 0.5);
    let upper = (width - VIEWPORT_GUTTER).max(lower);
    finite(offset, width * 0.5).max(lower).min(upper)
}

/// Replaces NaN/infinite layout input with a deterministic fallback.
pub(super) fn finite(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFINITION_PICKER_MAX_WIDTH, definition_picker_content_width,
        definition_picker_layout_with_width,
    };
    use crate::contracts::DocumentCommand;
    use crate::overlay::{DefinitionPickerItem, DefinitionPickerKind, DefinitionPickerOverlay, OverlayArrowDirection};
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
        let layout = definition_picker_layout_with_width(
            anchor(400, 100),
            Some((800.0, 600.0)),
            100.0,
            320.0,
        );
        assert_eq!(layout.x, 384.0);
        assert_eq!(layout.y, 124.0);
        assert_eq!(layout.arrow, OverlayArrowDirection::None);

        let right = definition_picker_layout_with_width(
            anchor(790, 100),
            Some((800.0, 600.0)),
            100.0,
            320.0,
        );
        assert_eq!(right.x, 468.0);
        assert!(right.x + right.width <= 788.0);

        let narrow =
            definition_picker_layout_with_width(anchor(10, 10), Some((300.0, 240.0)), 100.0, 320.0);
        assert_eq!(narrow.width, 276.0);
        assert_eq!(narrow.x, 12.0);
    }

    #[test]
    fn picker_flips_above_only_when_bottom_overflows_and_above_has_more_room() {
        let flipped = definition_picker_layout_with_width(
            anchor(400, 570),
            Some((800.0, 600.0)),
            200.0,
            320.0,
        );
        assert_eq!(flipped.y, 366.0);
        assert_eq!(flipped.arrow, OverlayArrowDirection::None);

        let below = definition_picker_layout_with_width(
            anchor(400, 100),
            Some((800.0, 600.0)),
            200.0,
            320.0,
        );
        assert_eq!(below.y, 124.0);
    }
}
