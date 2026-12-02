// @author kongweiguang

//! Markdown 排版与块渲染样式令牌体系。
//!
//! 将字体族、字号、行高、标题层级与各类块元素的间距/圆角从硬编码常量中抽离，
//! 使内置预设（`default` / `editorial` / `compact`）与用户外置样式包可统一驱动渲染。

use serde::{Deserialize, Serialize};

use super::{FontWeightDef, Theme};

#[path = "parts/markdown_style_patch.rs"]
mod patch;
#[path = "parts/markdown_style_pack.rs"]
mod pack;

pub use pack::{MarkdownStylePack, MarkdownStyleRegistry, MarkdownStyleSummary};
pub use patch::{
    HeadingStylePatch, MarkdownBlockPatch, MarkdownLayoutPatch, MarkdownStylePatch,
    MarkdownTypographyPatch,
};

const fn default_heading_line_height() -> f32 {
    1.4
}

/// 单级标题（H1–H6）的排版与间距令牌。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeadingStyleToken {
    /// 标题字号（px）。
    pub size: f32,
    /// 标题行高倍率（缺省回退至 1.4）。
    #[serde(default = "default_heading_line_height")]
    pub line_height: f32,
    /// 标题字重。
    pub weight: FontWeightDef,
    /// 标题上外边距（px）。
    pub margin_top: f32,
    /// 标题下外边距（px）。
    pub margin_bottom: f32,
    /// 是否绘制底部细分隔线。
    pub bottom_border: bool,
}

/// Markdown 正文、标题、代码与上下标排版令牌。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownTypographyTokens {
    /// 正文字体族覆盖（空值沿用宿主默认）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_font_family: Option<String>,
    /// 标题字体族覆盖（空值沿用正文字体）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_font_family: Option<String>,
    /// 代码字体族覆盖（空值沿用等宽默认）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_font_family: Option<String>,
    /// Mermaid 图表字体族覆盖。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mermaid_font_family: Option<String>,
    /// 正文字号（px）。
    pub text_size: f32,
    /// 正文行高倍率。
    pub text_line_height: f32,
    /// 标题行高倍率。
    pub heading_line_height: f32,
    /// 代码块字号（px）。
    pub code_size: f32,
    /// 一级标题样式。
    pub h1: HeadingStyleToken,
    /// 二级标题样式。
    pub h2: HeadingStyleToken,
    /// 三级标题样式。
    pub h3: HeadingStyleToken,
    /// 四级标题样式。
    pub h4: HeadingStyleToken,
    /// 五级标题样式。
    pub h5: HeadingStyleToken,
    /// 六级标题样式。
    pub h6: HeadingStyleToken,
    /// 表格表头字重。
    pub table_header_weight: FontWeightDef,
    /// Callout 标题字重。
    pub callout_title_weight: FontWeightDef,
    /// 上标/下标缩放比例。
    pub script_scale: f32,
    /// 上标/下标基线偏移比例。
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

/// Markdown 页面布局与块级节奏令牌。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownLayoutTokens {
    /// 正文列最大宽度（px）。
    pub content_max_width: f32,
    /// 编辑区外缘内边距（px）。
    pub editor_padding: f32,
    /// 相邻文档块垂直间距（px）。
    pub block_gap: f32,
    /// 列表与引用每层嵌套缩进（px）。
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

/// Markdown 语义块（引用、Callout、代码块、行内代码、表格、公式、图片）渲染参数令牌。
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

/// 完整的 Markdown 样式令牌集合，挂载于 `Theme.markdown_style`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownStyleTokens {
    pub typography: MarkdownTypographyTokens,
    pub layout: MarkdownLayoutTokens,
    pub blocks: MarkdownBlockTokens,
}

impl MarkdownStyleTokens {
    /// 将样式令牌同步应用至 `Theme`，同时更新兼容的 `typography` 与 `dimensions` 镜像字段。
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
