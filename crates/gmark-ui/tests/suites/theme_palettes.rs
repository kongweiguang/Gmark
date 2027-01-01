// @author kongweiguang

//! Built-in theme palette anchors, resolution matrix, ThemeManager behavior, and export mapping.

use gmark_ui::theme::{
    Theme, ThemeAppearance, ThemeManager, ThemePalette, export_theme, resolved_theme_id,
};
use gpui::{WindowAppearance, rgba};

/// The display name can be adjusted, but the lightness and darkness of the themes must still maintain their respective canvas contrasts.
#[test]
fn built_in_themes_have_stable_names_and_distinct_surfaces() {
    let gmark_dark = Theme::gmark_dark();
    let gmark_light = Theme::gmark_light();
    let xcode_dark = Theme::xcode_dark();
    let xcode_light = Theme::xcode_light();
    let fleet_dark = Theme::fleet_dark();
    let fleet_light = Theme::fleet_light();
    let obsidian_dark = Theme::obsidian_dark();
    let obsidian_light = Theme::obsidian_light();
    let claude_dark = Theme::claude_dark();
    let claude_light = Theme::claude_light();

    assert_eq!(gmark_dark.name, "Gmark Dark");
    assert_eq!(gmark_light.name, "Gmark Light");
    assert_ne!(
        gmark_dark.colors.editor_background,
        gmark_light.colors.editor_background
    );
    assert_ne!(
        gmark_light.colors.editor_background,
        Theme::paper_light().colors.editor_background
    );
    assert_ne!(
        gmark_dark.colors.editor_background,
        Theme::paper_dark().colors.editor_background
    );
    assert_eq!(
        gmark_light.colors.editor_background,
        rgba(0xfcfcfdff).into()
    );
    assert_eq!(gmark_light.colors.text_default, rgba(0x18202cff).into());
    assert_eq!(gmark_light.colors.text_link, rgba(0x2b6ce6ff).into());
    assert_eq!(gmark_light.colors.inline_code_text, rgba(0x3749b8ff).into());
    assert_eq!(gmark_dark.colors.editor_background, rgba(0x161a23ff).into());
    assert_eq!(gmark_dark.colors.text_default, rgba(0xe2e8f2ff).into());
    assert_eq!(gmark_dark.colors.text_link, rgba(0x5c9dffff).into());
    assert_eq!(gmark_dark.colors.workbench.accent, rgba(0x3574f0ff).into());
    assert_eq!(gmark_dark.colors.inline_code_text, rgba(0x93b8ffff).into());

    assert_eq!(xcode_dark.name, "Xcode Dark");
    assert_eq!(xcode_light.name, "Xcode Light");
    assert_eq!(fleet_dark.name, "Fleet Dark");
    assert_eq!(fleet_light.name, "Fleet Light");
    assert_eq!(obsidian_dark.name, "Obsidian Dark");
    assert_eq!(obsidian_light.name, "Obsidian Light");
    assert_eq!(claude_dark.name, "Claude Dark");
    assert_eq!(claude_light.name, "Claude Light");
    assert_ne!(
        xcode_dark.colors.editor_background,
        xcode_light.colors.editor_background
    );
    assert_ne!(
        xcode_dark.colors.editor_background,
        fleet_dark.colors.editor_background
    );
    assert_ne!(
        xcode_light.colors.chrome_background,
        fleet_light.colors.chrome_background
    );
    assert_ne!(
        xcode_dark.colors.code_syntax_keyword,
        fleet_dark.colors.code_syntax_keyword
    );
    assert_ne!(
        xcode_dark.colors.editor_background,
        obsidian_dark.colors.editor_background
    );
    assert_ne!(
        xcode_light.colors.chrome_background,
        obsidian_light.colors.chrome_background
    );
    assert_ne!(
        obsidian_dark.colors.editor_background,
        claude_dark.colors.editor_background
    );
    assert_ne!(
        obsidian_light.colors.editor_background,
        claude_light.colors.editor_background
    );
    assert_ne!(
        xcode_dark.colors.workbench.accent,
        fleet_dark.colors.workbench.accent
    );
    assert_ne!(
        fleet_light.colors.workbench.accent,
        obsidian_light.colors.workbench.accent
    );
    assert_ne!(
        obsidian_dark.colors.workbench.accent,
        claude_dark.colors.workbench.accent
    );
}

#[test]
fn built_in_themes_keep_the_official_default_palette_anchors() {
    let xcode_dark = Theme::xcode_dark();
    let xcode_light = Theme::xcode_light();
    let fleet_dark = Theme::fleet_dark();
    let fleet_light = Theme::fleet_light();
    let obsidian_dark = Theme::obsidian_dark();
    let obsidian_light = Theme::obsidian_light();
    let claude_dark = Theme::claude_dark();
    let claude_light = Theme::claude_light();

    // Xcode 27 official color scheme diagram and default source code theme.
    assert_eq!(xcode_dark.colors.editor_background, rgba(0x292a30ff).into());
    assert_eq!(
        xcode_dark.colors.code_syntax_keyword,
        rgba(0xff7ab2ff).into()
    );
    assert_eq!(
        xcode_light.colors.editor_background,
        rgba(0xffffffff).into()
    );
    assert_eq!(
        xcode_light.colors.code_syntax_keyword,
        rgba(0xad3da4ff).into()
    );

    // Fleet 1.48 official product diagram and the stable anchor points for Fleet Dark/Light in the theme editor.
    assert_eq!(fleet_dark.colors.editor_background, rgba(0x18191bff).into());
    assert_eq!(fleet_dark.colors.chrome_background, rgba(0x090909ff).into());
    assert_eq!(
        fleet_dark.colors.code_syntax_keyword,
        rgba(0x82d2ceff).into()
    );
    assert_eq!(
        fleet_light.colors.editor_background,
        rgba(0xffffffff).into()
    );
    assert_eq!(
        fleet_light.colors.chrome_background,
        rgba(0xf2f2f2ff).into()
    );
    assert_eq!(
        fleet_light.colors.code_syntax_keyword,
        rgba(0x07805fff).into()
    );

    // Obsidian 1.12.7 official app.css file, including the base and code sections.
    assert_eq!(
        obsidian_dark.colors.editor_background,
        rgba(0x1e1e1eff).into()
    );
    assert_eq!(obsidian_dark.colors.text_default, rgba(0xdadadaff).into());
    assert_eq!(
        obsidian_dark.colors.code_syntax_keyword,
        rgba(0xfa99cdff).into()
    );
    assert_eq!(
        obsidian_light.colors.editor_background,
        rgba(0xffffffff).into()
    );
    assert_eq!(obsidian_light.colors.text_default, rgba(0x222222ff).into());
    assert_eq!(
        obsidian_light.colors.code_syntax_keyword,
        rgba(0xd53984ff).into()
    );

    // Claude.com's current official website uses the CSS variables "theme-main" and "theme-dark" along with the Clay brand-related variables.
    assert_eq!(
        claude_dark.colors.editor_background,
        rgba(0x141413ff).into()
    );
    assert_eq!(claude_dark.colors.text_default, rgba(0xfaf9f5ff).into());
    assert_eq!(claude_dark.colors.text_link, rgba(0xc46849ff).into());
    assert_eq!(
        claude_light.colors.editor_background,
        rgba(0xfaf9f5ff).into()
    );
    assert_eq!(claude_light.colors.text_default, rgba(0x141413ff).into());
    assert_eq!(claude_light.colors.text_link, rgba(0xd97757ff).into());
}

#[test]
fn all_user_combinations_resolve_to_the_twelve_concrete_ids() {
    let cases = [
        (
            ThemeAppearance::Dark,
            ThemePalette::GMark,
            WindowAppearance::Dark,
            "gmark-dark",
        ),
        (
            ThemeAppearance::Light,
            ThemePalette::GMark,
            WindowAppearance::Dark,
            "gmark-light",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::GMark,
            WindowAppearance::Dark,
            "gmark-dark",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::GMark,
            WindowAppearance::Light,
            "gmark-light",
        ),
        (
            ThemeAppearance::Dark,
            ThemePalette::Paper,
            WindowAppearance::Dark,
            "paper-dark",
        ),
        (
            ThemeAppearance::Light,
            ThemePalette::Paper,
            WindowAppearance::Dark,
            "paper-light",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Paper,
            WindowAppearance::Dark,
            "paper-dark",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Paper,
            WindowAppearance::Light,
            "paper-light",
        ),
        (
            ThemeAppearance::Dark,
            ThemePalette::Xcode,
            WindowAppearance::Dark,
            "xcode-dark",
        ),
        (
            ThemeAppearance::Light,
            ThemePalette::Xcode,
            WindowAppearance::Dark,
            "xcode-light",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Xcode,
            WindowAppearance::Dark,
            "xcode-dark",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Xcode,
            WindowAppearance::Light,
            "xcode-light",
        ),
        (
            ThemeAppearance::Dark,
            ThemePalette::Fleet,
            WindowAppearance::Light,
            "fleet-dark",
        ),
        (
            ThemeAppearance::Light,
            ThemePalette::Fleet,
            WindowAppearance::Dark,
            "fleet-light",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Fleet,
            WindowAppearance::Dark,
            "fleet-dark",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Fleet,
            WindowAppearance::Light,
            "fleet-light",
        ),
        (
            ThemeAppearance::Dark,
            ThemePalette::Obsidian,
            WindowAppearance::Light,
            "obsidian-dark",
        ),
        (
            ThemeAppearance::Light,
            ThemePalette::Obsidian,
            WindowAppearance::Dark,
            "obsidian-light",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Obsidian,
            WindowAppearance::Dark,
            "obsidian-dark",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Obsidian,
            WindowAppearance::Light,
            "obsidian-light",
        ),
        (
            ThemeAppearance::Dark,
            ThemePalette::Claude,
            WindowAppearance::Light,
            "claude-dark",
        ),
        (
            ThemeAppearance::Light,
            ThemePalette::Claude,
            WindowAppearance::Dark,
            "claude-light",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Claude,
            WindowAppearance::Dark,
            "claude-dark",
        ),
        (
            ThemeAppearance::System,
            ThemePalette::Claude,
            WindowAppearance::Light,
            "claude-light",
        ),
    ];

    for (appearance, palette, platform, expected) in cases {
        assert_eq!(resolved_theme_id(appearance, palette, platform), expected);
    }
}

#[test]
fn invalid_theme_values_are_not_accepted() {
    assert_eq!(ThemeAppearance::parse("dark"), Some(ThemeAppearance::Dark));
    assert_eq!(
        ThemeAppearance::parse("light"),
        Some(ThemeAppearance::Light)
    );
    assert_eq!(
        ThemeAppearance::parse("system"),
        Some(ThemeAppearance::System)
    );
    assert_eq!(ThemeAppearance::parse("gmark"), None);
    assert_eq!(ThemePalette::default(), ThemePalette::GMark);
    assert_eq!(ThemePalette::parse("gmark"), Some(ThemePalette::GMark));
    assert_eq!(ThemePalette::GMark.as_str(), "gmark");
    assert_eq!(ThemePalette::parse("paper"), Some(ThemePalette::Paper));
    assert_eq!(ThemePalette::Paper.as_str(), "paper");
    assert_eq!(ThemePalette::parse("xcode"), Some(ThemePalette::Xcode));
    assert_eq!(ThemePalette::parse("fleet"), Some(ThemePalette::Fleet));
    assert_eq!(ThemePalette::Fleet.as_str(), "fleet");
    assert_eq!(ThemePalette::parse("jetbrains"), None);
    assert_eq!(
        ThemePalette::parse("obsidian"),
        Some(ThemePalette::Obsidian)
    );
    assert_eq!(ThemePalette::parse("claude"), Some(ThemePalette::Claude));
    assert_eq!(ThemePalette::Claude.as_str(), "claude");
    assert_eq!(ThemePalette::parse("custom:paper"), None);
}

#[test]
fn manager_preserves_palette_when_appearance_changes() {
    let mut manager = ThemeManager::default();
    assert!(manager.set_theme_preference(
        ThemeAppearance::Dark,
        ThemePalette::Fleet,
        WindowAppearance::Light,
    ));
    assert_eq!(manager.current_theme_id(), "fleet-dark");
    assert_eq!(manager.selected_appearance(), ThemeAppearance::Dark);
    assert_eq!(manager.selected_palette(), ThemePalette::Fleet);

    assert!(manager.set_theme_preference(
        ThemeAppearance::Light,
        ThemePalette::Fleet,
        WindowAppearance::Light,
    ));
    assert_eq!(manager.current_theme_id(), "fleet-light");
    assert_eq!(manager.selected_palette(), ThemePalette::Fleet);
}

#[test]
fn manager_preserves_appearance_when_palette_changes() {
    let mut manager = ThemeManager::default();
    manager.set_theme_preference(
        ThemeAppearance::Light,
        ThemePalette::Xcode,
        WindowAppearance::Dark,
    );

    assert!(manager.set_theme_preference(
        ThemeAppearance::Light,
        ThemePalette::Fleet,
        WindowAppearance::Dark,
    ));
    assert_eq!(manager.current_theme_id(), "fleet-light");
    assert_eq!(manager.selected_appearance(), ThemeAppearance::Light);
    assert_eq!(manager.selected_palette(), ThemePalette::Fleet);
}

#[test]
fn system_updates_only_when_system_appearance_is_selected() {
    let mut manager = ThemeManager::default();
    manager.set_theme_preference(
        ThemeAppearance::System,
        ThemePalette::Fleet,
        WindowAppearance::Dark,
    );
    assert_eq!(manager.current_theme_id(), "fleet-dark");
    assert!(manager.update_system_appearance(WindowAppearance::Light));
    assert_eq!(manager.current_theme_id(), "fleet-light");

    manager.set_theme_preference(
        ThemeAppearance::Dark,
        ThemePalette::Fleet,
        WindowAppearance::Light,
    );
    assert!(!manager.update_system_appearance(WindowAppearance::Dark));
    assert_eq!(manager.current_theme_id(), "fleet-dark");
}

#[test]
fn editor_overrides_survive_theme_changes() {
    let mut manager = ThemeManager::default();
    manager.set_editor_typography(20, 180);
    manager.set_editor_content_width(1_400);
    manager.set_theme_preference(
        ThemeAppearance::Light,
        ThemePalette::Xcode,
        WindowAppearance::Dark,
    );

    assert_eq!(manager.current().typography.text_size, 20.0);
    assert_eq!(manager.current().typography.text_line_height, 1.8);
    assert_eq!(manager.current().dimensions.centered_max_width, 1_400.0);
    assert_eq!(manager.current().colors.cursor, rgba(0x000000ff).into());

    assert!(!manager.set_theme_preference(
        ThemeAppearance::Light,
        ThemePalette::Xcode,
        WindowAppearance::Dark,
    ));
    assert_eq!(manager.current().typography.text_size, 20.0);
    assert_eq!(manager.current().dimensions.centered_max_width, 1_400.0);
}

#[test]
fn export_theme_preserves_color_scheme_and_typography() {
    let dark = export_theme(&Theme::paper_dark());
    let light = export_theme(&Theme::paper_light());
    assert_eq!(
        dark.color_scheme,
        gmark_config::export_contract::ExportColorScheme::Dark
    );
    assert_eq!(
        light.color_scheme,
        gmark_config::export_contract::ExportColorScheme::Light
    );
    assert_eq!(
        dark.typography.text_size,
        Theme::paper_dark().typography.text_size
    );
}

#[test]
fn gmark_first_party_themes_meet_contrast_and_layering_targets() {
    fn lum(c: gpui::Hsla) -> f32 {
        let rgb = gpui::Rgba::from(c);
        let lin = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b)
    }
    fn ratio(a: gpui::Hsla, b: gpui::Hsla) -> f32 {
        let (l1, l2) = (lum(a), lum(b));
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    let light = Theme::gmark_light();
    let dark = Theme::gmark_dark();
    assert!(ratio(light.colors.text_default, light.colors.editor_background) > 15.0);
    assert!(ratio(dark.colors.text_default, dark.colors.editor_background) > 13.5);

    for theme in [&light, &dark] {
        let c = &theme.colors;
        assert_ne!(c.tab_strip_background, c.workbench.editor_surface);
        assert_ne!(c.inline_code_bg, c.editor_background);
        assert!(ratio(c.text_link, c.editor_background) >= 4.5);
        assert!(ratio(c.inline_code_text, c.inline_code_bg) >= 4.5);
        assert!(ratio(c.workbench.text_inverse, c.workbench.accent) >= 4.0);
        for syntax in [
            c.code_syntax_keyword,
            c.code_syntax_string,
            c.code_syntax_number,
            c.code_syntax_type,
            c.code_syntax_function,
            c.code_syntax_constant,
            c.code_syntax_variable,
            c.code_syntax_property,
        ] {
            assert!(ratio(syntax, c.code_bg) >= 4.0);
        }
    }
}
