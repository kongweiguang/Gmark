// @author kongweiguang

//! Rendering for [`Block`] via GPUI's high-level [`Render`] trait.
//!
//! Each block kind produces a distinct visual style: H1 has a bottom border,
//! list items render a marker column (bullet / ordinal), and raw Markdown
//! fallback renders as plain text.

use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;

pub(super) const BLOCK_EDITOR_CONTEXT: &str = "BlockEditor";

use super::element::{BlockTextElement, CodeLanguageInputElement};
use super::runtime::ImageRetryTarget;
use super::{
    Block, BlockDragPayload, BlockDropPlacement, BlockEvent, BlockKind, ImageResolvedSource,
    ImageRuntime, MermaidViewMode,
};
use crate::blocks::runtime::ListIndentMarker;
#[cfg(feature = "native-html-render")]
use crate::markdown::html::{
    HtmlDocument, HtmlNode, attr_value, parse_html_image_block, style_for_node,
};
#[cfg(feature = "native-html-render")]
use crate::markdown::image::resolve_image_source;
use crate::markdown::table::{TableAxisHighlight, TableAxisKind, TableColumnLayout};
use crate::render::latex::{parse_display_math_source, render_display_math_svg};
use crate::render::mermaid::{
    MermaidThemePalette, detect_mermaid_diagram_label, parse_mermaid_fence_source,
    quantize_mermaid_display_width, render_mermaid_svg_for_display_with_palette,
};
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gmark_ui::theme::{Theme, ThemeDimensions, ThemeManager};

pub(super) const CHEVRON_DOWN_ICON: &str = "icon/ui/chevron-down.svg";
pub(super) const COPY_ICON: &str = "icon/ui/copy.svg";
pub(super) const CHECK_ICON: &str = "icon/ui/check.svg";
pub(super) const EXPAND_ICON: &str = "icon/ui/expand.svg";
pub(super) const PLUS_ICON: &str = "icon/ui/plus.svg";
pub(super) const CALLOUT_NOTE_ICON: &str = "icon/ui/info.svg";
pub(super) const CALLOUT_TIP_ICON: &str = "icon/ui/lightbulb.svg";
pub(super) const CALLOUT_IMPORTANT_ICON: &str = "icon/ui/shield.svg";
pub(super) const CALLOUT_WARNING_ICON: &str = "icon/ui/triangle-alert.svg";
pub(super) const CALLOUT_CAUTION_ICON: &str = "icon/ui/shield-alert.svg";
pub(super) const FOOTNOTE_BACKREF_ICON: &str = "icon/ui/corner-up-left.svg";

pub(super) fn yaml_frontmatter_body(source: &str) -> Option<&str> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let opening_end = source.find('\n')?;
    if source[..opening_end].trim_end() != "---" {
        return None;
    }

    let remainder = &source[opening_end + 1..];
    if matches!(remainder.trim_end(), "---" | "...") {
        return Some("");
    }
    let closing_start = remainder.rfind('\n')?;
    let closing = remainder[closing_start + 1..].trim_end();
    matches!(closing, "---" | "...").then_some(&remainder[..closing_start])
}

pub(super) fn callout_icon(variant: super::CalloutVariant) -> &'static str {
    match variant {
        super::CalloutVariant::Note => CALLOUT_NOTE_ICON,
        super::CalloutVariant::Tip => CALLOUT_TIP_ICON,
        super::CalloutVariant::Important => CALLOUT_IMPORTANT_ICON,
        super::CalloutVariant::Warning => CALLOUT_WARNING_ICON,
        super::CalloutVariant::Caution => CALLOUT_CAUTION_ICON,
    }
}

pub(super) fn bulleted_list_marker(depth: usize, color: Hsla) -> Div {
    bulleted_list_marker_scaled(depth, color, 1.0)
}

/// List dots that are scaled according to the heading size, with solid/hollow/square levels still distinguished.
pub(super) fn bulleted_list_marker_scaled(depth: usize, color: Hsla, scale: f32) -> Div {
    let scale = scale.clamp(0.8, 1.5);
    let selector = bulleted_list_marker_selector(depth);
    let marker = div()
        .debug_selector(move || selector.to_owned())
        .flex_shrink_0();
    match depth % 3 {
        0 => {
            let size = 5.0 * scale;
            marker.size(px(size)).rounded(px(size / 2.0)).bg(color)
        }
        1 => {
            let size = 6.0 * scale;
            marker
                .size(px(size))
                .rounded(px(size / 2.0))
                .border(px(1.0))
                .border_color(color)
        }
        _ => {
            let size = 6.0 * scale;
            marker
                .size(px(size))
                .rounded(px(size / 6.0))
                .border(px(1.0))
                .border_color(color)
        }
    }
}

/// The heading contains ordered tags, whose font size scales with the H1-H6 font size spectrum, but does not revert back to the smaller font size of the main text.
pub(super) fn heading_marker_font_size(theme: &Theme, level: u8) -> f32 {
    let typo = &theme.markdown_style.typography;
    let heading_size = match level.clamp(1, 6) {
        1 => typo.h1.size,
        2 => typo.h2.size,
        3 => typo.h3.size,
        4 => typo.h4.size,
        5 => typo.h5.size,
        _ => typo.h6.size,
    };
    (heading_size * 0.78).max(typo.text_size * 0.72)
}

/// The column width for ordered lists is determined as follows: single characters maintain the base
/// column width of the theme, while multiple digits expand accordingly. The same function is used
/// both to determine the column width and to set the indent for nested sub-content, ensuring that
/// headings and sub-paragraphs are strictly aligned.
pub(super) fn ordered_marker_column_width(base_width: f32, ordinal: usize, font_size: f32) -> f32 {
    let digits = ordinal.max(1).to_string().len() as f32;
    base_width.max((digits * 0.68 + 0.34) * font_size)
}

/// The shared pixel width of the list marker column (shared between regular list items and heading list items).
pub(super) fn list_marker_column_width(marker: ListIndentMarker, theme: &Theme) -> f32 {
    let d = &theme.dimensions;
    let typo = &theme.markdown_style.typography;
    match marker {
        ListIndentMarker::Bulleted => d.list_marker_width,
        ListIndentMarker::Task => d.list_marker_width.max(d.task_checkbox_size),
        ListIndentMarker::Numbered { ordinal } => {
            ordered_marker_column_width(d.ordered_list_marker_width, ordinal, typo.text_size)
        }
        ListIndentMarker::HeadingBulleted { .. } => d.list_marker_width,
        ListIndentMarker::HeadingNumbered { level, ordinal } => ordered_marker_column_width(
            d.ordered_list_marker_width,
            ordinal,
            heading_marker_font_size(theme, level),
        ),
    }
}

/// Shared visual indent of nested content: The column width and spacing of ancestor markers are accumulated layer by layer.
pub(super) fn visual_list_content_indent(block: &Block, theme: &Theme) -> f32 {
    let gap = theme.dimensions.list_marker_gap;
    block
        .list_indent_chain
        .iter()
        .map(|marker| list_marker_column_width(*marker, theme) + gap)
        .sum()
}

pub(super) fn bulleted_list_marker_selector(depth: usize) -> &'static str {
    match depth % 3 {
        0 => "bulleted-list-marker-filled",
        1 => "bulleted-list-marker-hollow",
        _ => "bulleted-list-marker-square",
    }
}

pub(super) fn bulleted_list_marker_slot_selector(depth: usize) -> &'static str {
    match depth % 3 {
        0 => "bulleted-list-marker-slot-filled",
        1 => "bulleted-list-marker-slot-hollow",
        _ => "bulleted-list-marker-slot-square",
    }
}

pub(super) fn fallback_image_label(alt: &str, strings: &I18nStrings) -> SharedString {
    if alt.trim().is_empty() {
        SharedString::from(strings.image_placeholder.clone())
    } else {
        SharedString::from(alt.to_string())
    }
}

pub(super) fn render_complex_warning(
    message: String,
    theme: &Theme,
    id: &'static str,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .h(px(22.0))
        .w_full()
        .min_w(px(0.0))
        .max_w(Length::Definite(relative(1.0)))
        .px(px(6.0))
        .flex()
        .items_center()
        .gap(px(4.0))
        .overflow_hidden()
        .rounded(px(6.0))
        .bg(wb.warning.opacity(0.14))
        .border_l(px(2.0))
        .border_color(wb.warning)
        .text_size(px(theme.typography.code_size))
        .text_color(wb.text_primary)
        .child(
            div()
                .size(px(14.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .text_color(wb.warning)
                .debug_selector(move || format!("{id}-icon"))
                .child(
                    svg()
                        .path(CALLOUT_WARNING_ICON)
                        .size(px(13.0))
                        .text_color(wb.warning),
                ),
        )
        .child(
            div()
                .min_w(px(0.0))
                .flex_grow_1()
                .overflow_hidden()
                .text_ellipsis()
                .child(SharedString::from(message)),
        )
        .into_any_element()
}

pub(super) fn render_math_svg_content(
    rendered: &crate::render::latex::LatexSvgRender,
    theme: &Theme,
) -> AnyElement {
    let ms_blocks = &theme.markdown_style.blocks;
    div()
        .id("math-rendered-content")
        .debug_selector(|| "math-rendered-content".to_owned())
        .w_full()
        .min_w(px(0.0))
        .max_w(Length::Definite(relative(1.0)))
        .flex()
        .justify_center()
        .rounded(px(ms_blocks.math_block_radius))
        .py(px(ms_blocks.math_block_padding_y.max(6.0)))
        .child(
            img(rendered.path.clone())
                .max_w(Length::Definite(relative(1.0)))
                .max_h(px(ms_blocks.image_root_max_height))
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

pub(super) fn render_mermaid_svg_content(
    rendered: &crate::render::mermaid::MermaidSvgRender,
    block_padding_y: f32,
    content_height: f32,
) -> AnyElement {
    let display_width = rendered.display_width.max(1.0);
    let display_height = rendered.display_height.max(1.0);
    let content_height = content_height.max(1.0);
    let vertical_padding = block_padding_y.max(12.0);
    let canvas_height =
        mermaid_preview_canvas_height(display_height, vertical_padding, content_height);
    let image = img(rendered.path.clone())
        // In the failed state, the last successfully generated SVG will be retained. The width of
        // the parent element will be used as the upper limit for the cache width. This ensures that
        // the images generated in the old viewport are shrunk, without causing the current
        // workbench to expand outward.
        .w_full()
        .max_w(px(display_width))
        .h(px(display_height))
        .object_fit(ObjectFit::Contain);

    div()
        .id("mermaid-rendered-content")
        .debug_selector(|| "mermaid-rendered-content".to_owned())
        .w_full()
        .min_w(px(display_width + 32.0))
        .h(px(canvas_height))
        .px(px(16.0))
        .py(px(vertical_padding))
        .flex()
        .items_center()
        .justify_center()
        .child(image)
        .into_any_element()
}

pub(super) fn mermaid_preview_canvas_height(
    display_height: f32,
    vertical_padding: f32,
    viewport_height: f32,
) -> f32 {
    // The vertical banner must maintain readable dimensions, and can be scrolled using the outer preview window. It should not be shrunk back to its thumbnail size just to fit onto one screen.
    (display_height.max(1.0) + 2.0 * vertical_padding.max(0.0)).max(viewport_height.max(1.0))
}

pub(super) const MERMAID_NARROW_BREAKPOINT: f32 = 640.0;

/// The Mermaid preview width shared by the renderer and resource scheduler: For split-width
/// windows, half of the column width is used; for narrow-width windows, the full column width is
/// used. The same formula must be applied on both sides. Otherwise, the preview function will
/// repeatedly start and stop between the scheduler and the renderer.
pub(crate) fn mermaid_preview_available_width(
    block: &Block,
    viewport_width: f32,
    dimensions: &ThemeDimensions,
) -> f32 {
    let available_width =
        helpers::effective_image_width(block, viewport_width, dimensions).max(1.0);
    let read_only = block.is_read_only();
    let mode = if read_only {
        MermaidViewMode::Preview
    } else {
        block.mermaid_view_mode()
    };
    match mode {
        MermaidViewMode::Split if viewport_width >= MERMAID_NARROW_BREAKPOINT => {
            ((available_width - 1.0) / 2.0).max(1.0)
        }
        _ => available_width,
    }
}
/// The minimum size for previewing and source code mode: To avoid leaving large blank boxes around horizontal sub-diagrams, Git diagrams, or journey diagrams.
pub(super) const MERMAID_CONTENT_MIN_HEIGHT: f32 = 120.0;
pub(super) const MERMAID_SPLIT_WIDE_MIN_HEIGHT: f32 = 260.0;
pub(super) const MERMAID_SPLIT_NARROW_MIN_HEIGHT: f32 = 200.0;
pub(super) const MERMAID_SPLIT_NARROW_MAX_HEIGHT: f32 = 340.0;
pub(super) const MERMAID_WORKBENCH_MIN_MAX_HEIGHT: f32 = 420.0;
pub(super) const MERMAID_WORKBENCH_MAX_HEIGHT: f32 = 760.0;
pub(super) const MERMAID_PREVIEW_MAX_VIEWPORT_RATIO: f32 = 1.5;
pub(super) const MERMAID_PREVIEW_MIN_MAX_HEIGHT: f32 = 720.0;
pub(super) const MERMAID_PREVIEW_MAX_HEIGHT: f32 = 1_440.0;
pub(super) const MERMAID_PREVIEW_VERTICAL_INSET: f32 = 32.0;
pub(super) const MERMAID_SOURCE_VERTICAL_INSET: f32 = 24.0;
pub(super) const MERMAID_SPLIT_DIVIDER_HEIGHT: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct MermaidWorkbenchHeights {
    body_height: f32,
    source_height: f32,
    preview_height: f32,
}

pub(super) fn mermaid_workbench_body_height(
    mode: MermaidViewMode,
    viewport_width: f32,
    viewport_height: f32,
    successful_svg_display_height: Option<f32>,
    source_line_count: usize,
    source_line_height: f32,
) -> MermaidWorkbenchHeights {
    // The workbench no longer maintains a fixed height based on the mode. Short content remains
    // compact, while long images/source code is only displayed up to the maximum width of the
    // window. After that, they are scrolled by their respective panels. Successful SVG calculations
    // continue to be processed even if re-rendering is in progress or this attempt fails, to avoid
    // flickering.
    let max_height = (viewport_height.max(1.0) * 0.70).clamp(
        MERMAID_WORKBENCH_MIN_MAX_HEIGHT,
        MERMAID_WORKBENCH_MAX_HEIGHT,
    );
    let source_desired = source_line_count.max(1) as f32 * source_line_height.max(1.0)
        + MERMAID_SOURCE_VERTICAL_INSET;
    let preview_desired = successful_svg_display_height
        .map(|height| height.max(1.0) + MERMAID_PREVIEW_VERTICAL_INSET)
        .unwrap_or(MERMAID_CONTENT_MIN_HEIGHT);
    let source_height = source_desired.clamp(MERMAID_CONTENT_MIN_HEIGHT, max_height);
    let preview_max_height = (viewport_height.max(1.0) * MERMAID_PREVIEW_MAX_VIEWPORT_RATIO)
        .clamp(MERMAID_PREVIEW_MIN_MAX_HEIGHT, MERMAID_PREVIEW_MAX_HEIGHT);
    let preview_height = preview_desired.clamp(MERMAID_CONTENT_MIN_HEIGHT, preview_max_height);

    match mode {
        MermaidViewMode::Preview => MermaidWorkbenchHeights {
            body_height: preview_height,
            source_height,
            preview_height,
        },
        MermaidViewMode::Source => MermaidWorkbenchHeights {
            body_height: source_height,
            source_height,
            preview_height,
        },
        MermaidViewMode::Split if viewport_width < MERMAID_NARROW_BREAKPOINT => {
            let source_height = source_desired.clamp(
                MERMAID_SPLIT_NARROW_MIN_HEIGHT,
                MERMAID_SPLIT_NARROW_MAX_HEIGHT,
            );
            let preview_height = preview_desired.clamp(
                MERMAID_SPLIT_NARROW_MIN_HEIGHT,
                MERMAID_SPLIT_NARROW_MAX_HEIGHT,
            );
            MermaidWorkbenchHeights {
                body_height: source_height + MERMAID_SPLIT_DIVIDER_HEIGHT + preview_height,
                source_height,
                preview_height,
            }
        }
        MermaidViewMode::Split => {
            let body_height = source_desired
                .max(preview_desired)
                .clamp(MERMAID_SPLIT_WIDE_MIN_HEIGHT, max_height);
            MermaidWorkbenchHeights {
                body_height,
                source_height: body_height,
                preview_height: body_height,
            }
        }
    }
}

impl Focusable for Block {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

mod callout;
mod code;
mod footnote;
pub(crate) mod heading;
mod helpers;
mod html_media;
#[cfg(feature = "native-html-render")]
mod html_nodes;
mod html_surface;
#[cfg(feature = "native-html-render")]
mod html_text_flow;
mod inline_find;
mod inline_media;
mod inline_runs;
pub(crate) use inline_runs::{
    ReadonlyInlineRenderContext, render_readonly_inline_tree_runs_with_context,
};
mod math;
mod math_source;
mod math_toolbar;
mod math_visual;
mod media_cards;
mod mermaid;
pub(crate) mod quote_edges;
mod resource;
pub(crate) mod rich_selection;
pub(crate) mod selectable_elements;
mod table;
mod table_axis_menu;
mod table_controls;
mod table_rows;
mod task;
mod view;
mod view_content;

/// The block-level rendering method shares the same theme as the localized environment.
#[derive(Clone, Copy)]
pub(super) struct BlockRenderEnv<'a> {
    pub(super) theme: &'a Theme,
    pub(super) strings: &'a I18nStrings,
}

/// The starting and ending boundaries of the virtual list slices within the complete shell; this only affects rounded corners, top and bottom padding, and the outer border, without changing the content columns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SliceEdges {
    pub(crate) first: bool,
    pub(crate) last: bool,
}

impl SliceEdges {
    pub(crate) const fn only() -> Self {
        Self {
            first: true,
            last: true,
        }
    }
}

impl VirtualBlockSlice {
    pub(crate) fn edges(&self) -> SliceEdges {
        match self {
            Self::Table { edges, .. } | Self::Code { edges, .. } => *edges,
        }
    }

    /// Multiple slices of the same stable block must use different ElementIds to prevent conflicts between elements with the same parent level.
    pub(crate) fn element_id_suffix(&self) -> String {
        match self {
            Self::Table { body_rows, .. } => {
                format!("-table-{}-{}", body_rows.start, body_rows.end)
            }
            Self::Code { lines, .. } => format!("-code-{}-{}", lines.start, lines.end),
        }
    }
}

/// 2.2 The row plan is transmitted to `Block::render_virtual_slice` in a bounded slice format; the same entity can be rendered in multiple segments, but the model/selection/IME remains intact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VirtualBlockSlice {
    Table {
        body_rows: std::ops::Range<usize>,
        body_row_count: usize,
        include_header: bool,
        edges: SliceEdges,
    },
    Code {
        lines: std::ops::Range<usize>,
        line_count: usize,
        edges: SliceEdges,
    },
}

/// The basic font color, size, and weight are used for sharing inline visual segments.
#[derive(Clone, Copy)]
pub(crate) struct InlineTextStyle {
    pub(crate) base_color: Hsla,
    pub(crate) font_size: f32,
    pub(crate) font_weight: FontWeight,
}

/// The size and scaling parameters of images within the layout.
#[derive(Clone, Copy)]
pub(super) struct ImageBoxLayout {
    pub(super) max_width: Length,
    pub(super) explicit_width: bool,
    pub(super) max_height: Pixels,
    pub(super) placeholder_height: Pixels,
    pub(super) resize_basis_width: f32,
    pub(super) allow_resize: bool,
}

pub use callout::CalloutVariantPickerStore;
pub(crate) use code::CodeBlockWrapStore;
pub use helpers::rendered_content_inset;
use helpers::*;
pub use html_media::natural_image_frame_width_px;
pub use inline_find::{
    MixedInlineFindHighlight, MixedInlineTextPiece, inline_range_find_highlight,
    split_inline_text_for_find_matches,
};
pub use math::{
    MathPalettePlacement, math_caret_scroll_offset, math_palette_placement, math_palette_radius,
};
pub(crate) use math_toolbar::MathToolbarTabStore;
pub use media_cards::{
    ResolvedMediaPresentation, media_extension_badge, media_icon_path, resolve_media_presentation,
};
pub use rich_selection::HtmlFlowHitSegment;
pub use table_controls::{
    SharedTableFrameState, TableChunkSurfaceMetrics, TableFrameState, TableHeaderHeightCache,
    TableUiOverlayStore, clamped_table_column_pill_left, table_visible_right_edge,
};
