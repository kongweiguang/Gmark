// @author kongweiguang

use super::*;
use crate::blocks::HeadingListMarker;
use crate::blocks::runtime::ListIndentMarker;

/// The click area for the fold button; a height of 20px provides comfortable hit area, while the icon itself remains at 12px to avoid visual clutter.
const FOLD_BUTTON_SIZE: f32 = 20.0;
/// The fold of the heading is located on the left side of the content column, in the gutter: `capsule.right + 2px <= fold.left` and `fold.right + 2px <= title.left`.
const HEADING_FOLD_SLOT_SIZE: f32 = 20.0;
const HEADING_FOLD_GUTTER_OFFSET: f32 = 24.0;

pub(super) struct HeadingListRenderSpec {
    pub(super) focused: bool,
    pub(super) is_placeholder: bool,
    pub(super) level: u8,
    pub(super) marker: HeadingListMarker,
}

/// The formatted heading after parsing includes the first-line measurement; regular headings, list item headings, and slash capsules are all consumed together.
struct HeadingTypography {
    text_color: Hsla,
    text_size: f32,
    line_height_px: f32,
    font_weight: FontWeight,
    font_spec: gmark_ui::text::ResolvedGpuiFont,
    margin_top: f32,
    margin_bottom: f32,
    bottom_divider: Option<(f32, Hsla)>,
    marker_font_size: f32,
    marker_color: Hsla,
}

/// The vertical measurement of the first line of the heading relative to the block root (including
/// the top margin outside the inner margin and the row height), used to align
/// `slash_command/render.rs` with `H2 :::` capsules and fold buttons, as well as centering the
/// first line of the text.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HeadingFirstLineMetrics {
    pub(crate) margin_top: f32,
    pub(crate) line_height_px: f32,
}

/// Parse the metrics of the first line of any heading block; for non-headings, return `None`.
pub(crate) fn heading_first_line_metrics(
    block: &Block,
    theme: &Theme,
) -> Option<HeadingFirstLineMetrics> {
    let level = block.kind().heading_level()?;
    let typography =
        block.resolve_heading_typography(level, block.kind().is_heading_list_item(), theme);
    Some(HeadingFirstLineMetrics {
        margin_top: typography.margin_top,
        line_height_px: typography.line_height_px,
    })
}

struct HeadingRenderRequest {
    focused: bool,
    is_placeholder: bool,
    level: u8,
    marker: Option<HeadingListMarker>,
}

impl Block {
    pub(super) fn render_fold_button(
        &mut self,
        theme: &Theme,
        heading: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !crate::settings::MarkdownEditorSettings::code_folding(cx) {
            return None;
        }
        let key = self.presentation_fold_key.as_ref()?.to_string();
        let collapsed = self.presentation_collapsed;
        let focus_handle = self.ensure_fold_focus_handle(cx);
        let ui = crate::i18n::markdown_strings(cx);
        let label = if collapsed {
            ui.fold_expand
        } else {
            ui.fold_collapse
        };
        let icon = if collapsed {
            "icon/ui/chevron-right.svg"
        } else {
            "icon/ui/chevron-down.svg"
        };
        let accent = theme.colors.workbench.text_secondary;
        let focus_ring = theme.colors.workbench.focus_ring;
        Some(
            div()
                .id(ElementId::Name(
                    format!("markdown-fold-{}-{}", self.record.id, heading).into(),
                ))
                .debug_selector(move || {
                    if heading {
                        "heading-fold-button".to_owned()
                    } else {
                        "callout-fold-button".to_owned()
                    }
                })
                .tab_index(0)
                .track_focus(&focus_handle)
                .cursor_pointer()
                .size(px(FOLD_BUTTON_SIZE))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .text_color(accent)
                .hover(|this| this.bg(theme.colors.workbench.control_hover))
                .focus(|this| this.bg(focus_ring.opacity(0.22)))
                .tooltip(move |_window, cx| gmark_ui::ui_tooltip(label, cx))
                .on_click(cx.listener({
                    let key = key.clone();
                    let focus_handle = focus_handle.clone();
                    move |_block, _event, window, cx| {
                        focus_handle.focus(window, cx);
                        cx.emit(BlockEvent::RequestToggleCollapse {
                            key: key.clone(),
                            heading,
                        });
                        cx.stop_propagation();
                    }
                }))
                .on_key_down(cx.listener({
                    let key = key.clone();
                    let focus_handle = focus_handle.clone();
                    move |_block, event: &KeyDownEvent, window, cx| match event
                        .keystroke
                        .key
                        .as_str()
                    {
                        "enter" | "space" => {
                            focus_handle.focus(window, cx);
                            cx.emit(BlockEvent::RequestToggleCollapse {
                                key: key.clone(),
                                heading,
                            });
                            cx.stop_propagation();
                        }
                        "escape" => {
                            _block.focus_handle.focus(window, cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
                .child(svg().path(icon).size(px(12.0)).text_color(accent))
                .into_any_element(),
        )
    }

    /// The layout of headings and the metrics for the first line are determined solely by the
    /// parser. The font sizes, font weights, font families, row heights, margins, bottom line
    /// settings, as well as the compact rhythm of list item headings, are all decided in this
    /// section.
    fn resolve_heading_typography(
        &self,
        level: u8,
        compact_list_heading: bool,
        theme: &Theme,
    ) -> HeadingTypography {
        let c = &theme.colors;
        let ms_typo = &theme.markdown_style.typography;
        let level = level.clamp(1, 6);
        let (text_color, token, border_color) = match level {
            1 => (c.text_h1, &ms_typo.h1, c.border_h1),
            2 => (c.text_h2, &ms_typo.h2, c.border_h2),
            3 => (c.text_h3, &ms_typo.h3, c.border_h2),
            4 => (c.text_h4, &ms_typo.h4, c.border_h2),
            5 => (c.text_h5, &ms_typo.h5, c.border_h2),
            _ => (c.text_h6, &ms_typo.h6, c.border_h2),
        };
        let text_size = token.size;
        let font_weight = token.weight.to_font_weight();
        let font_spec = gmark_ui::text::resolve_gpui_font_stack(
            ms_typo.heading_font_family.as_deref().unwrap_or(""),
        );
        // When the first block at the top level is a heading, the margin_top is reset to zero, eliminating any extra blank space at the top of the document. For the rest of the elements, keep the same amount of whitespace before each H1/H2 section.
        let is_first_top_level_block = self.render_depth == 0
            && self.structural_sibling_index == 0
            && self.callout_depth == 0
            && self.quote_depth == 0
            && self.footnote_anchor.is_none();
        let top_boost = match level {
            1 => 4.0,
            2 => 2.0,
            _ => 0.0,
        };
        let base_margin_top = token.margin_top + top_boost;
        // The heading of each list item should follow a compact rhythm, to avoid being separated by the white space between chapters.
        let (margin_top, margin_bottom) = if compact_list_heading {
            let margin_top = token.margin_top.min(12.0);
            (
                margin_top,
                token.margin_bottom.min(margin_top * 0.35).min(6.0),
            )
        } else {
            let margin_top = if is_first_top_level_block {
                0.0
            } else {
                base_margin_top
            };
            (margin_top, token.margin_bottom.min(base_margin_top * 0.55))
        };
        let bottom_divider = token.bottom_border.then(|| {
            let pad_bottom = if level == 1 { 8.0 } else { 6.0 };
            let divider_color = c.workbench.border_subtle.blend(border_color.opacity(0.45));
            (pad_bottom, divider_color)
        });
        let marker_color = c.workbench.text_secondary.blend(text_color.opacity(0.55));
        HeadingTypography {
            text_color,
            text_size,
            line_height_px: text_size * ms_typo.heading_line_height,
            font_weight,
            font_spec,
            margin_top,
            margin_bottom,
            bottom_divider,
            marker_font_size: heading_marker_font_size(theme, level),
            marker_color,
        }
    }

    /// The column for ordered/unordered markers of the render heading list items: Ordered markers
    /// are scaled according to the heading font size and aligned to the right. The row height is
    /// consistent with the first line of the heading to maintain baseline consistency. Unordered
    /// markers are scaled more gently according to the heading font size.
    fn render_heading_list_marker(
        &self,
        level: u8,
        marker: HeadingListMarker,
        theme: &Theme,
        typography: &HeadingTypography,
    ) -> AnyElement {
        match marker {
            HeadingListMarker::Bulleted => {
                let marker_width =
                    list_marker_column_width(ListIndentMarker::HeadingBulleted { level }, theme);
                let scale = (typography.text_size / 16.0).clamp(0.85, 1.45);
                div()
                    .debug_selector(|| "heading-list-marker".to_owned())
                    .w(px(marker_width))
                    .h(px(typography.line_height_px))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(bulleted_list_marker_scaled(
                        self.render_depth,
                        typography.marker_color,
                        scale,
                    ))
                    .into_any_element()
            }
            HeadingListMarker::Numbered => {
                let ordinal = self.list_ordinal.unwrap_or(1);
                let marker_width = list_marker_column_width(
                    ListIndentMarker::HeadingNumbered { level, ordinal },
                    theme,
                );
                div()
                    .debug_selector(|| "heading-list-marker".to_owned())
                    .w(px(marker_width))
                    .h(px(typography.line_height_px))
                    .flex_shrink_0()
                    .flex()
                    .items_start()
                    .justify_end()
                    .text_color(typography.marker_color)
                    .text_size(px(typography.marker_font_size))
                    .line_height(px(typography.line_height_px))
                    .whitespace_nowrap()
                    .child(SharedString::from(numbered_list_marker(
                        self.render_depth,
                        ordinal,
                    )))
                    .into_any_element()
            }
        }
    }

    /// Unified heading rendering: After parsing the layout metrics once, mount the fold slots,
    /// marker columns, and heading columns within the same content column for shared heading lines.
    /// This ensures that the gutter coordinates of all heading variants are zero drift-free in
    /// terms of vertical center.
    fn render_heading_surface(
        &mut self,
        focused_base: Stateful<Div>,
        request: HeadingRenderRequest,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let HeadingRenderRequest {
            focused,
            is_placeholder,
            level,
            marker,
        } = request;
        let level = level.clamp(1, 6);
        let typography = self.resolve_heading_typography(level, marker.is_some(), theme);
        let fold_eligible = if marker.is_some() || self.list_heading_anchor.is_some() {
            self.is_foldable_heading()
        } else {
            true
        };
        let fold_button = if fold_eligible {
            self.render_fold_button(theme, true, cx)
        } else {
            None
        };
        let fold_top = ((typography.line_height_px - HEADING_FOLD_SLOT_SIZE) / 2.0).max(0.0);
        let fold_slot = fold_button.map(|button| {
            div()
                .debug_selector(|| "heading-fold-slot".to_owned())
                .absolute()
                .left(px(-HEADING_FOLD_GUTTER_OFFSET))
                .top(px(fold_top))
                .size(px(HEADING_FOLD_SLOT_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .child(button)
        });
        let title = self.render_text_or_mixed_inline_visuals(
            theme,
            focused,
            is_placeholder,
            None,
            InlineTextStyle {
                base_color: typography.text_color,
                font_size: typography.text_size,
                font_weight: typography.font_weight,
            },
            cx,
        );
        let inner_row = if let Some(marker) = marker {
            let marker_slot = self.render_heading_list_marker(level, marker, theme, &typography);
            let title_column = div()
                .debug_selector(|| "heading-list-title".to_owned())
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col();
            let title_column = if let Some((pad_bottom, divider_color)) = typography.bottom_divider
            {
                title_column.child(
                    div()
                        .pb(px(pad_bottom))
                        .border_b(px(1.0))
                        .border_color(divider_color)
                        .child(title),
                )
            } else {
                title_column.child(title)
            };
            div()
                .debug_selector(|| "heading-inner-row".to_owned())
                .relative()
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .children(fold_slot)
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.0))
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap(px(theme.dimensions.list_marker_gap))
                        .child(marker_slot)
                        .child(title_column),
                )
        } else {
            let title_container = div()
                .debug_selector(|| "heading-fold-title".to_owned())
                .relative()
                .w_full()
                .min_w(px(0.0))
                .when_some(
                    typography.bottom_divider,
                    |container, (pad_bottom, divider_color)| {
                        container
                            .pb(px(pad_bottom))
                            .border_b(px(1.0))
                            .border_color(divider_color)
                    },
                )
                .child(title);
            div()
                .debug_selector(|| "heading-inner-row".to_owned())
                .relative()
                .w_full()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .children(fold_slot)
                .child(title_container)
        };

        let ms_typo = &theme.markdown_style.typography;
        // As long as the heading is set with a primary font family (whether it's a single font or
        // multiple fonts), it is necessary to merge the user editor's font and its fallback chain.
        // Otherwise, GPUI/DirectWrite will only match the heading's primary font, ignoring the CJK
        // fallback chain of the outer editor.
        let heading_fallbacks = if typography.font_spec.family.is_some() {
            let editor_font_spec = resolve_heading_editor_font_spec(theme, cx);
            merge_heading_font_fallbacks(
                typography.font_spec.family.as_deref(),
                typography.font_spec.fallbacks.as_ref(),
                &editor_font_spec,
            )
        } else {
            None
        };
        focused_base
            .debug_selector(move || {
                if marker.is_some() {
                    "heading-list-item".to_owned()
                } else {
                    format!("heading-level-{level}")
                }
            })
            .when_some(typography.font_spec.family, |base, family| {
                base.font_family(family)
            })
            .when_some(heading_fallbacks, |base, fallbacks| {
                base.font_fallbacks(fallbacks)
            })
            .text_size(px(typography.text_size))
            .line_height(relative(ms_typo.heading_line_height))
            .font_weight(typography.font_weight)
            .text_color(typography.text_color)
            .mt(px(typography.margin_top))
            .mb(px(typography.margin_bottom))
            .child(inner_row)
            .into_any_element()
    }

    /// Render the ordinary heading block (`BlockKind::Heading`).
    pub(super) fn render_heading_content(
        &mut self,
        focused_base: Stateful<Div>,
        focused: bool,
        is_placeholder: bool,
        level: u8,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_heading_surface(
            focused_base,
            HeadingRenderRequest {
                focused,
                is_placeholder,
                level,
                marker: None,
            },
            theme,
            cx,
        )
    }

    /// The first line heading of the render list item (`BlockKind::HeadingListItem`), shares the same inner row with regular headings.
    pub(super) fn render_heading_list_item_content(
        &mut self,
        focused_base: Stateful<Div>,
        spec: HeadingListRenderSpec,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let HeadingListRenderSpec {
            focused,
            is_placeholder,
            level,
            marker,
        } = spec;
        self.render_heading_surface(
            focused_base,
            HeadingRenderRequest {
                focused,
                is_placeholder,
                level,
                marker: Some(marker),
            },
            theme,
            cx,
        )
    }
}

/// Parsing the font specifications of the user editor used for merging headings (reusing a unified entry; if it is not empty but still cannot be parsed, then falling back to the theme's text font).
fn resolve_heading_editor_font_spec(theme: &Theme, cx: &App) -> gmark_ui::text::ResolvedGpuiFont {
    let effective = crate::settings::MarkdownEditorSettings::effective_editor_font_raw(theme, cx);
    let spec = gmark_ui::text::resolve_gpui_font_stack(&effective);
    if spec.family.is_some() {
        return spec;
    }
    gmark_ui::text::resolve_gpui_font_stack(
        theme
            .markdown_style
            .typography
            .body_font_family
            .as_deref()
            .unwrap_or(""),
    )
}

/// After adding the user editor's main font and the fallback chain (deduplicate and excluding the
/// heading's main font) to the fallback chain of the heading style package itself, ensure that
/// single- and multi-font headings will not overwrite the user's CJK fallback font. Only return
/// `None` when the merge result is empty.
fn merge_heading_font_fallbacks(
    heading_primary: Option<&str>,
    heading_fallbacks: Option<&FontFallbacks>,
    editor_font_spec: &gmark_ui::text::ResolvedGpuiFont,
) -> Option<FontFallbacks> {
    let primary = heading_primary.unwrap_or("");
    let mut merged = Vec::new();
    let mut push_unique = |candidate: &str| {
        if candidate.is_empty() || (!primary.is_empty() && candidate.eq_ignore_ascii_case(primary))
        {
            return;
        }
        if !merged
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(candidate))
        {
            merged.push(candidate.to_owned());
        }
    };
    if let Some(heading_fallbacks) = heading_fallbacks {
        for font in heading_fallbacks.fallback_list() {
            push_unique(font);
        }
    }
    if let Some(editor_primary) = editor_font_spec.family.as_deref() {
        push_unique(editor_primary);
    }
    if let Some(editor_fallbacks) = editor_font_spec.fallbacks.as_ref() {
        for font in editor_fallbacks.fallback_list() {
            push_unique(font);
        }
    }
    (!merged.is_empty()).then(|| FontFallbacks::from_fonts(merged))
}

#[cfg(test)]
#[path = "../../../tests/unit/blocks/render/heading.rs"]
mod tests;
