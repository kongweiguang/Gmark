// @author kongweiguang

//! Derive the Mermaid rendering from the current theme of GMark, unify the editor preview, cache identities, and export visuals using the palette.

use gpui::{Hsla, Rgba};

use gmark_infrastructure::export::mermaid::MermaidPalette;
use gmark_ui::theme::Theme;

use super::MermaidThemeMode;

/// Mermaid theme palette snapshot (full value type, hashable). It can be directly used as a cache
/// key and input to the renderer. This ensures that switching between any built-in or custom
/// palettes will instantly refresh and isolate the cache.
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
    /// Derive a Mermaid semantic palette from the current GMark theme through a unified anchor algorithm, ensuring consistent visual appearance between the editor and the exported results.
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

    /// This palette is used for calling functions that specify bright/dark modes, as well as for testing the default Paper palette in build processes.
    pub fn from_mode(mode: MermaidThemeMode) -> Self {
        match mode {
            MermaidThemeMode::Light => Self::from_theme(&Theme::paper_light()),
            MermaidThemeMode::Dark => Self::from_theme(&Theme::paper_dark()),
        }
    }

    /// Convert to GPUI-free [`MermaidPalette`] format, which is used by `gmark-export` shared cores.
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

    /// Construct and inject the `mermaid_rs_renderer::Theme` from the current palette.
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
