// @author kongweiguang

use super::*;

impl Element for BlockTextElement {
    type RequestLayoutState = BlockTextRequestLayoutState;
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    /// Shapes the owning block's virtual IME text so paint and native range queries share offsets.
    /// 布局在绘制和输入命中间共享，避免长文档每帧复制整份逐行布局。
    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let theme = cx.global::<ThemeManager>().current_arc();
        let input = self.input.read(cx);
        let shared_text = input.display_text_with_ime();
        let is_placeholder = self.is_placeholder && shared_text.is_empty();
        let show_inline_code_backgrounds = !input.is_source_raw_mode();
        let show_source_line_numbers =
            input.show_source_line_numbers() || input.kind().is_code_block();
        let compact_source_host = input.compact_source_host();
        let source_layout_identity = input.source_layout_identity.clone();
        let large_resident_source = input.is_source_raw_mode()
            && input.show_source_line_numbers()
            && shared_source_paint_syntax(shared_text.len());
        let cache_source = !is_placeholder
            && input.is_source_raw_mode()
            && (input.show_source_line_numbers() || source_layout_identity.is_some())
            && (!input.has_ime_composition() || large_resident_source);
        let cached_source_layout_key = input.source_layout_cache_key.clone();
        let shared_text = if large_resident_source && input.has_ime_composition() {
            cached_source_layout_key
                .as_ref()
                .filter(|key| key.text.as_ref() == shared_text.as_ref())
                .map_or(shared_text, |key| key.text.clone())
        } else {
            shared_text
        };
        let cached_source_layout = cache_source.then(|| input.last_layout.clone()).flatten();
        let cached_source_layout_size = input.source_layout_cache_size;
        let previous_measurements = input.source_layout_measurements.clone();
        let source_layout_measurements = Rc::new(RefCell::new(previous_measurements.clone()));
        let measurements = Rc::clone(&source_layout_measurements);
        let multi_measure = input.show_source_line_numbers() && cache_source;
        let source_syntax_generation = input.source_syntax_generation;
        let source_line_count = cached_source_layout_key
            .as_ref()
            .filter(|key| std::ptr::eq(key.text.as_ref(), shared_text.as_ref()))
            .and_then(|_| cached_source_layout.as_ref().map(|lines| lines.len()))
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

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };

        let input_entity = self.input.clone();

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let source_font = style.font();
        let theme_identity = Arc::as_ptr(&theme) as usize;
        let scale_bits = f32::from(window.rem_size()).to_bits();
        let marked_range = input
            .ime_marked_range(&super::BlockImeCompositionOwner::BlockText)
            .or_else(|| input.marked_range.clone());
        let paint_only_syntax = large_resident_source;
        let source_line_number_gutter_width = if show_source_line_numbers {
            source_line_number_gutter_width(source_line_count, font_size)
        } else {
            px(0.0)
        };

        let shared_lines = Rc::new(RefCell::new(None));
        let shared_lines_clone = shared_lines.clone();
        let shared_source_layout_cache_key = Rc::new(RefCell::new(None));
        let shared_source_layout_cache_key_clone = shared_source_layout_cache_key.clone();
        let shared_source_layout_cache_size = Rc::new(RefCell::new(None));
        let shared_source_layout_cache_size_clone = shared_source_layout_cache_size.clone();
        let shared_source_layout_cache_hit = Rc::new(Cell::new(false));
        let shared_source_layout_cache_hit_clone = shared_source_layout_cache_hit.clone();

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
                let text_wrap_width = (!compact_source_host).then(|| {
                    wrap_width
                        .map(|width| (width - source_line_number_gutter_width).max(px(1.0)))
                        .unwrap_or(px(1.0))
                });

                let source_layout_cache_key = cache_source.then(|| SourceLayoutCacheKey {
                    identity: source_layout_identity.clone(),
                    text: display_text.clone(),
                    syntax_generation: if paint_only_syntax {
                        0
                    } else {
                        source_syntax_generation
                    },
                    marked_range: marked_range.clone(),
                    theme_identity,
                    text_color,
                    font: source_font.clone(),
                    font_size_bits: f32::from(font_size).to_bits(),
                    line_height_bits: f32::from(line_height).to_bits(),
                    scale_bits,
                    wrap_width_bits: text_wrap_width.map(|width| f32::from(width).to_bits()),
                    soft_wrap: text_wrap_width.is_some(),
                });

                let cached = source_layout_cache_key.as_ref().and_then(|key| {
                    if multi_measure {
                        let mut entries = measurements.borrow_mut();
                        entries.retain(|entry| entry.key.same_text_style(key));
                        let found = entries.iter().position(|entry| entry.key == *key)?;
                        let entry = entries.remove(found);
                        let result = (Arc::clone(&entry.lines), entry.size);
                        entries.push(entry);
                        Some(result)
                    } else if Some(key) == cached_source_layout_key.as_ref() {
                        Some((cached_source_layout.clone()?, cached_source_layout_size?))
                    } else {
                        None
                    }
                });
                if let Some((lines, total_size)) = cached {
                    *shared_lines_clone.borrow_mut() = Some(lines);
                    *shared_source_layout_cache_key_clone.borrow_mut() = source_layout_cache_key;
                    *shared_source_layout_cache_size_clone.borrow_mut() = Some(total_size);
                    shared_source_layout_cache_hit_clone.set(true);
                    return total_size;
                }

                let _trace = (display_text.len() >= 1024 * 1024)
                    .then(|| crate::perf_bridge::span("resident_source_layout_cache_miss"));
                let input = input_entity.read(cx);
                let runs = if paint_only_syntax && marked_range.is_none() {
                    vec![run.clone()]
                } else if !is_placeholder {
                    if !paint_only_syntax
                        && (input.kind().is_code_block() || input.code_highlight_result().is_some())
                    {
                        build_code_text_runs(
                            input,
                            &display_text,
                            &run,
                            px(theme.dimensions.underline_thickness),
                            &theme.colors,
                        )
                    } else {
                        build_text_runs(
                            input,
                            &display_text,
                            &run,
                            px(theme.dimensions.underline_thickness),
                            &theme.colors,
                            theme.markdown_style.typography.code_font_family.as_deref(),
                            show_inline_code_backgrounds,
                        )
                    }
                } else {
                    vec![run.clone()]
                };
                let previous = source_layout_cache_key.as_ref().and_then(|key| {
                    (paint_only_syntax && marked_range.is_none())
                        .then(|| {
                            previous_measurements.iter().find(|entry| {
                                entry.key.wrap_width_bits == key.wrap_width_bits
                                    && entry.key.same_style(key)
                            })
                        })
                        .flatten()
                });
                let shaped = if let Some(previous) = previous {
                    reshape_plain_source(
                        window.text_system(),
                        &previous.lines,
                        &display_text,
                        source_line_count,
                        &run,
                        font_size,
                        text_wrap_width,
                    )
                } else {
                    window
                        .text_system()
                        .shape_text(
                            display_text.clone(),
                            font_size,
                            &runs,
                            text_wrap_width,
                            None,
                        )
                        .map(|lines| lines.into_vec())
                };
                match shaped {
                    Ok(lines) => {
                        let total_size = measured_text_size(
                            &lines,
                            line_height,
                            source_line_number_gutter_width,
                        );
                        let lines = Arc::new(lines);
                        if multi_measure && let Some(key) = source_layout_cache_key.clone() {
                            let mut entries = measurements.borrow_mut();
                            if entries.len() >= 4 {
                                entries.remove(0);
                            }
                            entries.push(SourceLayoutMeasurement {
                                key,
                                size: total_size,
                                lines: Arc::clone(&lines),
                            });
                        }
                        *shared_lines_clone.borrow_mut() = Some(lines);
                        *shared_source_layout_cache_key_clone.borrow_mut() =
                            source_layout_cache_key;
                        *shared_source_layout_cache_size_clone.borrow_mut() = Some(total_size);
                        total_size
                    }
                    Err(_) => Size::default(),
                }
            },
        );

        (
            layout_id,
            BlockTextRequestLayoutState {
                lines: shared_lines,
                source_layout_cache_key: shared_source_layout_cache_key,
                source_layout_cache_size: shared_source_layout_cache_size,
                source_layout_measurements,
                source_layout_cache_hit: shared_source_layout_cache_hit,
            },
        )
    }

    /// Computes selection and caret geometry against the visible candidate text rather than source.
    /// 源码平移在排版完成后计算；所有选区、光标与平台候选框使用同一帧的实际文字坐标。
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
