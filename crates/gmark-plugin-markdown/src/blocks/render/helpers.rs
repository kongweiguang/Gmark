// @author kongweiguang

//! Block-level rendering shares styles, placeholders, reference guide lines, width budgets, numbering formats, and HTML calculation styles assistance.

use gmark_ui::i18n::I18nStrings;
use gmark_ui::theme::{Theme, ThemeDimensions};

use super::*;
pub(super) use crate::blocks::element::html_css_color_to_hsla;
use crate::blocks::{Block, ImageRuntime};
#[cfg(feature = "native-html-render")]
use crate::markdown::html::HtmlNode;
pub(super) fn render_image_placeholder(
    runtime: &ImageRuntime,
    width: Length,
    height: Pixels,
    theme: &Theme,
    strings: &I18nStrings,
) -> Stateful<Div> {
    let c = &theme.colors;
    let wb = &c.workbench;
    let d = &theme.dimensions;
    let ms = &theme.markdown_style;
    div()
        .id("image-load-placeholder")
        .w(width)
        .h(height)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(ms.blocks.image_radius))
        .border(px(1.0))
        .border_color(wb.border_subtle)
        .bg(wb.elevated_surface)
        .px(px(d.block_padding_x))
        .text_center()
        .text_size(px(ms.typography.text_size))
        .text_color(wb.text_secondary)
        .child(fallback_image_label(&runtime.alt, strings))
}

pub(super) fn render_image_placeholder_with_retry(
    runtime: &ImageRuntime,
    width: Length,
    height: Pixels,
    theme: &Theme,
    strings: &I18nStrings,
    block: WeakEntity<Block>,
    retry_target: ImageRetryTarget,
) -> AnyElement {
    render_image_placeholder(runtime, width, height, theme, strings)
        .on_click(move |_event, _window, cx| {
            let target = retry_target.clone();
            let _ = block.update(cx, |block, cx| {
                block.request_targeted_image_retry(target, cx);
            });
        })
        .into_any_element()
}

/// Determine whether an independent/HTML image has reached a state where explicit retrying by the
/// local scheduler is possible. Remote images are managed by the GPUI loader, and do not have a
/// local path, so they cannot use local retry mechanisms. Otherwise, empty path targets or infinite
/// loops may occur. Similarly, local images during loading should not be shown with retry options
/// either.
///
/// For placeholders related to preview cards, links, and inline elements, this condition is used to determine whether to bind retry clicks.
pub(super) fn local_image_failure_retryable(runtime: &ImageRuntime) -> bool {
    matches!(&runtime.resolved_source, ImageResolvedSource::Local(_))
        && runtime.asset_key.is_some()
        && runtime.asset_state.error_message().is_some()
        && !runtime.asset_state.is_loading()
}

pub(super) fn render_loading_placeholder(
    runtime: &ImageRuntime,
    width: Length,
    height: Pixels,
    theme: &Theme,
    strings: &I18nStrings,
) -> AnyElement {
    let c = &theme.colors;
    let wb = &c.workbench;
    let d = &theme.dimensions;
    let ms = &theme.markdown_style;
    div()
        .w(width)
        .h(height)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(ms.blocks.image_radius))
        .border(px(1.0))
        .border_color(wb.border_subtle)
        .bg(wb.elevated_surface)
        .px(px(d.block_padding_x))
        .text_center()
        .text_size(px(ms.typography.code_size))
        .text_color(wb.text_secondary)
        .child(if runtime.alt.trim().is_empty() {
            SharedString::from(strings.image_loading_without_alt.clone())
        } else {
            SharedString::from(
                strings
                    .image_loading_with_alt_template
                    .replace("{alt}", &runtime.alt),
            )
        })
        .into_any_element()
}

/// Reference blocks and their sub-blocks are wrapped with a 3px rounded rectangle border on the
/// left side and a soft light background. Continuous reference blocks only include the first block
/// `rounded_tr` and the last block `rounded_br`, eliminating any gaps between the blocks.
pub(super) fn wrap_with_quote_guides(
    content: AnyElement,
    quote_depth: usize,
    grouped_surface: bool,
    quote_edges: (bool, bool),
    theme: &Theme,
) -> AnyElement {
    if quote_depth == 0 {
        return content;
    }

    let c = &theme.colors;
    let d = &theme.dimensions;
    let blocks = &theme.markdown_style.blocks;
    let guide_offset = blocks.quote_padding_left.max(14.0);
    let guide_width = blocks.quote_border_width.max(3.0);
    let total_padding = guide_offset * quote_depth as f32;
    let gutter_inset = if grouped_surface {
        0.0
    } else {
        rendered_content_inset(d)
    };
    let (is_first, is_last) = quote_edges;
    let soft_backdrop = (!grouped_surface).then(|| {
        div()
            .debug_selector(|| "quote-backdrop".to_owned())
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(gutter_inset))
            .right(px(gutter_inset))
            .when(is_first, |this| this.rounded_tr(px(4.0)))
            .when(is_last, |this| this.rounded_br(px(4.0)))
            .bg(c.workbench.control_surface.opacity(0.28))
    });

    div()
        .w_full()
        .min_w(px(0.0))
        .relative()
        .pl(px(total_padding))
        .py(px(blocks.quote_padding_y.max(4.0)))
        .children(soft_backdrop)
        .child(content)
        .children((0..quote_depth).map(|level| {
            let bar_color = if level == 0 {
                c.border_quote
            } else {
                c.border_quote.opacity(0.72)
            };
            div()
                .debug_selector(move || format!("quote-guide-{level}"))
                .absolute()
                .top_0()
                .bottom_0()
                // The reference line starts from the left anchor point of the unified content column, aligning precisely with the regular paragraphs and maintaining a smooth connection between them.
                .left(px(gutter_inset + guide_offset * level as f32))
                .w(px(guide_width))
                .when(is_first, |this| this.rounded_t(px(guide_width / 2.0)))
                .when(is_last, |this| this.rounded_b(px(guide_width / 2.0)))
                .bg(bar_color)
        }))
        .into_any_element()
}

/// Unify the emphasis color and background of the Callout semantic tokens from `ThemeColors`,
/// maintaining a single source of truth for exported and shell groups. This prevents conflicts in
/// `Note`/`Important` themes under blue emphasis colors, as they may reuse `workbench.accent` for
/// different purposes.
pub(super) fn callout_accent_and_background(
    variant: crate::blocks::CalloutVariant,
    theme: &Theme,
) -> (Hsla, Hsla) {
    let c = &theme.colors;
    match variant {
        crate::blocks::CalloutVariant::Note => (c.callout_note_border, c.callout_note_bg),
        crate::blocks::CalloutVariant::Tip => (c.callout_tip_border, c.callout_tip_bg),
        crate::blocks::CalloutVariant::Important => {
            (c.callout_important_border, c.callout_important_bg)
        }
        crate::blocks::CalloutVariant::Warning => (c.callout_warning_border, c.callout_warning_bg),
        crate::blocks::CalloutVariant::Caution => (c.callout_caution_border, c.callout_caution_bg),
    }
}

pub(super) fn visible_quote_guides(block: &Block) -> usize {
    block.visible_quote_depth
}

/// The reference to the "boundary" and "reference" should be translated as follows: The reference
/// to the "boundary" refers to the boundaries of the visible surfaces at the root level. The
/// "interactive gutter" belongs to the "shell" category, and it is not allowed to change the
/// boundaries of entities such as tables, code, and reference lines.
pub fn rendered_content_inset(d: &ThemeDimensions) -> f32 {
    d.block_padding_x + crate::blocks::slash_command::BLOCK_GUTTER_TEXT_RESERVE
}

pub(super) fn block_content_insets(
    rendered_inset: f32,
    nested_indent_total: f32,
    grouped_surface: bool,
) -> (f32, f32) {
    // The footnote container already provides horizontal spacing, and the inner blocks only maintain semantic indentation to avoid double padding.
    let surface_inset = if grouped_surface { 0.0 } else { rendered_inset };
    (surface_inset + nested_indent_total, surface_inset)
}

pub(super) fn effective_table_width(
    block: &Block,
    viewport_width: f32,
    d: &ThemeDimensions,
) -> f32 {
    container_image_width_budget(block, viewport_width, d)
        .max((d.table_cell_padding_x * 2.0 + 80.0).max(120.0))
}

pub(super) fn container_image_width_budget(
    block: &Block,
    viewport_width: f32,
    d: &ThemeDimensions,
) -> f32 {
    let centered_width = gmark_ui::centered_column_width(viewport_width, d);
    let visible_quote_guides = visible_quote_guides(block);
    let quote_inset = d.quote_padding_left * visible_quote_guides as f32;
    let callout_inset = if block.callout_depth > 0 {
        (d.callout_padding_x + 2.0) * 2.0 + 2.0
    } else {
        0.0
    };

    centered_width
        - rendered_content_inset(d) * 2.0
        - d.nested_block_indent * block.render_depth as f32
        - quote_inset
        - callout_inset
}

pub(super) fn effective_image_width(
    block: &Block,
    viewport_width: f32,
    d: &ThemeDimensions,
) -> f32 {
    container_image_width_budget(block, viewport_width, d).max(160.0)
}

pub(super) fn effective_list_item_image_width(
    block: &Block,
    viewport_width: f32,
    d: &ThemeDimensions,
) -> f32 {
    let marker_width = match block.kind() {
        BlockKind::BulletedListItem => d.list_marker_width,
        BlockKind::TaskListItem { .. } => d.list_marker_width.max(d.task_checkbox_size),
        BlockKind::NumberedListItem => d.ordered_list_marker_width,
        BlockKind::HeadingListItem {
            marker: crate::blocks::HeadingListMarker::Numbered,
            ..
        } => d.ordered_list_marker_width,
        _ => 0.0,
    };
    (container_image_width_budget(block, viewport_width, d) - marker_width - d.list_marker_gap)
        .max(160.0)
}

/// Returns a human-readable list ordinal: numbers at depth 0, lowercase
/// letters at depth 1, and unicode roman numerals at depth 2+.
pub(super) fn numbered_list_marker(depth: usize, ordinal: usize) -> String {
    match depth {
        0 => format!("{ordinal}."),
        1 => format!("{}.", alphabetic_list_marker(ordinal)),
        _ => format!("{}.", roman_list_marker(ordinal)),
    }
}

/// Expands beyond 26 by wrapping: a...z, a1...z1, a2...z2, ...
pub(super) fn alphabetic_list_marker(ordinal: usize) -> String {
    const ALPHABET: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";

    let ordinal = ordinal.max(1);
    if ordinal <= ALPHABET.len() {
        return char::from(ALPHABET[ordinal - 1]).to_string();
    }

    let wrapped = ordinal - (ALPHABET.len() + 1);
    let letter = char::from(ALPHABET[wrapped % ALPHABET.len()]);
    let suffix = wrapped + 1;
    format!("{letter}{suffix}")
}

/// Converts an ASCII roman numeral string to its unicode ligature equivalents
/// where possible (for example, "III" to a single roman numeral glyph).
pub(super) fn roman_list_marker(ordinal: usize) -> String {
    let ascii = ascii_roman_numeral(ordinal.max(1));
    let mut index = 0;
    let mut marker = String::new();

    while index < ascii.len() {
        let remaining = &ascii[index..];
        if let Some((token_len, token)) = roman_unicode_token(remaining) {
            marker.push_str(token);
            index += token_len;
        } else {
            break;
        }
    }

    marker
}

pub(super) fn ascii_roman_numeral(mut ordinal: usize) -> String {
    const MAP: &[(usize, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];

    let mut result = String::new();
    for (value, symbol) in MAP {
        while ordinal >= *value {
            result.push_str(symbol);
            ordinal -= *value;
        }
    }
    result
}

pub(super) fn roman_unicode_token(remaining: &str) -> Option<(usize, &'static str)> {
    const TOKENS: &[(&str, &str)] = &[
        ("XII", "\u{216B}"),
        ("XI", "\u{216A}"),
        ("IX", "\u{2168}"),
        ("VIII", "\u{2167}"),
        ("VII", "\u{2166}"),
        ("VI", "\u{2165}"),
        ("IV", "\u{2163}"),
        ("III", "\u{2162}"),
        ("II", "\u{2161}"),
        ("I", "\u{2160}"),
        ("V", "\u{2164}"),
        ("X", "\u{2169}"),
        ("L", "\u{216C}"),
        ("C", "\u{216D}"),
        ("D", "\u{216E}"),
        ("M", "\u{216F}"),
    ];

    TOKENS.iter().find_map(|(ascii, unicode)| {
        remaining
            .starts_with(ascii)
            .then_some((ascii.len(), *unicode))
    })
}

#[cfg(feature = "native-html-render")]
pub(super) fn html_children_text(node: &HtmlNode) -> String {
    if node.children.is_empty() {
        return node.raw_source.clone();
    }

    let mut text = String::new();
    for child in &node.children {
        if child.tag_name == "br" {
            text.push('\n');
        } else {
            text.push_str(&html_children_text(child));
        }
    }
    text
}

#[cfg(feature = "native-html-render")]
#[derive(Clone, Copy, Debug)]
pub(super) struct HtmlComputedStyle {
    pub(super) color: Hsla,
    pub(super) font_size: f32,
    pub(super) root_font_size: f32,
}

#[cfg(feature = "native-html-render")]
#[derive(Clone, Copy, Debug)]
pub(super) struct HtmlNodeVisualStyle {
    pub(super) computed: HtmlComputedStyle,
    pub(super) background: Option<Hsla>,
}

#[cfg(feature = "native-html-render")]
impl HtmlComputedStyle {
    pub(super) fn root(theme: &Theme) -> Self {
        Self {
            color: theme.colors.text_default,
            font_size: theme.typography.text_size,
            root_font_size: theme.typography.text_size,
        }
    }
}

#[cfg(feature = "native-html-render")]
pub(super) fn html_node_visual_style(
    node: &HtmlNode,
    parent: HtmlComputedStyle,
    theme: &Theme,
) -> HtmlNodeVisualStyle {
    let c = &theme.colors;
    let typo = &theme.markdown_style.typography;
    let mut computed = parent;
    let mut background = None;

    match node.tag_name.as_str() {
        "a" => computed.color = c.text_link,
        "blockquote" => computed.color = c.text_quote,
        "code" | "kbd" => {
            computed.color = c.inline_code_text;
            computed.font_size = typo.code_size;
            background = Some(c.inline_code_bg);
        }
        "pre" => {
            computed.color = c.code_text;
            computed.font_size = typo.code_size;
            background = Some(c.code_bg);
        }
        "mark" => background = Some(c.highlight_bg),
        "figcaption" => {
            computed.color = c.image_caption_text;
            computed.font_size = typo.code_size;
        }
        "small" | "sup" | "sub" => {
            computed.font_size = (computed.font_size * typo.script_scale).max(8.0);
        }
        "th" => background = Some(c.table_header_bg),
        "td" => background = Some(c.table_cell_bg),
        _ => {}
    }

    let inline_style = style_for_node(node);
    if let Some(color) = inline_style.color {
        computed.color = html_css_color_to_hsla(color, computed.color);
    }
    if let Some(font_size) = inline_style.font_size {
        computed.font_size = font_size.resolve(computed.font_size, computed.root_font_size);
    }
    if let Some(color) = inline_style.background_color {
        background = Some(html_css_color_to_hsla(color, computed.color));
    }

    HtmlNodeVisualStyle {
        computed,
        background,
    }
}

pub(super) fn inline_word_chunks(text: &str, code: bool, has_background: bool) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    if code || has_background {
        return vec![text];
    }
    text.split_inclusive(char::is_whitespace).collect()
}
