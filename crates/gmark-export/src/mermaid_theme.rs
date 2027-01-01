// @author kongweiguang

//! Bridges `ExportTheme` to the shared `gmark_markdown::mermaid::MermaidPalette`.
//!
//! Keeping this conversion inside `gmark-export` lets `gmark-markdown` host the
//! single-source Mermaid renderer without depending on `gmark-config`.

use gmark_markdown::mermaid::{MermaidPalette, blend_rgb};

use crate::{ExportColor, ExportColorScheme, ExportTheme};

/// Derives a unified [`MermaidPalette`] from an [`ExportTheme`] so exported diagrams
/// match the in-editor preview colors across light/dark schemes.
pub fn mermaid_palette_from_export_theme(theme: &ExportTheme) -> MermaidPalette {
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

    MermaidPalette::from_anchors(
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

fn export_color_to_rgb(col: ExportColor) -> u32 {
    (u32::from(col.red) << 16) | (u32::from(col.green) << 8) | u32::from(col.blue)
}
