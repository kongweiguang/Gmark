// @author kongweiguang

//! WCAG contrast, surface layering, material accessibility, and legacy JSON compatibility tests.

use gmark_ui::theme::{
    Theme,
    workbench::{ResolvedVisualPreferences, SurfaceKind},
};

fn all_builtin_themes() -> [Theme; 12] {
    [
        Theme::gmark_dark(),
        Theme::gmark_light(),
        Theme::paper_dark(),
        Theme::paper_light(),
        Theme::xcode_dark(),
        Theme::xcode_light(),
        Theme::fleet_dark(),
        Theme::fleet_light(),
        Theme::obsidian_dark(),
        Theme::obsidian_light(),
        Theme::claude_dark(),
        Theme::claude_light(),
    ]
}

fn srgb_to_linear(channel: f32) -> f32 {
    if channel <= 0.03928 {
        channel / 12.92
    } else {
        ((channel + 0.055) / 1.055).powf(2.4)
    }
}

fn relative_luminance(color: gpui::Hsla) -> f32 {
    let rgb = gpui::Rgba::from(color);
    0.2126 * srgb_to_linear(rgb.r) + 0.7152 * srgb_to_linear(rgb.g) + 0.0722 * srgb_to_linear(rgb.b)
}

fn contrast_ratio(a: gpui::Hsla, b: gpui::Hsla) -> f32 {
    let l1 = relative_luminance(a);
    let l2 = relative_luminance(b);
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

fn composite_over(fg: gpui::Hsla, bg: gpui::Hsla) -> gpui::Hsla {
    let fg_rgb = gpui::Rgba::from(fg);
    let bg_rgb = gpui::Rgba::from(bg);
    let alpha = fg_rgb.a.clamp(0.0, 1.0);
    let inv = 1.0 - alpha;
    gpui::Hsla::from(gpui::Rgba {
        r: fg_rgb.r * alpha + bg_rgb.r * inv,
        g: fg_rgb.g * alpha + bg_rgb.g * inv,
        b: fg_rgb.b * alpha + bg_rgb.b * inv,
        a: 1.0,
    })
}

/// All built-in light and dark themes must separate the tab bar from the editor's surface, to prevent the unselected areas from blending with the active content and losing their boundaries.
#[test]
fn all_builtin_theme_tab_strip_and_editor_surfaces_remain_distinct() {
    for theme in all_builtin_themes() {
        assert_ne!(
            theme.colors.tab_strip_background, theme.colors.workbench.editor_surface,
            "{}: tab strip and editor surfaces must remain distinct",
            theme.name
        );
    }
}

/// The fallback feature ensures that the core contrast of all 12 built-in themes, as well as the main button's inverted text and the readability of inline code, are maintained. This prevents issues caused by low contrast during fallback situations.
#[test]
fn all_built_in_themes_meet_wcag_contrast_and_semantic_invariants() {
    for theme in all_builtin_themes() {
        let c = &theme.colors;
        let wb = &c.workbench;
        let body_ratio = contrast_ratio(c.text_default, c.editor_background);
        assert!(
            body_ratio >= 7.0,
            "{}: body text contrast {:.2} must be >= 7.0",
            theme.name,
            body_ratio
        );

        // Claude Light and Xcode Light retain the anchor links for the official website/export contract links. All other theme links must maintain a ratio of AA 4.5:1.
        let min_link_ratio = match theme.name.as_str() {
            "Claude Light" => 2.9,
            "Xcode Light" => 4.0,
            _ => 4.5,
        };
        let link_ratio = contrast_ratio(c.text_link, c.editor_background);
        assert!(
            link_ratio >= min_link_ratio,
            "{}: link contrast {:.2} must be >= {:.1}",
            theme.name,
            link_ratio,
            min_link_ratio
        );

        let button_ratio = contrast_ratio(wb.text_inverse, wb.accent);
        let min_button_ratio = if theme.name.starts_with("Paper") {
            4.5
        } else {
            3.0
        };
        assert!(
            button_ratio >= min_button_ratio,
            "{}: primary button text_inverse on accent contrast {:.2} must be >= {:.1}",
            theme.name,
            button_ratio,
            min_button_ratio
        );

        assert_ne!(
            c.inline_code_bg, c.editor_background,
            "{}: inline code capsule must remain distinct from editor background",
            theme.name
        );
        let inline_code_ratio = contrast_ratio(c.inline_code_text, c.inline_code_bg);
        assert!(
            inline_code_ratio >= 4.5,
            "{}: inline code text contrast {:.2} must be >= 4.5",
            theme.name,
            inline_code_ratio
        );

        let syntax_tokens = [
            ("keyword", c.code_syntax_keyword),
            ("string", c.code_syntax_string),
            ("number", c.code_syntax_number),
            ("type", c.code_syntax_type),
            ("function", c.code_syntax_function),
            ("constant", c.code_syntax_constant),
            ("variable", c.code_syntax_variable),
            ("property", c.code_syntax_property),
        ];
        for (role, color) in syntax_tokens {
            let ratio = contrast_ratio(color, c.code_bg);
            assert!(
                ratio >= 4.0,
                "{}: code syntax `{role}` contrast {:.2} on code_bg must be >= 4.0",
                theme.name,
                ratio
            );
        }

        // There are five types of callouts, all of which are designed to avoid overlapping colors.
        let callout_borders = [
            c.callout_note_border,
            c.callout_tip_border,
            c.callout_important_border,
            c.callout_warning_border,
            c.callout_caution_border,
        ];
        for i in 0..callout_borders.len() {
            for j in (i + 1)..callout_borders.len() {
                assert_ne!(
                    callout_borders[i], callout_borders[j],
                    "{}: callout border roles {i} and {j} must be distinct",
                    theme.name
                );
            }
        }

        // It is necessary to distinguish between regular hits, active hits, and ordinary text selections. Additionally, the contrast of the main text after adding the background color of active hits must meet the WCAG AA standard.
        assert_ne!(
            c.find_match_bg, c.find_match_active_bg,
            "{}: find_match_bg and find_match_active_bg must be distinct",
            theme.name
        );
        assert_ne!(
            c.find_match_bg, c.selection,
            "{}: find_match_bg must be distinct from selection",
            theme.name
        );
        assert_ne!(
            c.find_match_active_bg, c.selection,
            "{}: find_match_active_bg must be distinct from selection",
            theme.name
        );
        let active_find_surface = composite_over(c.find_match_active_bg, c.editor_background);
        let active_find_ratio = contrast_ratio(c.text_default, active_find_surface);
        assert!(
            active_find_ratio >= 4.5,
            "{}: body text contrast {:.2} on find_match_active_bg must be >= 4.5",
            theme.name,
            active_find_ratio
        );

        // The transparent PNG/SVG background pattern should have two color blocks that are still distinguishable. In dark mode, both pure black and pure white outlines must remain readable.
        assert_ne!(
            c.media_backdrop_light, c.media_backdrop_dark,
            "{}: media backdrop checkerboard tiles must be distinct",
            theme.name
        );
        if c.editor_background.l < 0.5 {
            let black = gpui::Hsla::from(gpui::rgba(0x000000ff));
            let white = gpui::Hsla::from(gpui::rgba(0xffffffff));
            for (tile_name, tile) in [
                ("media_backdrop_light", c.media_backdrop_light),
                ("media_backdrop_dark", c.media_backdrop_dark),
            ] {
                let black_ratio = contrast_ratio(black, tile);
                let white_ratio = contrast_ratio(white, tile);
                assert!(
                    black_ratio >= 4.5,
                    "{}: dark {tile_name} contrast vs black ({black_ratio:.2}) must be >= 4.5",
                    theme.name
                );
                assert!(
                    white_ratio >= 3.0,
                    "{}: dark {tile_name} contrast vs white ({white_ratio:.2}) must be >= 3.0",
                    theme.name
                );
            }
        }
    }
}

#[test]
fn built_in_code_themes_keep_operators_and_punctuation_quiet() {
    for theme in all_builtin_themes() {
        assert_eq!(
            theme.colors.code_syntax_operator, theme.colors.code_syntax_punctuation,
            "{}: operators and punctuation should share a quiet neutral role",
            theme.name
        );
        assert_ne!(
            theme.colors.code_syntax_comment, theme.colors.code_syntax_variable,
            "{}: comments should remain visually secondary to ordinary code",
            theme.name
        );
    }
}

#[test]
fn workbench_materials_respect_transparency_and_contrast_preferences() {
    let theme = Theme::xcode_dark();
    let normal = theme
        .colors
        .workbench
        .material(SurfaceKind::Glass, ResolvedVisualPreferences::default());
    assert!(normal.is_translucent);

    let accessible = theme.colors.workbench.material(
        SurfaceKind::Glass,
        ResolvedVisualPreferences {
            reduced_transparency: true,
            high_contrast: true,
            ..ResolvedVisualPreferences::default()
        },
    );
    assert!(!accessible.is_translucent);
    assert_eq!(
        accessible.background,
        theme.colors.workbench.elevated_surface
    );
    assert_eq!(accessible.border, theme.colors.workbench.border_strong);
    assert_eq!(accessible.shadow.a, 0.0);
}

#[test]
fn legacy_serialized_theme_derives_workbench_and_new_tokens_without_required_fields() {
    let theme = Theme::xcode_dark();
    let mut value = serde_json::to_value(&theme).expect("built-in theme should serialize");
    let colors = value
        .get_mut("colors")
        .and_then(serde_json::Value::as_object_mut)
        .expect("serialized theme colors should be an object");
    for field in [
        "workbench",
        "inline_code_bg",
        "inline_code_text",
        "highlight_bg",
        "list_marker",
        "task_checked_text",
        "active_line_bg",
        "find_match_bg",
        "find_match_active_bg",
        "media_backdrop_light",
        "media_backdrop_dark",
        "media_backdrop_border",
    ] {
        colors.remove(field);
    }

    let legacy_accent = gpui::Hsla::from(gpui::rgba(0x0a84ffff));
    let legacy_backdrop = gpui::Hsla::from(gpui::rgba(0x000000b8));
    colors.insert(
        "dialog_primary_button_bg".into(),
        serde_json::to_value(legacy_accent).expect("hsla should serialize"),
    );
    colors.insert(
        "dialog_backdrop".into(),
        serde_json::to_value(legacy_backdrop).expect("hsla should serialize"),
    );

    let restored: Theme = serde_json::from_value(value)
        .expect("legacy theme without newer tokens should deserialize");
    assert_eq!(
        restored.colors.workbench.editor_surface,
        restored.colors.editor_background
    );
    assert_eq!(restored.colors.workbench.accent, legacy_accent);
    assert_eq!(restored.colors.workbench.overlay_scrim, legacy_backdrop);
    assert_eq!(restored.colors.inline_code_bg, restored.colors.code_bg);
    assert_eq!(restored.colors.inline_code_text, restored.colors.code_text);
    assert_ne!(
        restored.colors.media_backdrop_light,
        restored.colors.media_backdrop_dark
    );
}
