// @author kongweiguang

//! The selected text, the overlay toolbar, its buttons, block-type menus, overflow menus, and the input for the link URL are rendered in the overlay.

use gpui::prelude::FluentBuilder;

use super::*;
use crate::blocks::{Block, BlockEvent, EditingCommandId, TRANSFORM_COMMANDS};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::{Theme, workbench::SurfaceKind};
use gmark_ui::visual_preferences::VisualPreferencesManager;
impl Block {
    fn render_selection_toolbar_button(
        &self,
        command: ToolbarCommand,
        show_block_type_label: bool,
        block_type_width: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.colors;
        let visual_preferences = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let palette = &c.workbench;
        let material = palette.material(SurfaceKind::Elevated, visual_preferences);
        let strings = cx.global::<I18nManager>().strings();
        let tooltip_label: SharedString = if command == ToolbarCommand::BlockType {
            EditingCommandId::for_block_kind(&self.kind())
                .and_then(|command| {
                    strings
                        .slash_commands
                        .get(command.descriptor().localization_key)
                        .cloned()
                })
                .unwrap_or_else(|| command.label(strings))
                .into()
        } else {
            command.label(strings).into()
        };
        let active = self.selection_toolbar_command_active(command);
        let available = self.selection_toolbar_command_available(command);
        let keyboard_focused = self.selection_toolbar_keyboard_active
            && ToolbarCommand::PRIMARY
                .into_iter()
                .filter(|candidate| {
                    (*candidate != ToolbarCommand::BlockType || !self.is_table_cell())
                        && self.selection_toolbar_command_available(*candidate)
                })
                .nth(self.selection_toolbar_keyboard_index)
                == Some(command);
        let symbol: AnyElement = match command {
            ToolbarCommand::BlockType => {
                let descriptor = EditingCommandId::for_block_kind(&self.kind())
                    .unwrap_or(EditingCommandId::Paragraph)
                    .descriptor();
                div()
                    .flex()
                    .items_center()
                    .gap(px(if show_block_type_label { 6.0 } else { 2.0 }))
                    .child(
                        svg()
                            .path(descriptor.icon_path)
                            .size(px(15.0))
                            .text_color(palette.text_primary),
                    )
                    .when(show_block_type_label, |content| {
                        content.child(
                            div()
                                .min_w(px(0.0))
                                .max_w(px(62.0))
                                .overflow_hidden()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(palette.text_primary)
                                .child(tooltip_label.clone()),
                        )
                    })
                    .child(
                        svg()
                            .path("icon/ui/chevron-down.svg")
                            .size(px(11.0))
                            .text_color(palette.text_secondary),
                    )
                    .into_any_element()
            }
            ToolbarCommand::Code
            | ToolbarCommand::Link
            | ToolbarCommand::InlineMath
            | ToolbarCommand::Overflow => {
                let icon_path = match command {
                    ToolbarCommand::Code => CODE_ICON,
                    ToolbarCommand::Link => LINK_ICON,
                    ToolbarCommand::InlineMath => MATH_ICON,
                    ToolbarCommand::Overflow => MORE_ICON,
                    // Already guarded by the outer match arm; keep exhaustive without panicking.
                    _ => MORE_ICON,
                };
                svg()
                    .path(icon_path)
                    .size(px(15.0))
                    .text_color(if active {
                        palette.accent
                    } else {
                        palette.text_primary
                    })
                    .into_any_element()
            }
            _ => {
                let symbol = div()
                    .text_size(px(13.0))
                    .text_color(if active {
                        palette.accent
                    } else {
                        palette.text_primary
                    })
                    .child(command.symbol());
                match command {
                    ToolbarCommand::Bold => symbol.font_weight(FontWeight::BOLD),
                    ToolbarCommand::Italic => symbol.italic(),
                    ToolbarCommand::Strikethrough => symbol.line_through(),
                    ToolbarCommand::Underline => symbol.underline(),
                    ToolbarCommand::Superscript
                    | ToolbarCommand::Subscript
                    | ToolbarCommand::InlineMath
                    | ToolbarCommand::Highlight
                    | ToolbarCommand::ClearFormatting => symbol,
                    ToolbarCommand::BlockType => symbol,
                    _ => symbol,
                }
                .into_any_element()
            }
        };
        div()
            .id(SharedString::from(format!(
                "selection-toolbar-{}",
                command.id()
            )))
            .debug_selector(move || {
                if active {
                    format!("selection-toolbar-active-{}", command.id())
                } else {
                    format!("selection-toolbar-{}", command.id())
                }
            })
            .w(px(if command == ToolbarCommand::BlockType {
                if show_block_type_label {
                    block_type_width
                } else {
                    42.0
                }
            } else {
                28.0
            }))
            .h(px(28.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .border(px(1.0))
            .border_color(if keyboard_focused {
                palette.focus_ring
            } else if active {
                palette.accent.opacity(0.35)
            } else {
                material.background.opacity(0.0)
            })
            .bg(if active {
                palette.accent.opacity(0.16)
            } else {
                material.background
            })
            .hover(|this| {
                this.bg(if active {
                    palette.accent.opacity(0.22)
                } else {
                    palette.control_hover
                })
            })
            .active(|this| this.opacity(0.86))
            .opacity(if available { 1.0 } else { 0.45 })
            .when(available, |button| button.cursor_pointer())
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip_label.clone(), cx))
            .child(symbol)
            .when(available, |button| {
                button.on_click(cx.listener(move |block, _event, window, cx| {
                    block.invoke_selection_toolbar_command(command, window, cx);
                }))
            })
            .into_any_element()
    }

    /// Use the associated scrolling range to limit the overlay, and use the unified content of the block shell to inset the window coordinates, thereby avoiding out-of-bounds situations in narrow windows.
    pub fn render_selection_toolbar(
        &self,
        theme: &Theme,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.selection_toolbar_visible() {
            return None;
        }
        let text_bounds = self.last_bounds?;
        let owner_viewport = resolved_toolbar_viewport(self.selection_toolbar_viewport, viewport);
        let show_block_type = !self.is_table_cell() && self.editor_selection_range.is_none();
        let block_type_width =
            expanded_block_type_width(cx.global::<I18nManager>().current_language_id());
        let expanded_block_type_width = show_block_type.then_some(block_type_width);
        let SelectionToolbarGeometry::Positioned(position) = self
            .selection_toolbar_geometry(viewport, cx.global::<I18nManager>().current_language_id())
        else {
            return None;
        };
        let d = &theme.dimensions;
        let c = &theme.colors;
        let visual_preferences = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let palette = &c.workbench;
        let material = palette.material(SurfaceKind::Elevated, visual_preferences);
        let toolbar_width =
            selection_toolbar_width(text_bounds, owner_viewport, expanded_block_type_width);
        let show_block_type_label = show_block_type && toolbar_width > TOOLBAR_COMPACT_WIDTH;
        let (type_menu_above, type_menu_available_height) =
            attached_surface_placement(position, 312.0, owner_viewport);
        let (link_editor_above, link_editor_available_height) =
            attached_surface_placement(position, 42.0, owner_viewport);
        let (overflow_menu_above, overflow_menu_available_height) =
            attached_surface_placement(position, OVERFLOW_MENU_HEIGHT, owner_viewport);
        let overflow_menu_max_height =
            overflow_menu_available_height.clamp(1.0, OVERFLOW_MENU_HEIGHT);
        let link_editor_max_height = link_editor_available_height.clamp(1.0, 42.0);
        let origin_left =
            f32::from(text_bounds.left()) - crate::blocks::render::rendered_content_inset(d);
        let origin_top = f32::from(text_bounds.top()) - d.block_padding_y;
        let overflow = self.selection_toolbar_overflow_open.then(|| {
            let menu = div()
                .id("selection-toolbar-overflow-menu")
                .debug_selector(|| "selection-toolbar-overflow-menu".to_owned())
                .absolute()
                .right_0()
                .p(px(2.0))
                .max_h(px(overflow_menu_max_height))
                .overflow_y_scroll()
                .bg(material.background)
                .border(px(d.dialog_border_width))
                .border_color(material.border)
                .rounded(px(12.0))
                .shadow_md()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                    cx.stop_propagation();
                })
                .flex()
                .flex_col()
                .children(
                    [
                        ToolbarCommand::Underline,
                        ToolbarCommand::Superscript,
                        ToolbarCommand::Subscript,
                        ToolbarCommand::ClearFormatting,
                    ]
                    .into_iter()
                    .map(|command| {
                        self.render_selection_toolbar_button(command, false, 42.0, theme, cx)
                    }),
                );
            if overflow_menu_above {
                menu.bottom(px(TOOLBAR_HEIGHT + 4.0))
            } else {
                menu.top(px(TOOLBAR_HEIGHT + 4.0))
            }
        });
        let divider_color = palette.border_subtle;
        let mut buttons = Vec::with_capacity(ToolbarCommand::PRIMARY.len() + 2);
        for command in ToolbarCommand::PRIMARY {
            if command == ToolbarCommand::BlockType && !show_block_type {
                continue;
            }
            if (command == ToolbarCommand::Bold && show_block_type)
                || command == ToolbarCommand::Link
            {
                buttons.push(
                    div()
                        .w(px(1.0))
                        .h(px(16.0))
                        .mx(px(3.0))
                        .flex_shrink_0()
                        .bg(divider_color)
                        .into_any_element(),
                );
            }
            let button = self.render_selection_toolbar_button(
                command,
                show_block_type_label,
                block_type_width,
                theme,
                cx,
            );
            buttons.push(button);
        }
        let current_kind = self.kind();
        let type_menu = self.selection_toolbar_type_menu_open.then(|| {
            let type_menu_max_height = type_menu_available_height.clamp(1.0, 312.0);
            let items = TRANSFORM_COMMANDS
                .into_iter()
                .map(|command| {
                    let descriptor = command.descriptor();
                    let selected = EditingCommandId::for_block_kind(&current_kind) == Some(command);
                    let label = cx
                        .global::<I18nManager>()
                        .strings()
                        .slash_commands
                        .get(descriptor.localization_key)
                        .cloned()
                        .unwrap_or_else(|| descriptor.localization_key.to_owned());
                    div()
                        .id(SharedString::from(format!(
                            "selection-toolbar-block-type-{command:?}"
                        )))
                        .h(px(d.menu_item_height.max(30.0)))
                        .px(px(d.menu_item_padding_x))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .rounded(px(d.menu_item_radius))
                        .bg(if selected {
                            palette.control_hover
                        } else {
                            material.background
                        })
                        .hover(|item| item.bg(palette.control_hover))
                        .cursor_pointer()
                        .child(
                            svg()
                                .path(descriptor.icon_path)
                                .size(px(15.0))
                                .text_color(palette.icon),
                        )
                        .child(
                            div()
                                .min_w(px(0.0))
                                .text_size(px(d.menu_text_size))
                                .text_color(palette.text_primary)
                                .child(label),
                        )
                        .on_click(cx.listener(move |block, _event, _window, cx| {
                            block.selection_toolbar_type_menu_open = false;
                            cx.emit(BlockEvent::RequestEditingCommand { command });
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect::<Vec<_>>();
            let menu = div()
                .id("selection-toolbar-block-type-menu")
                .debug_selector(|| "selection-toolbar-block-type-menu".to_owned())
                .absolute()
                .left_0()
                .w(px(188.0))
                .max_h(px(type_menu_max_height))
                .overflow_y_scroll()
                .p(px(d.menu_panel_padding))
                .flex()
                .flex_col()
                .gap(px(d.menu_panel_gap))
                .bg(material.background)
                .border(px(d.dialog_border_width))
                .border_color(material.border)
                .rounded(px(d.menu_panel_radius.clamp(14.0, 18.0)))
                .shadow_lg()
                .children(items);
            if type_menu_above {
                menu.bottom(px(TOOLBAR_HEIGHT + 4.0))
            } else {
                menu.top(px(TOOLBAR_HEIGHT + 4.0))
            }
        });
        let link_editor = self.render_selection_link_editor(
            super::link_editor::LinkEditorRenderSpec {
                theme,
                position,
                toolbar_width,
                text_bounds,
                owner_viewport,
                opens_above: link_editor_above,
                max_height: link_editor_max_height,
            },
            cx,
        );
        let panel = div()
            .id("selection-toolbar")
            .debug_selector(|| "selection-toolbar".to_owned())
            .absolute()
            .left(px(position.left - origin_left))
            .top(px(position.top - origin_top))
            .w(px(toolbar_width))
            .h(px(TOOLBAR_HEIGHT))
            .px(px(6.0))
            .py(px(4.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .rounded(px(10.0))
            .occlude()
            .bg(material.background)
            .border(px(d.dialog_border_width))
            .border_color(material.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .on_mouse_up(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .children(buttons)
            // The menu is included in the panel's testing process; when it is positioned outside the 28px button clickable area, GPUI will not trigger any clicks.
            .children(overflow)
            .children(type_menu)
            .children(link_editor);
        Some(deferred(panel).with_priority(20).into_any_element())
    }
}
