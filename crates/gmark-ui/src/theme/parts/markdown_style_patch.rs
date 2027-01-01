// @author kongweiguang

//! Markdown 样式局部补丁结构，供 `MarkdownStylePack` 与内嵌于 `ThemePack` 的样式覆写复用。

use serde::{Deserialize, Serialize};

use super::{
    HeadingStyleToken, MarkdownBlockTokens, MarkdownLayoutTokens, MarkdownStyleTokens,
    MarkdownTypographyTokens,
};
use crate::theme::{FontWeightDef, pack_io::PackError};

/// 单源生成标量样式补丁结构、`from_tokens`、`apply_to` 与有限正/非负浮点校验。
macro_rules! define_scalar_patch {
    (
        $(#[$meta:meta])*
        $name:ident ($target:ty, $prefix:literal) {
            positive: [$($pos:ident),* $(,)?],
            non_neg: [$($nn:ident),* $(,)?] $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
        #[serde(default)]
        pub struct $name {
            $(#[serde(skip_serializing_if = "Option::is_none")] pub $pos: Option<f32>,)*
            $(#[serde(skip_serializing_if = "Option::is_none")] pub $nn: Option<f32>,)*
        }

        impl $name {
            pub(super) fn from_tokens(t: &$target) -> Self {
                Self {
                    $($pos: Some(t.$pos),)*
                    $($nn: Some(t.$nn),)*
                }
            }

            pub(super) fn apply_to(&self, target: &mut $target) {
                $(if let Some(v) = self.$pos { target.$pos = v; })*
                $(if let Some(v) = self.$nn { target.$nn = v; })*
            }

            pub(super) fn validate(&self) -> Result<(), PackError> {
                $(validate_positive_f32(concat!($prefix, stringify!($pos)), self.$pos)?;)*
                $(validate_non_negative_f32(concat!($prefix, stringify!($nn)), self.$nn)?;)*
                Ok(())
            }
        }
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
    pub(super) fn from_tokens(t: &MarkdownTypographyTokens) -> Self {
        Self {
            body_font_family: t.body_font_family.clone(),
            heading_font_family: t.heading_font_family.clone(),
            code_font_family: t.code_font_family.clone(),
            mermaid_font_family: t.mermaid_font_family.clone(),
            text_size: Some(t.text_size),
            text_line_height: Some(t.text_line_height),
            heading_line_height: Some(t.heading_line_height),
            code_size: Some(t.code_size),
            h1: Some(HeadingStylePatch::from_token(&t.h1)),
            h2: Some(HeadingStylePatch::from_token(&t.h2)),
            h3: Some(HeadingStylePatch::from_token(&t.h3)),
            h4: Some(HeadingStylePatch::from_token(&t.h4)),
            h5: Some(HeadingStylePatch::from_token(&t.h5)),
            h6: Some(HeadingStylePatch::from_token(&t.h6)),
            table_header_weight: Some(t.table_header_weight.clone()),
            callout_title_weight: Some(t.callout_title_weight.clone()),
            script_scale: Some(t.script_scale),
            script_offset: Some(t.script_offset),
        }
    }

    pub(super) fn apply_to(&self, target: &mut MarkdownTypographyTokens) {
        macro_rules! clone_opt_field {
            ($($f:ident),+ $(,)?) => {
                $(if let Some(ref v) = self.$f { target.$f = Some(v.clone()); })+
            };
        }
        macro_rules! apply_heading_field {
            ($($h:ident),+ $(,)?) => {
                $(if let Some(ref p) = self.$h { p.apply_to(&mut target.$h); })+
            };
        }
        clone_opt_field!(
            body_font_family,
            heading_font_family,
            code_font_family,
            mermaid_font_family,
        );
        copy_some_fields!(
            self,
            target,
            [
                text_size,
                text_line_height,
                heading_line_height,
                code_size,
                script_scale,
                script_offset
            ]
        );
        apply_heading_field!(h1, h2, h3, h4, h5, h6);
        if let Some(ref v) = self.table_header_weight {
            target.table_header_weight = v.clone();
        }
        if let Some(ref v) = self.callout_title_weight {
            target.callout_title_weight = v.clone();
        }
    }

    /// 校验排版补丁中的所有浮点字号、行高与标题间距均为有限合法值。
    pub(super) fn validate(&self) -> Result<(), PackError> {
        for (name, val) in [
            ("typography.text_size", self.text_size),
            ("typography.text_line_height", self.text_line_height),
            ("typography.heading_line_height", self.heading_line_height),
            ("typography.code_size", self.code_size),
            ("typography.script_scale", self.script_scale),
        ] {
            validate_positive_f32(name, val)?;
        }
        validate_non_negative_f32("typography.script_offset", self.script_offset)?;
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

define_scalar_patch! {
    /// 布局令牌的可选覆写补丁。
    MarkdownLayoutPatch (MarkdownLayoutTokens, "layout.") {
        positive: [content_max_width],
        non_neg: [editor_padding, block_gap, nested_block_indent],
    }
}

define_scalar_patch! {
    /// 块级参数的可选覆写补丁。
    MarkdownBlockPatch (MarkdownBlockTokens, "blocks.") {
        positive: [
            code_block_line_height,
            table_cell_min_height,
            math_font_scale,
            image_root_max_height,
            image_cell_max_height,
        ],
        non_neg: [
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
        ],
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
