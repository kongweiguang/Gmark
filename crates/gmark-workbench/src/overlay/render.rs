// @author kongweiguang

//! The entry point for the overlay and modal pop-up renderers, as well as the implementation of transient overlay rendering.
//!
//! All visual surfaces are processed using the unified control primitives `gmark-ui` (`Dialog`,
//! `PopupMenu`, `Popover`, `Button`), as well as `WorkbenchThemeTokens::material(...)`. Strict
//! adherence is maintained regarding the use of no pure colors, and explicit SVG formats
//! `.text_color(...)`.

use std::path::PathBuf;
use std::rc::Rc;

use gmark_ui::{
    controls::{Popover, PopoverSurfaceKind, PopupMenu, PopupMenuItem, ui_tooltip},
    i18n::I18nStrings,
    text::TextInput,
    theme::{Theme, ThemeManager},
    visual_preferences::VisualPreferencesManager,
};
use gpui::{prelude::FluentBuilder, *};

use super::render_modals::render_modal;
use super::status_picker_match::{is_status_picker_entry_active, mode_picker_icon_for_item_id};
use super::status_picker_render::status_picker_surface_style;
use super::{ConflictChooserAction, ModalFocusState, OverlayStack, TransientOverlayState};
use crate::contracts::DocumentCommand;
use crate::i18n::current_i18n;

const CHECK_ICON: &str = "icon/ui/check.svg";

pub(super) type ActionHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;
pub(super) type CommandHandler = Box<dyn Fn(DocumentCommand, &mut Window, &mut App) + 'static>;

/// Prepared picker callbacks grouped after generation-checked dismissal has been installed.
pub(crate) struct DefinitionPickerHandlers {
    pub(super) on_command: Option<Rc<CommandHandler>>,
    pub(super) on_select_command: Option<Rc<CommandHandler>>,
    pub(super) on_dismiss: Option<Rc<ActionHandler>>,
}

type TableAdjustHandler = Box<dyn Fn(isize, isize, &mut Window, &mut App) + 'static>;
type DiagramZoomHandler = Box<dyn Fn(DiagramZoomAction, &mut Window, &mut App) + 'static>;
type DiagramZoomFactorHandler = Box<dyn Fn(f32, &mut Window, &mut App) + 'static>;

/// Width of the Mermaid/SVG large image pop-up window (in px).
pub(crate) const DIAGRAM_MODAL_WIDTH: f32 = 880.0;
/// The maximum viewport height (in px) for the Mermaid/SVG large image pop-up window. The size of the small window will be automatically adjusted by `resolve_diagram_viewport_size` below.
pub(crate) const DIAGRAM_VIEWPORT_HEIGHT: f32 = 520.0;

/// Calculate the viewport dimensions (width and height) of the Mermaid/SVG large image pop-up
/// window based on the current window's logical size. Ensure that in narrow/wide windows, the title
/// bar, scroll bars, and bottom buttons are fully contained within the pop-up window without any
/// overflow. Additionally, ensure that the initial or "adapt" mode allows the entire image to be
/// fully displayed.
pub(crate) fn resolve_diagram_viewport_size(window_viewport: Option<(f32, f32)>) -> (f32, f32) {
    let Some((win_w, win_h)) = window_viewport.filter(|(w, h)| *w > 1.0 && *h > 1.0) else {
        return (DIAGRAM_MODAL_WIDTH - 48.0, DIAGRAM_VIEWPORT_HEIGHT);
    };
    let modal_w = (win_w * 0.92).min(DIAGRAM_MODAL_WIDTH);
    let inner_w = (modal_w - 48.0).clamp(240.0, DIAGRAM_MODAL_WIDTH - 48.0);
    // The maximum height of the pop-up window is 90%. After deducting the padding at the top and bottom, as well as the space required for the top and bottom navigation bars, approximately 166px is remaining. This leaves a usable height of about 166px on the canvas.
    let inner_h = ((win_h * 0.90) - 166.0).clamp(120.0, DIAGRAM_VIEWPORT_HEIGHT);
    (inner_w, inner_h)
}

/// Controls the zooming of the Mermaid/SVG large image pop-up window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagramZoomAction {
    ZoomOut,
    Reset,
    ZoomIn,
    Fit,
}

/// The set of host interaction callbacks injected when rendering the window-level overlay.
#[derive(Default)]
pub struct OverlayRenderCallbacks {
    pub on_unsaved_save: Option<ActionHandler>,
    pub on_unsaved_discard: Option<ActionHandler>,
    pub on_dismiss_modal: Option<ActionHandler>,
    pub on_dismiss_transient: Option<ActionHandler>,
    pub on_execute_command: Option<CommandHandler>,
    /// Non-closing command callback for hover-driven selection updates.
    ///
    /// Unlike `on_execute_command` (which closes the transient overlay before
    /// dispatch), this routes the command directly so anchored pickers can update
    /// `selected_index` in-place without tearing down focus/state or rebuilding.
    pub on_select_command: Option<CommandHandler>,
    pub on_external_conflict_reload: Option<ActionHandler>,
    pub on_external_conflict_overwrite: Option<ActionHandler>,
    pub on_external_conflict_save_as: Option<ActionHandler>,
    pub on_encoding_convert_utf8: Option<ActionHandler>,
    pub on_encoding_keep_original: Option<ActionHandler>,
    pub on_drop_replace_tab: Option<ActionHandler>,
    pub on_drop_open_new_tab: Option<ActionHandler>,
    pub on_table_insert_adjust: Option<TableAdjustHandler>,
    pub on_table_insert_confirm: Option<ActionHandler>,
    pub on_table_fragment_merge_confirm: Option<ActionHandler>,
    pub on_resource_title_confirm: Option<ActionHandler>,
    pub resource_title_input: Option<Entity<TextInput>>,
    pub diagram_zoom: f32,
    pub diagram_svg_path: Option<PathBuf>,
    pub diagram_intrinsic_size: Option<(f32, f32)>,
    pub window_viewport_size: Option<(f32, f32)>,
    pub on_diagram_zoom: Option<DiagramZoomHandler>,
    pub on_diagram_zoom_factor: Option<DiagramZoomFactorHandler>,
    pub on_diagram_save_svg: Option<ActionHandler>,
    pub on_export_cancel: Option<ActionHandler>,
    pub active_status_mode: Option<SharedString>,
    pub active_status_line_ending: Option<SharedString>,
    pub status_picker_selected: Option<usize>,
    pub status_picker_scroll_handle: ScrollHandle,
    /// Searchable in the top search input field of `StatusPicker` (if no document type/source language selector is named).
    pub status_picker_search_input: Option<Entity<TextInput>>,
    /// Current window logical height in pixels. Used to dynamically constrain the maximum height of scrollable `StatusPicker` elements, preventing low-window clipping.
    pub viewport_height: Option<f32>,
    pub(crate) on_conflict_chooser_action: Option<ConflictChooserActionHandler>,
    pub(crate) modal_focus: Option<ModalFocusState>,
}

/// Confirm to close the conflict dialog box/ drafts, and define an alias for the unified action callback type.
pub(crate) type ConflictChooserActionHandler =
    Box<dyn Fn(ConflictChooserAction, &mut Window, &mut App) + 'static>;

/// Render the currently active transient overlay or modal window at the bottom of the window.
///
/// `OverlayStack` ensures that modal and transient states do not conflict or overlap. Additionally,
/// this function is only called once across all panes, completely preventing repeated rendering of
/// pop-ups in multiple panes (BUG-08).
pub fn render_overlay_stack(
    stack: &OverlayStack,
    mut callbacks: OverlayRenderCallbacks,
    cx: &App,
) -> Option<AnyElement> {
    let theme = cx.global::<ThemeManager>().current_arc();
    let visual_prefs = VisualPreferencesManager::resolved_in(cx);
    let strings = current_i18n(cx);

    if let Some(modal) = stack.modal() {
        let modal_focus = stack.modal_focus_state().cloned();
        if let Some(focus) = modal_focus.as_ref() {
            focus.reset_layout();
        }
        callbacks.modal_focus = modal_focus.clone();
        let content = render_modal(modal, &mut callbacks, &theme, &strings);
        return Some(wrap_modal_focus(content, modal_focus));
    }
    if let Some(transient) = stack.transient() {
        return Some(render_transient(
            transient,
            &mut callbacks,
            &theme,
            visual_prefs,
            &strings,
        ));
    }
    None
}

/// The modal content is enclosed within a focusable window-level keyboard scope. Tab/Shift+Tab
/// actions are captured, and the focus is prevented from escaping to the underlying editor. The
/// visual surface is still fully provided by `Dialog`, with no additional mask layers added.
fn wrap_modal_focus(content: AnyElement, focus: Option<ModalFocusState>) -> AnyElement {
    let Some(focus) = focus else {
        return content;
    };
    let container = focus.container_handle();
    // When there are available buttons/input fields, the focus is held by the specific control.
    // This prevents the focus from being taken away by clicking on a blank panel in the dialog box.
    // Only when there are no available controls, such as when the export progress cannot be
    // canceled, will the keyboard focus be directly taken by the root container.
    let track_container = !focus.has_enabled_controls();
    let mut wrapper = div()
        .id("wb-modal-focus-root")
        .debug_selector(|| "wb-modal-focus-root".to_owned())
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "tab" {
                focus.cycle_focus(event.keystroke.modifiers.shift, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
        });
    if track_container {
        wrapper = wrapper.track_focus(&container);
    }
    wrapper.child(content).into_any_element()
}

fn render_transient(
    transient: &TransientOverlayState,
    callbacks: &mut OverlayRenderCallbacks,
    theme: &Theme,
    visual_prefs: gmark_config::ResolvedVisualPreferences,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let dismiss = callbacks.on_dismiss_transient.take().map(Rc::new);
    let on_command = callbacks.on_execute_command.take().map(Rc::new);
    let on_select_command = callbacks.on_select_command.take().map(Rc::new);
    let symbol_generation = match transient {
        TransientOverlayState::DefinitionPicker(picker) => Some(picker.generation),
        TransientOverlayState::DefinitionNotFound(overlay) => Some(overlay.generation),
        _ => None,
    };
    // Symbol overlays invalidate their retained generation on outside/close dismissal. Other
    // transient menus keep the original callback and behavior unchanged.
    let dismiss: Option<Rc<ActionHandler>> = if let Some(generation) = symbol_generation {
        on_command.clone().map(|handler| {
            let command = super::symbol_overlay_dismiss_command(generation);
            Rc::new(Box::new(move |window: &mut Window, cx: &mut App| {
                handler(command.clone(), window, cx);
            }) as ActionHandler)
        })
    } else {
        dismiss
    };

    let panel: AnyElement = match transient {
        TransientOverlayState::ContextMenu(menu) => {
            let mut popup = PopupMenu::new("wb-transient-context-menu")
                .debug_selector("wb-transient-context-menu");
            for (index, item) in menu.items.iter().enumerate() {
                let mut row = PopupMenuItem::new(("wb-ctx-item", index), item.label.clone())
                    .disabled(item.disabled)
                    .danger(item.danger);
                if let Some(shortcut) = &item.shortcut {
                    row = row.shortcut(shortcut.clone());
                }
                if let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone()) {
                    row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
                }
                popup = popup.child(row);
            }
            div()
                .absolute()
                .left(px(menu.anchor_x.max(0.0)))
                .top(px(menu.anchor_y.max(0.0)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(popup)
                .into_any_element()
        }
        TransientOverlayState::CommandPalette(palette) => {
            let mut container = Popover::new("wb-transient-command-palette")
                .debug_selector("wb-transient-command-palette")
                .surface(PopoverSurfaceKind::GlassStrong)
                .width(520.0)
                .child(
                    div()
                        .pb(px(6.0))
                        .text_size(px(theme.typography.dialog_body_size.clamp(12.0, 14.0)))
                        .text_color(wb.text_secondary)
                        .child(if palette.query.is_empty() {
                            SharedString::from(strings.command_palette_title.clone())
                        } else {
                            palette.query.clone()
                        }),
                );
            for (index, item) in palette.commands.iter().enumerate() {
                let mut row = PopupMenuItem::new(("wb-palette-item", index), item.label.clone())
                    .highlighted(index == palette.selected_index)
                    .disabled(item.disabled)
                    .danger(item.danger);
                if let Some(shortcut) = &item.shortcut {
                    row = row.shortcut(shortcut.clone());
                }
                if let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone()) {
                    row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
                }
                container = container.child(row);
            }
            div()
                .w_full()
                .pt(px(56.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(container),
                )
                .into_any_element()
        }
        TransientOverlayState::DefinitionPicker(picker) => {
            super::definition_picker::render_definition_picker(
                picker,
                &DefinitionPickerHandlers {
                    on_command: on_command.clone(),
                    on_select_command: on_select_command.clone(),
                    on_dismiss: dismiss.clone(),
                },
                theme,
                visual_prefs,
                strings,
                callbacks.window_viewport_size,
                &callbacks.status_picker_scroll_handle,
            )
        }
        TransientOverlayState::DefinitionNotFound(overlay) => {
            super::definition_picker::render_definition_not_found(
                overlay,
                theme,
                visual_prefs,
                strings,
                callbacks.window_viewport_size,
            )
        }
        TransientOverlayState::StatusPicker(picker) if picker.category.as_ref() == "view_mode" => {
            render_view_mode_picker_popover(
                picker,
                callbacks.active_status_mode.as_deref(),
                callbacks.status_picker_selected,
                on_command.clone(),
                theme,
                visual_prefs,
                strings,
            )
        }
        TransientOverlayState::StatusPicker(picker) => {
            super::status_picker_render::render_generic_status_picker(
                picker,
                callbacks.active_status_mode.as_deref(),
                callbacks.active_status_line_ending.as_deref(),
                callbacks.status_picker_selected,
                on_command.clone(),
                super::status_picker_render::StatusPickerRenderContext {
                    theme,
                    visual_prefs,
                    strings,
                    scroll_handle: &callbacks.status_picker_scroll_handle,
                    viewport_width: callbacks.window_viewport_size.map(|(width, _)| width),
                    viewport_height: callbacks
                        .viewport_height
                        .or_else(|| callbacks.window_viewport_size.map(|(_, height)| height)),
                    search_input: callbacks.status_picker_search_input.clone(),
                },
            )
        }
        TransientOverlayState::QuickOpen(quick_open) => div()
            .w_full()
            .pt(px(56.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Popover::new("wb-transient-quick-open")
                            .debug_selector("wb-transient-quick-open")
                            .surface(PopoverSurfaceKind::GlassStrong)
                            .width(480.0)
                            .child(
                                div()
                                    .text_size(px(theme
                                        .typography
                                        .dialog_body_size
                                        .clamp(12.0, 14.0)))
                                    .text_color(wb.text_primary)
                                    .child(if quick_open.query.is_empty() {
                                        SharedString::from(strings.quick_open_title.clone())
                                    } else {
                                        quick_open.query.clone()
                                    }),
                            ),
                    ),
            )
            .into_any_element(),
        other => {
            let selector = format!("wb-transient-{}", other.kind_name());
            div()
                .w_full()
                .pt(px(56.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Popover::new(SharedString::from(selector.clone()))
                                .debug_selector(selector)
                                .surface(PopoverSurfaceKind::GlassStrong)
                                .width(320.0)
                                .child(
                                    div()
                                        .text_size(px(theme
                                            .typography
                                            .dialog_body_size
                                            .clamp(12.0, 14.0)))
                                        .text_color(wb.text_primary)
                                        .child(other.kind_name()),
                                ),
                        ),
                )
                .into_any_element()
        }
    };

    div()
        .id("wb-transient-layer")
        .debug_selector(|| "wb-transient-layer".to_owned())
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .when_some(dismiss, |this, on_dismiss| {
            this.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                on_dismiss(window, cx);
            })
        })
        .child(panel)
        .into_any_element()
}

fn render_view_mode_picker_popover(
    picker: &super::StatusPickerOverlay,
    active_mode: Option<&str>,
    selected_idx: Option<usize>,
    on_command: Option<std::rc::Rc<CommandHandler>>,
    theme: &Theme,
    visual_prefs: gmark_config::ResolvedVisualPreferences,
    strings: &I18nStrings,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let d = &theme.dimensions;
    let material = status_picker_surface_style(theme, visual_prefs);
    let transparent = material.background.opacity(0.0);
    let show_shadow = !visual_prefs.high_contrast && material.shadow.a > 0.0;

    let rows = picker.options.iter().enumerate().map(|(index, item)| {
        let disabled = item.disabled;
        let is_active = !disabled
            && is_status_picker_entry_active(
                "view_mode",
                item.id.as_ref(),
                active_mode,
                None,
                strings,
            );
        let is_highlighted = !disabled && selected_idx.map_or(is_active, |sel| sel == index);
        let icon_path = mode_picker_icon_for_item_id(item.id.as_ref());
        let icon_color = if disabled { wb.text_tertiary } else { wb.icon };
        let label_color = if disabled {
            wb.text_tertiary
        } else {
            wb.text_primary
        };
        let disabled_tooltip = disabled
            .then(|| picker.tooltip_for(index).cloned())
            .flatten();
        let row_selector = format!("wb-status-picker-item-{index}");
        let mut row = div()
            .id(("wb-status-picker-item", index))
            .debug_selector(move || row_selector.clone())
            .h(px(30.0))
            .w_full()
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .rounded(px(6.0))
            .bg(if is_highlighted {
                wb.control_hover
            } else {
                transparent
            })
            .when(!disabled, |this| {
                this.cursor_pointer().hover(move |s| s.bg(wb.control_hover))
            })
            .when_some(disabled_tooltip, |this, tip| {
                this.tooltip(move |_window, cx| ui_tooltip(tip.clone(), cx))
            })
            .child(svg().path(icon_path).size(px(15.0)).text_color(icon_color))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(d.status_bar_text_size))
                    .text_color(label_color)
                    .child(item.label.clone()),
            )
            .when(is_active, |this| {
                this.child(
                    svg()
                        .path(CHECK_ICON)
                        .size(px(14.0))
                        .text_color(wb.accent)
                        .debug_selector(move || format!("wb-status-picker-check-{index}")),
                )
            });

        if !disabled
            && let (Some(command), Some(handler)) = (item.command.clone(), on_command.clone())
        {
            row = row.on_click(move |_, window, cx| handler(command.clone(), window, cx));
        }
        row.into_any_element()
    });

    let popover = div()
        .id("wb-transient-status-picker")
        .debug_selector(|| "wb-transient-status-picker".to_owned())
        .min_w(px(136.0))
        .occlude()
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .bg(material.background)
        .border(px(d.dialog_border_width))
        .border_color(material.border)
        .overflow_hidden()
        .rounded(px(d.menu_panel_radius))
        .when(show_shadow, |this| this.shadow_lg())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .children(rows);

    div()
        .size_full()
        .pb(px(d.status_bar_height + 4.0))
        .pr(px(d.status_bar_padding_x + 32.0))
        .flex()
        .items_end()
        .justify_end()
        .child(popover)
        .into_any_element()
}
