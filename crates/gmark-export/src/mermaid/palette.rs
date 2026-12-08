// @author kongweiguang

//! 统一的 Mermaid 语义调色板与颜色推导工具。
//!
//! 编辑器预览（`gmark-plugin-markdown`）与文档导出（`gmark-export`）共用同一份调色板定义，
//! 确保流程图、时序图、状态图、类图、ER 图、甘特图、饼图、Git 图、思维导图、用户旅程图等
//! 在亮/暗模式与不同主题下呈现一致的视觉语言与可读对比度。

use crate::ExportColor;
use crate::ExportColorScheme;
use crate::ExportTheme;

/// 跨图表共用的字体族：优先现代无衬线字体并覆盖中文字体回退。
pub const MERMAID_FONT_FAMILY: &str = "Inter, ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", \"PingFang SC\", \"Microsoft YaHei\", \"DejaVu Sans\", sans-serif";

/// 统一基准字号，与文档正文字阶协调，避免图表文字忽大忽小。
pub const MERMAID_BASE_FONT_SIZE: f32 = 13.5;

/// 全值类型、可哈希的 Mermaid 语义色板快照，可直接作为缓存键与渲染输入。
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct MermaidPalette {
    /// 当前是否处于暗色外观。
    pub is_dark: bool,
    /// 图表画布底色（编辑器内嵌显示会将其透明化，独立导出时保留）。
    pub background: u32,
    /// 一级节点、卡片与实体正文实色表面。
    pub surface: u32,
    /// 二级容器底色（子图、ER 表头、甘特图斑马纹）。
    pub surface_subtle: u32,
    /// 次级强调填充（时序图激活条、次级状态）。
    pub surface_accent: u32,
    /// 节点与主要容器的柔和描边。
    pub border: u32,
    /// 网格线、子图框、表格内部分隔线等低对比结构线。
    pub border_subtle: u32,
    /// 连线、箭头与生命线颜色。
    pub line: u32,
    /// 主文本色。
    pub text: u32,
    /// 次级文本、坐标轴与类型标注色。
    pub text_muted: u32,
    /// 备注块填充色。
    pub note_fill: u32,
    /// 备注块描边色。
    pub note_border: u32,
    /// 主题强调色（根节点、活动甘特任务等锚点）。
    pub accent: u32,
    /// 6 组来自当前主题的语义系列色，用于统一派生多色图表。
    pub series: [u32; 6],
}

impl MermaidPalette {
    /// 从原始主题锚点色构建完整语义色板，保证编辑器与导出采用完全一致的混合比例。
    // 原因: 主题语义色板由完整锚点集一次性派生；移除条件: 抽离为 ThemePaletteAnchors 输入结构体。
    #[allow(clippy::too_many_arguments)]
    pub fn from_anchors(
        is_dark: bool,
        background: u32,
        surface_base: u32,
        editor_surface: u32,
        text: u32,
        text_muted: u32,
        border_strong: u32,
        table_border: u32,
        accent: u32,
        series: [u32; 6],
    ) -> Self {
        let [note, _tip, important, warning, _caution, _extra] = series;
        let surface = if is_dark {
            blend_rgb(surface_base, background, 0.92)
        } else {
            surface_base
        };
        let surface_subtle = blend_rgb(editor_surface, background, 0.58);
        let surface_accent = blend_rgb(note, surface, if is_dark { 0.18 } else { 0.10 });
        let border = blend_rgb(accent, border_strong, if is_dark { 0.34 } else { 0.30 });
        let border_subtle = blend_rgb(
            blend_rgb(table_border, border_strong, 0.45),
            background,
            if is_dark { 0.62 } else { 0.70 },
        );
        let line = blend_rgb(text_muted, border_strong, 0.36);
        let note_fill = blend_rgb(warning, background, if is_dark { 0.16 } else { 0.11 });
        let note_border = blend_rgb(warning, border_strong, 0.55);
        let _ = important;

        Self {
            is_dark,
            background,
            surface,
            surface_subtle,
            surface_accent,
            border,
            border_subtle,
            line,
            text,
            text_muted,
            note_fill,
            note_border,
            accent,
            series,
        }
    }

    /// 从导出主题派生统一色板，避免导出侧重复维护一套易漂移的配色公式。
    pub fn from_export_theme(theme: &ExportTheme) -> Self {
        let is_dark = theme.color_scheme == ExportColorScheme::Dark;
        let c = &theme.colors;
        let bg = export_color_to_rgb(c.background);
        let code_bg = export_color_to_rgb(c.code_background);
        let surface_base = if is_dark {
            blend_rgb(0xffffff, bg, 0.06)
        } else {
            blend_rgb(0xffffff, code_bg, 0.72)
        };
        let text = export_color_to_rgb(c.text);
        let muted = export_color_to_rgb(c.quote_text);
        let border = export_color_to_rgb(c.border);
        let accent = export_color_to_rgb(c.link);
        let series = [
            export_color_to_rgb(c.callout_note_border),
            export_color_to_rgb(c.callout_tip_border),
            export_color_to_rgb(c.callout_important_border),
            export_color_to_rgb(c.callout_warning_border),
            export_color_to_rgb(c.callout_caution_border),
            accent,
        ];

        Self::from_anchors(
            is_dark,
            bg,
            surface_base,
            code_bg,
            text,
            muted,
            border,
            border,
            accent,
            series,
        )
    }

    /// 构造注入当前统一语义色板的 `mermaid_rs_renderer::Theme`。
    ///
    /// 除常规节点与时序图颜色外，还将饼图字号收敛到与其它图表协调的层级，
    /// 并柔和化 Git 分支色与切片文字对比度，消除不同图表间的视觉断层。
    pub fn to_renderer_theme(self) -> mermaid_rs_renderer::Theme {
        let mut out = if self.is_dark {
            mermaid_rs_renderer::Theme::dark()
        } else {
            mermaid_rs_renderer::Theme::modern()
        };

        let bg_hex = rgb_to_hex(self.background);
        let surface_hex = rgb_to_hex(self.surface);
        let subtle_hex = rgb_to_hex(self.surface_subtle);
        let accent_fill_hex = rgb_to_hex(self.surface_accent);
        let tertiary_hex = rgb_to_hex(blend_rgb(
            self.series[2],
            self.surface,
            if self.is_dark { 0.16 } else { 0.09 },
        ));
        let border_hex = rgb_to_hex(self.border);
        let border_subtle_hex = rgb_to_hex(self.border_subtle);
        let line_hex = rgb_to_hex(self.line);
        let text_hex = rgb_to_hex(self.text);
        let note_fill_hex = rgb_to_hex(self.note_fill);
        let note_border_hex = rgb_to_hex(self.note_border);

        out.font_family = MERMAID_FONT_FAMILY.to_string();
        out.font_size = MERMAID_BASE_FONT_SIZE;
        out.background = bg_hex.clone();
        out.primary_color = surface_hex.clone();
        out.primary_text_color = text_hex.clone();
        out.primary_border_color = border_hex.clone();
        out.line_color = line_hex.clone();
        out.secondary_color = accent_fill_hex.clone();
        out.tertiary_color = tertiary_hex;
        out.edge_label_background = bg_hex.clone();
        out.cluster_background = subtle_hex.clone();
        out.cluster_border = border_subtle_hex;
        out.text_color = text_hex.clone();

        out.sequence_actor_fill = surface_hex.clone();
        out.sequence_actor_border = border_hex.clone();
        out.sequence_actor_line = line_hex;
        out.sequence_note_fill = note_fill_hex;
        out.sequence_note_border = note_border_hex;
        out.sequence_activation_fill = accent_fill_hex;
        out.sequence_activation_border = border_hex.clone();

        // 饼图：统一柔和 12 色序列 + 收敛字号 + 去除外围硬描边，
        // 切片文字按暗/亮底精确保证对比度，避免深蓝切片印黑字难以辨认。
        let pie_rgbs = self.pie_slice_rgbs();
        out.pie_colors = pie_rgbs.map(rgb_to_hex);
        out.pie_title_text_size = 15.5;
        out.pie_title_text_color = text_hex.clone();
        out.pie_section_text_size = 12.5;
        out.pie_section_text_color = rgb_to_hex(self.pie_section_text_rgb(&pie_rgbs));
        out.pie_legend_text_size = 13.0;
        out.pie_legend_text_color = text_hex.clone();
        out.pie_stroke_color = bg_hex;
        out.pie_stroke_width = 2.0;
        out.pie_outer_stroke_color = rgb_to_hex(self.border_subtle);
        out.pie_outer_stroke_width = 0.0;
        out.pie_opacity = 0.94;

        // GitGraph：收敛后的 8 色分支与自动对比度标签，避免荧光原色发飘。
        let git_rgbs = self.soft_series_8();
        out.git_colors = git_rgbs.map(rgb_to_hex);
        out.git_inv_colors = git_rgbs.map(|rgb| rgb_to_hex(contrast_text_rgb(rgb)));
        out.git_branch_label_colors = git_rgbs.map(|rgb| rgb_to_hex(contrast_text_rgb(rgb)));
        out.git_commit_label_color = rgb_to_hex(self.text_muted);
        out.git_commit_label_background = surface_hex;
        out.git_tag_label_color = text_hex;
        out.git_tag_label_background = subtle_hex;
        out.git_tag_label_border = border_hex;

        out
    }

    /// 派生 8 组经过柔和收敛的分类强调色（供 GitGraph、Journey、XYChart、Quadrant 等复用）。
    pub fn soft_series_8(self) -> [u32; 8] {
        let mix = if self.is_dark { 0.72 } else { 0.82 };
        let base = [
            self.series[0],
            self.series[1],
            self.series[2],
            self.series[3],
            self.series[4],
            self.series[5],
            blend_rgb(self.series[0], self.series[2], 0.5),
            blend_rgb(self.series[1], self.series[3], 0.5),
        ];
        base.map(|rgb| blend_rgb(rgb, self.background, mix))
    }

    /// 派生 6 组低饱和柔和卡片色（供 Mindmap 分支节点与 Timeline 卡片，确保主文字色可读）。
    pub fn soft_card_series_6(self) -> [u32; 6] {
        let mix = if self.is_dark { 0.22 } else { 0.14 };
        self.series.map(|rgb| blend_rgb(rgb, self.surface, mix))
    }

    /// 派生 6 组柔和连线/色条色（供 Mindmap 树枝与 Gantt 分组色条）。
    pub fn soft_accent_line_series_6(self) -> [u32; 6] {
        let mix = if self.is_dark { 0.62 } else { 0.66 };
        self.series.map(|rgb| blend_rgb(rgb, self.line, mix))
    }

    /// 派生 12 色饼图切片色板：暗色下控制明度确保亮字清晰，亮色下保持清透确保深字清晰。
    fn pie_slice_rgbs(self) -> [u32; 12] {
        let primary_mix = if self.is_dark { 0.58 } else { 0.50 };
        let secondary_mix = if self.is_dark { 0.42 } else { 0.34 };
        [
            blend_rgb(self.series[0], self.background, primary_mix),
            blend_rgb(self.series[1], self.background, primary_mix),
            blend_rgb(self.series[2], self.background, primary_mix),
            blend_rgb(self.series[3], self.background, primary_mix),
            blend_rgb(self.series[4], self.background, primary_mix),
            blend_rgb(self.series[5], self.background, primary_mix),
            blend_rgb(self.series[0], self.background, secondary_mix),
            blend_rgb(self.series[1], self.background, secondary_mix),
            blend_rgb(self.series[2], self.background, secondary_mix),
            blend_rgb(self.series[3], self.background, secondary_mix),
            blend_rgb(self.series[4], self.background, secondary_mix),
            blend_rgb(self.series[5], self.background, secondary_mix),
        ]
    }

    /// 按前 6 个主要切片的平均相对亮度选择高对比度百分比文字色。
    fn pie_section_text_rgb(self, slices: &[u32; 12]) -> u32 {
        let avg_lum: f32 = slices[..6]
            .iter()
            .map(|&rgb| relative_luminance(rgb))
            .sum::<f32>()
            / 6.0;
        if avg_lum > 0.38 { 0x14171a } else { 0xf4f6fa }
    }

    /// 按当前外观为给定语义色生成可读性达标的徽章背景（保证 `self.text` 印在上面清晰可读）。
    pub fn readable_badge_fill(self, semantic_rgb: u32) -> u32 {
        let mix = if self.is_dark { 0.36 } else { 0.24 };
        blend_rgb(semantic_rgb, self.background, mix)
    }

    /// 供甘特图任务条使用的状态色，兼顾暗/亮模式与 `mermaid-rs-renderer` 自动文字色阈值。
    pub fn gantt_task_rgb(
        self,
        status: Option<mermaid_rs_renderer::ir::GanttStatus>,
        section_index: usize,
    ) -> u32 {
        match status {
            Some(mermaid_rs_renderer::ir::GanttStatus::Done) => {
                // 已完成任务采用安静低饱和灰蓝，深色不发白、浅色不沉重。
                if self.is_dark {
                    blend_rgb(self.border, self.surface, 0.42)
                } else {
                    blend_rgb(self.border, self.background, 0.30)
                }
            }
            Some(mermaid_rs_renderer::ir::GanttStatus::Active) => {
                // 暗色下保持醒目强调蓝配白字；浅色下收敛到清透柔和天蓝（L > 65%），
                // 确保渲染器自动深字 `#0F172A` 具备高可读对比度且与浅色其它图表气质统一。
                blend_rgb(
                    self.accent,
                    self.background,
                    if self.is_dark { 0.68 } else { 0.36 },
                )
            }
            Some(mermaid_rs_renderer::ir::GanttStatus::Crit) => blend_rgb(
                self.series[4],
                self.background,
                if self.is_dark { 0.68 } else { 0.36 },
            ),
            Some(mermaid_rs_renderer::ir::GanttStatus::Milestone) => blend_rgb(
                self.series[3],
                self.background,
                if self.is_dark { 0.76 } else { 0.72 },
            ),
            None => {
                let semantic = self.series[section_index % self.series.len()];
                blend_rgb(
                    semantic,
                    self.surface,
                    if self.is_dark { 0.50 } else { 0.34 },
                )
            }
        }
    }
}

fn export_color_to_rgb(col: ExportColor) -> u32 {
    (u32::from(col.red) << 16) | (u32::from(col.green) << 8) | u32::from(col.blue)
}

/// 线性混合前景与背景 RGB（`alpha = 1.0` 为纯前景，`0.0` 为纯背景）。
pub fn blend_rgb(fg: u32, bg: u32, alpha: f32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    let mix = |fc: u32, bc: u32| -> u32 {
        (fc as f32 * a + bc as f32 * (1.0 - a))
            .round()
            .clamp(0.0, 255.0) as u32
    };
    let r = mix((fg >> 16) & 0xff, (bg >> 16) & 0xff);
    let g = mix((fg >> 8) & 0xff, (bg >> 8) & 0xff);
    let b = mix(fg & 0xff, bg & 0xff);
    (r << 16) | (g << 8) | b
}

/// 计算 sRGB 颜色的 WCAG 相对亮度（0.0..=1.0）。
pub fn relative_luminance(rgb: u32) -> f32 {
    let chan = |c: u32| {
        let s = c as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * chan((rgb >> 16) & 0xff) + 0.7152 * chan((rgb >> 8) & 0xff) + 0.0722 * chan(rgb & 0xff)
}

/// 为实心底色选择高对比度的前景色（深炭灰或纯白）。
pub fn contrast_text_rgb(bg: u32) -> u32 {
    if relative_luminance(bg) > 0.36 {
        0x14171a
    } else {
        0xf8fafc
    }
}

/// 将 24-bit RGB 格式化为小写 6 位十六进制颜色字符串。
pub fn rgb_to_hex(rgb: u32) -> String {
    format!("#{:06x}", rgb & 0x00ff_ffff)
}
