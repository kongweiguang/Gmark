// @author kongweiguang

use std::path::PathBuf;

use super::inline_runs::{InlineRunRenderCtx, InlineTextSegmentOpts};
use super::*;
use crate::render::block::LinkFollowCursor;

const INLINE_IMAGE_TRANSPARENCY_BACKDROP_MIN_HEIGHT_PX: f32 = 28.0;

/// Only transparent images with a size of >28px within the table cells are used to create the grid
/// background. Icons, badges, and small-sized textures within the text flow are seamlessly
/// integrated into the background, avoiding the risk of the overly contrasting grid borders
/// overshadowing the main elements.
pub(super) fn should_paint_inline_transparency_backdrop(
    is_table_cell: bool,
    fitted_size: Option<(f32, f32)>,
    max_height_px: f32,
) -> bool {
    if !is_table_cell {
        return false;
    }
    let display_height = fitted_size.map_or(max_height_px, |(_, height)| height);
    display_height > INLINE_IMAGE_TRANSPARENCY_BACKDROP_MIN_HEIGHT_PX
}

/// Calculate the logical display size of inline images under the constraint of row height, taking into account proportional scaling and ensuring that the images do not overflow on narrow screens.
pub(super) fn inline_image_display_size(
    intrinsic_logical_size: Option<(u32, u32)>,
    max_height_px: f32,
    max_width_cap_px: f32,
) -> Option<(f32, f32)> {
    let (width, height) = intrinsic_logical_size?;
    if width == 0 || height == 0 {
        return None;
    }
    let width = width as f32;
    let height = height as f32;
    let scale = (max_height_px.max(1.0) / height)
        .min(max_width_cap_px.max(1.0) / width)
        .min(1.0);
    Some(((width * scale).max(1.0), (height * scale).max(1.0)))
}

/// For render placeholder inline images with loading/failure, retry placement of capsules to avoid
/// breaking the row height within the main text. The retry capsules use
/// `block_id + span_start + src` combination IDs to prevent conflicts when the same block/screen
/// references the same missing path multiple times.
fn render_compact_inline_image_placeholder(
    runtime: &ImageRuntime,
    height_px: f32,
    loading: bool,
    theme: &Theme,
    strings: &I18nStrings,
    retry: Option<(ElementId, WeakEntity<Block>, PathBuf)>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let ms = &theme.markdown_style;
    let label = if loading {
        if runtime.alt.trim().is_empty() {
            SharedString::from(strings.image_loading_without_alt.clone())
        } else {
            SharedString::from(
                strings
                    .image_loading_with_alt_template
                    .replace("{alt}", &runtime.alt),
            )
        }
    } else {
        fallback_image_label(&runtime.alt, strings)
    };
    let pill = div()
        .debug_selector(move || {
            if loading {
                "inline-image-loading".to_owned()
            } else {
                "inline-image-fallback".to_owned()
            }
        })
        .h(px(height_px.max(18.0)))
        .max_w(px(200.0))
        .px(px(6.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .overflow_hidden()
        .rounded(px(ms.blocks.image_radius.min(4.0)))
        .border(px(1.0))
        .border_color(wb.border_subtle)
        .bg(wb.elevated_surface)
        .text_size(px((ms.typography.code_size - 1.0).max(11.0)))
        .text_color(wb.text_secondary)
        .child(
            svg()
                .path(super::media_cards::MEDIA_IMAGE_ICON)
                .size(px(12.0))
                .flex_shrink_0()
                .text_color(wb.text_secondary),
        )
        .child(
            div()
                .min_w(px(0.0))
                .overflow_hidden()
                .truncate()
                .child(label),
        );

    if let Some((retry_id, block, path)) = retry {
        pill.id(retry_id)
            .cursor_pointer()
            .hover(|this| this.bg(wb.control_hover))
            .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                cx.stop_propagation();
            })
            .on_click(move |_event, _window, cx| {
                cx.stop_propagation();
                let path = path.clone();
                let _ = block.update(cx, |block, cx| {
                    block.request_inline_image_retry(path, cx);
                });
            })
            .into_any_element()
    } else {
        pill.into_any_element()
    }
}

impl Block {
    /// Unify the rendering of inline images and reference badge images in ordinary paragraphs, lists, headings, references, and table cells.
    pub(super) fn render_inline_image_segment(
        &self,
        image: &crate::markdown::inline::InlineImage,
        span_text: &str,
        span: &crate::markdown::inline::InlineSpan,
        find_highlight: MixedInlineFindHighlight,
        run_ctx: &InlineRunRenderCtx<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = run_ctx
            .selection
            .as_ref()
            .is_some_and(|sel| sel.start < span.range.end && sel.end > span.range.start);
        let Some(runtime) = self.inline_image_runtime_for_syntax(&image.syntax) else {
            // The placeholder is rendered as plain text instead of creating empty placeholders when no reference image is defined.
            return self.render_inline_text_segment(
                span_text,
                span,
                InlineTextSegmentOpts {
                    find_highlight,
                    selected,
                    probe_range: run_ctx.track_segments.then_some(span.range.clone()),
                },
                run_ctx.theme,
                run_ctx.style,
                cx,
            );
        };

        let strings = cx.global::<I18nManager>().strings_arc();
        let content = self.render_inline_image_content(
            &runtime,
            span.range.start,
            run_ctx.theme,
            &strings,
            run_ctx.style.font_size,
            cx,
        );

        let mut container = div()
            .debug_selector(|| "inline-image-run".to_owned())
            .relative()
            .mx(px(2.5))
            .max_w(Length::Definite(relative(1.0)))
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded(px(3.0))
            .overflow_hidden()
            .child(content);

        match find_highlight {
            MixedInlineFindHighlight::None => {}
            MixedInlineFindHighlight::Match => {
                container = container
                    .rounded(px(2.0))
                    .bg(run_ctx.theme.colors.find_match_bg);
            }
            MixedInlineFindHighlight::ActiveMatch => {
                let mut active_border = run_ctx.theme.colors.find_match_active_bg;
                active_border.a = (active_border.a * 1.9).clamp(0.65, 0.92);
                container = container
                    .rounded(px(2.5))
                    .border(px(1.0))
                    .border_color(active_border)
                    .bg(run_ctx.theme.colors.find_match_active_bg);
            }
        }
        if selected {
            container = container
                .rounded(px(2.0))
                .bg(run_ctx.theme.colors.workbench.selection);
        }
        if run_ctx.track_segments {
            container = container.child(super::selectable_elements::segment_bounds_probe_canvas(
                span.range.clone(),
                std::sync::Arc::clone(&self.mixed_inline_segment_bounds),
            ));
        }

        if let Some(link) = span.link.clone() {
            let hover_bg = run_ctx.theme.colors.workbench.control_hover.opacity(0.45);
            let linked = container
                .debug_selector(|| "inline-linked-image-run".to_owned())
                .rounded(px(4.0))
                .hover(move |this| this.opacity(0.86).bg(hover_bg))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(Self::on_rendered_link_mouse_down),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |block, event: &MouseUpEvent, _window, cx| {
                        if event.modifiers.secondary(cx) {
                            block.open_rendered_link(&link, cx);
                        }
                    }),
                );
            return LinkFollowCursor {
                child: linked.into_any_element(),
            }
            .into_any_element();
        }

        container.into_any_element()
    }

    /// Render individual inline image content: Adjust the row height according to the font size
    /// (table cells retain an upper limit of `image_cell_placeholder_height`). Local images/SVGs
    /// reuse the `AssetManager` decoding result and clip the transparent chessboard background.
    /// Remote images are loaded using GPUI with fallback options.
    pub(super) fn render_inline_image_content(
        &self,
        runtime: &ImageRuntime,
        span_start: usize,
        theme: &Theme,
        strings: &I18nStrings,
        font_size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let d = &theme.dimensions;
        let source = runtime.resolved_source.clone();
        let line_height_cap = (font_size * 1.45).max(20.0);
        let max_height_px = if self.is_table_cell() {
            d.image_cell_placeholder_height.max(line_height_cap)
        } else {
            line_height_cap
        };
        let max_width_cap_px = if self.is_table_cell() {
            (d.image_cell_placeholder_height * 2.0).max(180.0)
        } else {
            (line_height_cap * 10.0).max(220.0)
        };
        let placeholder_height_px = if self.is_table_cell() {
            d.image_cell_placeholder_height
                .min(44.0)
                .max(line_height_cap)
        } else {
            line_height_cap
        };
        let max_height = px(max_height_px);
        let placeholder_theme = theme.clone();
        let loading_theme = theme.clone();
        let placeholder_strings = strings.clone();
        let loading_strings = strings.clone();
        let runtime_for_fallback = runtime.clone();
        let runtime_for_loading = runtime.clone();
        let retry_block = cx.entity().downgrade();
        let retry_id = ElementId::Name(
            format!(
                "inline-image-retry-{}-{}-{}",
                self.record.id, span_start, runtime.src
            )
            .into(),
        );

        let managed_local_path = match &source {
            ImageResolvedSource::Local(path) => Some(path.clone()),
            ImageResolvedSource::Remote(_) => None,
        };
        let image = if let Some(local_path) = managed_local_path {
            if let Some(asset) = runtime.asset_state.last_good()
                && let Some(render_image) = asset.render_image()
            {
                let fitted = inline_image_display_size(
                    asset.intrinsic_logical_size(),
                    max_height_px,
                    max_width_cap_px,
                );
                let image_el = match fitted {
                    Some((width, height)) => img(render_image)
                        .w(px(width))
                        .h(px(height))
                        .max_w(Length::Definite(relative(1.0)))
                        .max_h(max_height)
                        .object_fit(ObjectFit::Contain),
                    None => img(render_image)
                        .max_w(Length::Definite(relative(1.0)))
                        .max_h(max_height)
                        .object_fit(ObjectFit::Contain),
                };
                if asset.has_transparency()
                    && should_paint_inline_transparency_backdrop(
                        self.is_table_cell(),
                        fitted,
                        max_height_px,
                    )
                {
                    let c = &theme.colors;
                    let mut frame = div()
                        .relative()
                        .rounded(px(3.0))
                        .overflow_hidden()
                        .max_w(Length::Definite(relative(1.0)))
                        .max_h(max_height);
                    if let Some((width, height)) = fitted {
                        frame = frame.w(px(width)).h(px(height));
                    }
                    frame
                        .child(gmark_ui::transparency_backdrop_canvas(
                            c.media_backdrop_light,
                            c.media_backdrop_dark,
                            c.media_backdrop_border,
                            asset.pixel_size(),
                        ))
                        .child(image_el)
                        .into_any_element()
                } else {
                    image_el.into_any_element()
                }
            } else if runtime.asset_state.error_message().is_some()
                && !runtime.asset_state.is_loading()
            {
                render_compact_inline_image_placeholder(
                    runtime,
                    placeholder_height_px,
                    false,
                    &placeholder_theme,
                    &placeholder_strings,
                    Some((retry_id.clone(), retry_block.clone(), local_path)),
                )
            } else {
                render_compact_inline_image_placeholder(
                    runtime,
                    placeholder_height_px,
                    true,
                    &loading_theme,
                    &loading_strings,
                    None,
                )
            }
        } else if let ImageResolvedSource::Remote(uri) = source {
            img(uri)
                .max_w(Length::Definite(relative(1.0)))
                .max_h(max_height)
                .object_fit(ObjectFit::Contain)
                .with_fallback(move || {
                    render_compact_inline_image_placeholder(
                        &runtime_for_fallback,
                        placeholder_height_px,
                        false,
                        &placeholder_theme,
                        &placeholder_strings,
                        None,
                    )
                })
                .with_loading(move || {
                    render_compact_inline_image_placeholder(
                        &runtime_for_loading,
                        placeholder_height_px,
                        true,
                        &loading_theme,
                        &loading_strings,
                        None,
                    )
                })
                .into_any_element()
        } else {
            // The local images will only be displayed as placeholders until they are bound to a scheduler. This prevents the first frame from being loaded using an unlimited path loader.
            render_compact_inline_image_placeholder(
                runtime,
                placeholder_height_px,
                true,
                &loading_theme,
                &loading_strings,
                None,
            )
        };

        div()
            .flex()
            .flex_shrink_0()
            .max_w(Length::Definite(relative(1.0)))
            .items_center()
            .justify_center()
            .rounded(px(3.0))
            .overflow_hidden()
            .child(image)
            .into_any_element()
    }

    /// The render block interacts with an outer shell; parameters overwrite the layout, read-only,
    /// interactive, and focus routing of various types of contracts. Explicit parameters are
    /// retained so that all block rendering paths can share the same outer shell without implicitly
    /// relying on context states.
    // Reason: Each parameter controls the layout and input routing separately; this exception applies when the shell uses a stable configuration type.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_shell(
        &self,
        block_id: ElementId,
        source_mode: bool,
        cursor_style: CursorStyle,
        padding_x: (f32, f32),
        dimensions: &ThemeDimensions,
        interactive: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (padding_left, padding_right) = padding_x;
        let base = div()
            .id(block_id)
            .w_full()
            .min_w(px(0.0))
            .flex_shrink_0()
            .min_h(px(dimensions.block_min_height))
            .py(px(dimensions.block_padding_y))
            .pl(px(padding_left))
            .pr(px(padding_right))
            .cursor(cursor_style);

        if !interactive {
            // The inactive slices of the giant code are only responsible for visual/selection rendering, preventing multiple slices from registering focus and keyboard actions at the same time.
            return base;
        }

        if self.is_read_only() {
            return base
                // The preview only prohibits changes to the main text. It should not also disallow the ability to select, copy, or focus on the text.
                .key_context(BLOCK_EDITOR_CONTEXT)
                .track_focus(&self.focus_handle)
                .on_action(cx.listener(Self::on_select_all))
                .on_action(cx.listener(Self::on_copy))
                .on_action(cx.listener(Self::on_copy_as_markdown))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(Self::on_read_only_mouse_down),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(Self::on_context_menu_mouse_down),
                )
                .on_mouse_up(MouseButton::Left, cx.listener(Self::on_read_only_mouse_up))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_read_only_mouse_up))
                .on_mouse_move(cx.listener(Self::on_mouse_move));
        }

        let base = base
            .key_context(BLOCK_EDITOR_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_newline))
            .on_action(cx.listener(Self::on_delete_back))
            .on_action(cx.listener(Self::on_delete))
            .on_action(cx.listener(Self::on_word_delete_back))
            .on_action(cx.listener(Self::on_word_delete_forward))
            .on_action(cx.listener(Self::on_focus_prev))
            .on_action(cx.listener(Self::on_focus_next))
            .on_action(cx.listener(Self::on_move_left))
            .on_action(cx.listener(Self::on_move_right))
            .on_action(cx.listener(Self::on_word_move_left))
            .on_action(cx.listener(Self::on_word_move_right))
            .on_action(cx.listener(Self::on_home))
            .on_action(cx.listener(Self::on_end))
            .on_action(cx.listener(Self::on_block_up))
            .on_action(cx.listener(Self::on_block_down))
            .on_action(cx.listener(Self::on_select_left))
            .on_action(cx.listener(Self::on_select_right))
            .on_action(cx.listener(Self::on_word_select_left))
            .on_action(cx.listener(Self::on_word_select_right))
            .on_action(cx.listener(Self::on_select_home))
            .on_action(cx.listener(Self::on_select_end))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_copy_as_markdown))
            .on_action(cx.listener(Self::on_cut))
            .on_action(cx.listener(Self::on_paste))
            .on_action(cx.listener(Self::on_paste_as_plain_text))
            .on_action(cx.listener(Self::on_exit_code_block))
            .on_key_down(cx.listener(Self::on_block_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(Self::on_context_menu_mouse_down),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move));

        let base = base.when(self.has_host_action_handler(), |base| {
            base.on_action(cx.listener(Self::on_host_save))
                .on_action(cx.listener(Self::on_host_undo))
                .on_action(cx.listener(Self::on_host_redo))
                .on_action(cx.listener(Self::on_host_find))
                .on_action(cx.listener(Self::on_host_find_next))
                .on_action(cx.listener(Self::on_host_find_previous))
                .on_action(cx.listener(Self::on_host_go_to_line))
                .on_action(cx.listener(Self::on_host_page_up))
                .on_action(cx.listener(Self::on_host_page_down))
                .on_action(cx.listener(Self::on_host_jump_to_top))
                .on_action(cx.listener(Self::on_host_jump_to_bottom))
                .on_action(cx.listener(Self::on_host_dismiss))
        });
        if source_mode {
            base
        } else {
            base.on_action(cx.listener(Self::on_indent_block))
                .on_action(cx.listener(Self::on_outdent_block))
                .on_action(cx.listener(Self::on_bold_selection))
                .on_action(cx.listener(Self::on_italic_selection))
                .on_action(cx.listener(Self::on_strikethrough_selection))
                .on_action(cx.listener(Self::on_underline_selection))
                .on_action(cx.listener(Self::on_highlight_selection))
                .on_action(cx.listener(Self::on_superscript_selection))
                .on_action(cx.listener(Self::on_subscript_selection))
                .on_action(cx.listener(Self::on_inline_math_selection))
                .on_action(cx.listener(Self::on_code_selection))
                .on_action(cx.listener(Self::on_link_selection))
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/blocks/render/inline_media.rs"]
mod tests;
