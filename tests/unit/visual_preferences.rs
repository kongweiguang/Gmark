// @author kongweiguang

use super::{
    parse_gsettings_bool, parse_gtk_settings_ini, parse_linux_theme_high_contrast,
    parse_macos_universal_access_bool, parse_macos_universal_access_domain,
    resolve_linux_preferences_with_probes,
};
use gmark_config::SystemVisualPreferences;
use std::cell::Cell;

#[test]
fn macos_universal_access_bool_parses_truthy_and_falsy_outputs() {
    for truthy in ["1", " 1\n", "true", "TRUE", " yes ", "YES\r\n"] {
        assert!(
            parse_macos_universal_access_bool(truthy),
            "expected '{truthy}' to parse as true"
        );
    }
    for falsy in [
        "0",
        " 0\n",
        "false",
        "FALSE",
        "no",
        "NO",
        "",
        "   ",
        "The domain/default pair of (com.apple.universalaccess, reduceMotion) does not exist",
    ] {
        assert!(
            !parse_macos_universal_access_bool(falsy),
            "expected '{falsy}' to parse as false"
        );
    }
}

#[test]
fn macos_universal_access_domain_extracts_top_level_flags_and_ignores_nested_blocks() {
    let raw = r#"{
    "com.apple.custommenu.apps" = (
        "NSGlobalDomain"
    );
    nested = {
        reduceMotion = 1;
        reduceTransparency = 1;
        increaseContrast = 1;
    };
    inlineEmpty = {};
    quotedBrace = "literal { brace";
    reduceMotion = 1;
    "reduceTransparency" = 0;
    increaseContrast = 1;
}
"#;
    assert_eq!(
        parse_macos_universal_access_domain(raw),
        SystemVisualPreferences {
            reduced_motion: true,
            reduced_transparency: false,
            high_contrast: true,
        }
    );

    assert_eq!(
        parse_macos_universal_access_domain(
            "{\n    nested = {\n        reduceMotion = 1;\n    };\n}\n"
        ),
        SystemVisualPreferences::default()
    );
}

#[test]
fn gtk_settings_ini_parses_animations_and_high_contrast_theme() {
    let ini = "\
# Comment line
[Settings]
gtk-enable-animations = false
gtk-theme-name = HighContrastInverse
";
    assert_eq!(parse_gtk_settings_ini(ini), (Some(true), Some(true)));

    let enabled_standard = "\
[Settings]
gtk-enable-animations = 1
gtk-theme-name = \"Adwaita-dark\"
";
    assert_eq!(
        parse_gtk_settings_ini(enabled_standard),
        (Some(false), Some(false))
    );
}

#[test]
fn gtk_settings_ini_ignores_other_sections_comments_and_malformed_values() {
    let ini = "\
[Other]
gtk-enable-animations = 0
gtk-theme-name = HighContrast

[Settings]
; comment
malformed-line-without-equals
gtk-enable-animations = maybe
gtk-theme-name =
";
    assert_eq!(parse_gtk_settings_ini(ini), (None, None));
}

#[test]
fn gsettings_bool_and_linux_theme_parsers_handle_quotes_and_garbage() {
    assert_eq!(parse_gsettings_bool("true\n"), Some(true));
    assert_eq!(parse_gsettings_bool(" FALSE "), Some(false));
    assert_eq!(parse_gsettings_bool(""), None);
    assert_eq!(parse_gsettings_bool("No such schema"), None);

    assert!(parse_linux_theme_high_contrast("'HighContrast'\n"));
    assert!(parse_linux_theme_high_contrast("HighContrastInverse:dark"));
    assert!(parse_linux_theme_high_contrast("Adwaita-High-Contrast"));
    assert!(parse_linux_theme_high_contrast("custom_high_contrast"));
    assert!(!parse_linux_theme_high_contrast("'Adwaita'\n"));
    assert!(!parse_linux_theme_high_contrast(""));
}

#[test]
fn linux_resolution_prefers_env_and_gtk_ini_before_spawning_gsettings() {
    let gsettings_called = Cell::new(false);
    let prefs = resolve_linux_preferences_with_probes(
        Some("HighContrast:dark"),
        Some("[Settings]\ngtk-enable-animations = 0\ngtk-theme-name = Adwaita\n"),
        None,
        || {
            gsettings_called.set(true);
            Some("true\n".to_owned())
        },
        || {
            gsettings_called.set(true);
            Some("false\n".to_owned())
        },
        || {
            gsettings_called.set(true);
            Some("'Adwaita'\n".to_owned())
        },
    );

    assert!(
        !gsettings_called.get(),
        "gsettings must not be invoked when GTK_THEME and settings.ini already resolve all fields"
    );
    assert_eq!(
        prefs,
        SystemVisualPreferences {
            reduced_motion: true,
            reduced_transparency: false,
            high_contrast: true,
        }
    );
}

#[test]
fn linux_resolution_merges_gtk3_gtk4_and_falls_back_to_gsettings() {
    let prefs = resolve_linux_preferences_with_probes(
        None,
        Some("[Settings]\ngtk-enable-animations = 1\n"),
        Some("[Settings]\ngtk-theme-name = HighContrast\n"),
        || Some("false\n".to_owned()),
        || Some("false\n".to_owned()),
        || Some("'Adwaita'\n".to_owned()),
    );
    assert_eq!(
        prefs,
        SystemVisualPreferences {
            reduced_motion: false,
            reduced_transparency: false,
            high_contrast: true,
        }
    );

    let gsettings_fallback = resolve_linux_preferences_with_probes(
        None,
        None,
        None,
        || Some("false\n".to_owned()),
        || None,
        || Some("'HighContrast'\n".to_owned()),
    );
    assert_eq!(
        gsettings_fallback,
        SystemVisualPreferences {
            reduced_motion: true,
            reduced_transparency: false,
            high_contrast: true,
        }
    );

    let gsettings_a11y_flag = resolve_linux_preferences_with_probes(
        None,
        None,
        None,
        || None,
        || Some("true\n".to_owned()),
        || Some("'Adwaita'\n".to_owned()),
    );
    assert_eq!(
        gsettings_a11y_flag,
        SystemVisualPreferences {
            reduced_motion: false,
            reduced_transparency: false,
            high_contrast: true,
        }
    );

    let all_unavailable =
        resolve_linux_preferences_with_probes(None, None, None, || None, || None, || None);
    assert_eq!(all_unavailable, SystemVisualPreferences::default());
}
