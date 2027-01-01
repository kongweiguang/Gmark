// @author kongweiguang

//! Stable, block-local Mermaid workbench chrome and view-mode composition.

use super::super::MermaidViewMode;
use super::*;

const MERMAID_FRAME_RADIUS: f32 = 8.0;
const MERMAID_HEADER_HEIGHT: f32 = 36.0;
const MERMAID_CONTROL_HEIGHT: f32 = 24.0;
const MERMAID_TITLE_BREAKPOINT: f32 = 420.0;
const MERMAID_SOURCE_ICON: &str = "icon/ui/code.svg";
const MERMAID_PREVIEW_ICON: &str = "icon/ui/preview.svg";
const MERMAID_SPLIT_ICON: &str = "icon/ui/split.svg";
const MERMAID_EXPORT_ICON: &str = "icon/ui/save.svg";

impl Block {
    pub(super) fn render_mermaid_workbench(
        &mut self,
        block_id: ElementId,
        padding: (f32, f32),
        is_placeholder: bool,
        env: BlockRenderEnv<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (depth_padding, content_inset) = padding;
        let theme = env.theme;
        let strings = env.strings;
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let t = &theme.typography;
        let viewport = window.viewport_size();
        let viewport_width = f32::from(viewport.width.max(px(1.0)));
        let viewport_height = f32::from(viewport.height.max(px(1.0)));
        let narrow = viewport_width < MERMAID_NARROW_BREAKPOINT;
        let preview_scroll_handle = self.ensure_mermaid_preview_scroll_handle();
        let read_only = self.is_read_only();
        let mode = if read_only {
            MermaidViewMode::Preview
        } else {
            self.mermaid_view_mode()
        };
        let source_line_count = self.display_text().split('\n').count().max(1);
        let heights = mermaid_workbench_body_height(
            mode,
            viewport_width,
            viewport_height,
            self.mermaid_state()
                .and_then(|state| state.last_successful_render.as_ref())
                .map(|rendered| rendered.display_height),
            source_line_count,
            (t.code_size * t.text_line_height).max(1.0),
        );
        let source_icon = MERMAID_SOURCE_ICON;
        let preview_icon = MERMAID_PREVIEW_ICON;
        let split_icon = MERMAID_SPLIT_ICON;
        let mode_button =
            |id: &'static str, icon: &'static str, target: MermaidViewMode, label: String| {
                let active = mode == target;
                let disabled = read_only && target != MermaidViewMode::Preview;
                let tooltip: SharedString = if disabled {
                    strings.mermaid_read_only.clone().into()
                } else {
                    label.into()
                };
                div()
                    .id(id)
                    .debug_selector(move || id.to_owned())
                    .size(px(MERMAID_CONTROL_HEIGHT))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .border(px(1.0))
                    .border_color(if active {
                        wb.accent.opacity(0.65)
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .bg(if active {
                        wb.accent_soft
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .text_color(if active {
                        wb.text_primary
                    } else {
                        wb.text_tertiary
                    })
                    .opacity(if disabled { 0.45 } else { 1.0 })
                    .tooltip(move |_window, cx| gmark_ui::ui_tooltip(tooltip.clone(), cx))
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation();
                    })
                    .when(!disabled, |button| {
                        button
                            .cursor_pointer()
                            .hover(|button| button.bg(wb.control_hover))
                            .active(|button| button.opacity(0.82))
                            .on_click(cx.listener(move |block, _event, window, cx| {
                                block.set_mermaid_view_mode(target, window, cx);
                            }))
                    })
                    .child(svg().path(icon).size(px(15.0)).text_color(if active {
                        wb.text_primary
                    } else {
                        wb.text_tertiary
                    }))
            };
        let ui = crate::i18n::markdown_strings(cx);
        let mode_switch = div()
            .id("mermaid-view-mode-switch")
            .debug_selector(|| "mermaid-view-mode-switch".to_owned())
            .h(px(MERMAID_CONTROL_HEIGHT + 2.0))
            .p(px(1.0))
            .flex()
            .items_center()
            .gap(px(1.0))
            .rounded(px(10.0))
            .bg(wb.control_surface)
            .border(px(1.0))
            .border_color(wb.border_subtle)
            .child(mode_button(
                "mermaid-view-source",
                source_icon,
                MermaidViewMode::Source,
                ui.mode_source,
            ))
            .child(mode_button(
                "mermaid-view-preview",
                preview_icon,
                MermaidViewMode::Preview,
                ui.mode_preview,
            ))
            .child(mode_button(
                "mermaid-view-split",
                split_icon,
                MermaidViewMode::Split,
                ui.mode_split,
            ));

        let export_enabled = self.can_export_mermaid_svg();
        let export_tooltip: SharedString = if export_enabled {
            strings.mermaid_export_svg.clone().into()
        } else {
            strings.mermaid_export_unavailable.clone().into()
        };
        let export_button = div()
            .id("mermaid-export-svg")
            .debug_selector(|| "mermaid-export-svg".to_owned())
            .size(px(MERMAID_CONTROL_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .opacity(if export_enabled { 1.0 } else { 0.45 })
            .text_color(wb.text_tertiary)
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(export_tooltip.clone(), cx))
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .when(export_enabled, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(wb.control_hover))
                    .active(|button| button.opacity(0.82))
                    .on_click(cx.listener(|block, _event, window, cx| {
                        block.request_mermaid_svg_export(window.window_handle(), cx);
                    }))
            })
            .child(
                svg()
                    .path(MERMAID_EXPORT_ICON)
                    .size(px(15.0))
                    .text_color(wb.text_tertiary),
            );

        let (overlay_render, overlay_key, copy_feedback) = self
            .mermaid_state()
            .map(|state| {
                (
                    state.last_successful_render.clone(),
                    state.preview_key,
                    state.copy_feedback,
                )
            })
            .unwrap_or((None, None, false));
        let expand_enabled = overlay_render.is_some() && overlay_key.is_some();
        let expand_tooltip: SharedString = strings.mermaid_expand.clone().into();
        let expand_button = div()
            .id("mermaid-open-overlay")
            .debug_selector(|| "mermaid-open-overlay".to_owned())
            .size(px(MERMAID_CONTROL_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .opacity(if expand_enabled { 1.0 } else { 0.45 })
            .text_color(wb.text_tertiary)
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(expand_tooltip.clone(), cx))
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .when(expand_enabled, |button| {
                match (overlay_render.clone(), overlay_key) {
                    (Some(rendered), Some(preview_key)) => button
                        .cursor_pointer()
                        .hover(|button| button.bg(wb.control_hover))
                        .active(|button| button.opacity(0.82))
                        .on_click(cx.listener(move |_block, _event, _window, cx| {
                            cx.emit(BlockEvent::RequestOpenMermaidOverlay {
                                preview_key,
                                rendered: rendered.clone(),
                            });
                        })),
                    _ => button,
                }
            })
            .child(
                svg()
                    .path(EXPAND_ICON)
                    .size(px(15.0))
                    .text_color(wb.text_tertiary),
            );

        let copy_tooltip: SharedString = if copy_feedback {
            strings.mermaid_copied.clone()
        } else {
            strings.mermaid_copy_source.clone()
        }
        .into();
        let copy_icon = if copy_feedback { CHECK_ICON } else { COPY_ICON };
        let copy_button = div()
            .id("mermaid-copy-source")
            .debug_selector(|| "mermaid-copy-source".to_owned())
            .size(px(MERMAID_CONTROL_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .cursor_pointer()
            .text_color(if copy_feedback {
                wb.success
            } else {
                wb.text_tertiary
            })
            .hover(|button| button.bg(wb.control_hover))
            .active(|button| button.opacity(0.82))
            .tooltip(move |_window, cx| gmark_ui::ui_tooltip(copy_tooltip.clone(), cx))
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .on_click(cx.listener(|block, _event, _window, cx| {
                block.copy_mermaid_source(cx);
            }))
            .child(
                svg()
                    .path(copy_icon)
                    .size(px(15.0))
                    .text_color(if copy_feedback {
                        wb.success
                    } else {
                        wb.text_tertiary
                    }),
            );

        let actions = div()
            .id("mermaid-toolbar-actions")
            .debug_selector(|| "mermaid-toolbar-actions".to_owned())
            .absolute()
            .right(px(8.0))
            .top(px(6.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(export_button)
            .child(expand_button)
            .child(copy_button);
        let diagram_label = parse_mermaid_fence_source(
            self.record
                .raw_fallback
                .as_deref()
                .unwrap_or_else(|| self.display_text()),
        )
        .and_then(|parsed| detect_mermaid_diagram_label(&parsed.body));
        let header_title = match diagram_label {
            Some(kind) if viewport_width >= 520.0 => format!("mermaid · {kind}"),
            _ => "mermaid".to_owned(),
        };
        let header = div()
            .id("mermaid-workbench-toolbar")
            .debug_selector(|| "mermaid-workbench-toolbar".to_owned())
            .relative()
            .w_full()
            .h(px(MERMAID_HEADER_HEIGHT))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(wb.navigation_surface)
            .border_b_1()
            .border_color(wb.border_subtle)
            .children((viewport_width >= MERMAID_TITLE_BREAKPOINT).then(|| {
                div()
                    .absolute()
                    .left(px(14.0))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .text_size(px((t.code_size).max(12.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(wb.text_secondary)
                    .child(header_title)
            }))
            // The read-only preview mode hides the non-clickable mode switch, preventing any visual noise caused by gray-colored buttons that are not functional.
            .when(!read_only, |bar| bar.child(mode_switch))
            .child(actions);

        let available_width = effective_image_width(self, viewport_width, d).max(1.0);
        let source_id = ElementId::Name(format!("mermaid-source-{}", self.record.id).into());
        let render_source = |height: f32, cx: &mut Context<Block>| {
            let code_font =
                crate::settings::MarkdownEditorSettings::effective_code_font_spec(theme, cx);
            div()
                .id(source_id.clone())
                .debug_selector(|| "mermaid-source-editor".to_owned())
                .w_full()
                .h(px(height))
                .min_h(px(height))
                .px(px(12.0))
                .overflow_y_scroll()
                .bg(c.code_bg)
                .cursor(CursorStyle::IBeam)
                .when_some(code_font.family, |el, family| el.font_family(family))
                .when_some(code_font.fallbacks, |el, fallbacks| {
                    el.font_fallbacks(fallbacks)
                })
                .text_size(px(t.code_size))
                .line_height(rems(t.text_line_height))
                .text_color(c.code_text)
                .child(BlockTextElement::new(cx.entity(), is_placeholder))
                .into_any_element()
        };

        let workbench_bounds = self.mermaid_state_mut().workbench_bounds.clone();
        let bounds_tracker = canvas(
            move |bounds, _, _| {
                if let Ok(mut current) = workbench_bounds.lock() {
                    *current = Some(bounds);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0();

        let preview_dblclick_render = self
            .mermaid_state()
            .and_then(|state| state.last_successful_render.clone());
        let preview_dblclick_key = self.mermaid_state().and_then(|state| state.preview_key);
        // The internal scrolling container is only mounted when the rendered chart actually exceeds
        // the size of the current preview box. This prevents ordinary small images from blocking
        // the mouse wheel, which could cause lag in scrolling of the outer document.
        let preview_needs_scroll = |pane_width: f32, pane_height: f32| {
            self.mermaid_state()
                .and_then(|state| state.last_successful_render.as_ref())
                .is_some_and(|r| {
                    r.display_height + MERMAID_PREVIEW_VERTICAL_INSET > pane_height + 1.0
                        || r.display_width + 32.0 > pane_width + 1.0
                })
        };
        let body = match mode {
            MermaidViewMode::Preview => {
                let needs_scroll = preview_needs_scroll(available_width, heights.preview_height);
                div()
                    .id("mermaid-preview-pane")
                    .debug_selector(|| "mermaid-preview-pane".to_owned())
                    .w_full()
                    .h(px(heights.preview_height))
                    .min_w(px(0.0))
                    .when(needs_scroll, |pane| {
                        pane.overflow_scroll().track_scroll(&preview_scroll_handle)
                    })
                    .when(!needs_scroll, |pane| pane.overflow_hidden())
                    .bg(wb.solid_surface)
                    .on_click(cx.listener(move |block, event: &ClickEvent, window, cx| {
                        if event.click_count() < 2 {
                            return;
                        }
                        if read_only {
                            if let (Some(rendered), Some(preview_key)) =
                                (preview_dblclick_render.clone(), preview_dblclick_key)
                            {
                                cx.emit(BlockEvent::RequestOpenMermaidOverlay {
                                    preview_key,
                                    rendered,
                                });
                            }
                        } else {
                            block.set_mermaid_view_mode(MermaidViewMode::Split, window, cx);
                        }
                    }))
                    .child(self.render_mermaid_content(
                        theme,
                        window,
                        available_width,
                        heights.preview_height,
                        cx,
                    ))
                    .into_any_element()
            }
            MermaidViewMode::Source => div()
                .id("mermaid-source-pane")
                .debug_selector(|| "mermaid-source-pane".to_owned())
                .w_full()
                .h(px(heights.source_height))
                .min_w(px(0.0))
                .overflow_hidden()
                .bg(wb.solid_surface)
                .child(render_source(heights.source_height, cx))
                .into_any_element(),
            MermaidViewMode::Split if narrow => {
                let source = render_source(heights.source_height, cx);
                let needs_scroll = preview_needs_scroll(available_width, heights.preview_height);
                let preview = self.render_mermaid_content(
                    theme,
                    window,
                    available_width,
                    heights.preview_height,
                    cx,
                );
                div()
                    .id("mermaid-split-pane")
                    .debug_selector(|| "mermaid-split-pane".to_owned())
                    .w_full()
                    .h(px(heights.body_height))
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .bg(wb.solid_surface)
                    .child(source)
                    .child(
                        div()
                            .w_full()
                            .h(px(1.0))
                            .flex_shrink_0()
                            .bg(wb.border_subtle),
                    )
                    .child(
                        div()
                            .id("mermaid-split-preview-narrow")
                            .debug_selector(|| "mermaid-split-preview-narrow".to_owned())
                            .w_full()
                            .h(px(heights.preview_height))
                            .min_w(px(0.0))
                            .when(needs_scroll, |pane| {
                                pane.overflow_scroll().track_scroll(&preview_scroll_handle)
                            })
                            .when(!needs_scroll, |pane| pane.overflow_hidden())
                            .on_click(cx.listener(|block, event: &ClickEvent, window, cx| {
                                if event.click_count() >= 2 {
                                    block.set_mermaid_view_mode(
                                        MermaidViewMode::Preview,
                                        window,
                                        cx,
                                    );
                                }
                            }))
                            .child(preview),
                    )
                    .into_any_element()
            }
            MermaidViewMode::Split => {
                let source = render_source(heights.body_height, cx);
                let split_preview_width = ((available_width - 1.0) / 2.0).max(1.0);
                let needs_scroll = preview_needs_scroll(split_preview_width, heights.body_height);
                let preview = self.render_mermaid_content(
                    theme,
                    window,
                    split_preview_width,
                    heights.body_height,
                    cx,
                );
                div()
                    .id("mermaid-split-pane")
                    .debug_selector(|| "mermaid-split-pane".to_owned())
                    .w_full()
                    .h(px(heights.body_height))
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .flex()
                    .bg(wb.solid_surface)
                    .child(
                        div()
                            .id("mermaid-split-source-wide")
                            .w(Length::Definite(relative(0.5)))
                            .h_full()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .child(source),
                    )
                    .child(
                        div()
                            .h_full()
                            .w(px(1.0))
                            .flex_shrink_0()
                            .bg(wb.border_subtle),
                    )
                    .child(
                        div()
                            .id("mermaid-split-preview-content-wide")
                            .debug_selector(|| "mermaid-split-preview-wide".to_owned())
                            .w(Length::Definite(relative(0.5)))
                            .h_full()
                            .min_w(px(0.0))
                            .when(needs_scroll, |pane| {
                                pane.overflow_scroll().track_scroll(&preview_scroll_handle)
                            })
                            .when(!needs_scroll, |pane| pane.overflow_hidden())
                            .on_click(cx.listener(|block, event: &ClickEvent, window, cx| {
                                if event.click_count() >= 2 {
                                    block.set_mermaid_view_mode(
                                        MermaidViewMode::Preview,
                                        window,
                                        cx,
                                    );
                                }
                            }))
                            .child(preview),
                    )
                    .into_any_element()
            }
        };

        self.render_shell(block_id, true, CursorStyle::Arrow, (0.0, 0.0), d, true, cx)
            .debug_selector(|| "mermaid-workbench".to_owned())
            .relative()
            .min_h(px(0.0))
            .py(px(0.0))
            .pl(px(depth_padding))
            .pr(px(content_inset))
            .child(bounds_tracker)
            .child(
                div()
                    .id("mermaid-workbench-frame")
                    .debug_selector(|| "mermaid-workbench-frame".to_owned())
                    .w_full()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .rounded(px(MERMAID_FRAME_RADIUS))
                    .border(px(1.0))
                    .border_color(if self.focus_handle.is_focused(window) {
                        wb.focus_ring.opacity(0.72)
                    } else {
                        wb.border_subtle
                    })
                    .bg(wb.editor_surface)
                    .child(header)
                    .child(body),
            )
            .into_any_element()
    }
}
