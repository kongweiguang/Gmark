// @author kongweiguang

//! A token system for Markdown formatting and block rendering styles.
//!
//! Extract the font families, font sizes, row heights, heading levels, and the spacing/corners of
//! various block elements from hard-coded constants. This allows the built-in presets (`default`,
//! `editorial`, `compact`) to be uniformly driven by user-defined style packages.

use serde::{Deserialize, Serialize};

use super::{FontWeightDef, Theme};

#[path = "defs/markdown_style_pack.rs"]
mod pack;
#[path = "defs/markdown_style_patch.rs"]
mod patch;

pub use pack::{MarkdownStylePack, MarkdownStyleRegistry, MarkdownStyleSummary};
pub use patch::{
    HeadingStylePatch, MarkdownBlockPatch, MarkdownLayoutPatch, MarkdownStylePatch,
    MarkdownTypographyPatch,
};

const fn default_heading_line_height() -> f32 {
    1.4
}

/// The formatting and spacing for H1-H6 headings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeadingStyleToken {
    /// Heading font size (px).
    pub size: f32,
    /// Heading row height ratio (default fallback to 1.4).
    #[serde(default = "default_heading_line_height")]
    pub line_height: f32,
    /// Heading font weight.
    pub weight: FontWeightDef,
    /// Heading margin (px).
    pub margin_top: f32,
    /// The margin outside the heading (in pixels).
    pub margin_bottom: f32,
    /// Whether to draw the bottom subdivision lines.
    pub bottom_border: bool,
}

/// Token for formatting markdown text, headings, code, and superscripts/subscriptions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownTypographyTokens {
    /// The font family of the main text is overwritten (default settings of the host will be used if there is no value).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_font_family: Option<String>,
    /// Overwrite the heading font family (empty values will use the text font).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_font_family: Option<String>,
    /// Code font family overwrite (default: using equal-width characters if empty).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_font_family: Option<String>,
    /// Overwrite the Mermaid chart font family.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mermaid_font_family: Option<String>,
    /// Actual font size in pixels.
    pub text_size: f32,
    /// Text row height ratio.
    pub text_line_height: f32,
    /// Heading row height ratio.
    pub heading_line_height: f32,
    /// Code block font size (px).
    pub code_size: f32,
    /// Heading style.
    pub h1: HeadingStyleToken,
    /// Secondary heading style.
    pub h2: HeadingStyleToken,
    /// Third-level heading style.
    pub h3: HeadingStyleToken,
    /// Level-4 heading style.
    pub h4: HeadingStyleToken,
    /// Level 5 heading style.
    pub h5: HeadingStyleToken,
    /// Level 6 heading style.
    pub h6: HeadingStyleToken,
    /// Table header text repetition.
    pub table_header_weight: FontWeightDef,
    /// Heading font weight.
    pub callout_title_weight: FontWeightDef,
    /// Superscript/subscript scaling ratio.
    pub script_scale: f32,
    /// The ratio of the baseline offset for superscripts/subscripts.
    pub script_offset: f32,
}

impl Default for MarkdownTypographyTokens {
    fn default() -> Self {
        Self {
            body_font_family: None,
            heading_font_family: None,
            code_font_family: None,
            mermaid_font_family: None,
            text_size: 16.0,
            text_line_height: 1.625,
            heading_line_height: 1.4,
            code_size: 15.0,
            h1: HeadingStyleToken {
                size: 26.0,
                line_height: 1.35,
                weight: FontWeightDef::Bold,
                margin_top: 26.0,
                margin_bottom: 10.0,
                bottom_border: false,
            },
            h2: HeadingStyleToken {
                size: 22.0,
                line_height: 1.38,
                weight: FontWeightDef::Bold,
                margin_top: 22.0,
                margin_bottom: 8.0,
                bottom_border: false,
            },
            h3: HeadingStyleToken {
                size: 20.0,
                line_height: 1.4,
                weight: FontWeightDef::Semibold,
                margin_top: 20.0,
                margin_bottom: 8.0,
                bottom_border: false,
            },
            h4: HeadingStyleToken {
                size: 18.0,
                line_height: 1.4,
                weight: FontWeightDef::Semibold,
                margin_top: 18.0,
                margin_bottom: 8.0,
                bottom_border: false,
            },
            h5: HeadingStyleToken {
                size: 16.0,
                line_height: 1.45,
                weight: FontWeightDef::Semibold,
                margin_top: 16.0,
                margin_bottom: 6.0,
                bottom_border: false,
            },
            h6: HeadingStyleToken {
                size: 15.0,
                line_height: 1.45,
                weight: FontWeightDef::Semibold,
                margin_top: 14.0,
                margin_bottom: 6.0,
                bottom_border: false,
            },
            table_header_weight: FontWeightDef::Semibold,
            callout_title_weight: FontWeightDef::Semibold,
            script_scale: 0.72,
            script_offset: 0.35,
        }
    }
}

/// Markdown page layout and block-level rhythm tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownLayoutTokens {
    /// The maximum width of the text area (in px).
    pub content_max_width: f32,
    /// Border padding around the edit area (in pixels).
    pub editor_padding: f32,
    /// The vertical spacing between adjacent document blocks (in pixels).
    pub block_gap: f32,
    /// The list and reference layers are nested with an indent of (px).
    pub nested_block_indent: f32,
}

impl Default for MarkdownLayoutTokens {
    fn default() -> Self {
        Self {
            content_max_width: 1200.0,
            editor_padding: 24.0,
            block_gap: 6.0,
            nested_block_indent: 20.0,
        }
    }
}

/// Markdown semantic block (reference, callout, code block, inline code, table, formula, image) render parameters token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownBlockTokens {
    pub quote_border_width: f32,
    pub quote_padding_left: f32,
    pub quote_padding_y: f32,
    pub callout_padding_x: f32,
    pub callout_padding_y: f32,
    pub callout_body_gap: f32,
    pub callout_radius: f32,
    pub callout_border_width: f32,
    pub callout_header_gap: f32,
    pub callout_header_margin_bottom: f32,
    pub code_block_padding_x: f32,
    pub code_block_padding_y: f32,
    pub code_block_radius: f32,
    pub code_block_line_height: f32,
    pub inline_code_pad_x: f32,
    pub inline_code_pad_y: f32,
    pub inline_code_radius: f32,
    pub table_cell_padding_x: f32,
    pub table_cell_padding_y: f32,
    pub table_cell_min_height: f32,
    pub table_radius: f32,
    pub table_border_width: f32,
    pub math_inline_pad_x: f32,
    pub math_block_padding_y: f32,
    pub math_block_radius: f32,
    pub math_font_scale: f32,
    pub image_radius: f32,
    pub image_root_max_height: f32,
    pub image_cell_max_height: f32,
    pub image_caption_gap: f32,
}

impl Default for MarkdownBlockTokens {
    fn default() -> Self {
        Self {
            quote_border_width: 3.0,
            quote_padding_left: 12.0,
            quote_padding_y: 4.0,
            callout_padding_x: 14.0,
            callout_padding_y: 10.0,
            callout_body_gap: 8.0,
            callout_radius: 10.0,
            callout_border_width: 4.0,
            callout_header_gap: 6.0,
            callout_header_margin_bottom: 6.0,
            code_block_padding_x: 12.0,
            code_block_padding_y: 8.0,
            code_block_radius: 8.0,
            code_block_line_height: 1.5,
            inline_code_pad_x: 3.0,
            inline_code_pad_y: 1.0,
            inline_code_radius: 4.0,
            table_cell_padding_x: 10.0,
            table_cell_padding_y: 8.0,
            table_cell_min_height: 42.0,
            table_radius: 6.0,
            table_border_width: 1.0,
            math_inline_pad_x: 2.0,
            math_block_padding_y: 12.0,
            math_block_radius: 8.0,
            math_font_scale: 1.05,
            image_radius: 12.0,
            image_root_max_height: 420.0,
            image_cell_max_height: 180.0,
            image_caption_gap: 8.0,
        }
    }
}

/// A complete set of Markdown-style tokens, mounted at `Theme.markdown_style`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownStyleTokens {
    pub typography: MarkdownTypographyTokens,
    pub layout: MarkdownLayoutTokens,
    pub blocks: MarkdownBlockTokens,
}

impl MarkdownStyleTokens {
    /// Apply the style token to `Theme` simultaneously, and update the compatible `typography` and `dimensions` image fields.
    pub fn apply_to_theme(&self, theme: &mut Theme) {
        theme.markdown_style = self.clone();

        let typo = &self.typography;
        theme.typography.text_size = typo.text_size;
        theme.typography.text_line_height = typo.text_line_height;
        theme.typography.code_size = typo.code_size;
        theme.typography.h1_size = typo.h1.size;
        theme.typography.h1_weight = typo.h1.weight.clone();
        theme.typography.h2_size = typo.h2.size;
        theme.typography.h2_weight = typo.h2.weight.clone();
        theme.typography.h3_size = typo.h3.size;
        theme.typography.h3_weight = typo.h3.weight.clone();
        theme.typography.h4_size = typo.h4.size;
        theme.typography.h4_weight = typo.h4.weight.clone();
        theme.typography.h5_size = typo.h5.size;
        theme.typography.h5_weight = typo.h5.weight.clone();
        theme.typography.h6_size = typo.h6.size;
        theme.typography.h6_weight = typo.h6.weight.clone();

        let layout = &self.layout;
        theme.dimensions.centered_max_width = layout.content_max_width;
        theme.dimensions.editor_padding = layout.editor_padding;
        theme.dimensions.block_gap = layout.block_gap;
        theme.dimensions.nested_block_indent = layout.nested_block_indent;

        let blocks = &self.blocks;
        theme.dimensions.quote_border_width = blocks.quote_border_width;
        theme.dimensions.quote_padding_left = blocks.quote_padding_left;
        theme.dimensions.callout_padding_x = blocks.callout_padding_x;
        theme.dimensions.callout_padding_y = blocks.callout_padding_y;
        theme.dimensions.callout_body_gap = blocks.callout_body_gap;
        theme.dimensions.callout_radius = blocks.callout_radius;
        theme.dimensions.callout_border_width = blocks.callout_border_width;
        theme.dimensions.callout_header_gap = blocks.callout_header_gap;
        theme.dimensions.callout_header_margin_bottom = blocks.callout_header_margin_bottom;
        theme.dimensions.code_block_padding_x = blocks.code_block_padding_x;
        theme.dimensions.code_block_padding_y = blocks.code_block_padding_y;
        theme.dimensions.code_bg_pad_x = blocks.inline_code_pad_x;
        theme.dimensions.code_bg_pad_y = blocks.inline_code_pad_y;
        theme.dimensions.code_bg_radius = blocks.inline_code_radius;
        theme.dimensions.table_cell_padding_x = blocks.table_cell_padding_x;
        theme.dimensions.table_cell_padding_y = blocks.table_cell_padding_y;
        theme.dimensions.table_cell_min_height = blocks.table_cell_min_height;
        theme.dimensions.image_radius = blocks.image_radius;
        theme.dimensions.image_root_max_height = blocks.image_root_max_height;
        theme.dimensions.image_cell_max_height = blocks.image_cell_max_height;
        theme.dimensions.image_caption_gap = blocks.image_caption_gap;
    }
}
