// @author kongweiguang

use super::{Theme, ThemeAppearance, ThemeManager, ThemePalette, resolved_theme_id};
use gpui::{WindowAppearance, rgba};

#[test]
fn built_in_themes_have_stable_names_and_distinct_surfaces() {
    let xcode_dark = Theme::xcode_dark();
    let xcode_light = Theme::xcode_light();
    let fleet_dark = Theme::fleet_dark();
    let fleet_light = Theme::fleet_light();
    let obsidian_dark = Theme::obsidian_dark();
    let obsidian_light = Theme::obsidian_light();
    let claude_dark = Theme::claude_dark();
    let claude_light = Theme::claude_light();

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

/// 所有内置深浅主题都必须把标签栏底与编辑器表面分层，避免未选中区域和活动内容融合后失去边界。
#[test]
fn all_builtin_theme_tab_strip_and_editor_surfaces_remain_distinct() {
    let themes = [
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
    ];

    for theme in themes {
        assert_ne!(
            theme.colors.tab_strip_background, theme.colors.workbench.editor_surface,
            "{}: tab strip and editor surfaces must remain distinct",
            theme.name
        );
    }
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
    0.2126 * srgb_to_linear(rgb.r)
        + 0.7152 * srgb_to_linear(rgb.g)
        + 0.0722 * srgb_to_linear(rgb.b)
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

/// 守卫全部 10 套内置主题的核心对比度、主按钮反色文字和行内代码辨识度，从源头防止低对比回退。
#[test]
fn all_built_in_themes_meet_wcag_contrast_and_semantic_invariants() {
    let themes = [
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
    ];

    for theme in themes {
        let c = &theme.colors;
        let wb = &c.workbench;
        let body_ratio = contrast_ratio(c.text_default, c.editor_background);
        assert!(
            body_ratio >= 7.0,
            "{}: body text contrast {:.2} must be >= 7.0",
            theme.name,
            body_ratio
        );

        // Claude Light 与 Xcode Light 保留官网/导出契约链接锚点，其余主题链接须达 AA 4.5:1。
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

        // 5 类 Callout 强调边互不撞色。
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

        // 查找普通命中、活跃命中与普通文本选区必须各自区分，且活跃命中叠加底色后正文对比度须达 WCAG AA。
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

        // 透明 PNG/SVG 棋盘底纹双色块须可分辨；深色模式下必须同时兼顾纯黑描边与纯白描边可读性。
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
    let themes = [
        Theme::xcode_dark(),
        Theme::xcode_light(),
        Theme::fleet_dark(),
        Theme::fleet_light(),
        Theme::obsidian_dark(),
        Theme::obsidian_light(),
        Theme::claude_dark(),
        Theme::claude_light(),
    ];

    for theme in themes {
        assert_eq!(
            theme.colors.code_syntax_operator, theme.colors.code_syntax_punctuation,
            "operators and punctuation should share a quiet neutral role"
        );
        assert_ne!(
            theme.colors.code_syntax_comment, theme.colors.code_syntax_variable,
            "comments should remain visually secondary to ordinary code"
        );
    }
}

#[test]
fn workbench_materials_respect_transparency_and_contrast_preferences() {
    use super::workbench::{ResolvedVisualPreferences, SurfaceKind};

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
}

#[test]
fn legacy_serialized_theme_derives_workbench_tokens_without_a_new_required_field() {
    let theme = Theme::xcode_dark();
    let mut value = serde_json::to_value(&theme).expect("built-in theme should serialize");
    value
        .get_mut("colors")
        .and_then(serde_json::Value::as_object_mut)
        .expect("serialized theme colors should be an object")
        .remove("workbench");

    let restored: Theme =
        serde_json::from_value(value).expect("legacy theme without workbench should deserialize");
    assert_eq!(
        restored.colors.workbench.editor_surface,
        restored.colors.editor_background
    );
    assert_eq!(
        restored.colors.workbench.accent,
        restored.colors.dialog_primary_button_bg
    );
    assert_eq!(
        restored.colors.workbench.overlay_scrim,
        restored.colors.dialog_backdrop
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

    // Xcode 27 官方深浅色产品图与默认源码主题。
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

    // Fleet 1.48 官方产品图及主题编辑器中 Fleet Dark/Light 的稳定锚点。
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

    // Obsidian 1.12.7 官方 app.css 的 base 与 code token。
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

    // claude.com 当前官网 CSS 的 theme-main/theme-dark 与 clay 品牌变量。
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
fn all_user_combinations_resolve_to_the_ten_concrete_ids() {
    let cases = [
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
