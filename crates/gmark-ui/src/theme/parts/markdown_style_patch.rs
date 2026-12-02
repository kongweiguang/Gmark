// @author kongweiguang

//! Markdown 样式局部补丁结构，供 `MarkdownStylePack` 与内嵌于 `ThemePack` 的样式覆写复用。

use serde::{Deserialize, Serialize};

use super::{
    HeadingStyleToken, MarkdownBlockTokens, MarkdownLayoutTokens, MarkdownStyleTokens,
    MarkdownTypographyTokens,
};
use crate::theme::FontWeightDef;

macro_rules! copy_some_fields {
    ($src:expr, $dst:expr, [$($field:ident),+ $(,)?]) => {
        $(if let Some(v) = $src.$field { $dst.$field = v; })+
    };
}

/// 单级标题的可选覆写补丁。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HeadingStylePatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weight: Option<FontWeightDef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_top: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin_bottom: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bottom_border: Option<bool>,
}

impl HeadingStylePatch {
    fn from_token(token: &HeadingStyleToken) -> Self {
        Self {
            size: Some(token.size),
            weight: Some(token.weight.clone()),
            margin_top: Some(token.margin_top),
            margin_bottom: Some(token.margin_bottom),
            bottom_border: Some(token.bottom_border),
        }
    }

    fn apply_to(&self, target: &mut HeadingStyleToken) {
        copy_some_fields!(self, target, [size, margin_top, margin_bottom, bottom_border]);
        if let Some(ref v) = self.weight {
            target.weight = v.clone();
        }
    }
}

/// 排版令牌的可选覆写补丁。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownTypographyPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mermaid_font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_line_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading_line_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h1: Option<HeadingStylePatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h2: Option<HeadingStylePatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h3: Option<HeadingStylePatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h4: Option<HeadingStylePatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h5: Option<HeadingStylePatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h6: Option<HeadingStylePatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_header_weight: Option<FontWeightDef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_title_weight: Option<FontWeightDef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_offset: Option<f32>,
}

impl MarkdownTypographyPatch {
    pub(super) fn from_tokens(tokens: &MarkdownTypographyTokens) -> Self {
        Self {
            body_font_family: tokens.body_font_family.clone(),
            heading_font_family: tokens.heading_font_family.clone(),
            code_font_family: tokens.code_font_family.clone(),
            mermaid_font_family: tokens.mermaid_font_family.clone(),
            text_size: Some(tokens.text_size),
            text_line_height: Some(tokens.text_line_height),
            heading_line_height: Some(tokens.heading_line_height),
            code_size: Some(tokens.code_size),
            h1: Some(HeadingStylePatch::from_token(&tokens.h1)),
            h2: Some(HeadingStylePatch::from_token(&tokens.h2)),
            h3: Some(HeadingStylePatch::from_token(&tokens.h3)),
            h4: Some(HeadingStylePatch::from_token(&tokens.h4)),
            h5: Some(HeadingStylePatch::from_token(&tokens.h5)),
            h6: Some(HeadingStylePatch::from_token(&tokens.h6)),
            table_header_weight: Some(tokens.table_header_weight.clone()),
            callout_title_weight: Some(tokens.callout_title_weight.clone()),
            script_scale: Some(tokens.script_scale),
            script_offset: Some(tokens.script_offset),
        }
    }

    pub(super) fn apply_to(&self, target: &mut MarkdownTypographyTokens) {
        if let Some(ref v) = self.body_font_family {
            target.body_font_family = Some(v.clone());
        }
        if let Some(ref v) = self.heading_font_family {
            target.heading_font_family = Some(v.clone());
        }
        if let Some(ref v) = self.code_font_family {
            target.code_font_family = Some(v.clone());
        }
        if let Some(ref v) = self.mermaid_font_family {
            target.mermaid_font_family = Some(v.clone());
        }
        copy_some_fields!(
            self,
            target,
            [
                text_size,
                text_line_height,
                heading_line_height,
                code_size,
                script_scale,
                script_offset,
            ]
        );
        if let Some(ref p) = self.h1 {
            p.apply_to(&mut target.h1);
        }
        if let Some(ref p) = self.h2 {
            p.apply_to(&mut target.h2);
        }
        if let Some(ref p) = self.h3 {
            p.apply_to(&mut target.h3);
        }
        if let Some(ref p) = self.h4 {
            p.apply_to(&mut target.h4);
        }
        if let Some(ref p) = self.h5 {
            p.apply_to(&mut target.h5);
        }
        if let Some(ref p) = self.h6 {
            p.apply_to(&mut target.h6);
        }
        if let Some(ref v) = self.table_header_weight {
            target.table_header_weight = v.clone();
        }
        if let Some(ref v) = self.callout_title_weight {
            target.callout_title_weight = v.clone();
        }
    }
}

/// 布局令牌的可选覆写补丁。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownLayoutPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_max_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor_padding: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_gap: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nested_block_indent: Option<f32>,
}

impl MarkdownLayoutPatch {
    pub(super) fn from_tokens(tokens: &MarkdownLayoutTokens) -> Self {
        Self {
            content_max_width: Some(tokens.content_max_width),
            editor_padding: Some(tokens.editor_padding),
            block_gap: Some(tokens.block_gap),
            nested_block_indent: Some(tokens.nested_block_indent),
        }
    }

    pub(super) fn apply_to(&self, target: &mut MarkdownLayoutTokens) {
        copy_some_fields!(
            self,
            target,
            [
                content_max_width,
                editor_padding,
                block_gap,
                nested_block_indent,
            ]
        );
    }
}

/// 块级参数的可选覆写补丁。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownBlockPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_border_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_padding_left: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote_padding_y: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_padding_x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_padding_y: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_body_gap: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_border_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_header_gap: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callout_header_margin_bottom: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_block_padding_x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_block_padding_y: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_block_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_block_line_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_code_pad_x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_code_pad_y: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inline_code_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_cell_padding_x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_cell_padding_y: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_cell_min_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_border_width: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub math_inline_pad_x: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub math_block_padding_y: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub math_block_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub math_font_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_radius: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_root_max_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_cell_max_height: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_caption_gap: Option<f32>,
}

impl MarkdownBlockPatch {
    pub(super) fn from_tokens(t: &MarkdownBlockTokens) -> Self {
        Self {
            quote_border_width: Some(t.quote_border_width),
            quote_padding_left: Some(t.quote_padding_left),
            quote_padding_y: Some(t.quote_padding_y),
            callout_padding_x: Some(t.callout_padding_x),
            callout_padding_y: Some(t.callout_padding_y),
            callout_body_gap: Some(t.callout_body_gap),
            callout_radius: Some(t.callout_radius),
            callout_border_width: Some(t.callout_border_width),
            callout_header_gap: Some(t.callout_header_gap),
            callout_header_margin_bottom: Some(t.callout_header_margin_bottom),
            code_block_padding_x: Some(t.code_block_padding_x),
            code_block_padding_y: Some(t.code_block_padding_y),
            code_block_radius: Some(t.code_block_radius),
            code_block_line_height: Some(t.code_block_line_height),
            inline_code_pad_x: Some(t.inline_code_pad_x),
            inline_code_pad_y: Some(t.inline_code_pad_y),
            inline_code_radius: Some(t.inline_code_radius),
            table_cell_padding_x: Some(t.table_cell_padding_x),
            table_cell_padding_y: Some(t.table_cell_padding_y),
            table_cell_min_height: Some(t.table_cell_min_height),
            table_radius: Some(t.table_radius),
            table_border_width: Some(t.table_border_width),
            math_inline_pad_x: Some(t.math_inline_pad_x),
            math_block_padding_y: Some(t.math_block_padding_y),
            math_block_radius: Some(t.math_block_radius),
            math_font_scale: Some(t.math_font_scale),
            image_radius: Some(t.image_radius),
            image_root_max_height: Some(t.image_root_max_height),
            image_cell_max_height: Some(t.image_cell_max_height),
            image_caption_gap: Some(t.image_caption_gap),
        }
    }

    pub(super) fn apply_to(&self, target: &mut MarkdownBlockTokens) {
        copy_some_fields!(
            self,
            target,
            [
                quote_border_width,
                quote_padding_left,
                quote_padding_y,
                callout_padding_x,
                callout_padding_y,
                callout_body_gap,
                callout_radius,
                callout_border_width,
                callout_header_gap,
                callout_header_margin_bottom,
                code_block_padding_x,
                code_block_padding_y,
                code_block_radius,
                code_block_line_height,
                inline_code_pad_x,
                inline_code_pad_y,
                inline_code_radius,
                table_cell_padding_x,
                table_cell_padding_y,
                table_cell_min_height,
                table_radius,
                table_border_width,
                math_inline_pad_x,
                math_block_padding_y,
                math_block_radius,
                math_font_scale,
                image_radius,
                image_root_max_height,
                image_cell_max_height,
                image_caption_gap,
            ]
        );
    }
}

/// 可内嵌于 `ThemePack` 或独立于 `MarkdownStylePack` 的局部样式补丁。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MarkdownStylePatch {
    pub typography: MarkdownTypographyPatch,
    pub layout: MarkdownLayoutPatch,
    pub blocks: MarkdownBlockPatch,
}

impl MarkdownStylePatch {
    /// 从完整令牌构造全量补丁，供标准导出使用。
    #[must_use]
    pub fn from_tokens(tokens: &MarkdownStyleTokens) -> Self {
        Self {
            typography: MarkdownTypographyPatch::from_tokens(&tokens.typography),
            layout: MarkdownLayoutPatch::from_tokens(&tokens.layout),
            blocks: MarkdownBlockPatch::from_tokens(&tokens.blocks),
        }
    }

    /// 将当前非空覆写字段合并到目标令牌。
    pub fn apply_to(&self, target: &mut MarkdownStyleTokens) {
        self.typography.apply_to(&mut target.typography);
        self.layout.apply_to(&mut target.layout);
        self.blocks.apply_to(&mut target.blocks);
    }
}
