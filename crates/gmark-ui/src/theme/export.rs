// @author kongweiguang

//! Converts GPUI-owned [`Theme`] values into platform-independent [`gmark_config::export_contract::ExportTheme`].

use gmark_config::{EditorFontStack, export_contract};
use gpui::{Hsla, Rgba};

use crate::text::source_monospace_font_family;

use super::{FontWeightDef, MarkdownBlockTokens, MarkdownTypographyTokens, Theme};

/// Projects the active GPUI [`Theme`] into an [`export_contract::ExportTheme`] for HTML/PDF/PNG export.
#[must_use]
pub fn export_theme(theme: &Theme) -> export_contract::ExportTheme {
    export_theme_with_fonts(theme, None, None)
}

/// Projects the active GPUI [`Theme`] into an [`export_contract::ExportTheme`] with an optional
/// custom editor `font_family` forwarded to [`export_contract::ExportThemeTypography::font_family`].
#[must_use]
pub fn export_theme_with_font_family(
    theme: &Theme,
    font_family: Option<String>,
) -> export_contract::ExportTheme {
    export_theme_with_fonts(theme, font_family, None)
}

/// Projects the active GPUI [`Theme`] into an [`export_contract::ExportTheme`] with optional
/// primary body and monospace font family overrides.
#[must_use]
pub fn export_theme_with_fonts(
    theme: &Theme,
    font_family: Option<String>,
    mono_font_family: Option<String>,
) -> export_contract::ExportTheme {
    let colors = &theme.colors;
    export_contract::ExportTheme {
        color_scheme: if colors.editor_background.l < 0.5 {
            export_contract::ExportColorScheme::Dark
        } else {
            export_contract::ExportColorScheme::Light
        },
        colors: export_contract::ExportThemeColors {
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
        typography: export_typography(theme, font_family, mono_font_family),
        dimensions: export_dimensions(theme),
    }
}

/// Builds a publication-grade paper-light [`export_contract::ExportTheme`] while preserving
/// the active theme's typography, optional `font_family`, and corner dimensions.
///
/// Used as the default export palette so documents exported while editing in dark mode
/// still produce crisp, high-contrast white-page PDF/PNG/HTML output.
#[must_use]
pub fn paper_light_export_theme(
    theme: &Theme,
    font_family: Option<String>,
) -> export_contract::ExportTheme {
    paper_light_export_theme_with_fonts(theme, font_family, None)
}

/// Builds a publication-grade paper-light [`export_contract::ExportTheme`] with optional
/// body and monospace font family overrides.
#[must_use]
pub fn paper_light_export_theme_with_fonts(
    theme: &Theme,
    font_family: Option<String>,
    mono_font_family: Option<String>,
) -> export_contract::ExportTheme {
    use export_contract::ExportColor;

    let white = ExportColor::opaque(0xFF, 0xFF, 0xFF);
    let charcoal = ExportColor::opaque(0x1D, 0x1F, 0x23);
    let deep_ink = ExportColor::opaque(0x11, 0x13, 0x17);

    export_contract::ExportTheme {
        color_scheme: export_contract::ExportColorScheme::Light,
        colors: export_contract::ExportThemeColors {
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
            highlight_background: export_contract::ExportThemeColors::default_highlight_background(
                export_contract::ExportColorScheme::Light,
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
        typography: export_typography(theme, font_family, mono_font_family),
        dimensions: export_dimensions(theme),
    }
}

/// Resolves the [`export_contract::ExportTheme`] according to the user's export theme preference.
///
/// When `follow_editor_theme` is `true`, returns the active editor theme's colors;
/// otherwise returns the publication-grade [`paper_light_export_theme`].
#[must_use]
pub fn resolve_export_theme(
    theme: &Theme,
    follow_editor_theme: bool,
    font_family: Option<String>,
) -> export_contract::ExportTheme {
    resolve_export_theme_with_fonts(theme, follow_editor_theme, font_family, None)
}

/// Resolves the [`export_contract::ExportTheme`] with optional body and monospace font overrides.
#[must_use]
pub fn resolve_export_theme_with_fonts(
    theme: &Theme,
    follow_editor_theme: bool,
    font_family: Option<String>,
    mono_font_family: Option<String>,
) -> export_contract::ExportTheme {
    if follow_editor_theme {
        export_theme_with_fonts(theme, font_family, mono_font_family)
    } else {
        paper_light_export_theme_with_fonts(theme, font_family, mono_font_family)
    }
}

/// Prefer to read the `theme.markdown_style` layout token, and fall back to compatibility when only the history `theme.typography` field is modified.
fn export_typography(
    theme: &Theme,
    font_family: Option<String>,
    mono_font_family: Option<String>,
) -> export_contract::ExportThemeTypography {
    let legacy = &theme.typography;
    let ms = &theme.markdown_style.typography;
    let defaults = MarkdownTypographyTokens::default();
    let pick_f32 = |style_val: f32, legacy_val: f32, default_val: f32| {
        if (style_val - default_val).abs() > f32::EPSILON {
            style_val
        } else {
            legacy_val
        }
    };
    let normalize_font = |value: Option<String>| {
        value
            .map(|item| item.trim().to_owned())
            .filter(|item| !item.is_empty())
    };
    let font_family =
        normalize_font(font_family).or_else(|| normalize_font(ms.body_font_family.clone()));
    let mono_font_family = merge_mono_font_fallbacks(
        font_family.as_deref(),
        normalize_font(mono_font_family).or_else(|| normalize_font(ms.code_font_family.clone())),
    );
    let heading_weight = if ms.h1.weight != defaults.h1.weight {
        &ms.h1.weight
    } else {
        &legacy.h1_weight
    };
    export_contract::ExportThemeTypography {
        text_size: pick_f32(ms.text_size, legacy.text_size, defaults.text_size),
        text_line_height: pick_f32(
            ms.text_line_height,
            legacy.text_line_height,
            defaults.text_line_height,
        ),
        heading_sizes: [
            pick_f32(ms.h1.size, legacy.h1_size, defaults.h1.size),
            pick_f32(ms.h2.size, legacy.h2_size, defaults.h2.size),
            pick_f32(ms.h3.size, legacy.h3_size, defaults.h3.size),
            pick_f32(ms.h4.size, legacy.h4_size, defaults.h4.size),
            pick_f32(ms.h5.size, legacy.h5_size, defaults.h5.size),
            pick_f32(ms.h6.size, legacy.h6_size, defaults.h6.size),
        ],
        heading_weight: font_weight(heading_weight),
        code_size: pick_f32(ms.code_size, legacy.code_size, defaults.code_size),
        font_family,
        mono_font_family,
    }
}

/// Prefer to read the rounded token of `theme.markdown_style.blocks`, and fall back to compatibility when only the history field of `theme.dimensions` is modified.
fn export_dimensions(theme: &Theme) -> export_contract::ExportThemeDimensions {
    let blocks = &theme.markdown_style.blocks;
    let defaults = MarkdownBlockTokens::default();
    let pick_f32 = |style_val: f32, legacy_val: f32, default_val: f32| {
        if (style_val - default_val).abs() > f32::EPSILON {
            style_val
        } else {
            legacy_val
        }
    };
    export_contract::ExportThemeDimensions {
        callout_radius: pick_f32(
            blocks.callout_radius,
            theme.dimensions.callout_radius,
            defaults.callout_radius,
        ),
        code_background_radius: pick_f32(
            blocks.inline_code_radius,
            theme.dimensions.code_bg_radius,
            defaults.inline_code_radius,
        ),
    }
}

/// When the user configures a fallback stack with multiple fonts, the fallback entries are merged into the end of the export uniform font stack in order, and deduplicated based on ASCII case.
///
/// Maintain the existing behavior when using a single font or without a configured text stack, to avoid interfering with the default export results when no fallback chain is set.
fn merge_mono_font_fallbacks(
    font_family: Option<&str>,
    mono_font_family: Option<String>,
) -> Option<String> {
    let Some(ff) = font_family else {
        return mono_font_family;
    };
    let user_stack = EditorFontStack::parse(ff);
    if user_stack.len() <= 1 {
        return mono_font_family;
    }
    let mut merged = Vec::new();
    let push_unique = |target: &mut Vec<String>, candidate: &str| {
        let trimmed = candidate.trim();
        if !trimmed.is_empty()
            && !target
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            target.push(trimmed.to_owned());
        }
    };
    match mono_font_family {
        Some(mf) => {
            for entry in EditorFontStack::parse(&mf).entries() {
                push_unique(&mut merged, entry);
            }
            if merged.is_empty() {
                push_unique(&mut merged, source_monospace_font_family());
            }
        }
        None => push_unique(&mut merged, source_monospace_font_family()),
    }
    for entry in user_stack.entries() {
        push_unique(&mut merged, entry);
    }
    (!merged.is_empty()).then(|| merged.join(", "))
}

fn color(color: Hsla) -> export_contract::ExportColor {
    let color = Rgba::from(color);
    export_contract::ExportColor {
        red: channel(color.r),
        green: channel(color.g),
        blue: channel(color.b),
        alpha: color.a.clamp(0.0, 1.0),
    }
}

fn channel(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn font_weight(weight: &FontWeightDef) -> export_contract::ExportFontWeight {
    match weight {
        FontWeightDef::Thin => export_contract::ExportFontWeight::Thin,
        FontWeightDef::Light => export_contract::ExportFontWeight::Light,
        FontWeightDef::Normal => export_contract::ExportFontWeight::Normal,
        FontWeightDef::Medium => export_contract::ExportFontWeight::Medium,
        FontWeightDef::Semibold => export_contract::ExportFontWeight::Semibold,
        FontWeightDef::Bold => export_contract::ExportFontWeight::Bold,
        FontWeightDef::Extrabold => export_contract::ExportFontWeight::Extrabold,
        FontWeightDef::Black => export_contract::ExportFontWeight::Black,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/theme/export.rs"]
mod tests;
