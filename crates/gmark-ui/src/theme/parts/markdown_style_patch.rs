// @author kongweiguang

//! Markdown 样式局部补丁结构，供 `MarkdownStylePack` 与内嵌于 `ThemePack` 的样式覆写复用。

use serde::{Deserialize, Serialize};

use super::{
    HeadingStyleToken, MarkdownBlockTokens, MarkdownLayoutTokens, MarkdownStyleTokens,
    MarkdownTypographyTokens,
};
use crate::theme::{FontWeightDef, pack_io::PackError};

macro_rules! copy_some_fields {
    ($src:expr, $dst:expr, [$($field:ident),+ $(,)?]) => {
        $(if let Some(v) = $src.$field { $dst.$field = v; })+
    };
}

macro_rules! validate_positive_fields {
    ($self:expr, $prefix:expr, [$($field:ident),+ $(,)?]) => {
        $(validate_positive_f32(concat!($prefix, stringify!($field)), $self.$field)?;)+
    };
}

macro_rules! validate_non_negative_fields {
    ($self:expr, $prefix:expr, [$($field:ident),+ $(,)?]) => {
        $(validate_non_negative_f32(concat!($prefix, stringify!($field)), $self.$field)?;)+
    };
}

/// 校验必须严格大于 0 且有限的排版/尺寸浮点参数，拦截 TOML `nan` / `inf` / 负值流入布局。
fn validate_positive_f32(field: &str, value: Option<f32>) -> Result<(), PackError> {
    if let Some(v) = value
        && (!v.is_finite() || v <= 0.0)
    {
        return Err(PackError::Parse {
            message: format!("style field '{field}' must be a finite positive number (got {v})"),
        });
    }
    Ok(())
}

/// 校验必须非负且有限的间距/圆角/描边浮点参数，允许显式 0 边距或直角，拦截 `nan` / `inf` / 负值。
fn validate_non_negative_f32(field: &str, value: Option<f32>) -> Result<(), PackError> {
    if let Some(v) = value
        && (!v.is_finite() || v < 0.0)
    {
        return Err(PackError::Parse {
            message: format!(
                "style field '{field}' must be a finite non-negative number (got {v})"
            ),
        });
    }
    Ok(())
}

/// 单级标题的可选覆写补丁。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HeadingStylePatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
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
            line_height: Some(token.line_height),
            weight: Some(token.weight.clone()),
            margin_top: Some(token.margin_top),
            margin_bottom: Some(token.margin_bottom),
            bottom_border: Some(token.bottom_border),
        }
    }

    fn apply_to(&self, target: &mut HeadingStyleToken) {
        copy_some_fields!(
            self,
            target,
            [size, line_height, margin_top, margin_bottom, bottom_border]
        );
        if let Some(ref v) = self.weight {
            target.weight = v.clone();
        }
    }

    fn validate(&self, prefix: &str) -> Result<(), PackError> {
        validate_positive_f32(&format!("{prefix}.size"), self.size)?;
        validate_positive_f32(&format!("{prefix}.line_height"), self.line_height)?;
        validate_non_negative_f32(&format!("{prefix}.margin_top"), self.margin_top)?;
        validate_non_negative_f32(&format!("{prefix}.margin_bottom"), self.margin_bottom)?;
        Ok(())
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

    /// 校验排版补丁中的所有浮点字号、行高与标题间距均为有限合法值。
    pub(super) fn validate(&self) -> Result<(), PackError> {
        validate_positive_fields!(
            self,
            "typography.",
            [
                text_size,
                text_line_height,
                heading_line_height,
                code_size,
                script_scale,
            ]
        );
        validate_non_negative_fields!(self, "typography.", [script_offset]);
        for (label, patch) in [
            ("typography.h1", &self.h1),
            ("typography.h2", &self.h2),
            ("typography.h3", &self.h3),
            ("typography.h4", &self.h4),
            ("typography.h5", &self.h5),
            ("typography.h6", &self.h6),
        ] {
            if let Some(p) = patch {
                p.validate(label)?;
            }
        }
        Ok(())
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

    /// 校验布局补丁中的正文最大宽度与间距参数均为有限合法值。
    pub(super) fn validate(&self) -> Result<(), PackError> {
        validate_positive_fields!(self, "layout.", [content_max_width]);
        validate_non_negative_fields!(
            self,
            "layout.",
            [editor_padding, block_gap, nested_block_indent]
        );
        Ok(())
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

    /// 校验块级补丁中的所有尺寸、倍率、内边距与圆角参数均为有限合法值。
    pub(super) fn validate(&self) -> Result<(), PackError> {
        validate_positive_fields!(
            self,
            "blocks.",
            [
                code_block_line_height,
                table_cell_min_height,
                math_font_scale,
                image_root_max_height,
                image_cell_max_height,
            ]
        );
        validate_non_negative_fields!(
            self,
            "blocks.",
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
                inline_code_pad_x,
                inline_code_pad_y,
                inline_code_radius,
                table_cell_padding_x,
                table_cell_padding_y,
                table_radius,
                table_border_width,
                math_inline_pad_x,
                math_block_padding_y,
                math_block_radius,
                image_radius,
                image_caption_gap,
            ]
        );
        Ok(())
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

    /// 校验整个样式补丁的数值合法性（拦截 `NaN`、`±Inf` 与非法负值/零值）。
    pub fn validate(&self) -> Result<(), PackError> {
        self.typography.validate()?;
        self.layout.validate()?;
        self.blocks.validate()?;
        Ok(())
    }
}
