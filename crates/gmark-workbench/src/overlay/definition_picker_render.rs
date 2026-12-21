// @author kongweiguang

//! Anchored definition/usage picker and not-found bubble rendering.

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use gmark_config::ResolvedVisualPreferences;
use gmark_plugin_sdk::SymbolNavigationAnchor;
use gmark_source_tools::{SourceLanguage, TokenClass, highlight_lexical_source};
use gmark_ui::{
    code_highlight::code_highlight_color,
    i18n::I18nStrings,
    text::source_monospace_font_family,
    theme::{SurfaceKind, Theme},
};
use gpui::{prelude::FluentBuilder, *};

use super::render::{ActionHandler, CommandHandler};
use super::{DefinitionNotFoundOverlay, DefinitionPickerItem, DefinitionPickerOverlay};
use crate::contracts::DocumentCommand;
use crate::i18n::is_chinese_strings;

const CLOSE_ICON: &str = "icon/ui/close.svg";
const VIEWPORT_GUTTER: f32 = 12.0;
const POINTER_GAP: f32 = 6.0;
const PICKER_ANCHOR_GAP: f32 = 4.0;
const PICKER_ANCHOR_X_OFFSET: f32 = 16.0;
const PICKER_HEADER_HEIGHT: f32 = 32.0;
const PICKER_FOOTER_HEIGHT: f32 = 26.0;
const PICKER_ROW_HEIGHT: f32 = 27.0;
const NOT_FOUND_HEIGHT: f32 = 30.0;
const PICKER_HORIZONTAL_PADDING: f32 = 12.0;
const PICKER_ROW_GAP: f32 = 8.0;
const PICKER_LANGUAGE_WIDTH: f32 = 24.0;
const PICKER_CLOSE_SIZE: f32 = 20.0;
const PICKER_RIGHT_BREATHING_ROOM: f32 = 20.0;
const PICKER_SNIPPET_ADVANCE: f32 = 7.4;
const PICKER_MATCH_HORIZONTAL_CHROME: f32 = 8.0;
const PICKER_FILE_COLUMN_MIN: f32 = 95.0;
const PICKER_FILE_COLUMN_MAX: f32 = 180.0;
const PICKER_FILE_COLUMN_GAP: f32 = 6.0;
const PICKER_FILE_TEXT_ADVANCE: f32 = 6.4;
const PICKER_HEADER_TITLE_ADVANCE: f32 = 6.8;
const PICKER_HEADER_SECONDARY_ADVANCE: f32 = 6.2;
const PICKER_FOOTER_TEXT_ADVANCE: f32 = 6.4;
const PICKER_BORDER_WIDTH: f32 = 1.0;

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

/// One UTF-8-safe snippet run with its semantic token and match state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewSegment {
    range: Range<usize>,
    token: Option<TokenClass>,
    matched: bool,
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
fn picker_file_column_width(candidates: &[DefinitionPickerItem]) -> f32 {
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
fn picker_footer_label(item: &DefinitionPickerItem) -> String {
    format!("{}:{}", item.relative_path, item.line)
}

/// Estimates logical UI text width, giving non-ASCII glyphs their wider visual advance.
fn estimated_text_width(text: &str, advance: f32) -> f32 {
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

/// Renders the dedicated anchored picker rather than the generic bottom-right status picker.
pub(super) fn render_definition_picker(
    picker: &DefinitionPickerOverlay,
    on_command: Option<Rc<CommandHandler>>,
    on_dismiss: Option<Rc<ActionHandler>>,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    strings: &I18nStrings,
    viewport: Option<(f32, f32)>,
    scroll_handle: &ScrollHandle,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let mut material = wb.material(SurfaceKind::Elevated, visual_prefs);
    material.background.a = 1.0;
    material.is_translucent = false;
    let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
    let transparent = material.background.opacity(0.0);
    let chinese = is_chinese_strings(strings);
    let viewport_width = viewport.map_or(800.0, |(width, _)| width);
    let width = definition_picker_content_width(picker, chinese, viewport_width);
    let file_column_width = picker_file_column_width(&picker.candidates);
    let list_height =
        (picker.candidates.len() as f32 * PICKER_ROW_HEIGHT).min(DEFINITION_PICKER_MAX_LIST_HEIGHT);
    let desired_height = PICKER_HEADER_HEIGHT + list_height + PICKER_FOOTER_HEIGHT;
    let layout =
        definition_picker_layout_with_width(picker.anchor, viewport, desired_height, width);

    let mut rows = div()
        .id("wb-definition-picker-list")
        .debug_selector(|| "wb-definition-picker-list".to_owned())
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .max_h(px(DEFINITION_PICKER_MAX_LIST_HEIGHT))
        .w_full()
        .overflow_y_scroll()
        .track_scroll(scroll_handle)
        .flex()
        .flex_col()
        .gap(px(0.0));
    for (index, item) in picker.candidates.iter().enumerate() {
        rows = rows.child(render_picker_row(
            item,
            index,
            index == picker.selected_index,
            picker.generation,
            on_command.clone(),
            theme,
            transparent,
            file_column_width,
        ));
    }

    let selected_footer = picker
        .selected_item()
        .map_or_else(String::new, picker_footer_label);
    let close = on_dismiss.clone();
    let origin = picker
        .origin_display_path
        .clone()
        .unwrap_or_else(|| SharedString::from(""));
    let surface = div()
        .id("wb-definition-picker")
        .debug_selector(|| "wb-definition-picker".to_owned())
        .relative()
        .w_full()
        .min_w(px(0.0))
        .h_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(8.0))
        .border(px(PICKER_BORDER_WIDTH))
        .border_color(material.border)
        .bg(material.background)
        .when(show_shadow, |this| this.shadow_md())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .h(px(PICKER_HEADER_HEIGHT))
                .flex_shrink_0()
                .px(px(PICKER_HORIZONTAL_PADDING))
                .flex()
                .items_center()
                .gap(px(PICKER_ROW_GAP))
                .border_b(px(PICKER_BORDER_WIDTH))
                .border_color(material.border)
                .child(
                    div()
                        .flex_shrink_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(wb.text_primary)
                        .child(picker.title(chinese)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(wb.text_tertiary)
                        .child(origin),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.5))
                        .text_color(wb.text_tertiary)
                        .child(picker.count_label(chinese)),
                )
                .child(
                    div()
                        .id("wb-definition-picker-close")
                        .debug_selector(|| "wb-definition-picker-close".to_owned())
                        .size(px(PICKER_CLOSE_SIZE))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(wb.control_hover))
                        .child(
                            svg()
                                .path(CLOSE_ICON)
                                .size(px(12.0))
                                .text_color(wb.text_tertiary),
                        )
                        .on_click(move |_, window, cx| {
                            if let Some(handler) = close.as_ref() {
                                handler(window, cx);
                            }
                        }),
                ),
        )
        .child(rows)
        .child(
            div()
                .id("wb-definition-picker-footer")
                .debug_selector(|| "wb-definition-picker-footer".to_owned())
                .h(px(PICKER_FOOTER_HEIGHT))
                .flex_shrink_0()
                .px(px(PICKER_HORIZONTAL_PADDING))
                .flex()
                .items_center()
                .border_t(px(PICKER_BORDER_WIDTH))
                .border_color(material.border)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(11.0))
                        .text_color(wb.text_tertiary)
                        .child(selected_footer),
                ),
        );

    div()
        .absolute()
        .left(px(layout.x))
        .top(px(layout.y))
        .w(px(layout.width))
        .h(px(layout.height))
        .child(surface)
        .into_any_element()
}

/// Renders the anchored not-found callout without emitting a global status notice.
pub(super) fn render_definition_not_found(
    overlay: &DefinitionNotFoundOverlay,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    strings: &I18nStrings,
    viewport: Option<(f32, f32)>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let mut material = wb.material(SurfaceKind::Elevated, visual_prefs);
    material.background.a = 1.0;
    material.is_translucent = false;
    let message = overlay.message(is_chinese_strings(strings));
    let desired_width = estimated_text_width(message.as_str(), 7.0) + 22.0;
    let layout =
        definition_not_found_layout(overlay.anchor, viewport, (desired_width, NOT_FOUND_HEIGHT));
    let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
    let bubble = div()
        .id("wb-definition-not-found")
        .debug_selector(|| "wb-definition-not-found".to_owned())
        .relative()
        .w_full()
        .h_full()
        .px(px(10.0))
        .py(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .border(px(PICKER_BORDER_WIDTH))
        .border_color(material.border)
        .bg(material.background)
        .when(show_shadow, |this| this.shadow_md())
        .text_size(px(12.0))
        .text_color(wb.text_primary)
        .whitespace_nowrap()
        .truncate()
        .child(message)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    div()
        .absolute()
        .left(px(layout.x))
        .top(px(layout.y))
        .w(px(layout.width))
        .h(px(layout.height))
        .child(render_pointer_arrow(
            layout.arrow,
            layout.arrow_offset,
            layout.height,
            material.background,
            material.border,
        ))
        .child(bubble)
        .into_any_element()
}

/// Builds one dense row; hover uses a generation-checked command so no new callback channel is needed.
fn render_picker_row(
    item: &DefinitionPickerItem,
    index: usize,
    selected: bool,
    generation: u64,
    on_command: Option<Rc<CommandHandler>>,
    theme: &Theme,
    transparent: Hsla,
    file_column_width: f32,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let language = SourceLanguage::for_path(Path::new(item.relative_path.as_str()));
    let language_color = language_tag_color(theme, language);
    let dark = is_dark_theme(theme);
    let selected_background = wb.accent.opacity(if dark { 0.20 } else { 0.14 });
    let hover_background = if selected {
        wb.accent.opacity(if dark { 0.26 } else { 0.18 })
    } else {
        wb.control_hover
    };
    let jump_command = item.command.clone();
    let jump_handler = on_command.clone();
    let hover_command =
        DocumentCommand::Custom(format!("wb:definition_picker_hover:{generation}:{index}"));
    let hover_handler = on_command.clone();
    let mut row = div()
        .id(("wb-definition-picker-item", index))
        .debug_selector(move || format!("wb-definition-picker-item-{index}"))
        .w_full()
        .h(px(PICKER_ROW_HEIGHT))
        .flex_shrink_0()
        .px(px(PICKER_HORIZONTAL_PADDING))
        .flex()
        .items_center()
        .gap(px(PICKER_ROW_GAP))
        .bg(if selected {
            selected_background
        } else {
            transparent
        })
        .cursor_pointer()
        .hover(move |style| style.bg(hover_background))
        .child(
            div()
                .w(px(PICKER_LANGUAGE_WIDTH))
                .min_w(px(0.0))
                .flex_shrink_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .font_family(source_monospace_font_family())
                .text_size(px(10.5))
                .font_weight(FontWeight::BOLD)
                .text_color(language_color)
                .child(item.language_badge.clone()),
        )
        .child(
            div()
                .w(px(file_column_width))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(PICKER_FILE_COLUMN_GAP))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(px(11.5))
                        .text_color(wb.text_primary)
                        .child(item.file_name.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.0))
                        .text_color(wb.text_tertiary)
                        .child(format!(":{}", item.line)),
                ),
        )
        .child(render_preview(item, index, theme));

    // The selected row needs no hover round-trip; this also prevents stationary-mouse redraw loops.
    if !selected && let Some(handler) = hover_handler {
        row = row.on_hover(move |hovered, window, cx| {
            if *hovered {
                handler(hover_command.clone(), window, cx);
            }
        });
    }
    if let Some(handler) = jump_handler {
        row = row.on_click(move |_, window, cx| {
            handler(jump_command.clone(), window, cx);
        });
    }
    row.into_any_element()
}

/// Maps a source language to a quiet semantic color that remains legible in either polarity.
fn language_tag_color(theme: &Theme, language: SourceLanguage) -> Hsla {
    let colors = &theme.colors;
    match language {
        SourceLanguage::Rust => colors.code_syntax_number,
        SourceLanguage::TypeScript | SourceLanguage::TypeScriptTsx | SourceLanguage::Python => {
            colors.code_syntax_type
        }
        SourceLanguage::Kotlin | SourceLanguage::Scala => colors.code_syntax_keyword,
        SourceLanguage::JavaScript
        | SourceLanguage::JavaScriptJsx
        | SourceLanguage::Json
        | SourceLanguage::JsonLines => colors.workbench.warning,
        SourceLanguage::Go | SourceLanguage::C | SourceLanguage::Cpp => colors.code_syntax_property,
        SourceLanguage::Markdown => colors.code_syntax_constant,
        SourceLanguage::Html | SourceLanguage::Xml => colors.code_syntax_function,
        SourceLanguage::Css | SourceLanguage::Scss => colors.code_syntax_keyword,
        _ => colors.code_syntax_function,
    }
}

/// Returns whether the active editor palette needs the dark-theme selection and match alpha.
fn is_dark_theme(theme: &Theme) -> bool {
    theme.colors.editor_background.l < 0.5
}

/// Splits a preview into syntax-colored, UTF-8-safe runs while preserving the exact match range.
fn build_preview_segments(
    text: &str,
    language: SourceLanguage,
    match_range: Option<&Range<usize>>,
) -> Vec<PreviewSegment> {
    let match_range = valid_utf8_range(text, match_range);
    let highlighted = highlight_lexical_source(language, text);
    let mut spans = Vec::new();
    let mut boundaries = vec![0, text.len()];
    if let Some(range) = match_range.as_ref() {
        boundaries.push(range.start);
        boundaries.push(range.end);
    }
    for span in highlighted {
        let Ok(start) = usize::try_from(span.range.start()) else {
            continue;
        };
        let Ok(end) = usize::try_from(span.range.end()) else {
            continue;
        };
        if start >= end
            || end > text.len()
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            continue;
        }
        boundaries.push(start);
        boundaries.push(end);
        spans.push((start..end, span.class));
    }
    boundaries.retain(|offset| text.is_char_boundary(*offset));
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut segments: Vec<PreviewSegment> = Vec::new();
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        // All span endpoints are boundaries, so a covering span covers this entire run.
        let token = spans
            .iter()
            .filter(|(range, _)| range.start <= start && end <= range.end)
            .map(|(_, class)| *class)
            .last();
        let matched = match_range
            .as_ref()
            .is_some_and(|range| range.start <= start && end <= range.end);
        if let Some(last) = segments.last_mut()
            && last.range.end == start
            && last.token == token
            && last.matched == matched
        {
            last.range.end = end;
        } else {
            segments.push(PreviewSegment {
                range: start..end,
                token,
                matched,
            });
        }
    }
    segments
}

/// Returns a non-empty range only when both offsets are valid UTF-8 boundaries in `text`.
fn valid_utf8_range(text: &str, range: Option<&Range<usize>>) -> Option<Range<usize>> {
    range
        .filter(|range| {
            range.start < range.end
                && range.end <= text.len()
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
        })
        .cloned()
}

/// Renders syntax runs and groups all matched runs into one soft, high-contrast highlight pill.
fn render_preview(item: &DefinitionPickerItem, index: usize, theme: &Theme) -> AnyElement {
    let text = item.preview.as_str();
    let language = SourceLanguage::for_path(Path::new(item.relative_path.as_str()));
    let segments = build_preview_segments(text, language, item.match_range.as_ref());
    // Active find-match amber stays distinct from the accent-blue selected-row wash.
    let mut match_background = theme.colors.find_match_active_bg;
    match_background.a = if is_dark_theme(theme) { 0.22 } else { 0.16 };
    let mut match_border = theme.colors.find_match_active_bg;
    match_border.a = if is_dark_theme(theme) { 0.38 } else { 0.28 };
    let mut container = div()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .flex()
        .items_center()
        .whitespace_nowrap()
        .font_family(source_monospace_font_family())
        .text_size(px(12.0))
        .text_color(theme.colors.code_text);
    if segments.is_empty() {
        return container.child(text.to_owned()).into_any_element();
    }

    let mut cursor = 0usize;
    while cursor < segments.len() {
        let matched = segments[cursor].matched;
        let start = cursor;
        cursor += 1;
        while cursor < segments.len() && segments[cursor].matched == matched {
            cursor += 1;
        }
        if matched {
            let mut group = div()
                .id(("wb-definition-picker-match", index))
                .debug_selector(move || format!("wb-definition-picker-match-{index}"))
                .flex()
                .items_center()
                .flex_shrink_0()
                .px(px(3.0))
                .rounded(px(3.0))
                .border(px(PICKER_BORDER_WIDTH))
                .border_color(match_border)
                .bg(match_background)
                .font_weight(FontWeight::SEMIBOLD);
            for segment in &segments[start..cursor] {
                group = group.child(render_preview_text(text, segment, theme, true));
            }
            container = container.child(group);
        } else {
            for segment in &segments[start..cursor] {
                container = container.child(render_preview_text(text, segment, theme, false));
            }
        }
    }
    container.into_any_element()
}

/// Renders one safe substring with its theme syntax color and optional match emphasis.
fn render_preview_text(
    text: &str,
    segment: &PreviewSegment,
    theme: &Theme,
    matched: bool,
) -> AnyElement {
    let Some(content) = text.get(segment.range.clone()) else {
        return div().into_any_element();
    };
    let syntax_color = segment.token.map_or(theme.colors.code_text, |class| {
        code_highlight_color(&theme.colors, class)
    });
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .font_family(source_monospace_font_family())
        .text_size(px(12.0))
        .text_color(if matched {
            theme.colors.workbench.text_primary
        } else {
            syntax_color
        })
        .child(content.to_owned())
        .into_any_element()
}

/// Draws a small filled pointer with a hairline outline, avoiding any un-themed SVG asset.
fn render_pointer_arrow(
    direction: OverlayArrowDirection,
    offset: f32,
    overlay_height: f32,
    fill: Hsla,
    border: Hsla,
) -> AnyElement {
    if direction == OverlayArrowDirection::None {
        return div().into_any_element();
    }
    let top = match direction {
        OverlayArrowDirection::Up => -POINTER_GAP + 1.0,
        OverlayArrowDirection::Down => overlay_height - 1.0,
        OverlayArrowDirection::None => 0.0,
    };
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let mut outline = PathBuilder::fill();
            let mut inner = PathBuilder::fill();
            match direction {
                OverlayArrowDirection::Up => {
                    outline.move_to(origin + point(px(0.0), px(6.0)));
                    outline.line_to(origin + point(px(6.0), px(0.0)));
                    outline.line_to(origin + point(px(12.0), px(6.0)));
                    inner.move_to(origin + point(px(2.0), px(5.0)));
                    inner.line_to(origin + point(px(6.0), px(1.5)));
                    inner.line_to(origin + point(px(10.0), px(5.0)));
                }
                OverlayArrowDirection::Down => {
                    outline.move_to(origin + point(px(0.0), px(0.0)));
                    outline.line_to(origin + point(px(6.0), px(6.0)));
                    outline.line_to(origin + point(px(12.0), px(0.0)));
                    inner.move_to(origin + point(px(2.0), px(1.0)));
                    inner.line_to(origin + point(px(6.0), px(4.5)));
                    inner.line_to(origin + point(px(10.0), px(1.0)));
                }
                OverlayArrowDirection::None => return,
            }
            outline.close();
            inner.close();
            if let Ok(path) = outline.build() {
                window.paint_path(path, border);
            }
            if let Ok(path) = inner.build() {
                window.paint_path(path, fill);
            }
        },
    )
    .absolute()
    .left(px(offset - 6.0))
    .top(px(top))
    .w(px(12.0))
    .h(px(6.0))
    .into_any_element()
}

/// Supplies finite fallback dimensions for headless rendering and invalid viewport inputs.
fn sane_viewport(viewport: Option<(f32, f32)>, content_height: f32) -> (f32, f32) {
    let (width, height) = viewport.unwrap_or((800.0, 600.0));
    (
        finite(width, 800.0).max(1.0),
        finite(height, content_height.max(1.0) + 24.0).max(1.0),
    )
}

/// Returns the usable viewport extent after the two outer gutters.
fn available(viewport: f32) -> f32 {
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
fn finite(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFINITION_PICKER_MAX_WIDTH, DefinitionPickerItem, DefinitionPickerOverlay,
        OverlayArrowDirection, build_preview_segments, definition_picker_content_width,
        definition_picker_layout_with_width,
    };
    use crate::contracts::DocumentCommand;
    use crate::overlay::DefinitionPickerKind;
    use gmark_plugin_sdk::SymbolNavigationAnchor;
    use gmark_source_tools::{SourceLanguage, TokenClass};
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

    #[test]
    fn syntax_segments_preserve_utf8_and_the_exact_match_range() {
        let text = "pub fn café() { \"🦀\" }";
        let start = text.find("café").unwrap_or(0);
        let match_range = start..start + "café".len();
        let segments = build_preview_segments(text, SourceLanguage::Rust, Some(&match_range));
        assert!(segments.iter().all(|segment| {
            text.is_char_boundary(segment.range.start) && text.is_char_boundary(segment.range.end)
        }));
        let reconstructed = segments
            .iter()
            .filter_map(|segment| text.get(segment.range.clone()))
            .collect::<String>();
        assert_eq!(reconstructed, text);
        let matched = segments
            .iter()
            .filter(|segment| segment.matched)
            .filter_map(|segment| text.get(segment.range.clone()))
            .collect::<String>();
        assert_eq!(matched, "café");
        assert!(
            segments
                .iter()
                .any(|segment| segment.token == Some(TokenClass::Keyword))
        );

        // An invalid byte range is ignored rather than being used for a panic-prone slice.
        let emoji_start = text.find('🦀').unwrap_or(0);
        let invalid_range = emoji_start + 1..emoji_start + 2;
        let safe_segments =
            build_preview_segments(text, SourceLanguage::Rust, Some(&invalid_range));
        assert!(safe_segments.iter().all(|segment| {
            text.is_char_boundary(segment.range.start) && text.is_char_boundary(segment.range.end)
        }));
        assert!(!safe_segments.iter().any(|segment| segment.matched));
    }
}
