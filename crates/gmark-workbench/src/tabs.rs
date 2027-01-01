// @author kongweiguang

//! A unified Windows Terminal-style pane tab bar renderer for single or multiple leaves.
//!
//! Strictly adhere to engineering rules and regulations:
//! - The active tab uses the same design elements as the inactive tabs: a continuous surface, a concave rounded shoulder at the bottom, and a dividing line separating it from adjacent inactive tabs.
//! - Both single-leaf and multi-leaf versions use the same fixed-height tab bar. There are no resident sections added between the tab bar and the main text.
//! - The active tab is directly connected to the main content via `workbench.editor_surface`; it never extends further down from the main content.
//! - The focus pane does not use the entire pane outline to represent the change in box size;
//! - The heading explicitly states `.overflow_hidden().text_ellipsis().line_clamp(1)` (without
//!   `.whitespace_nowrap()`), thereby avoiding the flaw in GPUI 0.2.2, where the first-round
//!   `MaxContent` measurement results are incorrectly reused as the final value, thereby skipping
//!   `truncate_line`. This ensures that the final output is a true `…` with no omissions and strictly
//!   within a single line.

use std::rc::Rc;

use gmark_ui::{
    controls::{
        tabs::{
            TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT, TERMINAL_TAB_SHOULDER_RADIUS, TabStripStyle,
            should_render_inactive_tab_separator, tab_strip_style, terminal_inactive_tab_separator,
            terminal_tab_shoulder_cutout,
        },
        ui_tooltip,
    },
    theme::ThemeManager,
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::current_i18n;
use crate::overlay::ConflictChooserKind;
use crate::pane_tree::{PaneId, PaneLeafState, TabId};
use crate::tabs_drag::{TabDragPayload, TabDragPreview};

/// The tab bar in each pane has a fixed height (the same for single-leaf and multi-leaf layouts, ensuring no layout jumps).
pub const WORKBENCH_TAB_STRIP_HEIGHT: f32 = 36.0;

const TAB_MIN_WIDTH: f32 = 104.0;
const TAB_MAX_WIDTH: f32 = 220.0;
const TAB_CLOSE_ICON: &str = "icon/ui/close.svg";
const TAB_NEW_ICON: &str = "icon/ui/plus.svg";
const TAB_SPLIT_ICON: &str = "icon/ui/split.svg";
const TAB_QUICK_OPEN_ICON: &str = "icon/ui/search.svg";
const TAB_FIND_ICON: &str = "icon/ui/sliders.svg";
const TAB_COMMAND_PALETTE_ICON: &str = "icon/ui/code.svg";
/// Fixed the width of the indicator at the end of the heading: The conflicted amber point shares the same position with the unsaved dot, to avoid the heading jumping during state transitions.
const TAB_INDICATOR_SLOT_WIDTH: f32 = 14.0;

/// A tab bar geometry summary that provides information about the layout invariant and visual assertion consumption.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneTabStripMetrics {
    pub height: f32,
    pub shoulder_radius: f32,
    pub inactive_separator_height: f32,
    pub active_index: usize,
    pub tab_count: usize,
    pub has_secondary_chrome_bar: bool,
    pub active_surface_matches_editor: bool,
    pub active_surface_protrudes_into_body: bool,
    pub separator_indices: [bool; 8],
}

/// Calculate the tab bar geometry and separator invariant of the specified leaf pane.
#[must_use]
pub fn pane_tab_strip_metrics(leaf: &PaneLeafState, cx: &App) -> PaneTabStripMetrics {
    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let style = tab_strip_style(&theme, visual_prefs);
    let active_index = leaf.active_index().unwrap_or(0);
    let mut separator_indices = [false; 8];
    for (index, slot) in separator_indices.iter_mut().enumerate() {
        if index < leaf.len() {
            *slot = should_render_inactive_tab_separator(index, active_index);
        }
    }
    PaneTabStripMetrics {
        height: WORKBENCH_TAB_STRIP_HEIGHT,
        shoulder_radius: TERMINAL_TAB_SHOULDER_RADIUS,
        inactive_separator_height: TERMINAL_INACTIVE_TAB_SEPARATOR_HEIGHT,
        active_index,
        tab_count: leaf.len(),
        has_secondary_chrome_bar: false,
        active_surface_matches_editor: style.active_surface
            == theme.colors.workbench.editor_surface,
        active_surface_protrudes_into_body: false,
        separator_indices,
    }
}

/// Bound to the interaction callback related to the specific `(PaneId, TabId)` tag.
pub type PaneTabAction = Rc<dyn Fn(PaneId, TabId, &mut Window, &mut App) + 'static>;
/// Right-click context menu for tags.
pub type PaneTabContextMenuAction =
    Rc<dyn Fn(PaneId, TabId, Point<Pixels>, &mut Window, &mut App) + 'static>;
/// Tag drag-and-drop callback: `(source_pane, tab_id, target_pane, target_index)`.
pub type PaneTabDropAction =
    Rc<dyn Fn(PaneId, TabId, PaneId, Option<usize>, &mut Window, &mut App) + 'static>;

/// Binding the pane interaction callback to a specific `PaneId`.
pub type PaneAction = Rc<dyn Fn(PaneId, &mut Window, &mut App) + 'static>;

/// Pane tab bar interaction callback.
pub struct PaneTabStripCallbacks {
    pub on_select_tab: PaneTabAction,
    pub on_open_conflict: Option<PaneTabAction>,
    pub on_close_tab: PaneTabAction,
    pub on_tab_context_menu: Option<PaneTabContextMenuAction>,
    pub on_drop_tab: Option<PaneTabDropAction>,
    pub on_new_tab: Option<PaneAction>,
    pub on_split_right: Option<PaneAction>,
    pub on_quick_open: Option<PaneAction>,
    pub on_find: Option<PaneAction>,
    pub on_command_palette: Option<PaneAction>,
    pub scroll_handle: Option<ScrollHandle>,
}

/// Render the tab bar in Windows Terminal style for a single leaf pane.
///
/// Regardless of whether the window is in a single-pane or split-pane mode, this renderer is called
/// uniformly to ensure that the active tab and text are connected seamlessly, and button clicks are
/// accurately processed `(pane_id, tab_id)` without relying on global or focus status.
pub fn render_pane_tab_strip(
    pane_id: PaneId,
    leaf: &PaneLeafState,
    is_focused_pane: bool,
    callbacks: PaneTabStripCallbacks,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let strings = current_i18n(cx);
    let style = tab_strip_style(&theme, visual_prefs);
    let active_index = leaf.active_index().unwrap_or(0);
    let inactive_height = (WORKBENCH_TAB_STRIP_HEIGHT - 6.0).max(24.0);
    let text_size = theme.typography.dialog_body_size.clamp(12.0, 13.5);
    let strip_selector = format!("wb-pane-tabs-{}", pane_id.as_uuid());
    let strip_id = SharedString::from(strip_selector.clone());
    let scroll_selector = format!("ui-tabs-scroll-{}", pane_id.as_uuid());
    let scroll_id = SharedString::from(scroll_selector.clone());
    let trailing_selector = format!("wb-pane-tabs-trailing-{}", pane_id.as_uuid());

    let tabs = leaf.tabs().iter().enumerate().map(|(index, entry)| {
        let tab_id = entry.tab_id;
        let title = entry.item.title(cx);
        let tooltip_title = title.clone();
        let dirty = entry.item.is_dirty(cx);
        let conflict = crate::workbench::conflict_entry::observe_item_conflict(&entry.item, cx);
        let conflict_kind = conflict.as_ref().map(|snapshot| snapshot.kind);
        let icon = entry.item.icon_path(cx);
        let active = index == active_index;
        let show_separator = should_render_inactive_tab_separator(index, active_index);
        let leading_color = if entry.pinned {
            style.accent
        } else if active && !is_focused_pane {
            style.inactive_text
        } else {
            style.icon
        };
        let tab_width = estimate_tab_width(title.as_ref(), icon.is_some(), text_size);
        let on_select = callbacks.on_select_tab.clone();
        let on_open_conflict = callbacks.on_open_conflict.clone();
        let on_close = callbacks.on_close_tab.clone();
        let on_middle_close = callbacks.on_close_tab.clone();
        let on_context = callbacks.on_tab_context_menu.clone();
        let on_drop_tab = callbacks.on_drop_tab.clone();
        let drag_payload = TabDragPayload {
            source_pane: pane_id,
            tab_id,
            title: title.clone(),
        };
        let drop_hover_bg = style.inactive_hover;

        div()
            .id(SharedString::from(format!("wb-tab-{}", tab_id.as_uuid())))
            .debug_selector(move || format!("ui-tab-{index}"))
            // The wide container will be displayed according to the estimated width. When there are
            // multiple tabs, it will automatically shrink to TAB_MIN_WIDTH (104px) if necessary. A
            // 18px space will be reserved for the close button, and the file names will be omitted
            // gracefully. If the width exceeds the minimum value, the active tab will automatically
            // scroll into the viewport.
            .w(px(tab_width))
            .min_w(px(TAB_MIN_WIDTH))
            .max_w(px(TAB_MAX_WIDTH))
            .flex_shrink(1.0)
            .h(px(inactive_height))
            .when(active, |this| this.h_full())
            .mx(px(2.0))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(7.0))
            .relative()
            .cursor_pointer()
            .tooltip(move |_window, cx| ui_tooltip(tooltip_title.clone(), cx))
            .bg(if active {
                style.active_surface
            } else {
                style.strip_background
            })
            .when(show_separator, |this| {
                this.child(terminal_inactive_tab_separator(
                    style.separator,
                    -2.0,
                    inactive_height,
                    format!("ui-tab-inactive-separator-{index}"),
                ))
            })
            .when(active, |this| {
                this.rounded_t(px(TERMINAL_TAB_SHOULDER_RADIUS))
                    .when(is_focused_pane, |tab| {
                        // The focus pane has a 2px soft underline overlay at the top, which is purely absolute positioned and does not change the box size or touch the text.
                        tab.child(
                            div()
                                .id(("ui-tab-focus-accent", index))
                                .debug_selector(move || format!("ui-tab-focus-accent-{index}"))
                                .absolute()
                                .top_0()
                                .left(px(TERMINAL_TAB_SHOULDER_RADIUS))
                                .right(px(TERMINAL_TAB_SHOULDER_RADIUS))
                                .h(px(2.0))
                                .rounded_b(px(2.0))
                                .bg(style.accent),
                        )
                    })
                    .child(terminal_tab_shoulder_cutout(
                        style.active_surface,
                        style.strip_background,
                        true,
                        format!("ui-tab-active-shoulder-left-{index}"),
                    ))
                    .child(terminal_tab_shoulder_cutout(
                        style.active_surface,
                        style.strip_background,
                        false,
                        format!("ui-tab-active-shoulder-right-{index}"),
                    ))
            })
            .hover(move |s| {
                s.bg(if active {
                    style.active_surface
                } else {
                    style.inactive_hover
                })
            })
            .when_some(icon, |this, path| {
                this.child(
                    div()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg().path(path).size(px(13.0)).text_color(leading_color)),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!(
                        "wb-tab-title-{}",
                        tab_id.as_uuid()
                    )))
                    .debug_selector(move || format!("ui-tab-title-{index}"))
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .line_clamp(1)
                    .text_left()
                    .text_size(px(text_size))
                    .when(active && is_focused_pane, |el| {
                        el.font_weight(FontWeight::MEDIUM)
                    })
                    .text_color(if active && is_focused_pane {
                        style.active_text
                    } else {
                        style.inactive_text
                    })
                    .child(title),
            )
            .child({
                let slot_selector = format!("ui-tab-conflict-{index}");
                let dot_selector = format!("ui-tab-conflict-dot-{index}");
                if let Some(kind) = conflict_kind {
                    let tip = SharedString::from(match kind {
                        ConflictChooserKind::Modified => {
                            strings.shell.conflict_tab_modified_tooltip.clone()
                        }
                        ConflictChooserKind::Deleted => {
                            strings.shell.conflict_tab_deleted_tooltip.clone()
                        }
                    });
                    let tooltip = tip.clone();
                    let aria = tip.clone();
                    let mut slot = div()
                        .id(("ui-tab-conflict", index))
                        .debug_selector(move || slot_selector.clone())
                        .role(Role::Button)
                        .aria_label(aria)
                        .size(px(TAB_INDICATOR_SLOT_WIDTH))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(style.inactive_hover))
                        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx));
                    if let Some(on_open) = on_open_conflict {
                        slot = slot.on_click(move |_, window, cx| {
                            on_open(pane_id, tab_id, window, cx);
                            cx.stop_propagation();
                        });
                    }
                    slot.child(
                        div()
                            .debug_selector(move || dot_selector.clone())
                            .size(px(6.0))
                            .rounded_full()
                            .bg(theme.colors.workbench.warning),
                    )
                    .into_any_element()
                } else {
                    div()
                        .size(px(TAB_INDICATOR_SLOT_WIDTH))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(dirty, |this| {
                            this.child(div().size(px(6.0)).rounded_full().bg(style.accent))
                        })
                        .into_any_element()
                }
            })
            .child(
                div()
                    .id(("ui-tab-close", index))
                    .debug_selector(move || format!("ui-tab-close-{index}"))
                    .size(px(18.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .hover(move |s| s.bg(style.inactive_hover))
                    .cursor_pointer()
                    .child(
                        svg()
                            .path(TAB_CLOSE_ICON)
                            .size(px(13.0))
                            .text_color(style.icon),
                    )
                    .on_click(move |_, window, cx| {
                        on_close(pane_id, tab_id, window, cx);
                        cx.stop_propagation();
                    }),
            )
            .on_click(move |_, window, cx| on_select(pane_id, tab_id, window, cx))
            .on_mouse_down(MouseButton::Middle, move |_, window, cx| {
                on_middle_close(pane_id, tab_id, window, cx);
                cx.stop_propagation();
            })
            .when_some(on_context, |this, on_ctx| {
                this.on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    on_ctx(pane_id, tab_id, event.position, window, cx);
                    cx.stop_propagation();
                })
            })
            .on_drag(drag_payload, |payload, _, _, cx| {
                cx.new(|_| TabDragPreview {
                    title: payload.title.clone(),
                })
            })
            .drag_over::<TabDragPayload>(move |s, _, _, _| s.bg(drop_hover_bg))
            .when_some(on_drop_tab, |this, on_drop| {
                this.on_drop::<TabDragPayload>(move |payload, window, cx| {
                    on_drop(
                        payload.source_pane,
                        payload.tab_id,
                        pane_id,
                        Some(index),
                        window,
                        cx,
                    );
                })
            })
    });

    let mut trailing: Vec<AnyElement> = Vec::new();
    if let Some(on_new_tab) = callbacks.on_new_tab {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-new-tab-{}", pane_id.as_uuid()),
            TAB_NEW_ICON,
            SharedString::from(strings.menu_new_tab.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_new_tab(pane_id, window, cx),
        ));
    }
    if let Some(on_split_right) = callbacks.on_split_right {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-split-right-{}", pane_id.as_uuid()),
            TAB_SPLIT_ICON,
            SharedString::from(strings.preferences_shortcut_split_right.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_split_right(pane_id, window, cx),
        ));
    }
    if let Some(on_quick_open) = callbacks.on_quick_open {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-quick-open-{}", pane_id.as_uuid()),
            TAB_QUICK_OPEN_ICON,
            SharedString::from(strings.quick_open_title.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_quick_open(pane_id, window, cx),
        ));
    }
    if let Some(on_find) = callbacks.on_find {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-find-{}", pane_id.as_uuid()),
            TAB_FIND_ICON,
            SharedString::from(strings.preferences_shortcut_find_in_document.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_find(pane_id, window, cx),
        ));
    }
    if let Some(on_command_palette) = callbacks.on_command_palette {
        trailing.push(render_strip_icon_button(
            format!("wb-pane-command-palette-{}", pane_id.as_uuid()),
            TAB_COMMAND_PALETTE_ICON,
            SharedString::from(strings.command_palette_title.clone()),
            &style,
            is_focused_pane,
            move |_, window, cx| on_command_palette(pane_id, window, cx),
        ));
    }

    let on_drop_strip = callbacks.on_drop_tab.clone();
    let strip_drop_bg = style.inactive_hover;
    div()
        .id(strip_id)
        .debug_selector(move || strip_selector.clone())
        .w_full()
        .min_w(px(0.0))
        .h(px(WORKBENCH_TAB_STRIP_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(style.strip_background)
        .child(
            div()
                .id(scroll_id)
                .debug_selector(move || scroll_selector.clone())
                .when_some(callbacks.scroll_handle, |this, handle| {
                    this.track_scroll(&handle)
                })
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .flex()
                .items_end()
                .overflow_x_scroll()
                .drag_over::<TabDragPayload>(move |s, _, _, _| s.bg(strip_drop_bg))
                .when_some(on_drop_strip, |this, on_drop| {
                    this.on_drop::<TabDragPayload>(move |payload, window, cx| {
                        on_drop(
                            payload.source_pane,
                            payload.tab_id,
                            pane_id,
                            None,
                            window,
                            cx,
                        );
                    })
                })
                .children(tabs),
        )
        .when(!trailing.is_empty(), |this| {
            this.child(
                div()
                    .debug_selector(move || trailing_selector.clone())
                    .h_full()
                    .px(px(4.0))
                    .gap(px(2.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .bg(style.strip_background)
                    .border_l(px(theme.dimensions.dialog_border_width))
                    .border_color(style.strip_material.border)
                    .children(trailing),
            )
        })
}

/// Determine the width for the label and constrain it to `[TAB_MIN_WIDTH, TAB_MAX_WIDTH]`. This
/// ensures that the GPUI has a clear usable width during the initial layout process, enabling
/// pixel-level ellipsis truncation.
fn estimate_tab_width(title: &str, has_icon: bool, text_size: f32) -> f32 {
    let char_width = title
        .chars()
        .map(|ch| {
            if ch.is_ascii() {
                text_size * 0.62
            } else {
                text_size * 1.05
            }
        })
        .sum::<f32>();
    let chrome_width =
        20.0 + if has_icon { 23.0 } else { 0.0 } + TAB_INDICATOR_SLOT_WIDTH + 25.0 + 8.0;
    (char_width + chrome_width).clamp(TAB_MIN_WIDTH, TAB_MAX_WIDTH)
}

fn render_strip_icon_button(
    id: String,
    icon_path: &'static str,
    tooltip: SharedString,
    style: &TabStripStyle,
    emphasized: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let icon_color = if emphasized {
        style.active_text
    } else {
        style.icon
    };
    let hover_bg = style.inactive_hover;
    let button_selector = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || button_selector.clone())
        .size(px(24.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |this| this.bg(hover_bg))
        .tooltip(move |_window, cx| ui_tooltip(tooltip.clone(), cx))
        .child(svg().path(icon_path).size(px(14.0)).text_color(icon_color))
        .on_click(on_click)
        .into_any_element()
}
