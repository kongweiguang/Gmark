// @author kongweiguang

//! Generic StatusPicker popover rendering, including titles, checked rows, and scrolling.

use std::rc::Rc;

use gmark_config::ResolvedVisualPreferences;
use gmark_ui::{
    i18n::I18nStrings,
    text::{TextInput, source_monospace_font_family},
    theme::{MaterialStyle, SurfaceKind, Theme},
};
use gpui::{prelude::FluentBuilder, *};

use super::StatusPickerOverlay;
use super::render::CommandHandler;
use super::status_picker_match::is_status_picker_entry_active;

const CHECK_ICON: &str = "icon/ui/check.svg";
const SEARCH_ICON: &str = "icon/ui/search.svg";
const STATUS_PICKER_VIEWPORT_GUTTER: f32 = 24.0;
const STATUS_PICKER_MAX_LIST_HEIGHT: f32 = 360.0;
const STATUS_PICKER_MIN_LIST_HEIGHT: f32 = 96.0;
const STATUS_PICKER_TOP_CHROME_RESERVE: f32 = 86.0;
const STATUS_PICKER_BOTTOM_GUTTER_RESERVE: f32 = 16.0;
const STATUS_PICKER_TITLE_HEIGHT_RESERVE: f32 = 36.0;
const STATUS_PICKER_SEARCH_HEIGHT_RESERVE: f32 = 46.0;
/// Desired width for cross-file symbol paths and previews; narrow windows clamp it downward.
pub const SYMBOL_STATUS_PICKER_WIDTH: f32 = 520.0;

/// Theme, localization, viewport, and scroll context shared by generic picker rendering.
pub(super) struct StatusPickerRenderContext<'a> {
    pub(super) theme: &'a Theme,
    pub(super) visual_prefs: ResolvedVisualPreferences,
    pub(super) strings: &'a I18nStrings,
    pub(super) scroll_handle: &'a ScrollHandle,
    pub(super) viewport_width: Option<f32>,
    pub(super) viewport_height: Option<f32>,
    pub(super) search_input: Option<Entity<TextInput>>,
}

/// Resolves an opaque elevated status-picker surface with semantic border and shadow tokens.
///
/// Dense menus must not blend with document or outline text behind them; accessibility preferences
/// still control the border and shadow through the shared material resolver.
#[must_use]
pub fn status_picker_surface_style(
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
) -> MaterialStyle {
    let mut material = theme
        .colors
        .workbench
        .material(SurfaceKind::Elevated, visual_prefs);
    material.background.a = 1.0;
    material.is_translucent = false;
    material
}

/// Resolves compact versus symbol-picker width and clamps it to the current window.
///
/// Symbol paths need a wider reading surface, while language/EOL/mode menus stay compact. The
/// gutter prevents either policy from touching narrow window edges; invalid inputs degrade to 1px
/// rather than producing non-finite layout dimensions.
#[must_use]
pub fn resolve_status_picker_width(
    category: &str,
    compact_width: f32,
    viewport_width: Option<f32>,
) -> f32 {
    let desired = if matches!(category, "symbol_definitions" | "symbol_usages") {
        SYMBOL_STATUS_PICKER_WIDTH
    } else if category == "document_format" {
        compact_width.max(264.0)
    } else {
        compact_width
    };
    let desired = if desired.is_finite() {
        desired.max(1.0)
    } else {
        1.0
    };
    let Some(viewport_width) = viewport_width.filter(|width| width.is_finite()) else {
        return desired;
    };
    desired.min((viewport_width - STATUS_PICKER_VIEWPORT_GUTTER).max(1.0))
}

/// Calculate the maximum height of the scrollable status bar selector list.
///
/// It is necessary to reserve the space for the top tab bar, tab bar, bottom status bar, and
/// optional heading/search box, to prevent the overlay cards from overflowing upwards in shorter
/// windows (such as 962×630), thereby covering the tab bar or heading.
fn resolve_status_picker_max_list_height(
    viewport_height: Option<f32>,
    status_bar_height: f32,
    has_title: bool,
    has_search: bool,
) -> f32 {
    let mut reserve =
        STATUS_PICKER_TOP_CHROME_RESERVE + status_bar_height + STATUS_PICKER_BOTTOM_GUTTER_RESERVE;
    if has_title {
        reserve += STATUS_PICKER_TITLE_HEIGHT_RESERVE;
    }
    if has_search {
        reserve += STATUS_PICKER_SEARCH_HEIGHT_RESERVE;
    }
    viewport_height.filter(|height| height.is_finite()).map_or(
        STATUS_PICKER_MAX_LIST_HEIGHT,
        |height| {
            (height - reserve).clamp(STATUS_PICKER_MIN_LIST_HEIGHT, STATUS_PICKER_MAX_LIST_HEIGHT)
        },
    )
}

/// Renders non-view-mode pickers as one opaque rounded card with a single scroll surface.
///
/// One wrapper per option is a direct child of the tracked scroll element, so enumeration indices
/// exactly match `ScrollHandle::scroll_to_item`; titles, section headers inside option wrappers,
/// and the optional search box stay aligned with this invariant.
pub(super) fn render_generic_status_picker(
    picker: &StatusPickerOverlay,
    active_mode: Option<&str>,
    active_eol: Option<&str>,
    selected_idx: Option<usize>,
    on_command: Option<Rc<CommandHandler>>,
    context: StatusPickerRenderContext<'_>,
) -> AnyElement {
    let StatusPickerRenderContext {
        theme,
        visual_prefs,
        strings,
        scroll_handle,
        viewport_width,
        viewport_height,
        search_input,
    } = context;
    let wb = &theme.colors.workbench;
    let d = &theme.dimensions;
    let material = status_picker_surface_style(theme, visual_prefs);
    let transparent = material.background.opacity(0.0);
    let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;
    let scrollable = matches!(
        picker.category.as_ref(),
        "document_format" | "source_language" | "symbol_definitions" | "symbol_usages"
    );
    let width =
        resolve_status_picker_width(picker.category.as_ref(), d.menu_panel_width, viewport_width);
    let reserve_check_slot = picker.active_option_id.is_some()
        || matches!(
            picker.category.as_ref(),
            "document_format" | "source_language" | "line_ending"
        );
    let show_search = picker.searchable.then_some(search_input).flatten();
    let max_list_height = resolve_status_picker_max_list_height(
        viewport_height,
        d.status_bar_height,
        picker.title.is_some(),
        show_search.is_some(),
    );
    let mono_font = source_monospace_font_family();

    let mut rows = div()
        .id("wb-status-picker-scroll")
        .debug_selector(|| "wb-status-picker-scroll".to_owned())
        .w_full()
        .p(px(d.menu_panel_padding))
        .flex()
        .flex_col()
        .gap(px(d.menu_panel_gap))
        .when(scrollable, |this| {
            this.max_h(px(max_list_height))
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
        });

    if picker.options.is_empty()
        && let Some(empty_label) = picker.empty_state_label.clone()
    {
        rows = rows.child(
            div()
                .id("wb-status-picker-empty")
                .debug_selector(|| "wb-status-picker-empty".to_owned())
                .w_full()
                .py(px(16.0))
                .px(px(12.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(d.menu_text_size))
                .text_color(wb.text_tertiary)
                .child(empty_label),
        );
    }

    for (index, item) in picker.options.iter().enumerate() {
        let is_active = picker.active_option_id.as_ref() == Some(&item.id)
            || is_status_picker_entry_active(
                picker.category.as_ref(),
                item.id.as_ref(),
                active_mode,
                active_eol,
                strings,
            );
        let disabled = item.disabled;
        let is_highlighted = !disabled && selected_idx.map_or(is_active, |sel| sel == index);
        let label_color = if disabled {
            wb.text_tertiary
        } else if item.danger {
            wb.danger
        } else {
            wb.text_primary
        };
        let badge = picker.badge_for(index).cloned();
        let section_header = picker.header_for(index).cloned();

        let mut row = div()
            .id(("wb-status-picker-item", index))
            .w_full()
            .h(px(d.menu_item_height))
            .px(px(d.menu_item_padding_x))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(d.menu_item_radius))
            .bg(if is_highlighted {
                wb.accent_soft
            } else {
                transparent
            })
            .when(!disabled, |this| {
                this.cursor_pointer().hover(move |s| s.bg(wb.control_hover))
            })
            .text_size(px(d.menu_text_size))
            .text_color(label_color)
            .when(reserve_check_slot || is_active, |this| {
                this.child(
                    div()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(is_active, |slot| {
                            slot.child(svg().path(CHECK_ICON).size(px(14.0)).text_color(wb.accent))
                        }),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .truncate()
                    .child(item.label.clone()),
            )
            .when_some(item.shortcut.clone(), |this, shortcut| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px((d.menu_text_size - 1.0).max(10.0)))
                        .text_color(wb.text_tertiary)
                        .child(shortcut),
                )
            })
            .when_some(badge, |this, badge| {
                this.child(
                    div()
                        .flex_shrink_0()
                        .font_family(mono_font)
                        .text_size(px((d.menu_text_size - 1.5).max(10.0)))
                        .text_color(wb.text_tertiary)
                        .child(badge),
                )
            });

        if !disabled
            && let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone())
        {
            row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
        }

        // Place the subheading within the outer container of the options, ensuring that the subscript of the direct child element is strictly aligned with scroll_to_item(index) in a 1:1 ratio.
        let wrapper = div()
            .id(("wb-status-picker-row", index))
            .debug_selector(move || format!("wb-status-picker-item-{index}"))
            .w_full()
            .flex()
            .flex_col()
            .when_some(section_header, |this, header| {
                this.when(index > 0, |this| {
                    this.child(div().w_full().h(px(1.0)).my(px(4.0)).bg(wb.border_subtle))
                })
                .child(
                    div()
                        .w_full()
                        .px(px(d.menu_item_padding_x))
                        .pt(px(if index == 0 { 2.0 } else { 4.0 }))
                        .pb(px(2.0))
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(wb.text_tertiary)
                        .child(header),
                )
            })
            .child(row);
        rows = rows.child(wrapper);
    }

    let card = div()
        .id("wb-transient-status-picker")
        .debug_selector(|| "wb-transient-status-picker".to_owned())
        .occlude()
        .w(px(width))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(d.menu_panel_radius))
        .border(px(d.dialog_border_width))
        .border_color(material.border)
        .bg(material.background)
        .when(show_shadow, |this| this.shadow_lg())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when_some(picker.title.clone(), |this, title| {
            this.child(
                div()
                    .id("wb-status-picker-title")
                    .debug_selector(|| "wb-status-picker-title".to_owned())
                    .w_full()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b(px(d.dialog_border_width))
                    .border_color(material.border)
                    .text_size(px(12.0))
                    .text_color(wb.text_secondary)
                    .child(title),
            )
        })
        .when_some(show_search, |this, input| {
            this.child(
                div()
                    .id("wb-status-picker-search")
                    .debug_selector(|| "wb-status-picker-search".to_owned())
                    .w_full()
                    .px(px(10.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .border_b(px(d.dialog_border_width))
                    .border_color(wb.border_subtle)
                    .child(
                        svg()
                            .path(SEARCH_ICON)
                            .size(px(13.0))
                            .flex_shrink_0()
                            .text_color(wb.text_tertiary),
                    )
                    .child(div().flex_1().min_w(px(0.0)).child(input)),
            )
        })
        .child(rows);

    div()
        .size_full()
        .pb(px(d.status_bar_height + 8.0))
        .pr(px(12.0))
        .flex()
        .items_end()
        .justify_end()
        .child(card)
        .into_any_element()
}
