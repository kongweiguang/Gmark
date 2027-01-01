// @author kongweiguang

//! Publication-grade paper-light export theme and `resolve_export_theme` verification tests.

use gmark_config::export_contract::{ExportColor, ExportColorScheme};
use gmark_ui::theme::{
    Theme,
    export::{
        export_theme, export_theme_with_font_family, paper_light_export_theme, resolve_export_theme,
    },
};

fn relative_luminance(c: ExportColor) -> f32 {
    let channel = |v: u8| {
        let srgb = f32::from(v) / 255.0;
        if srgb <= 0.03928 {
            srgb / 12.92
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.red) + 0.7152 * channel(c.green) + 0.0722 * channel(c.blue)
}

fn contrast_ratio(a: ExportColor, b: ExportColor) -> f32 {
    let (l1, l2) = (relative_luminance(a), relative_luminance(b));
    (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
}

#[test]
fn paper_light_export_theme_uses_crisp_light_palette_and_preserves_typography_and_dimensions() {
    let mut dark = Theme::gmark_dark();
    dark.typography.text_size = 19.0;
    dark.typography.text_line_height = 1.75;
    dark.typography.code_size = 15.0;
    dark.dimensions.callout_radius = 9.0;
    dark.dimensions.code_bg_radius = 7.0;

    let paper = paper_light_export_theme(&dark, None);
    assert_eq!(paper.color_scheme, ExportColorScheme::Light);

    // Pure white page background & deep charcoal body text.
    assert_eq!(
        paper.colors.background,
        ExportColor::opaque(0xFF, 0xFF, 0xFF)
    );
    assert_eq!(paper.colors.text, ExportColor::opaque(0x1D, 0x1F, 0x23));
    assert!(contrast_ratio(paper.colors.text, paper.colors.background) > 15.0);
    assert!(contrast_ratio(paper.colors.link, paper.colors.background) >= 4.5);
    assert!(contrast_ratio(paper.colors.muted, paper.colors.background) >= 4.5);
    assert!(contrast_ratio(paper.colors.code_text, paper.colors.code_background) >= 10.0);
    assert_ne!(paper.colors.code_background, paper.colors.background);
    assert_ne!(
        paper.colors.table_header_background,
        paper.colors.background
    );

    for heading in paper.colors.heading {
        assert!(contrast_ratio(heading, paper.colors.background) >= 6.0);
    }

    // All 5 callouts have distinct soft-tinted fills and readable accent borders.
    let callouts = [
        (
            paper.colors.callout_note_background,
            paper.colors.callout_note_border,
        ),
        (
            paper.colors.callout_tip_background,
            paper.colors.callout_tip_border,
        ),
        (
            paper.colors.callout_important_background,
            paper.colors.callout_important_border,
        ),
        (
            paper.colors.callout_warning_background,
            paper.colors.callout_warning_border,
        ),
        (
            paper.colors.callout_caution_background,
            paper.colors.callout_caution_border,
        ),
    ];
    for (index, (bg, border)) in callouts.iter().enumerate() {
        assert_ne!(*bg, paper.colors.background);
        assert!(
            contrast_ratio(paper.colors.text, *bg) >= 12.0,
            "body text must stay highly readable inside callout {index}"
        );
        assert!(
            contrast_ratio(*border, *bg) >= 3.0,
            "callout border {index} must be clearly visible against callout fill"
        );
        for (other_idx, (other_bg, other_border)) in callouts.iter().enumerate() {
            if index != other_idx {
                assert_ne!(
                    bg, other_bg,
                    "callout backgrounds {index} and {other_idx} must be distinct"
                );
                assert_ne!(
                    border, other_border,
                    "callout borders {index} and {other_idx} must be distinct"
                );
            }
        }
    }

    // Preserves active theme typography & corner dimensions.
    assert_eq!(paper.typography.text_size, 19.0);
    assert_eq!(paper.typography.text_line_height, 1.75);
    assert_eq!(paper.typography.code_size, 15.0);
    assert_eq!(paper.dimensions.callout_radius, 9.0);
    assert_eq!(paper.dimensions.code_background_radius, 7.0);
}

#[test]
fn resolve_export_theme_switches_between_paper_light_and_editor_theme() {
    let dark = Theme::paper_dark();
    let default_resolved = resolve_export_theme(&dark, false, None);
    assert_eq!(default_resolved, paper_light_export_theme(&dark, None));
    assert_eq!(default_resolved.color_scheme, ExportColorScheme::Light);
    assert_eq!(default_resolved.typography.font_family, None);

    let follow_resolved = resolve_export_theme(&dark, true, None);
    assert_eq!(follow_resolved, export_theme(&dark));
    assert_eq!(follow_resolved.color_scheme, ExportColorScheme::Dark);

    let with_font = resolve_export_theme(&dark, false, Some("  Inter, PingFang SC  ".to_owned()));
    assert_eq!(
        with_font.typography.font_family.as_deref(),
        Some("Inter, PingFang SC")
    );
    let with_blank = export_theme_with_font_family(&dark, Some("   ".to_owned()));
    assert_eq!(with_blank.typography.font_family, None);
}
