// @author kongweiguang

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::*;
use crate::render::layout_cache::LayoutView;

impl Element for BlockTextElement {
    type RequestLayoutState = BlockTextRequestLayoutState;
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    /// It shapes the virtual IME text of the owning block, so that painting and native range
    /// queries share offsets. The layout is shared between drawing and input operations, avoiding
    /// the need to copy the entire layout of long documents per frame.
    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let theme = cx.global::<ThemeManager>().current_arc();
        let input = self.input.read(cx);
        let full_text = input.display_text_with_ime();
        let line_slice = self.line_slice.clone();
        let (visible_slice_range, shared_text) =
            super::ime_visible_slice(input, &full_text, line_slice.as_ref());
        let is_placeholder = self.is_placeholder && shared_text.is_empty();
        let show_inline_code_backgrounds = !input.is_source_raw_mode();
        let show_source_line_numbers = input.kind().is_code_block();
        let source_line_count = line_slice
            .as_ref()
            .map(|slice| slice.total_lines)
            .unwrap_or_else(|| source_line_count(shared_text.as_ref()));
        let style = window.text_style();

        let (display_text, text_color): (SharedString, Hsla) = if is_placeholder {
            (
                self.placeholder_text
                    .clone()
                    .unwrap_or_else(|| theme.placeholders.empty_editing.clone().into()),
                self.placeholder_color
                    .unwrap_or(theme.colors.text_placeholder),
            )
        } else {
            (shared_text, style.color)
        };

        let base_font = style.font();
        let run = TextRun {
            len: display_text.len(),
            font: base_font.clone(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let input_entity = self.input.clone();

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let source_line_number_gutter_width = if show_source_line_numbers {
            source_line_number_gutter_width(source_line_count, font_size)
        } else {
            px(0.0)
        };

        let shared_lines = Rc::new(RefCell::new(None));
        let shared_lines_clone = shared_lines.clone();

        let mut layout_style = Style::default();
        layout_style.size.width = relative(1.).into();
        layout_style.min_size.width = px(0.0).into();
        layout_style.max_size.width = relative(1.).into();

        let layout_id = window.request_measured_layout(
            layout_style,
            move |known_dimensions, available_space, window, cx| {
                let wrap_width = known_dimensions.width.or(match available_space.width {
                    AvailableSpace::Definite(x) => Some(x),
                    AvailableSpace::MinContent => Some(px(1.0)),
                    AvailableSpace::MaxContent => Some(window.viewport_size().width.max(px(1.0))),
                });
                let text_wrap_width = Some(
                    wrap_width
                        .map(|width| (width - source_line_number_gutter_width).max(px(1.0)))
                        .unwrap_or(px(1.0)),
                );

                let (
                    runs,
                    block_id,
                    effective_view,
                    resource_version,
                    content_fingerprint,
                    ime_active,
                ) = {
                    let input = input_entity.read(cx);
                    let runs = if !is_placeholder {
                        if input.kind().is_code_block() || input.code_highlight_result().is_some() {
                            if let Some(visible_range) = &visible_slice_range {
                                build_code_text_runs_window(
                                    input,
                                    &display_text,
                                    visible_range.start,
                                    visible_range.end,
                                    &run,
                                    px(theme.dimensions.underline_thickness),
                                    &theme.colors,
                                )
                            } else {
                                build_code_text_runs(
                                    input,
                                    &display_text,
                                    &run,
                                    px(theme.dimensions.underline_thickness),
                                    &theme.colors,
                                )
                            }
                        } else {
                            let resolved_code_font =
                                crate::settings::MarkdownEditorSettings::effective_code_font_spec(
                                    &theme, cx,
                                );
                            build_text_runs(
                                input,
                                &display_text,
                                &run,
                                px(theme.dimensions.underline_thickness),
                                &theme.colors,
                                &resolved_code_font,
                                show_inline_code_backgrounds,
                            )
                        }
                    } else {
                        vec![run.clone()]
                    };
                    let effective_view =
                        if input.layout_view == LayoutView::Live && input.is_read_only() {
                            LayoutView::Preview
                        } else {
                            input.layout_view
                        };
                    (
                        runs,
                        input.layout_block_id(),
                        effective_view,
                        input.layout_resource_signature(),
                        input.layout_content_fingerprint(),
                        input.has_ime_composition(),
                    )
                };
                let view = effective_view;
                let mut content_version = super::text_layout_cache::content_version(
                    content_fingerprint,
                    ime_active || is_placeholder,
                    display_text.as_ref(),
                    &runs,
                );
                // The cached virtual slices share the same stable block UUID. By mixing the byte
                // ranges of the slices with the content versions, it is possible to avoid false
                // hits to each other's layout caches when different hard-range intervals have the
                // same length.
                if let Some(visible_range) = &visible_slice_range {
                    let mut hasher = DefaultHasher::new();
                    content_version.hash(&mut hasher);
                    visible_range.start.hash(&mut hasher);
                    visible_range.end.hash(&mut hasher);
                    content_version = hasher.finish();
                }
                let lines = super::text_layout_cache::shape_block_text_cached(
                    block_id,
                    content_version,
                    &display_text,
                    &runs,
                    &base_font,
                    view,
                    resource_version,
                    font_size,
                    line_height,
                    text_wrap_width,
                    window,
                    cx,
                );
                let total_size =
                    measured_text_size(&lines[..], line_height, source_line_number_gutter_width);
                *shared_lines_clone.borrow_mut() = Some(lines);
                total_size
            },
        );

        (
            layout_id,
            BlockTextRequestLayoutState {
                lines: shared_lines,
            },
        )
    }

    /// Calculates the geometry of the selection and caret relative to the visible candidate text,
    /// rather than the source text. The translation of the source is calculated after the layout is
    /// completed; all selections, carves, and platform candidate boxes use the actual text
    /// coordinates from the same frame.
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout_state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        super::text_prepaint::prepaint_block_text(
            self,
            id,
            inspector_id,
            bounds,
            layout_state,
            window,
            cx,
        )
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _layout_state: &mut Self::RequestLayoutState,
        prepaint_state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        super::text_paint::paint_block_text(self, prepaint_state, window, cx)
    }
}
