// @author kongweiguang

//! 块左侧 gutter 操作按钮与 Slash 命令菜单浮层渲染。

use gpui::prelude::FluentBuilder;

use super::block_menu_state::{BlockActionMenuStore, BlockCapsuleBadge, block_capsule_badge};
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
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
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
            return Vec::new();
        }
        let c = &theme.colors;
        let palette = &c.workbench;
        let d = &theme.dimensions;
        let ms_typo = &theme.markdown_style.typography;
        let ms_blocks = &theme.markdown_style.blocks;
        let ui = crate::i18n_writing::writing_strings(cx);
        let rendered_inset = crate::blocks::render::rendered_content_inset(d);
        let container_inset = block_gutter_container_inset(
            self.callout_anchor.is_some(),
            self.footnote_anchor.is_some(),
            rendered_inset,
            (ms_blocks.callout_padding_x + 2.0) + 1.0,
            d.footnote_padding_x + 1.0,
        );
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
        let gutter_top = block_padding_y
            + (first_line_text_size * first_line_height_ratio - BLOCK_GUTTER_CAPSULE_HEIGHT) / 2.0;
        // 统一块胶囊紧贴标题折叠三角（content_left - 20px）左侧 2px 处，严格位于左侧 gutter，不侵占正文宽度。
        let capsule_left =
            -container_inset + rendered_inset - BLOCK_GUTTER_CAPSULE_OUTSET_FROM_CONTENT;
        let block_id = self.record.id;
        let menu_open = BlockActionMenuStore::is_menu_open(block_id, cx);
        let highlighted = BlockActionMenuStore::is_block_highlighted(block_id, cx);
        let drag_payload = BlockDragPayload {
            source: cx.entity().entity_id(),
        };
        let badge_color = if menu_open || highlighted {
            palette.accent
        } else {
            palette.text_secondary
        };
        let type_badge = match block_capsule_badge(&self.kind()) {
            BlockCapsuleBadge::Text(label) => div()
                .debug_selector(|| "block-context-add".to_owned())
                .min_w(px(16.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(badge_color)
                .child(label)
                .into_any_element(),
            BlockCapsuleBadge::Icon(path) => div()
                .debug_selector(|| "block-context-add".to_owned())
                .size(px(14.0))
                .flex()
                .items_center()
                .justify_center()
                .child(svg().path(path).size(px(12.0)).text_color(badge_color))
                .into_any_element(),
        };
        let capsule = div()
            .id(ElementId::Name(
                format!("block-context-actions-{block_id}").into(),
            ))
            .w(px(BLOCK_GUTTER_CAPSULE_WIDTH))
            .h(px(BLOCK_GUTTER_CAPSULE_HEIGHT))
            .px(px(4.0))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(2.0))
            .rounded(px(6.0))
            .border(px(1.0))
            .border_color(if menu_open {
                palette.accent.opacity(0.55)
            } else {
                palette.border_subtle.opacity(0.65)
            })
            .bg(if menu_open {
                palette.accent_soft
            } else {
                palette.elevated_surface.opacity(0.92)
            })
            .hover(|button| button.bg(palette.control_hover))
            .active(|button| button.opacity(0.84))
            .cursor_pointer()
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(actions_label.clone(), cx))
            .on_hover(cx.listener(move |_block, hovered: &bool, _window, cx| {
                if BlockActionMenuStore::set_capsule_hovered(block_id, *hovered, cx) {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |block, _event, window, cx| {
                    block.focus_handle.focus(window, cx);
                    crate::blocks::render::TableUiOverlayStore::close_all(cx);
                    crate::blocks::render::CalloutVariantPickerStore::close(cx);
                    BlockActionMenuStore::toggle_menu(block_id, cx);
                    cx.stop_propagation();
                    cx.refresh_windows();
                    cx.notify();
                }),
            )
            .on_drag(drag_payload, |_payload, _position, _window, cx| {
                cx.new(|_| BlockDragPreview)
            })
            .child(type_badge)
            .child(block_grip_icon(badge_color))
            .debug_selector(move || {
                if focused {
                    "focused-block-context-actions".to_owned()
                } else {
                    "block-context-actions".to_owned()
                }
            });

        let viewport_w = f32::from(viewport.width).max(320.0);
        let fallback_column_left = if d.content_width_unlimited {
            40.0
        } else {
            ((viewport_w - theme.markdown_style.layout.content_max_width.max(360.0)) / 2.0)
                .max(40.0)
        };
        let (block_root_left_win, block_root_top_win) = match self.last_bounds {
            Some(bounds) => {
                let text_inset_x = if self.callout_anchor.is_some() {
                    20.0 + ms_blocks.callout_header_gap.max(8.0)
                } else if self.footnote_anchor.is_some() {
                    0.0
                } else {
                    rendered_inset
                        + theme.markdown_style.layout.nested_block_indent * self.render_depth as f32
                        + d.quote_padding_left * self.visible_quote_depth as f32
                };
                (
                    f32::from(bounds.left()) - text_inset_x,
                    f32::from(bounds.top()) - block_padding_y,
                )
            }
            None => (fallback_column_left + container_inset, 100.0),
        };
        let placement = super::compute_block_action_menu_placement(
            block_root_left_win,
            block_root_top_win,
            capsule_left,
            gutter_top,
            f32::from(viewport.width),
            f32::from(viewport.height),
        );
        let action_menu = self.render_block_action_menu(placement, theme, strings, cx);

        let gutter = div()
            .id(ElementId::Name(
                format!("block-context-gutter-{block_id}").into(),
            ))
            .debug_selector(|| "block-context-gutter".to_owned())
            .absolute()
            .left(px(capsule_left))
            .top(px(gutter_top))
            .w(px(BLOCK_GUTTER_CAPSULE_WIDTH))
            .h(px(BLOCK_GUTTER_CAPSULE_HEIGHT))
            .flex()
            .items_center()
            .opacity(if menu_open || highlighted {
                1.0
            } else if focused {
                0.85
            } else {
                0.0
            })
            .group_hover(group, |gutter| gutter.opacity(1.0))
            .child(capsule)
            .into_any_element();
        let mut elements = Vec::with_capacity(2);
        elements.push(gutter);
        if let Some(menu) = action_menu {
            elements.push(menu);
        }
        elements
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
            let syntax_hint = markdown_syntax_hint(command).map(SharedString::from).or_else(|| descriptor.shortcut.map(super::format_slash_shortcut_hint));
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
