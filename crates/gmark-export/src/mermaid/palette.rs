// @author kongweiguang

//! Unified Mermaid semantic palette and color derivation utilities.
//!
//! The editor preview (`gmark-plugin-markdown`) and document export (`gmark-export`) share one palette definition,
//! so flowcharts, sequence, state, class, ER, Gantt, pie, Git, mindmap, user-journey diagrams, and others
//! share a consistent visual language and readable contrast across light/dark modes and themes.

use crate::ExportColor;
use crate::ExportColorScheme;
use crate::ExportTheme;

/// Font family shared across diagrams: modern sans-serif first with CJK font fallback coverage.
pub const MERMAID_FONT_FAMILY: &str = "Inter, ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", \"PingFang SC\", \"Microsoft YaHei\", \"DejaVu Sans\", sans-serif";

/// Unified base font size coordinated with the document body scale, so diagram text never jumps in size.
pub const MERMAID_BASE_FONT_SIZE: f32 = 13.5;

/// A plain-value, hashable snapshot of the Mermaid semantic palette, usable directly as a cache key and render input.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct MermaidPalette {
    /// Whether the current appearance is dark.
    pub is_dark: bool,
    /// Diagram canvas base color (made transparent for embedded editor display, kept for standalone export).
    pub background: u32,
    /// Solid surface for primary nodes, cards, and entity bodies.
    pub surface: u32,
    /// Secondary container base color (subgraphs, ER headers, Gantt zebra striping).
    pub surface_subtle: u32,
    /// Secondary accent fill (sequence activation bars, secondary states).
    pub surface_accent: u32,
    /// Soft stroke for nodes and major containers.
    pub border: u32,
    /// Low-contrast structural lines: grid lines, subgraph frames, inner table separators.
    pub border_subtle: u32,
    /// Connector, arrow, and lifeline color.
    pub line: u32,
    /// Primary text color.
    pub text: u32,
    /// Secondary text, axis, and type-annotation color.
    pub text_muted: u32,
    /// Note block fill color.
    pub note_fill: u32,
    /// Note block stroke color.
    pub note_border: u32,
    /// Theme accent color (anchors for root nodes, active Gantt tasks, etc.).
    pub accent: u32,
    /// 6 theme-derived semantic series colors for consistently deriving multi-color diagrams.
    pub series: [u32; 6],
}

impl MermaidPalette {
    /// Build the full semantic palette from raw theme anchor colors, guaranteeing identical blend ratios in editor and export.
    // reason: the theme semantic palette is derived in one shot from the full anchor set; remove when: extracted into a ThemePaletteAnchors input struct.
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

    /// Derive the unified palette from the export theme so the export side need not maintain a drift-prone duplicate color formula.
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

    /// Build a `mermaid_rs_renderer::Theme` with the current unified semantic palette injected.
    ///
    /// Beyond regular node and sequence colors, it also reins pie font sizes into a tier harmonious with other diagrams,
    /// and softens Git branch colors and slice-text contrast, eliminating visual discontinuities between diagram types.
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

        // Pie: unified soft 12-color sequence + restrained font size + removal of the harsh outer stroke,
        // with slice text contrast precisely guaranteed per dark/light base, so dark-blue slices never carry illegible black text.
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

        // GitGraph: restrained 8-color branches with auto-contrast labels, avoiding floaty fluorescent primaries.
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

    /// Derive 8 softened categorical accent colors (reused by GitGraph, Journey, XYChart, Quadrant, etc.).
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

    /// Derive 6 low-saturation soft card colors (for Mindmap branch nodes and Timeline cards, keeping primary text readable).
    pub fn soft_card_series_6(self) -> [u32; 6] {
        let mix = if self.is_dark { 0.22 } else { 0.14 };
        self.series.map(|rgb| blend_rgb(rgb, self.surface, mix))
    }

    /// Derive 6 soft connector/stripe colors (for Mindmap branches and Gantt group stripes).
    pub fn soft_accent_line_series_6(self) -> [u32; 6] {
        let mix = if self.is_dark { 0.62 } else { 0.66 };
        self.series.map(|rgb| blend_rgb(rgb, self.line, mix))
    }

    /// Derive the 12-color pie slice palette: controlled brightness for legible light text in dark mode, crisp translucency for legible dark text in light mode.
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

    /// Pick a high-contrast percentage text color based on the average relative luminance of the first 6 major slices.
    fn pie_section_text_rgb(self, slices: &[u32; 12]) -> u32 {
        let avg_lum: f32 = slices[..6]
            .iter()
            .map(|&rgb| relative_luminance(rgb))
            .sum::<f32>()
            / 6.0;
        if avg_lum > 0.38 { 0x14171a } else { 0xf4f6fa }
    }

    /// Generate a readability-safe badge background for a given semantic color per the current appearance (guaranteeing `self.text` stays legible on top).
    pub fn readable_badge_fill(self, semantic_rgb: u32) -> u32 {
        let mix = if self.is_dark { 0.36 } else { 0.24 };
        blend_rgb(semantic_rgb, self.background, mix)
    }

    /// Status colors for Gantt task bars, balancing dark/light modes against `mermaid-rs-renderer` automatic text-color thresholds.
    pub fn gantt_task_rgb(
        self,
        status: Option<mermaid_rs_renderer::ir::GanttStatus>,
        section_index: usize,
    ) -> u32 {
        match status {
            Some(mermaid_rs_renderer::ir::GanttStatus::Done) => {
                // Completed tasks use a quiet low-saturation grey-blue: not washed-out in dark mode, not heavy in light mode.
                if self.is_dark {
                    blend_rgb(self.border, self.surface, 0.42)
                } else {
                    blend_rgb(self.border, self.background, 0.30)
                }
            }
            Some(mermaid_rs_renderer::ir::GanttStatus::Active) => {
                // In dark mode keep a vivid accent blue with white text; in light mode converge to a clear, soft sky blue (L > 65%),
                // ensuring the renderer's automatic dark text `#0F172A` stays highly readable and consistent with other light-mode diagrams.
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

/// Linearly blend foreground and background RGB (`alpha = 1.0` is pure foreground, `0.0` pure background).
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

/// Compute the WCAG relative luminance of an sRGB color (0.0..=1.0).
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

/// Choose a high-contrast foreground color (dark charcoal or pure white) for a solid base color.
pub fn contrast_text_rgb(bg: u32) -> u32 {
    if relative_luminance(bg) > 0.36 {
        0x14171a
    } else {
        0xf8fafc
    }
}

/// Format 24-bit RGB as a lowercase 6-digit hex color string.
pub fn rgb_to_hex(rgb: u32) -> String {
    format!("#{:06x}", rgb & 0x00ff_ffff)
}
