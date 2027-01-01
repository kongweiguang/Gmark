// @author kongweiguang
use super::*;
use gmark_ui::text::should_run_cursor_blink;
/// The render method builds the full element tree for a block:
/// - Common wrapper: key_context, track_focus, action handlers, mouse events.
/// - Kind-specific styling: headings get size/weight/border, list items get
///   a flex row with marker + content, everything else renders as plain text.
/// - The [`BlockTextElement`] handles text layout, selection, and cursor.
impl Block {
    /// The inner layer of the render entry; virtual slices reuse the same entity and set of interactions through `render_virtual_slice`.
    pub(crate) fn render_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let math_structure_focused = !self.is_read_only() && self.is_math_structure_focused(window);
        let math_source_focused = !self.is_read_only() && self.is_math_source_focused(window);
        let focused = !self.is_read_only()
            && (self.text_input_focus_handle().is_focused(window)
                || math_structure_focused
                || math_source_focused);
        let raw_input_focused = self.text_input_focus_handle().is_focused(window)
            || math_structure_focused
            || math_source_focused;
        let code_slice_contains_cursor = match &self.virtual_slice {
            Some(VirtualBlockSlice::Code { lines, .. }) if self.kind().is_code_block() => {
                let cursor = self.cursor_offset();
                lines.contains(&self.code_line_for_byte_offset(cursor))
            }
            _ => true,
        };
        let shell_interactive = match &self.virtual_slice {
            Some(VirtualBlockSlice::Code { .. }) if self.kind().is_code_block() => {
                raw_input_focused && code_slice_contains_cursor
            }
            _ => true,
        };
        let slice_focused = focused && code_slice_contains_cursor;
        let code_language_focused = !self.is_read_only() && self.is_code_language_focused(window);
        let window_active = window.is_window_active();
        let selection_link_focused = self
            .selection_toolbar_link_focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window));
        let contextual_editing_focused = slice_focused || selection_link_focused;
        if self.sync_math_edit_focus(focused, window, cx) {
            // Cancellation emits Changed so the editor-level source projection
            // is brought back to the exact pre-edit formula bytes.
            cx.notify();
        }
        if !code_language_focused {
            self.code_state_mut().language_menu_open = false;
        }
        let input_active = window_active && (focused || code_language_focused);
        // Unified caret-blink eligibility: tick only when an editable, focused,
        // window-active surface shows a collapsed caret (or the code-language
        // inline input owns focus). Non-empty selections hide the caret and IME
        // compositions keep it solid, so neither needs 500ms wakeups.
        let blink_focused = focused || code_language_focused;
        let caret_collapsed =
            code_language_focused || self.active_visual_selection_range().is_none();
        let should_blink = should_run_cursor_blink(
            !self.is_read_only(),
            blink_focused,
            window_active,
            caret_collapsed,
            self.has_ime_composition(),
        );
        if should_blink && self.cursor_blink_task.is_none() {
            self.start_cursor_blink(cx);
        } else if !should_blink && self.cursor_blink_task.is_some() {
            self.cursor_blink_task = None;
        }
        if !input_active {
            self.reset_code_language_input_layout();
        }
        if contextual_editing_focused {
            self.refresh_slash_menu(cx);
            self.refresh_selection_toolbar();
        } else {
            self.slash_menu = None;
            self.slash_menu_dismissed_query = None;
            self.selection_toolbar_dismissed_range = None;
            self.selection_toolbar_overflow_open = false;
            self.selection_toolbar_type_menu_open = false;
            self.selection_toolbar_link_input = None;
            self.selection_toolbar_link_focus = None;
            self.selection_toolbar_link_range = None;
            self.selection_toolbar_link_had_target = false;
        }
        if self.sync_image_focus_state(focused) {
            cx.notify();
        }

        let showing_rendered_image = self.showing_rendered_image();
        // Inline math stays in the projected view while focused (its `$...$`
        // source shows as editable text), so links and other styling in the same
        // block keep their attributes instead of collapsing to raw Markdown, the
        // same way script spans already behave.
        let has_inline_math = self
            .math_state()
            .is_some_and(|m| m.edit_inline_range.is_some());
        self.sync_inline_projection_for_focus(
            contextual_editing_focused && !showing_rendered_image && !has_inline_math,
        );

        if self.virtual_slice.is_none() {
            self.virtual_slice_active = false;
            self.virtual_text_slice = None;
            self.virtual_visible_text_slices.clear();
            self.virtual_slice_bounds = None;
        }
        let block_id = ElementId::Name(
            format!(
                "block-{}{}",
                self.record.id,
                self.virtual_slice
                    .as_ref()
                    .map(|slice| slice.element_id_suffix())
                    .unwrap_or_default()
            )
            .into(),
        );
        let slice_continuation = self
            .virtual_slice
            .as_ref()
            .is_some_and(|slice| !slice.edges().first);
        let is_placeholder =
            self.display_text().is_empty() && self.marked_range.is_none() && focused;

        let theme = cx.global::<ThemeManager>().current_arc();
        let strings = cx.global::<I18nManager>().strings_arc();
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let ms = &theme.markdown_style;
        let ms_typo = &ms.typography;
        let ms_layout = &ms.layout;
        let ms_blocks = &ms.blocks;
        let grouped_surface = self.callout_anchor.is_some() || self.footnote_anchor.is_some();
        let rendered_inset = rendered_content_inset(d);
        let nested_indent_total = if self.list_indent_chain.len() == self.render_depth {
            visual_list_content_indent(self, &theme)
        } else {
            // Handcrafted blocks that lack a tree synchronization chain will retain the old indentation levels, preventing unsynchronized entities from suddenly losing their indentation.
            ms_layout.nested_block_indent * self.render_depth as f32
        };
        let (depth_padding, content_inset) =
            block_content_insets(rendered_inset, nested_indent_total, grouped_surface);

        if self.is_table_cell() {
            let cell_position = self.table_cell_position();
            let is_header = cell_position
                .map(|position| position.is_header())
                .unwrap_or(false);
            let is_striped_body_row =
                crate::settings::MarkdownEditorSettings::table_stripe_enabled(cx)
                    && cell_position
                        .and_then(|position| position.body_row_index())
                        .is_some_and(|row| row % 2 == 1);
            // The header row is only styled distinctly (shaded background, medium
            // weight) when the show-table-headers preference is enabled.
            let style_as_header =
                is_header && crate::settings::MarkdownEditorSettings::show_table_headers(cx);
            let header_weight = ms_typo.table_header_weight.to_font_weight();
            let highlight = self.table_axis_highlight;
            let base_bg = if style_as_header {
                c.table_header_bg
            } else if is_striped_body_row {
                c.table_cell_bg.blend(c.table_header_bg.opacity(0.24))
            } else {
                c.table_cell_bg
            };
            let bg = if focused && highlight == TableAxisHighlight::None {
                base_bg.blend(wb.accent.opacity(0.06))
            } else {
                match highlight {
                    TableAxisHighlight::None => base_bg,
                    TableAxisHighlight::Preview => c.table_axis_preview_bg,
                    TableAxisHighlight::Selected => c.table_axis_selected_bg,
                }
            };
            let hover_bg = base_bg.blend(wb.control_hover.opacity(0.32));
            let cell_base = self
                .render_shell(
                    block_id,
                    false,
                    if showing_rendered_image {
                        CursorStyle::PointingHand
                    } else {
                        CursorStyle::IBeam
                    },
                    (0.0, 0.0),
                    d,
                    true,
                    cx,
                )
                .w_full()
                .h_full()
                .relative()
                .min_h(px(ms_blocks.table_cell_min_height))
                .px(px(ms_blocks.table_cell_padding_x.max(12.0)))
                .py(px(ms_blocks.table_cell_padding_y.max(8.0)))
                // The table cell retains the inner spacing occupied by its original border; the grid lines are drawn by the parent level, to avoid duplicate outer borders.
                .pr(px(
                    ms_blocks.table_cell_padding_x.max(12.0) + ms_blocks.table_border_width
                ))
                .pb(px(
                    ms_blocks.table_cell_padding_y.max(8.0) + ms_blocks.table_border_width
                ))
                .when(!focused, |cell| cell.hover(move |this| this.bg(hover_bg)))
                .when(focused, |cell| {
                    cell.child(
                        div()
                            .debug_selector(|| "table-cell-focus-ring".to_owned())
                            .absolute()
                            // The focus ring remains inside the grid to avoid being overwritten by edges that do not participate in the layout.
                            .inset(px(ms_blocks.table_border_width))
                            .border(px(1.5))
                            .border_color(wb.focus_ring),
                    )
                })
                .bg(bg)
                .text_size(px(ms_typo.text_size))
                .text_color(c.text_default)
                .line_height(rems(ms_typo.text_line_height));

            let cell_base = if style_as_header {
                cell_base.font_weight(header_weight)
            } else {
                cell_base
            };

            if showing_rendered_image && let Some(mut runtime) = self.image_runtime().cloned() {
                let width_percent = self.current_image_width_percent();
                let explicit_width = self.has_explicit_image_width();
                runtime.width_percent = width_percent;
                return cell_base
                    .child(self.render_image_content(
                        runtime,
                        ImageBoxLayout {
                            max_width: Length::Definite(relative(f32::from(width_percent) / 100.0)),
                            explicit_width,
                            max_height: px(ms_blocks.image_cell_max_height),
                            placeholder_height: px(d.image_cell_placeholder_height),
                            resize_basis_width: f32::from(
                                window.viewport_size().width.max(px(1.0)),
                            ),
                            allow_resize: true,
                        },
                        BlockRenderEnv {
                            theme: &theme,
                            strings: &strings,
                        },
                        ImageRetryTarget::Standalone,
                        cx,
                    ))
                    .into_any_element();
            }

            return cell_base
                .child(self.render_text_or_mixed_inline_visuals(
                    &theme,
                    focused,
                    is_placeholder,
                    None,
                    InlineTextStyle {
                        base_color: c.text_default,
                        font_size: ms_typo.text_size,
                        font_weight: if style_as_header {
                            header_weight
                        } else {
                            FontWeight::NORMAL
                        },
                    },
                    cx,
                ))
                .into_any_element();
        }
        // Although Frontmatter continues to use RawMarkdown's fidelity editing capabilities in the
        // Live/Preview projection, blur cases still require specialized metadata visualization. The
        // Source/Split left column represents a single paragraph, which is not affected. The
        // last_layout/last_bounds of the inline blocks in blur scenarios are retained, ensuring
        // that the initial IME candidate box coordinates do not fall back to (0,0).
        let rendered_frontmatter = self.record.is_yaml_frontmatter();
        let rendered_comment = self.kind() == BlockKind::Comment;

        // Source-mode rendering: raw text with no formatting.
        if self.is_source_raw_mode()
            && (!rendered_frontmatter || focused)
            && !rendered_comment
            // The local workbench of Mermaid is always rendered by the dedicated branch below; the focus no longer determines the source code/preview implicitly.
            && self.kind() != BlockKind::MermaidBlock
            && (focused
                || !matches!(
                    self.kind(),
                    BlockKind::HtmlBlock | BlockKind::MathBlock | BlockKind::MermaidBlock
                ))
        {
            // Blink timer lifecycle is reconciled once at the top of
            // render_inner via should_run_cursor_blink; no per-branch management.
            let raw_editor_font =
                crate::settings::MarkdownEditorSettings::raw_editor_font_family(cx);
            let source_font_spec = {
                let spec = gmark_ui::text::resolve_gpui_font_stack(&raw_editor_font);
                if spec.family.is_some() {
                    spec
                } else {
                    crate::settings::MarkdownEditorSettings::effective_code_font_spec(&theme, cx)
                }
            };
            let source_base = self
                .render_shell(
                    block_id.clone(),
                    true,
                    CursorStyle::IBeam,
                    (d.block_padding_x, d.block_padding_x),
                    d,
                    shell_interactive,
                    cx,
                )
                .when_some(source_font_spec.family, |el, family| el.font_family(family))
                .when_some(source_font_spec.fallbacks, |el, fallbacks| {
                    el.font_fallbacks(fallbacks)
                })
                .text_size(px(ms_typo.text_size))
                .text_color(c.text_default)
                .line_height(rems(ms_typo.text_line_height));

            let source_base = if self.kind() == BlockKind::Comment {
                source_base.bg(c.comment_bg).rounded_sm()
            } else {
                source_base
            };

            let text = BlockTextElement::new(cx.entity(), is_placeholder);
            let source_editor = source_base.child(text);
            if focused && self.kind() == BlockKind::MathBlock {
                return self.render_math_visual_editor(&theme, window.viewport_size(), cx);
            }
            return source_editor.into_any_element();
        }

        let focused_base = self
            .render_shell(
                block_id.clone(),
                false,
                if showing_rendered_image {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::IBeam
                },
                (depth_padding, content_inset),
                d,
                shell_interactive,
                cx,
            )
            // The grouped outer shells now include vertical whitespace, while the inner rows maintain an editable area but no longer create large blank spaces.
            .when(grouped_surface, |base| {
                base.min_h(px(ms_typo.text_size * ms_typo.text_line_height + 2.0))
                    .py(px(1.0))
            })
            // For tables/code segments, only the beginning and end parts should be left blank, while the middle part should have zero vertical padding to ensure that the segmented sections are continuous without any gaps.
            .when_some(
                self.virtual_slice.as_ref().map(|slice| slice.edges()),
                |base, edges| {
                    base.min_h(px(0.0))
                        .pt(px(if edges.first { d.block_padding_y } else { 0.0 }))
                        .pb(px(if edges.last { d.block_padding_y } else { 0.0 }))
                },
            );

        if self.kind() == BlockKind::Paragraph
            && crate::markdown::toc::is_toc_marker(self.display_text())
            && !focused
        {
            let entries = self.toc_entries.clone();
            let rows = entries.iter().enumerate().map(|(index, entry)| {
                let target = entry.target;
                div()
                    .id(("toc-entry", index))
                    .w_full()
                    .pl(px(12.0 * f32::from(entry.level.saturating_sub(1))))
                    .py(px(2.0))
                    .cursor_pointer()
                    .text_color(wb.accent)
                    .hover(|this| this.bg(wb.control_hover))
                    .child(entry.title.clone())
                    .on_click(cx.listener(move |_block, _event, _window, cx| {
                        cx.emit(BlockEvent::RequestJumpToTocHeading { target });
                        cx.notify();
                    }))
            });
            let toc_surface = div()
                .debug_selector(|| "document-toc".to_owned())
                .w_full()
                .min_w(px(0.0))
                .py(px(8.0))
                .border_l(px(2.0))
                .border_color(wb.accent)
                .flex()
                .flex_col()
                .children(rows);
            return focused_base.child(toc_surface).into_any_element();
        }

        let env = BlockRenderEnv {
            theme: &theme,
            strings: &strings,
        };
        if showing_rendered_image && self.kind() == BlockKind::Paragraph {
            let viewport_width = f32::from(window.viewport_size().width.max(px(1.0)));
            let resize_basis_width = effective_image_width(self, viewport_width, d);
            if let Some(mut runtime) = self.image_runtime().cloned() {
                let width_percent = self.current_image_width_percent();
                let explicit_width = self.has_explicit_image_width();
                runtime.width_percent = width_percent;
                // Relative to the parent content column width, the workspace sidebar will not overflow when opened, even if it covers the entire window width.
                let max_width = Length::Definite(relative(f32::from(width_percent) / 100.0));
                return focused_base
                    .child(self.render_image_content(
                        runtime,
                        ImageBoxLayout {
                            max_width,
                            explicit_width,
                            max_height: px(ms_blocks.image_root_max_height),
                            placeholder_height: px(d.image_root_placeholder_height),
                            resize_basis_width,
                            allow_resize: true,
                        },
                        env,
                        ImageRetryTarget::Standalone,
                        cx,
                    ))
                    .into_any_element();
            }
        }
        // A card can be focused with a single click, allowing it to display selection, Enter/Space,
        // and double-click actions. The card remains rendered while selected; the context-menu
        // "Edit heading" action clears this flag, allowing the block to be entered using the
        // standard Markdown editor.
        if self.record.resource.is_some()
            && self.kind() == BlockKind::Paragraph
            && (!focused || self.resource_selected)
        {
            return focused_base
                .child(self.render_resource_content(&theme, cx))
                .into_any_element();
        }
        let content = self.render_block_kind_content(
            focused_base,
            view_content::BlockKindRenderArgs {
                focused,
                is_placeholder,
                showing_rendered_image,
                block_id: &block_id,
                padding_x: (depth_padding, content_inset),
                rendered_frontmatter,
            },
            env,
            window,
            cx,
        );
        let content = if focused && self.math_state_mut().edit_inline_range.is_some() {
            self.render_active_inline_math_editor(content, &theme, window.viewport_size(), cx)
        } else {
            content
        };
        let quote_edges = match self.quote_edge_owner {
            Some(owner) => {
                quote_edges::QuoteGroupEdgeStore::edges_for_owner(owner, self.record.id, cx)
            }
            None => quote_edges::QuoteGroupEdgeStore::edges_for(self.record.id, cx),
        };
        let content = wrap_with_quote_guides(
            content,
            visible_quote_guides(self),
            grouped_surface,
            quote_edges,
            &theme,
        );
        let viewport = window.viewport_size();
        let selection_toolbar = (contextual_editing_focused
            && (!slice_continuation || slice_focused))
            .then(|| self.render_selection_toolbar(&theme, viewport, cx))
            .flatten();
        let slash_menu = (slice_focused && (!slice_continuation || slice_focused))
            .then(|| self.render_slash_menu(&theme, &strings, viewport, cx))
            .flatten();
        let block_group: SharedString = format!("block-context-{}", self.record.id).into();
        let mut block_gutter =
            self.render_block_gutter(focused, block_group.clone(), &theme, &strings, viewport, cx);
        if slice_continuation {
            block_gutter.clear();
        }
        let block_highlight_overlay = if slice_continuation {
            None
        } else {
            crate::blocks::slash_command::BlockActionMenuStore::render_block_highlight_overlay(
                self.record.id,
                self.is_read_only(),
                grouped_surface,
                depth_padding,
                content_inset,
                &theme,
                cx,
            )
        };
        let drop_target = cx.entity().downgrade();
        let drop_border = wb.accent;
        let drop_placement = self.block_drop_placement;
        if selection_toolbar.is_some() || slash_menu.is_some() || !block_gutter.is_empty() {
            div()
                .group(block_group)
                .relative()
                .flex()
                .flex_col()
                .w_full()
                .min_w(px(0.0))
                .drag_over::<BlockDragPayload>(move |style, _payload, _window, _cx| {
                    match drop_placement {
                        BlockDropPlacement::Before => style.border_t(px(2.0)),
                        BlockDropPlacement::After => style.border_b(px(2.0)),
                    }
                    .border_color(drop_border)
                })
                .on_mouse_move(cx.listener(|block, event: &MouseMoveEvent, _window, cx| {
                    if !event.dragging() {
                        return;
                    }
                    let Some(bounds) = block.last_bounds else {
                        return;
                    };
                    let placement = if event.position.y < bounds.center().y {
                        BlockDropPlacement::Before
                    } else {
                        BlockDropPlacement::After
                    };
                    if block.block_drop_placement != placement {
                        block.block_drop_placement = placement;
                        cx.notify();
                    }
                }))
                .on_drop(move |payload: &BlockDragPayload, _window, cx| {
                    let source = payload.source;
                    let _ = drop_target.update(cx, |block, cx| {
                        cx.emit(BlockEvent::RequestMoveBlock {
                            source,
                            placement: block.block_drop_placement,
                        });
                    });
                })
                .children(block_highlight_overlay)
                .child(content)
                .children(block_gutter)
                .children(selection_toolbar)
                .children(slash_menu)
                .into_any_element()
        } else {
            content
        }
    }

    /// Render the same entity using temporary slices: Restore the original slice state before returning. The slices do not enter the persistent document or event subscription.
    pub(crate) fn render_virtual_slice(
        &mut self,
        slice: crate::blocks::render::VirtualBlockSlice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let previous = self.virtual_slice.replace(slice);
        self.virtual_slice_active = self.virtual_slice.as_ref().is_some_and(|slice| {
            matches!(slice, crate::blocks::render::VirtualBlockSlice::Code { .. })
        });
        let element = self.render_inner(window, cx);
        self.virtual_slice = previous;
        element
    }
}

impl Render for Block {
    /// For regular block rendering, the entire entity path is used directly; only for virtual list slices, `render_virtual_slice` is explicitly called.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_inner(window, cx)
    }
}
