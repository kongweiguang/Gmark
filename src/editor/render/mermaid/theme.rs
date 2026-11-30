// @author kongweiguang

//! 从 GMark 当前主题派生 Mermaid 渲染色板，统一编辑器预览与缓存身份。

use gpui::{Hsla, Rgba};

use crate::theme::Theme;

use super::MermaidThemeMode;

const MERMAID_FONT_FAMILY: &str = "Inter, ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", \"PingFang SC\", \"Microsoft YaHei\", \"DejaVu Sans\", sans-serif";

/// Mermaid 主题色板快照（全值类型、可哈希），直接作为缓存键与渲染器输入，
/// 确保切换任意内置或自定义调色板都能即时刷新并隔离缓存。
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct MermaidThemePalette {
    pub(crate) is_dark: bool,
    pub(crate) background: u32,
    pub(crate) node_fill: u32,
    pub(crate) node_secondary_fill: u32,
    pub(crate) node_tertiary_fill: u32,
    pub(crate) node_border: u32,
    pub(crate) cluster_fill: u32,
    pub(crate) cluster_border: u32,
    pub(crate) line_color: u32,
    pub(crate) text_color: u32,
    pub(crate) note_fill: u32,
    pub(crate) note_border: u32,
    pub(crate) series: [u32; 6],
}

impl MermaidThemePalette {
    /// 从当前 GMark 主题派生和谐、低疲劳且具备品牌辨识度的 Mermaid 调色板。
    pub(crate) fn from_theme(theme: &Theme) -> Self {
        let c = &theme.colors;
        let wb = &c.workbench;
        let is_dark = c.editor_background.l < 0.5;

        let background = hsla_to_rgb(wb.solid_surface);
        let editor_bg = hsla_to_rgb(wb.editor_surface);
        let node_fill = hsla_to_rgb(wb.elevated_surface);
        let text_color = hsla_to_rgb(c.text_default);
        let quote_text = hsla_to_rgb(c.text_quote);
        let border_strong = hsla_to_rgb(wb.border_strong);
        let table_border = hsla_to_rgb(c.table_border);
        let accent_hue = hsla_to_rgb(if is_dark { c.text_link } else { wb.accent });

        let note = hsla_to_rgb(c.callout_note_border);
        let tip = hsla_to_rgb(c.callout_tip_border);
        let important = hsla_to_rgb(c.callout_important_border);
        let warning = hsla_to_rgb(c.callout_warning_border);
        let caution = hsla_to_rgb(c.callout_caution_border);
        let accent_type = hsla_to_rgb(c.code_syntax_type);

        // 节点边框柔和融进当前主题强调色，兼具调色板识别度与阅读克制感。
        let node_border = blend_rgb(accent_hue, border_strong, if is_dark { 0.42 } else { 0.36 });
        let line_color = blend_rgb(quote_text, border_strong, 0.35);
        let node_secondary_fill = blend_rgb(note, node_fill, if is_dark { 0.16 } else { 0.08 });
        let node_tertiary_fill = blend_rgb(important, node_fill, if is_dark { 0.16 } else { 0.08 });
        let cluster_fill = blend_rgb(editor_bg, background, 0.55);
        let cluster_border = blend_rgb(table_border, border_strong, 0.45);
        let note_fill = blend_rgb(warning, background, if is_dark { 0.18 } else { 0.12 });
        let note_border = blend_rgb(warning, border_strong, 0.65);

        Self {
            is_dark,
            background,
            node_fill,
            node_secondary_fill,
            node_tertiary_fill,
            node_border,
            cluster_fill,
            cluster_border,
            line_color,
            text_color,
            note_fill,
            note_border,
            series: [note, tip, important, warning, caution, accent_type],
        }
    }

    /// 供仅指定亮/暗模式的调用与测试构建默认 Paper 调色板。
    pub(crate) fn from_mode(mode: MermaidThemeMode) -> Self {
        match mode {
            MermaidThemeMode::Light => Self::from_theme(&Theme::paper_light()),
            MermaidThemeMode::Dark => Self::from_theme(&Theme::paper_dark()),
        }
    }

    /// 构造注入当前调色板的 `mermaid_rs_renderer::Theme`，覆盖流程图、时序图、饼图与 GitGraph。
    pub(crate) fn to_renderer_theme(self) -> mermaid_rs_renderer::Theme {
        let mut out = if self.is_dark {
            mermaid_rs_renderer::Theme::dark()
        } else {
            mermaid_rs_renderer::Theme::modern()
        };

        let bg_hex = rgb_to_hex(self.background);
        let node_hex = rgb_to_hex(self.node_fill);
        let secondary_hex = rgb_to_hex(self.node_secondary_fill);
        let tertiary_hex = rgb_to_hex(self.node_tertiary_fill);
        let border_hex = rgb_to_hex(self.node_border);
        let line_hex = rgb_to_hex(self.line_color);
        let text_hex = rgb_to_hex(self.text_color);
        let cluster_bg_hex = rgb_to_hex(self.cluster_fill);
        let cluster_border_hex = rgb_to_hex(self.cluster_border);
        let note_fill_hex = rgb_to_hex(self.note_fill);
        let note_border_hex = rgb_to_hex(self.note_border);

        out.font_family = MERMAID_FONT_FAMILY.to_string();
        out.font_size = 14.0;
        out.background = bg_hex.clone();
        out.primary_color = node_hex.clone();
        out.primary_text_color = text_hex.clone();
        out.primary_border_color = border_hex.clone();
        out.line_color = line_hex.clone();
        out.secondary_color = secondary_hex.clone();
        out.tertiary_color = tertiary_hex;
        out.edge_label_background = bg_hex.clone();
        out.cluster_background = cluster_bg_hex;
        out.cluster_border = cluster_border_hex.clone();
        out.text_color = text_hex.clone();

        out.sequence_actor_fill = node_hex.clone();
        out.sequence_actor_border = border_hex.clone();
        out.sequence_actor_line = line_hex;
        out.sequence_note_fill = note_fill_hex;
        out.sequence_note_border = note_border_hex;
        out.sequence_activation_fill = secondary_hex;
        out.sequence_activation_border = border_hex.clone();

        // 12 色饼图与 8 色 Git 分支统一从当前主题的 6 个语义色派生，深色下告别纯黑切片。
        let pie_rgbs = derive_pie_palette(self.series, self.background, self.is_dark);
        out.pie_colors = pie_rgbs.map(rgb_to_hex);
        out.pie_title_text_color = text_hex.clone();
        out.pie_legend_text_color = text_hex.clone();
        out.pie_section_text_color = if self.is_dark {
            "#14171a".to_string()
        } else {
            text_hex.clone()
        };
        out.pie_stroke_color = bg_hex;
        out.pie_stroke_width = 1.6;
        out.pie_outer_stroke_color = cluster_border_hex;
        out.pie_outer_stroke_width = 1.4;
        out.pie_opacity = 0.88;

        let git_rgbs = [
            self.series[0],
            self.series[1],
            self.series[2],
            self.series[3],
            self.series[4],
            self.series[5],
            blend_rgb(self.series[0], self.series[2], 0.5),
            blend_rgb(self.series[1], self.series[3], 0.5),
        ];
        out.git_colors = git_rgbs.map(rgb_to_hex);
        out.git_inv_colors = git_rgbs.map(|rgb| rgb_to_hex(contrast_text_rgb(rgb)));
        out.git_branch_label_colors = git_rgbs.map(|rgb| rgb_to_hex(contrast_text_rgb(rgb)));
        out.git_commit_label_color = text_hex.clone();
        out.git_commit_label_background = node_hex.clone();
        out.git_tag_label_color = text_hex;
        out.git_tag_label_background = node_hex;
        out.git_tag_label_border = border_hex;

        out
    }
}

fn derive_pie_palette(series: [u32; 6], background: u32, is_dark: bool) -> [u32; 12] {
    let soft_mix = if is_dark { 0.68 } else { 0.58 };
    let primary_mix = if is_dark { 0.86 } else { 0.78 };
    [
        blend_rgb(series[0], background, primary_mix),
        blend_rgb(series[1], background, primary_mix),
        blend_rgb(series[2], background, primary_mix),
        blend_rgb(series[3], background, primary_mix),
        blend_rgb(series[4], background, primary_mix),
        blend_rgb(series[5], background, primary_mix),
        blend_rgb(series[0], background, soft_mix),
        blend_rgb(series[1], background, soft_mix),
        blend_rgb(series[2], background, soft_mix),
        blend_rgb(series[3], background, soft_mix),
        blend_rgb(series[4], background, soft_mix),
        blend_rgb(series[5], background, soft_mix),
    ]
}

fn hsla_to_rgb(color: Hsla) -> u32 {
    let rgba = Rgba::from(color);
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 16) | (g << 8) | b
}

pub(super) fn blend_rgb(fg: u32, bg: u32, alpha: f32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |fc: u32, bc: u32| -> u32 {
        (fc as f32 * a + bc as f32 * (1.0 - a)).round().clamp(0.0, 255.0) as u32
    };
    let r = mix((fg >> 16) & 0xff, (bg >> 16) & 0xff);
    let g = mix((fg >> 8) & 0xff, (bg >> 8) & 0xff);
    let b = mix(fg & 0xff, bg & 0xff);
    (r << 16) | (g << 8) | b
}

fn contrast_text_rgb(bg: u32) -> u32 {
    let chan = |c: u32| {
        let s = c as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * chan((bg >> 16) & 0xff)
        + 0.7152 * chan((bg >> 8) & 0xff)
        + 0.0722 * chan(bg & 0xff);
    if lum > 0.36 { 0x14171a } else { 0xffffff }
}

pub(super) fn rgb_to_hex(rgb: u32) -> String {
    format!("#{:06x}", rgb & 0x00ff_ffff)
}
