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
use super::{
    Block, BlockDragPayload, BlockDropPlacement, BlockEvent, BlockKind, ImageResolvedSource,
    ImageRuntime, MermaidViewMode,
};
#[cfg(feature = "native-html-render")]
use crate::markdown::html::{
    HtmlDocument, HtmlNode, attr_value, parse_html_image_block, style_for_node,
};
#[cfg(feature = "native-html-render")]
use crate::markdown::image::resolve_image_source;
use crate::markdown::image::{TableCellInlineImageSegment, parse_table_cell_inline_images};
use crate::markdown::table::{
    TableAxisHighlight, TableAxisKind, TableAxisMarker, TableColumnLayout,
};
use crate::render::latex::{
    display_math_font_size, parse_display_math_source, render_display_math_svg,
};
use crate::render::mermaid::{
    MermaidThemePalette, parse_mermaid_fence_source, render_mermaid_svg_for_display_with_palette,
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
    let selector = bulleted_list_marker_selector(depth);
    let marker = div()
        .debug_selector(move || selector.to_owned())
        .flex_shrink_0();
    match depth % 3 {
        0 => marker.size(px(5.0)).rounded(px(2.5)).bg(color),
        1 => marker
            .size(px(6.0))
            .rounded(px(3.0))
            .border(px(1.0))
            .border_color(color),
        _ => marker
            .size(px(6.0))
            .rounded(px(1.0))
            .border(px(1.0))
            .border_color(color),
    }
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

pub(super) fn column_axis_gutter_visible(
    preview_marker: Option<TableAxisMarker>,
    selected_marker: Option<TableAxisMarker>,
) -> bool {
    matches!(
        preview_marker,
        Some(TableAxisMarker {
            kind: TableAxisKind::Column,
            ..
        })
    ) || matches!(
        selected_marker,
        Some(TableAxisMarker {
            kind: TableAxisKind::Column,
            ..
        })
    )
}

/// Makes a row-axis highlight color more opaque (more solid, still translucent)
/// for the header row, keeping the theme's hue so the header handle reads as a
/// stronger version of the body-row handles in whatever colors the theme uses.
pub(super) fn header_axis_emphasis(color: Hsla) -> Hsla {
    Hsla {
        a: color.a + (1.0 - color.a) * 0.5,
        ..color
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
    let vertical_padding = block_padding_y.max(6.0);
    let canvas_height =
        mermaid_preview_canvas_height(display_height, vertical_padding, content_height);
    let image = img(rendered.path.clone())
        // 失败态会保留上一次成功的 SVG；使用父级宽度并以缓存宽度为上限，
        // 让旧视口生成的图片收缩而不反向撑宽当前工作台。
        .w_full()
        .max_w(px(display_width))
        .h(px(display_height))
        .object_fit(ObjectFit::Contain);

    div()
        .id("mermaid-rendered-content")
        .debug_selector(|| "mermaid-rendered-content".to_owned())
        .w_full()
        .h(px(canvas_height))
        .min_w(px(0.0))
        .max_w(Length::Definite(relative(1.0)))
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .py(px(vertical_padding))
        .child(image)
        .into_any_element()
}

pub(super) fn mermaid_preview_canvas_height(
    display_height: f32,
    vertical_padding: f32,
    viewport_height: f32,
) -> f32 {
    // 竖向长图必须保留可阅读尺寸，由外层预览窗滚动；不能为了塞进一屏再次缩成缩略图。
    (display_height.max(1.0) + 2.0 * vertical_padding.max(0.0)).max(viewport_height.max(1.0))
}

pub(super) const MERMAID_NARROW_BREAKPOINT: f32 = 640.0;
pub(super) const MERMAID_CONTENT_MIN_HEIGHT: f32 = 360.0;
pub(super) const MERMAID_SPLIT_WIDE_MIN_HEIGHT: f32 = 420.0;
pub(super) const MERMAID_SPLIT_NARROW_MIN_HEIGHT: f32 = 280.0;
pub(super) const MERMAID_SPLIT_NARROW_MAX_HEIGHT: f32 = 360.0;
pub(super) const MERMAID_WORKBENCH_MIN_MAX_HEIGHT: f32 = 420.0;
pub(super) const MERMAID_WORKBENCH_MAX_HEIGHT: f32 = 760.0;
pub(super) const MERMAID_PREVIEW_MAX_VIEWPORT_RATIO: f32 = 1.5;
pub(super) const MERMAID_PREVIEW_MIN_MAX_HEIGHT: f32 = 720.0;
pub(super) const MERMAID_PREVIEW_MAX_HEIGHT: f32 = 1_440.0;
pub(super) const MERMAID_PREVIEW_VERTICAL_INSET: f32 = 24.0;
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
    // 工作台不再凭模式固定高度：短内容维持紧凑，长图/长源码仅扩展到窗口可读上限，
    // 再交给各自面板滚动。成功 SVG 即使正在重渲染或本次失败也会继续参与计算，避免闪烁。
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
mod heading;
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
mod math;
mod math_source;
mod math_toolbar;
mod math_visual;
mod media_cards;
mod mermaid;
mod resource;
pub(crate) mod rich_selection;
pub(crate) mod selectable_elements;
mod table;
mod table_rows;
mod task;
mod view;
mod view_content;

/// 块级渲染方法共享的主题与本地化环境。
#[derive(Clone, Copy)]
pub(super) struct BlockRenderEnv<'a> {
    pub(super) theme: &'a Theme,
    pub(super) strings: &'a I18nStrings,
}

/// 行内视觉分段共享的基础字色、字号与字重。
#[derive(Clone, Copy)]
pub(super) struct InlineTextStyle {
    pub(super) base_color: Hsla,
    pub(super) font_size: f32,
    pub(super) font_weight: FontWeight,
}

/// 独立/列表项内图片的尺寸与缩放布局参数。
#[derive(Clone, Copy)]
pub(super) struct ImageBoxLayout {
    pub(super) max_width: Length,
    pub(super) explicit_width: bool,
    pub(super) max_height: Pixels,
    pub(super) placeholder_height: Pixels,
    pub(super) resize_basis_width: f32,
    pub(super) allow_resize: bool,
}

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
pub use media_cards::{
    ResolvedMediaPresentation, media_extension_badge, media_icon_path, resolve_media_presentation,
};
pub use rich_selection::HtmlFlowHitSegment;
