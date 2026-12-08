// @author kongweiguang

//! 从 GMark 当前主题派生 Mermaid 渲染色板，统一编辑器预览、缓存身份与导出视觉。

use gpui::{Hsla, Rgba};

use gmark_infrastructure::export::mermaid::MermaidPalette;
use gmark_ui::theme::Theme;

use super::MermaidThemeMode;

/// Mermaid 主题色板快照（全值类型、可哈希），直接作为缓存键与渲染器输入，
/// 确保切换任意内置或自定义调色板都能即时刷新并隔离缓存。
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct MermaidThemePalette {
    pub is_dark: bool,
    pub background: u32,
    pub node_fill: u32,
    pub node_secondary_fill: u32,
    pub node_tertiary_fill: u32,
    pub node_border: u32,
    pub cluster_fill: u32,
    pub cluster_border: u32,
    pub line_color: u32,
    pub text_color: u32,
    pub text_muted: u32,
    pub note_fill: u32,
    pub note_border: u32,
    pub accent: u32,
    pub series: [u32; 6],
}

impl MermaidThemePalette {
    /// 从当前 GMark 主题经统一锚点算法派生 Mermaid 语义调色板，保证编辑器与导出视觉一致。
    pub fn from_theme(theme: &Theme) -> Self {
        let c = &theme.colors;
        let wb = &c.workbench;
        let is_dark = c.editor_background.l < 0.5;

        let background = hsla_to_rgb(wb.solid_surface);
        let editor_bg = hsla_to_rgb(wb.editor_surface);
        let surface_base = hsla_to_rgb(wb.elevated_surface);
        let text_color = hsla_to_rgb(c.text_default);
        let quote_text = hsla_to_rgb(c.text_quote);
        let border_strong = hsla_to_rgb(wb.border_strong);
        let table_border = hsla_to_rgb(c.table_border);
        let accent_hue = hsla_to_rgb(if is_dark { c.text_link } else { wb.accent });

        let series = [
            hsla_to_rgb(c.callout_note_border),
            hsla_to_rgb(c.callout_tip_border),
            hsla_to_rgb(c.callout_important_border),
            hsla_to_rgb(c.callout_warning_border),
            hsla_to_rgb(c.callout_caution_border),
            hsla_to_rgb(c.code_syntax_type),
        ];

        let core = MermaidPalette::from_anchors(
            is_dark,
            background,
            surface_base,
            editor_bg,
            text_color,
            quote_text,
            border_strong,
            table_border,
            accent_hue,
            series,
        );

        let node_tertiary_fill = gmark_infrastructure::export::mermaid::blend_rgb(
            series[2],
            core.surface,
            if is_dark { 0.16 } else { 0.09 },
        );

        Self {
            is_dark: core.is_dark,
            background: core.background,
            node_fill: core.surface,
            node_secondary_fill: core.surface_accent,
            node_tertiary_fill,
            node_border: core.border,
            cluster_fill: core.surface_subtle,
            cluster_border: core.border_subtle,
            line_color: core.line,
            text_color: core.text,
            text_muted: core.text_muted,
            note_fill: core.note_fill,
            note_border: core.note_border,
            accent: core.accent,
            series: core.series,
        }
    }

    /// 供仅指定亮/暗模式的调用与测试构建默认 Paper 调色板。
    pub fn from_mode(mode: MermaidThemeMode) -> Self {
        match mode {
            MermaidThemeMode::Light => Self::from_theme(&Theme::paper_light()),
            MermaidThemeMode::Dark => Self::from_theme(&Theme::paper_dark()),
        }
    }

    /// 转换为 `gmark-export` 共享核心使用的 GPUI-free [`MermaidPalette`]。
    pub fn to_core_palette(self) -> MermaidPalette {
        MermaidPalette {
            is_dark: self.is_dark,
            background: self.background,
            surface: self.node_fill,
            surface_subtle: self.cluster_fill,
            surface_accent: self.node_secondary_fill,
            border: self.node_border,
            border_subtle: self.cluster_border,
            line: self.line_color,
            text: self.text_color,
            text_muted: self.text_muted,
            note_fill: self.note_fill,
            note_border: self.note_border,
            accent: self.accent,
            series: self.series,
        }
    }

    /// 构造注入当前调色板的 `mermaid_rs_renderer::Theme`。
    pub fn to_renderer_theme(self) -> mermaid_rs_renderer::Theme {
        self.to_core_palette().to_renderer_theme()
    }
}

fn hsla_to_rgb(color: Hsla) -> u32 {
    let rgba = Rgba::from(color);
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 16) | (g << 8) | b
}
