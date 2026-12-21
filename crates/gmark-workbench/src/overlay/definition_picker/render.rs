// @author kongweiguang

//! Picker card & not-found bubble GPUI rendering.

use std::path::Path;
use std::rc::Rc;

use gmark_config::ResolvedVisualPreferences;
use gmark_source_tools::SourceLanguage;
use gmark_ui::{
    i18n::I18nStrings,
    text::source_monospace_font_family,
    theme::{SurfaceKind, Theme},
};
use gpui::{prelude::FluentBuilder, *};

use super::super::render::{ActionHandler, CommandHandler};
use super::super::{DefinitionNotFoundOverlay, DefinitionPickerItem, DefinitionPickerOverlay};
use super::layout::{
    DEFINITION_PICKER_MAX_LIST_HEIGHT, NOT_FOUND_HEIGHT, OverlayArrowDirection,
    PICKER_BORDER_WIDTH, PICKER_CLOSE_SIZE, PICKER_FILE_COLUMN_GAP, PICKER_FOOTER_HEIGHT,
    PICKER_HEADER_HEIGHT, PICKER_HORIZONTAL_PADDING, PICKER_LANGUAGE_WIDTH, PICKER_ROW_GAP,
    PICKER_ROW_HEIGHT, POINTER_GAP, definition_not_found_layout, definition_picker_content_width,
    definition_picker_layout_with_width, estimated_text_width, picker_file_column_width,
    picker_footer_label,
};
use super::preview::{is_dark_theme, language_tag_color, render_preview};
use crate::contracts::DocumentCommand;
use crate::i18n::is_chinese_strings;

const CLOSE_ICON: &str = "icon/ui/close.svg";

/// Renders the dedicated anchored picker rather than the generic bottom-right status picker.
///
/// `on_command` handles row clicks (closing jump); `on_select_command` handles hover
/// selection updates without closing the overlay or bumping the generation.
pub(crate) fn render_definition_picker(
    picker: &DefinitionPickerOverlay,
    on_command: Option<Rc<CommandHandler>>,
    on_select_command: Option<Rc<CommandHandler>>,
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
            on_select_command.clone(),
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
pub(crate) fn render_definition_not_found(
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

/// Builds one dense row. Hover routes through the non-closing `on_select_command`
/// callback so selection updates in-place without tearing down the overlay.
fn render_picker_row(
    item: &DefinitionPickerItem,
    index: usize,
    selected: bool,
    generation: u64,
    on_command: Option<Rc<CommandHandler>>,
    on_select_command: Option<Rc<CommandHandler>>,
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
    let hover_handler = on_select_command.clone();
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
    // Hover uses the non-closing select callback so the overlay stays open and only
    // `selected_index` updates in-place — no close/rebuild, no generation bump.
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
