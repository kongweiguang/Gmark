// @author kongweiguang

//! The operation button on the left side of the block and the Slash command menu are part of the overlay render.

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
            // While the footnote/callout is edited by multiple internal blocks, it remains a
            // semantic block for users. Only the header of the container has an operation entry
            // point, and the main text sub-blocks should not be exposed repeatedly.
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
        let ui = crate::i18n::writing_strings(cx);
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
        let block_padding_y = if self.callout_anchor.is_some() || self.footnote_anchor.is_some() {
            1.0
        } else {
            d.block_padding_y
        };
        // Share the same line metrics with the heading (including top margin, inner margin, and row
        // height), ensuring that the `H2 :::` capsule, fold button, and the first line of the
        // heading are all at the same vertical center.
        let (first_line_margin_top, first_line_height_px) =
            match crate::blocks::render::heading::heading_first_line_metrics(self, theme) {
                Some(metrics) => (metrics.margin_top, metrics.line_height_px),
                None => (0.0, ms_typo.text_size * ms_typo.text_line_height),
            };
        let gutter_top = block_padding_y
            + first_line_margin_top
            + (first_line_height_px - BLOCK_GUTTER_CAPSULE_HEIGHT) / 2.0;
        // The unified block capsule is placed 2px to the left of the fold at the edge of the heading (content_left - 20px). It strictly adheres to the left gutter, without encroaching on the width of the main text.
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
        let visual_bounds = self.mermaid_state().and_then(|state| {
            state
                .workbench_bounds
                .lock()
                .ok()
                .and_then(|bounds| *bounds)
        });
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
        let ui = crate::i18n::writing_strings(cx);
        let d = &theme.dimensions;
        let panel = div()
            .id("slash-command-menu")
            .debug_selector(|| "slash-command-menu".to_owned())
            .absolute()
            .left(px(placement.left - origin_left))
            .top(px(placement.top - origin_top))
            .w(px(placement.width))
            .max_h(px(placement.max_height.max(1.0)))
            .overflow_y_scroll()
            .when_some(self.slash_menu_scroll_handle.as_ref(), |el, handle| {
                el.track_scroll(handle)
            })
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

        let zh = crate::i18n::is_chinese(cx);
        let mut previous_group = None;
        let mut items = Vec::new();
        for (index, entry) in state.filtered.iter().enumerate() {
            let available = entry.is_available(context);
            if index == 0 && state.recent_count > 0 {
                let recent_label = strings
                    .slash_commands
                    .get("group_recent")
                    .cloned()
                    .unwrap_or_else(|| "Recent".to_owned());
                items.push(super::render_row::render_slash_group_heading(
                    SharedString::from(recent_label),
                    theme,
                    palette,
                ));
            }
            if index >= state.recent_count {
                let Some(group) = SlashMenuGroup::for_entry(entry) else {
                    continue;
                };
                if previous_group != Some(group) {
                    previous_group = Some(group);
                    items.push(super::render_row::render_slash_group_heading(
                        SharedString::from(group.label(ui, zh)),
                        theme,
                        palette,
                    ));
                }
            }
            let selected = available && index == state.selected;
            let row_bg = if selected {
                palette.accent.opacity(0.12)
            } else {
                material.background
            };
            let trigger_range = state.trigger_range.clone();
            let row_style = super::render_row::SlashRowStyle {
                index,
                selected,
                available,
                trigger_range,
                row_bg,
                theme,
                palette,
            };
            let row_el = match entry {
                SlashMenuEntry::BuiltIn(command) => super::render_row::render_builtin_slash_row(
                    *command, row_style, strings, ui, cx,
                ),
                SlashMenuEntry::Snippet(snippet) => {
                    super::render_row::render_snippet_slash_row(snippet.clone(), row_style, cx)
                }
            };
            items.push(row_el);
        }
        Some(
            deferred(panel.children(items))
                .with_priority(10)
                .into_any_element(),
        )
    }
}
