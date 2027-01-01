// @author kongweiguang

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gmark_ui::theme::workbench::SurfaceKind;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use uuid::Uuid;

use super::*;

/// Record the state of the code block line wrap switch. It supports cleaning by code block and reclaiming by surviving collections, to avoid long-term session leaks.
#[derive(Default)]
pub(crate) struct CodeBlockWrapStore {
    unwrapped_blocks: HashSet<Uuid>,
}

impl Global for CodeBlockWrapStore {}

impl CodeBlockWrapStore {
    pub(crate) fn is_wrapped(block_id: Uuid, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_none_or(|store| !store.unwrapped_blocks.contains(&block_id))
    }

    pub(crate) fn toggle(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        let store = cx.global_mut::<Self>();
        if !store.unwrapped_blocks.remove(&block_id) {
            store.unwrapped_blocks.insert(block_id);
        }
    }

    /// When the block entity is released, the line wrap overwrite status is removed, preventing the UUID from remaining permanently after the file is closed.
    pub(crate) fn remove_block(block_id: Uuid, cx: &mut App) {
        if cx.try_global::<Self>().is_some() {
            cx.global_mut::<Self>().unwrapped_blocks.remove(&block_id);
        }
    }
}

impl Block {
    /// Select the code language for rendering, turn on the line wrap function, and provide feedback on the copied code text.
    pub(super) fn render_code_block_content(
        &mut self,
        focused_base: Stateful<Div>,
        is_placeholder: bool,
        theme: &Theme,
        strings: &I18nStrings,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let ms = &theme.markdown_style;
        let typo = &ms.typography;
        let blocks = &ms.blocks;
        let visual_prefs = VisualPreferencesManager::resolved_in(cx);
        let menu_material = wb.material(SurfaceKind::Elevated, visual_prefs);
        let language_focus_handle = self.ensure_code_language_focus_handle(cx);
        let copy_focus_handle = self.ensure_code_copy_focus_handle(cx);
        let language_focused = !self.is_read_only() && language_focus_handle.is_focused(window);
        let block_id = self.record.id;
        let code_slice = match self.virtual_slice.as_ref() {
            Some(VirtualBlockSlice::Code {
                lines,
                line_count,
                edges,
            }) => Some((lines.clone(), *line_count, *edges)),
            _ => None,
        };
        let show_toolbar = code_slice.as_ref().is_none_or(|(_, _, edges)| edges.first);
        let (body_pad_top, body_pad_bottom) = code_slice
            .as_ref()
            .map(|(_, _, edges)| (edges.first, edges.last))
            .unwrap_or((true, true));
        let slice_suffix = self
            .virtual_slice
            .as_ref()
            .map(|slice| slice.element_id_suffix())
            .unwrap_or_default();
        let wrapped = CodeBlockWrapStore::is_wrapped(block_id, cx);
        let zh = crate::i18n::is_chinese(cx);
        let code_font_spec =
            crate::settings::MarkdownEditorSettings::effective_code_font_spec(theme, cx);
        let language_placeholder = SharedString::from(strings.code_language_placeholder.clone());
        let language_menu_tooltip: SharedString = strings.code_language_menu.clone().into();
        let copy_tooltip: SharedString = if self.code_state_mut().copy_feedback {
            strings.code_copied.clone()
        } else {
            strings.code_copy.clone()
        }
        .into();
        let language_items = crate::blocks::CODE_LANGUAGE_MENU_ITEMS
            .iter()
            .enumerate()
            .map(|(index, language)| {
                let selected = index == self.code_state_mut().language_menu_selected;
                div()
                    .id(SharedString::from(format!("code-language-{language}")))
                    .debug_selector(move || format!("code-language-{language}"))
                    .h(px(28.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(6.0))
                    .bg(if selected {
                        wb.control_hover
                    } else {
                        wb.control_surface
                    })
                    .hover(|this| this.bg(wb.control_hover))
                    .cursor_pointer()
                    .text_size(px((typo.code_size - 1.0).max(10.0)))
                    .text_color(wb.text_primary)
                    .child(*language)
                    .on_click(cx.listener(move |block, _event, _window, cx| {
                        block.select_code_language_menu_item(index, cx);
                    }))
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let language_menu = self.code_state_mut().language_menu_open.then(|| {
            deferred(
                div()
                    .id("code-language-menu")
                    .debug_selector(|| "code-language-menu".to_owned())
                    .absolute()
                    .left_0()
                    .top(px(26.0))
                    .w(px(d.code_language_input_width))
                    .max_h(px(240.0))
                    .overflow_y_scroll()
                    .p(px(4.0))
                    .occlude()
                    .bg(menu_material.background)
                    .border(px(d.dialog_border_width))
                    .border_color(menu_material.border)
                    .rounded(px(8.0))
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .children(language_items),
            )
            .with_priority(30)
        });
        let language_control = div()
            .id("code-language-control")
            .debug_selector(|| "code-language-control".to_owned())
            .relative()
            .h(px(24.0))
            .w(px(d.code_language_input_width.min(144.0)))
            .min_w(px(88.0))
            .flex_shrink_1()
            .pr(px(22.0))
            .pl(px(d.code_language_input_padding_x))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .border(px(1.0))
            // In the blur state, it appears as a frameless lightweight capsule. When the focus is set or the menu is opened, a clear border becomes visible.
            .border_color(
                if language_focused || self.code_state_mut().language_menu_open {
                    c.code_language_input_border.opacity(0.9)
                } else {
                    gpui::transparent_black()
                },
            )
            .bg(
                if language_focused || self.code_state_mut().language_menu_open {
                    c.code_language_input_bg
                } else {
                    wb.control_surface.opacity(0.45)
                },
            )
            .hover(|this| this.bg(wb.control_hover))
            .focus(|this| this.border_color(wb.focus_ring))
            .key_context(BLOCK_EDITOR_CONTEXT)
            .track_focus(&language_focus_handle)
            .on_action(cx.listener(Self::on_code_language_newline))
            .on_action(cx.listener(Self::on_code_language_dismiss))
            .on_action(cx.listener(Self::on_code_language_delete_back))
            .on_action(cx.listener(Self::on_code_language_delete))
            .on_action(cx.listener(Self::on_code_language_focus_content))
            .on_action(cx.listener(Self::on_code_language_focus_next))
            .on_action(cx.listener(Self::on_code_language_move_left))
            .on_action(cx.listener(Self::on_code_language_move_right))
            .on_action(cx.listener(Self::on_code_language_home))
            .on_action(cx.listener(Self::on_code_language_end))
            .on_action(cx.listener(Self::on_code_language_select_left))
            .on_action(cx.listener(Self::on_code_language_select_right))
            .on_action(cx.listener(Self::on_code_language_select_all))
            .on_action(cx.listener(Self::on_code_language_copy))
            .on_action(cx.listener(Self::on_code_language_cut))
            .on_action(cx.listener(Self::on_code_language_paste))
            .on_action(cx.listener(Self::on_code_language_indent))
            .on_action(cx.listener(Self::on_code_language_outdent))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::on_code_language_mouse_down),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(Self::on_code_language_mouse_up),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(Self::on_code_language_mouse_up_out),
            )
            .on_mouse_move(cx.listener(Self::on_code_language_mouse_move))
            .text_size(px((typo.code_size - 2.0).max(11.0)))
            .text_color(c.code_language_input_text)
            .cursor(CursorStyle::IBeam)
            .child(CodeLanguageInputElement::new(
                cx.entity(),
                language_placeholder,
            ))
            .child(
                div()
                    .id("code-language-menu-button")
                    .debug_selector(|| "code-language-menu-button".to_owned())
                    .absolute()
                    .right_0()
                    .top_0()
                    .w(px(22.0))
                    .h(px(22.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .hover(|this| this.bg(wb.control_hover))
                    .cursor_pointer()
                    .tooltip(move |_window, cx| {
                        gmark_ui::ui_tooltip(language_menu_tooltip.clone(), cx)
                    })
                    .text_color(wb.text_secondary)
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(|block, _event, window, cx| {
                        block.toggle_code_language_menu(window, cx);
                    }))
                    .child(
                        svg()
                            .path(CHEVRON_DOWN_ICON)
                            .size(px(12.0))
                            .text_color(wb.text_secondary),
                    ),
            )
            .children(language_menu);
        // GPUI SVGs do not inherit the parent `text_color`; keep the icon
        // color explicit so the copy/check glyph remains visible in every
        // built-in light and dark palette.
        let copy_color = if self.code_state_mut().copy_feedback {
            wb.success
        } else {
            wb.text_secondary
        };
        let copy_button = div()
            .id("code-block-copy")
            .debug_selector(|| "code-block-copy".to_owned())
            .tab_index(0)
            .track_focus(&copy_focus_handle)
            .h(px(24.0))
            .min_w(px(26.0))
            .px(px(if self.code_state_mut().copy_feedback {
                8.0
            } else {
                6.0
            }))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .rounded(px(6.0))
            .border(px(1.0))
            .border_color(if self.code_state_mut().copy_feedback {
                wb.success.opacity(0.45)
            } else {
                wb.control_surface.opacity(0.0)
            })
            .when(self.code_state_mut().copy_feedback, |button| {
                button.bg(wb.success.opacity(0.12))
            })
            .hover(|this| this.bg(wb.control_hover))
            .focus(|this| this.border_color(wb.focus_ring))
            .active(|this| this.opacity(0.86))
            .cursor_pointer()
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(copy_tooltip.clone(), cx))
            .text_size(px((typo.code_size - 2.0).max(11.0)))
            .text_color(copy_color)
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .on_click(cx.listener(|block, _event, window, cx| {
                let handle = block.ensure_code_copy_focus_handle(cx);
                handle.focus(window, cx);
                block.copy_code_block(cx);
            }))
            .on_key_down(cx.listener(|block, event: &KeyDownEvent, _window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    block.copy_code_block(cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                svg()
                    .path(if self.code_state_mut().copy_feedback {
                        CHECK_ICON
                    } else {
                        COPY_ICON
                    })
                    .size(px(14.0))
                    .text_color(copy_color),
            )
            .when(self.code_state_mut().copy_feedback, |button| {
                button.child(SharedString::from(strings.code_copied.clone()))
            });
        let wrap_tooltip: SharedString = if zh {
            if wrapped {
                "关闭自动换行"
            } else {
                "开启自动换行"
            }
        } else if wrapped {
            "Disable Word Wrap"
        } else {
            "Enable Word Wrap"
        }
        .into();
        let wrap_color = if wrapped {
            wb.accent
        } else {
            wb.text_secondary
        };
        let wrap_button = div()
            .id(SharedString::from(format!("code-block-wrap-{block_id}")))
            .debug_selector(|| "code-block-wrap-toggle".to_owned())
            .h(px(24.0))
            .px(px(6.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(3.0))
            .rounded(px(6.0))
            .when(wrapped, |this| this.bg(wb.accent_soft))
            .hover(|this| this.bg(wb.control_hover))
            .cursor_pointer()
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(wrap_tooltip.clone(), cx))
            .text_size(px((typo.code_size - 2.5).max(10.5)))
            .text_color(wrap_color)
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |_block, _event, _window, cx| {
                CodeBlockWrapStore::toggle(block_id, cx);
                cx.emit(BlockEvent::LayoutChanged);
                cx.notify();
            }))
            .child(if zh { "换行" } else { "Wrap" });

        // The top bar of the code block in the Feishu document-style layout is designed with a left-side language light capsule and a right-side line wrap function, along with a one-click copy button.
        let toolbar = div()
            .id("code-block-toolbar")
            .debug_selector(|| "code-block-toolbar".to_owned())
            .w_full()
            .h(px(34.0))
            .px(px(blocks.code_block_padding_x))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(d.code_language_input_gap.max(8.0)))
            .rounded_t(px(blocks.code_block_radius))
            .bg(wb.control_surface.opacity(0.35))
            .border_b(px(1.0))
            .border_color(wb.border_subtle.opacity(0.75))
            .child(language_control)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(wrap_button)
                    .child(copy_button),
            );
        // The interactive shell is responsible for the "+" reserved on the left side. The visible surface must start from the boundary of the main text content.
        let slice_geometry = Rc::new(RefCell::new(None));
        let slice_element = code_slice.map(|(lines, line_count, _)| {
            let byte_range = self.code_line_byte_range(lines.clone());
            let element = BlockTextElement::new(cx.entity(), is_placeholder).with_code_slice(
                byte_range,
                lines.start,
                line_count,
                Rc::clone(&slice_geometry),
            );
            (element, cx.entity().downgrade())
        });
        let mut code_body = div()
            .id(SharedString::from(format!(
                "code-block-body-{block_id}{slice_suffix}"
            )))
            .min_w(px(0.0))
            .w_full()
            .px(px(blocks.code_block_padding_x))
            .when(body_pad_top, |body| {
                body.pt(px(blocks.code_block_padding_y))
            })
            .when(body_pad_bottom, |body| {
                body.pb(px(blocks.code_block_padding_y))
            })
            .when_some(code_font_spec.family, |body, family| {
                body.font_family(family)
            })
            .when_some(code_font_spec.fallbacks, |body, fallbacks| {
                body.font_fallbacks(fallbacks)
            })
            .when(!wrapped, |body| {
                let scroll_handle = self.ensure_code_horizontal_scroll_handle();
                body.overflow_x_scroll()
                    .whitespace_nowrap()
                    .track_scroll(&scroll_handle)
            });
        if let Some((element, weak_block)) = slice_element {
            let move_geometry = Rc::clone(&slice_geometry);
            let move_block = weak_block.clone();
            let up_block = weak_block.clone();
            let out_block = weak_block.clone();
            let context_geometry = Rc::clone(&slice_geometry);
            let context_block = weak_block.clone();
            code_body = code_body
                .child(element)
                .on_mouse_down(MouseButton::Right, move |event, _window, cx| {
                    let Some(geometry) = context_geometry.borrow().clone() else {
                        return;
                    };
                    let Some(offset) = geometry.offset_for_position(event.position) else {
                        return;
                    };
                    cx.stop_propagation();
                    let position = event.position;
                    let _ = context_block.update(cx, |block, cx| {
                        let clean_offset = block.pointer_clean_offset(offset);
                        cx.emit(BlockEvent::RequestOpenEditorContextMenu {
                            position,
                            clean_offset,
                        });
                    });
                })
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    let Some(geometry) = slice_geometry.borrow().clone() else {
                        return;
                    };
                    let Some(offset) = geometry.offset_for_position(event.position) else {
                        return;
                    };
                    if weak_block
                        .update(cx, |block, cx| {
                            block.on_virtual_code_slice_mouse_down(event, offset, window, cx);
                        })
                        .is_ok()
                    {
                        cx.stop_propagation();
                    }
                })
                .on_mouse_move(move |event, _window, cx| {
                    let Some(geometry) = move_geometry.borrow().clone() else {
                        return;
                    };
                    let Some(offset) = geometry.offset_for_position(event.position) else {
                        return;
                    };
                    let _ = move_block.update(cx, |block, cx| {
                        block.on_virtual_code_slice_mouse_move(event, offset, cx);
                    });
                    cx.stop_propagation();
                })
                .on_mouse_up(MouseButton::Left, move |_event, _window, cx| {
                    let _ = up_block.update(cx, |block, cx| {
                        block.finish_virtual_code_slice_selection(cx)
                    });
                    cx.stop_propagation();
                })
                .on_mouse_up_out(MouseButton::Left, move |_event, _window, cx| {
                    let _ = out_block.update(cx, |block, cx| {
                        block.finish_virtual_code_slice_selection(cx)
                    });
                    cx.stop_propagation();
                });
        } else {
            code_body = code_body.child(BlockTextElement::new(cx.entity(), is_placeholder));
        }
        let code_surface = div()
            .debug_selector(|| "code-block-surface".to_owned())
            .w_full()
            .min_w(px(0.0))
            .bg(c.code_bg)
            .border_l(px(1.0))
            .border_r(px(1.0))
            .when(body_pad_top, |surface| surface.border_t(px(1.0)))
            .when(body_pad_bottom, |surface| surface.border_b(px(1.0)))
            .border_color(wb.border_subtle)
            .when(body_pad_top, |surface| {
                surface.rounded_t(px(blocks.code_block_radius))
            })
            .when(body_pad_bottom, |surface| {
                surface.rounded_b(px(blocks.code_block_radius))
            })
            .flex()
            .flex_col()
            .text_size(px(typo.code_size))
            .text_color(c.code_text)
            .line_height(relative(blocks.code_block_line_height))
            .children(show_toolbar.then_some(toolbar))
            .child(code_body);
        focused_base.child(code_surface).into_any_element()
    }
}
