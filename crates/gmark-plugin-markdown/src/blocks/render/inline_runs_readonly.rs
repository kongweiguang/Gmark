// @author kongweiguang

//! 只读行内渲染薄封装：核心遍历、字体回退、样式解析与混排管线统一位于 [`super::inline_runs`]。

pub(crate) use super::inline_runs::{
    ReadonlyInlineRenderContext, render_readonly_inline_tree_runs_with_context,
};

#[cfg(test)]
use super::{
    InlineTextStyle, Theme,
    inline_runs::{InlineFontPair, build_inline_text_run},
};
#[cfg(test)]
use gmark_ui::text::{ResolvedGpuiFont, resolve_gpui_font_stack};
#[cfg(test)]
use gpui::FontWeight;

/// 单元测试兼容入口，转发到统一的行内 `TextRun` 构建管线。
#[cfg(test)]
fn readonly_inline_text_run(
    len: usize,
    span: Option<&crate::markdown::inline::InlineSpan>,
    style: InlineTextStyle,
    theme: &Theme,
    body_font: &ResolvedGpuiFont,
    code_font: &ResolvedGpuiFont,
) -> gpui::TextRun {
    build_inline_text_run(
        len,
        span,
        style,
        theme,
        InlineFontPair {
            body: body_font,
            code: code_font,
        },
    )
}

#[cfg(test)]
#[path = "../../../tests/unit/blocks/render/inline_runs_readonly.rs"]
mod tests;
