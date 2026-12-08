// @author kongweiguang

//! Converts GPUI-owned [`Theme`] values into platform-independent [`gmark_export::ExportTheme`].

use gpui::{Hsla, Rgba};

use super::{FontWeightDef, Theme};

/// Projects the active GPUI [`Theme`] into an [`gmark_export::ExportTheme`] for HTML/PDF/PNG export.
#[must_use]
pub fn export_theme(theme: &Theme) -> gmark_export::ExportTheme {
    export_theme_with_font_family(theme, None)
}

/// Projects the active GPUI [`Theme`] into an [`gmark_export::ExportTheme`] with an optional
/// custom editor `font_family` forwarded to [`gmark_export::ExportThemeTypography::font_family`].
#[must_use]
pub fn export_theme_with_font_family(
    theme: &Theme,
    font_family: Option<String>,
) -> gmark_export::ExportTheme {
    let colors = &theme.colors;
    gmark_export::ExportTheme {
        color_scheme: if colors.editor_background.l < 0.5 {
            gmark_export::ExportColorScheme::Dark
        } else {
            gmark_export::ExportColorScheme::Light
        },
        colors: gmark_export::ExportThemeColors {
            background: color(colors.editor_background),
            text: color(colors.text_default),
            muted: color(colors.workbench.text_tertiary),
            link: color(colors.text_link),
            border: color(colors.table_border),
            code_background: color(colors.code_bg),
            code_text: color(colors.code_text),
            comment_background: color(colors.comment_bg),
            highlight_background: color(colors.highlight_bg),
            table_header_background: color(colors.table_header_bg),
            table_cell_background: color(colors.table_cell_bg),
            quote_border: color(colors.border_quote),
            quote_text: color(colors.text_quote),
            callout_note_background: color(colors.callout_note_bg),
            callout_note_border: color(colors.callout_note_border),
            callout_tip_background: color(colors.callout_tip_bg),
            callout_tip_border: color(colors.callout_tip_border),
            callout_important_background: color(colors.callout_important_bg),
            callout_important_border: color(colors.callout_important_border),
            callout_warning_background: color(colors.callout_warning_bg),
            callout_warning_border: color(colors.callout_warning_border),
            callout_caution_background: color(colors.callout_caution_bg),
            callout_caution_border: color(colors.callout_caution_border),
            heading: [
                color(colors.text_h1),
                color(colors.text_h2),
                color(colors.text_h3),
                color(colors.text_h4),
                color(colors.text_h5),
                color(colors.text_h6),
            ],
        },
        typography: export_typography(theme, font_family),
        dimensions: export_dimensions(theme),
    }
}

/// Builds a publication-grade paper-light [`gmark_export::ExportTheme`] while preserving
/// the active theme's typography, optional `font_family`, and corner dimensions.
///
/// Used as the default export palette so documents exported while editing in dark mode
/// still produce crisp, high-contrast white-page PDF/PNG/HTML output.
#[must_use]
pub fn paper_light_export_theme(
    theme: &Theme,
    font_family: Option<String>,
) -> gmark_export::ExportTheme {
    use gmark_export::ExportColor;

    let white = ExportColor::opaque(0xFF, 0xFF, 0xFF);
    let charcoal = ExportColor::opaque(0x1D, 0x1F, 0x23);
    let deep_ink = ExportColor::opaque(0x11, 0x13, 0x17);

    gmark_export::ExportTheme {
        color_scheme: gmark_export::ExportColorScheme::Light,
        colors: gmark_export::ExportThemeColors {
            background: white,
            text: charcoal,
            muted: ExportColor::opaque(0x5C, 0x64, 0x70),
            link: ExportColor::opaque(0x1D, 0x5F, 0xC8),
            border: ExportColor::opaque(0xD8, 0xDE, 0xE6),
            code_background: ExportColor::opaque(0xF5, 0xF7, 0xFA),
            code_text: ExportColor::opaque(0x1F, 0x23, 0x28),
            comment_background: ExportColor {
                red: 0x64,
                green: 0x74,
                blue: 0x8B,
                alpha: 0.12,
            },
            highlight_background: gmark_export::ExportThemeColors::default_highlight_background(
                gmark_export::ExportColorScheme::Light,
            ),
            table_header_background: ExportColor::opaque(0xF3, 0xF5, 0xF8),
            table_cell_background: white,
            quote_border: ExportColor::opaque(0xB8, 0xC2, 0xCF),
            quote_text: ExportColor::opaque(0x4A, 0x52, 0x5E),
            callout_note_background: ExportColor::opaque(0xF0, 0xF6, 0xFF),
            callout_note_border: ExportColor::opaque(0x25, 0x63, 0xEB),
            callout_tip_background: ExportColor::opaque(0xEF, 0xFA, 0xF3),
            callout_tip_border: ExportColor::opaque(0x15, 0x80, 0x3D),
            callout_important_background: ExportColor::opaque(0xF6, 0xF2, 0xFF),
            callout_important_border: ExportColor::opaque(0x7C, 0x3A, 0xED),
            callout_warning_background: ExportColor::opaque(0xFF, 0xF8, 0xEB),
            callout_warning_border: ExportColor::opaque(0xC2, 0x6D, 0x0E),
            callout_caution_background: ExportColor::opaque(0xFF, 0xF2, 0xF2),
            callout_caution_border: ExportColor::opaque(0xDC, 0x26, 0x26),
            heading: [
                deep_ink,
                deep_ink,
                charcoal,
                charcoal,
                ExportColor::opaque(0x3B, 0x41, 0x4B),
                ExportColor::opaque(0x52, 0x5A, 0x66),
            ],
        },
        typography: export_typography(theme, font_family),
        dimensions: export_dimensions(theme),
    }
}

/// Resolves the [`gmark_export::ExportTheme`] according to the user's export theme preference.
///
/// When `follow_editor_theme` is `true`, returns the active editor theme's colors;
/// otherwise returns the publication-grade [`paper_light_export_theme`].
#[must_use]
pub fn resolve_export_theme(
    theme: &Theme,
    follow_editor_theme: bool,
    font_family: Option<String>,
) -> gmark_export::ExportTheme {
    if follow_editor_theme {
        export_theme_with_font_family(theme, font_family)
    } else {
        paper_light_export_theme(theme, font_family)
    }
}

fn export_typography(
    theme: &Theme,
    font_family: Option<String>,
) -> gmark_export::ExportThemeTypography {
    let typography = &theme.typography;
    let font_family = font_family
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    gmark_export::ExportThemeTypography {
        text_size: typography.text_size,
        text_line_height: typography.text_line_height,
        heading_sizes: [
            typography.h1_size,
            typography.h2_size,
            typography.h3_size,
            typography.h4_size,
            typography.h5_size,
            typography.h6_size,
        ],
        heading_weight: font_weight(&typography.h1_weight),
        code_size: typography.code_size,
        font_family,
    }
}

fn export_dimensions(theme: &Theme) -> gmark_export::ExportThemeDimensions {
    gmark_export::ExportThemeDimensions {
        callout_radius: theme.dimensions.callout_radius,
        code_background_radius: theme.dimensions.code_bg_radius,
    }
}

fn color(color: Hsla) -> gmark_export::ExportColor {
    let color = Rgba::from(color);
    gmark_export::ExportColor {
        red: channel(color.r),
        green: channel(color.g),
        blue: channel(color.b),
        alpha: color.a.clamp(0.0, 1.0),
    }
}

fn channel(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn font_weight(weight: &FontWeightDef) -> gmark_export::ExportFontWeight {
    match weight {
        FontWeightDef::Thin => gmark_export::ExportFontWeight::Thin,
        FontWeightDef::Light => gmark_export::ExportFontWeight::Light,
        FontWeightDef::Normal => gmark_export::ExportFontWeight::Normal,
        FontWeightDef::Medium => gmark_export::ExportFontWeight::Medium,
        FontWeightDef::Semibold => gmark_export::ExportFontWeight::Semibold,
        FontWeightDef::Bold => gmark_export::ExportFontWeight::Bold,
        FontWeightDef::Extrabold => gmark_export::ExportFontWeight::Extrabold,
        FontWeightDef::Black => gmark_export::ExportFontWeight::Black,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_theme_maps_highlight_background_for_editor_and_paper_light_palettes() {
        let dark = Theme::gmark_dark();
        let exported_dark = export_theme(&dark);
        assert_eq!(
            exported_dark.colors.highlight_background,
            color(dark.colors.highlight_bg)
        );

        let light = Theme::gmark_light();
        let exported_light = export_theme(&light);
        assert_eq!(
            exported_light.colors.highlight_background,
            color(light.colors.highlight_bg)
        );

        let paper = paper_light_export_theme(&dark, None);
        assert_eq!(
            paper.colors.highlight_background,
            gmark_export::ExportThemeColors::default_highlight_background(
                gmark_export::ExportColorScheme::Light,
            )
        );
    }
}
