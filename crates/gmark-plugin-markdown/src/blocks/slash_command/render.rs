// @author kongweiguang

//! 块左侧 gutter 操作按钮与 Slash 命令菜单浮层渲染。

use gpui::prelude::FluentBuilder;

use super::resolver::{
    block_gutter_container_inset, block_gutter_represents_semantic_block, slash_menu_surface_bounds,
};
use super::*;
use crate::blocks::state::BlockDragPayload;
use gmark_ui::theme::workbench::SurfaceKind;
use gmark_ui::visual_preferences::VisualPreferencesManager;

impl Block {
    pub fn render_block_gutter(
        &self,
        focused: bool,
        group: SharedString,
        theme: &Theme,
        strings: &I18nStrings,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.is_read_only()
            || self.is_table_cell()
            // Callout/脚注虽由多个内部 Block 承担编辑，但对用户是一个语义块；
            // 只有容器头部拥有操作入口，正文子块不得重复暴露。
            || !block_gutter_represents_semantic_block(
                &self.kind(),
                self.callout_anchor.is_some(),
                self.footnote_anchor.is_some(),
            )
        {
            return None;
        }
        let c = &theme.colors;
        let palette = &c.workbench;
        let d = &theme.dimensions;
        let ms_typo = &theme.markdown_style.typography;
        let ms_blocks = &theme.markdown_style.blocks;
        let ui = crate::i18n_writing::writing_strings(cx);
        // Callout 与脚注的实体会被编辑器级卡片再次缩进。块操作入口抵消这些外层
        // inset，始终锚定到文档内容列左边；嵌套脚注需要同时抵消两层容器。
        let container_inset = block_gutter_container_inset(
            self.callout_anchor.is_some(),
            self.footnote_anchor.is_some(),
            crate::blocks::render::rendered_content_inset(d),
            (ms_blocks.callout_padding_x + 2.0) + 1.0,
            d.footnote_padding_x + 1.0,
        );
        let add_label = SharedString::from(ui.gutter_add_block);
        let actions_label: SharedString = strings
            .slash_commands
            .get("group_block")
            .cloned()
            .unwrap_or_else(|| ui.gutter_block_actions.to_owned())
            .into();
        let (first_line_text_size, first_line_height_ratio) = match self.kind() {
            BlockKind::Heading { level: 1 } => (ms_typo.h1.size, ms_typo.heading_line_height),
            BlockKind::Heading { level: 2 } => (ms_typo.h2.size, ms_typo.heading_line_height),
            BlockKind::Heading { level: 3 } => (ms_typo.h3.size, ms_typo.heading_line_height),
            BlockKind::Heading { level: 4 } => (ms_typo.h4.size, ms_typo.heading_line_height),
            BlockKind::Heading { level: 5 } => (ms_typo.h5.size, ms_typo.heading_line_height),
            BlockKind::Heading { level: 6 } => (ms_typo.h6.size, ms_typo.heading_line_height),
            _ => (ms_typo.text_size, ms_typo.text_line_height),
        };
        let block_padding_y = if self.callout_anchor.is_some() || self.footnote_anchor.is_some() {
            1.0
        } else {
            d.block_padding_y
        };
        // 手柄中心对齐当前块的首个视觉行；长标题换行时仍固定在第一行，不随块高漂移。
        let gutter_top = block_padding_y
            + (first_line_text_size * first_line_height_ratio - BLOCK_GUTTER_HEIGHT) / 2.0;
        let drag_payload = BlockDragPayload {
            source: cx.entity().entity_id(),
        };
        let add_button = div()
            .id(ElementId::Name(
                format!("block-context-add-{}", self.record.id).into(),
            ))
            .debug_selector(|| "block-context-add".to_owned())
            .w(px(BLOCK_GUTTER_BUTTON_WIDTH))
            .h(px(BLOCK_GUTTER_BUTTON_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .text_color(palette.text_tertiary)
            .hover(|button| button.bg(palette.control_hover))
            .active(|button| button.opacity(0.82))
            .cursor_pointer()
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(add_label.clone(), cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_block, _event, _window, cx| {
                    cx.emit(BlockEvent::RequestInsertBlockBelowWithSlashMenu);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                svg()
                    .path(BLOCK_ADD_ICON)
                    .size(px(12.0))
                    .text_color(palette.text_secondary),
            );
        let actions_button = div()
            .id(ElementId::Name(
                format!("block-context-actions-{}", self.record.id).into(),
            ))
            .w(px(BLOCK_GUTTER_BUTTON_WIDTH))
            .h(px(BLOCK_GUTTER_BUTTON_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .text_color(palette.text_tertiary)
            .hover(|button| button.bg(palette.control_hover))
            .active(|button| button.opacity(0.82))
            .cursor_pointer()
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(actions_label.clone(), cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|block, _event, window, cx| {
                    block.focus_handle.focus(window, cx);
                    block.open_block_action_menu(cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_drag(drag_payload, |_payload, _position, _window, cx| {
                cx.new(|_| BlockDragPreview)
            })
            .child(block_grip_icon(palette.text_secondary))
            .debug_selector(move || {
                if focused {
                    "focused-block-context-actions".to_owned()
                } else {
                    "block-context-actions".to_owned()
                }
            });
        Some(
            div()
                .id(ElementId::Name(
                    format!("block-context-gutter-{}", self.record.id).into(),
                ))
                .debug_selector(|| "block-context-gutter".to_owned())
                .absolute()
                .left(px(-container_inset - BLOCK_GUTTER_ACTION_OUTSET))
                .top(px(gutter_top))
                .h(px(BLOCK_GUTTER_HEIGHT))
                .flex()
                .items_center()
                .gap(px(2.0))
                // 飞书风格 `+` 与 `⋮⋮` 严格落在内容列左侧外 gutter，不参与正文宽度或锚点计算。
                .opacity(if focused { 0.85 } else { 0.0 })
                .group_hover(group, |gutter| gutter.opacity(1.0))
                .child(add_button)
                .child(actions_button)
                .into_any_element(),
        )
    }

    pub fn render_slash_menu(
        &self,
        theme: &Theme,
        strings: &I18nStrings,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.slash_menu.as_ref()?;
        let visual_bounds = self
            .mermaid_workbench_bounds
            .lock()
            .ok()
            .and_then(|bounds| *bounds);
        let (text_bounds, visual_block_anchor) =
            slash_menu_surface_bounds(&self.kind(), self.last_bounds, visual_bounds)?;
        let anchor = if visual_block_anchor {
            Bounds::new(text_bounds.origin, size(px(1.0), px(44.0)))
        } else {
            self.active_range_or_cursor_bounds().unwrap_or(text_bounds)
        };
        let placement =
            slash_menu_placement(anchor, viewport, slash_menu_estimated_height(state, theme));
        let origin_left = f32::from(text_bounds.left())
            - if visual_block_anchor {
                0.0
            } else {
                theme.dimensions.block_padding_x
            };
        let origin_top = f32::from(text_bounds.top())
            - if visual_block_anchor {
                0.0
            } else {
                theme.dimensions.block_padding_y
            };
        let context = self.editing_command_context();
        let c = &theme.colors;
        let visual_preferences = cx
            .try_global::<VisualPreferencesManager>()
            .map(VisualPreferencesManager::current)
            .unwrap_or_default();
        let palette = &c.workbench;
        let material = palette.material(SurfaceKind::Elevated, visual_preferences);
        let ui = crate::i18n_writing::writing_strings(cx);
        let d = &theme.dimensions;
        let t = &theme.typography;
        let panel = div()
            .id("slash-command-menu")
            .debug_selector(|| "slash-command-menu".to_owned())
            .absolute()
            .left(px(placement.left - origin_left))
            .top(px(placement.top - origin_top))
            .w(px(placement.width))
            .max_h(px(placement.max_height.max(1.0)))
            .overflow_y_scroll()
            .track_scroll(&self.slash_menu_scroll_handle)
            .scrollbar_width(px(0.0))
            .p(px(d.menu_panel_padding))
            .flex()
            .flex_col()
            .gap(px(d.menu_panel_gap))
            .occlude()
            .bg(material.background)
            .border(px(d.dialog_border_width))
            .border_color(material.border)
            .rounded(px(d.menu_panel_radius.min(8.0)))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            });

        if state.filtered.is_empty() {
            return Some(
                deferred(
                    panel.child(
                        div()
                            .h(px(d.menu_item_height))
                            .px(px(d.menu_item_padding_x))
                            .flex()
                            .items_center()
                            .text_size(px(d.menu_text_size))
                            .text_color(palette.text_secondary)
                            .child(
                                strings
                                    .slash_commands
                                    .get("no_results")
                                    .cloned()
                                    .unwrap_or_else(|| "No matching block type".to_owned()),
                            ),
                    ),
                )
                .with_priority(10)
                .into_any_element(),
            );
        }

        let mut previous_group = None;
        let mut items = Vec::new();
        for (index, command) in state.filtered.iter().enumerate() {
            let command = *command;
            let descriptor = command.descriptor();
            let available = command.is_available(context);
            if index == 0 && state.recent_count > 0 {
                items.push(
                    div()
                        .h(px(22.0))
                        .px(px(d.menu_item_padding_x))
                        .flex()
                        .items_center()
                        .text_size(px((d.menu_text_size - 2.0).max(10.0)))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_tertiary)
                        .child(
                            strings
                                .slash_commands
                                .get("group_recent")
                                .cloned()
                                .unwrap_or_else(|| "Recent".to_owned()),
                        )
                        .into_any_element(),
                );
            }
            if index >= state.recent_count {
                let Some(group) = SlashMenuGroup::for_command(command) else {
                    continue;
                };
                if previous_group != Some(group) {
                    previous_group = Some(group);
                    items.push(
                        div()
                            .h(px(22.0))
                            .px(px(d.menu_item_padding_x))
                            .flex()
                            .items_center()
                            .text_size(px((d.menu_text_size - 2.0).max(10.0)))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_tertiary)
                            .child(group.label(ui))
                            .into_any_element(),
                    );
                }
            }
            let selected = available && index == state.selected;
            let trigger_range = state.trigger_range.clone();
            let hint = slash_command_hint(command, ui);
            let syntax_hint = markdown_syntax_hint(command).or(descriptor.shortcut);
            let row = div()
                .id(SharedString::from(format!("slash-command-{command:?}")))
                .min_h(px(d.menu_item_height.max(38.0)))
                .px(px(d.menu_item_padding_x))
                .py(px(4.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .rounded(px(d.menu_item_radius))
                .opacity(if available { 1.0 } else { 0.45 })
                .bg(if selected {
                    palette.accent.opacity(0.12)
                } else {
                    material.background
                })
                .when(available, |row| {
                    row.hover(|this| this.bg(palette.control_hover))
                        .on_hover(cx.listener(move |block, hovered: &bool, _window, cx| {
                            if *hovered
                                && let Some(state) = block.slash_menu.as_mut()
                                && state.selected != index
                            {
                                state.selected = index;
                                cx.notify();
                            }
                        }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |block, _event, _window, cx| {
                            block.choose_slash_command(command, trigger_range.clone(), cx);
                        }))
                });
            items.push(
                row.child(
                    div()
                        .debug_selector(move || {
                            format!(
                                "slash-command-icon-{}",
                                command.descriptor().localization_key
                            )
                        })
                        .w(px(26.0))
                        .h(px(26.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .bg(if selected {
                            palette.accent.opacity(0.16)
                        } else {
                            palette.control_surface
                        })
                        .text_color(if selected {
                            palette.accent
                        } else {
                            palette.icon
                        })
                        .child(
                            svg()
                                .path(descriptor.icon_path)
                                .size(px(15.0))
                                .text_color(if selected {
                                    palette.accent
                                } else {
                                    palette.icon
                                }),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .overflow_hidden()
                                .truncate()
                                .text_size(px(d.menu_text_size))
                                .font_weight(t.dialog_body_weight.to_font_weight())
                                .text_color(palette.text_primary)
                                .child(
                                    strings
                                        .slash_commands
                                        .get(descriptor.localization_key)
                                        .cloned()
                                        .unwrap_or_else(|| descriptor.localization_key.to_owned()),
                                ),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .truncate()
                                .text_size(px((d.menu_text_size - 2.0).max(10.0)))
                                .text_color(palette.text_tertiary)
                                .child(hint),
                        ),
                )
                .when_some(syntax_hint, |row, syntax| {
                    row.child(
                        div()
                            .debug_selector(|| "slash-command-syntax-hint".to_owned())
                            .flex_shrink_0()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(palette.control_surface.opacity(0.75))
                            .text_size(px(10.0))
                            .text_color(palette.text_tertiary)
                            .child(syntax),
                    )
                })
                .into_any_element(),
            );
        }
        Some(
            deferred(panel.children(items))
                .with_priority(10)
                .into_any_element(),
        )
    }
}
