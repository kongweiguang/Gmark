// @author kongweiguang

//! Narrow platform adapter for visual accessibility settings.

use gmark_config::SystemVisualPreferences;

/// Reads a point-in-time platform snapshot. The runtime refreshes this during
/// startup and preference/window lifecycle events instead of polling per frame.
#[must_use]
pub(crate) fn read_system_visual_preferences() -> SystemVisualPreferences {
    platform_snapshot()
}

#[cfg(target_os = "windows")]
fn platform_snapshot() -> SystemVisualPreferences {
    use windows::UI::ViewManagement::UISettings;

    let ui_settings = UISettings::new().ok();
    let reduced_motion = ui_settings
        .as_ref()
        .and_then(|settings| settings.AnimationsEnabled().ok())
        .map(|enabled| !enabled)
        .unwrap_or_else(reduced_motion_from_system_parameters);
    let reduced_transparency = ui_settings
        .as_ref()
        .and_then(|settings| settings.AdvancedEffectsEnabled().ok())
        .map(|enabled| !enabled)
        .unwrap_or(false);

    SystemVisualPreferences {
        reduced_motion,
        reduced_transparency,
        high_contrast: high_contrast_from_system_parameters(),
    }
}

#[cfg(target_os = "windows")]
// Reason: Windows requires this native preference API; remove when a safe wrapper is available.
#[allow(unsafe_code)]
fn reduced_motion_from_system_parameters() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    let mut enabled = 1i32;
    // SAFETY: `enabled` is a valid writable BOOL-sized value for the documented
    // SPI_GETCLIENTAREAANIMATION request and remains alive for the complete call.
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    result.is_ok() && enabled == 0
}

#[cfg(target_os = "windows")]
// Reason: Windows requires this native high-contrast API; remove when a safe wrapper is available.
#[allow(unsafe_code)]
fn high_contrast_from_system_parameters() -> bool {
    use std::mem::size_of;
    use windows::Win32::UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        WindowsAndMessaging::{
            SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
        },
    };

    let mut state = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..HIGHCONTRASTW::default()
    };
    // SAFETY: `state` is correctly sized and writable for SPI_GETHIGHCONTRAST
    // and remains alive for the complete call.
    let result = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            state.cbSize,
            Some((&raw mut state).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    result.is_ok() && state.dwFlags.contains(HCF_HIGHCONTRASTON)
}

#[cfg(target_os = "macos")]
/// By reading all visual assistance functions in one call to
/// `defaults read com.apple.universalaccess`, the startup overhead is reduced by 2/3 compared to
/// launching sub-programs three times for each function. No shell calls are required, and a safe
/// fallback to the default `false` is performed in case of failure.
fn platform_snapshot() -> SystemVisualPreferences {
    let Ok(output) = std::process::Command::new("defaults")
        .args(["read", "com.apple.universalaccess"])
        .output()
    else {
        return SystemVisualPreferences::default();
    };
    if !output.status.success() {
        return SystemVisualPreferences::default();
    }
    std::str::from_utf8(&output.stdout)
        .map(parse_macos_universal_access_domain)
        .unwrap_or_default()
}

#[cfg(any(target_os = "macos", test))]
/// Parsed the entire output of `defaults read com.apple.universalaccess` domain. Extracted three
/// top-level keys: `reduceMotion`, `reduceTransparency`, and `increaseContrast`. Nested blocks and
/// abnormal lines were ignored.
#[must_use]
pub(crate) fn parse_macos_universal_access_domain(raw: &str) -> SystemVisualPreferences {
    let mut prefs = SystemVisualPreferences::default();
    let mut brace_depth = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim();
        let at_top_level = brace_depth == 1;
        if at_top_level && let Some((raw_key, raw_value)) = trimmed.split_once('=') {
            let key = raw_key.trim().trim_matches('"');
            let value = raw_value
                .trim()
                .trim_end_matches(';')
                .trim()
                .trim_matches('"');
            match key {
                "reduceMotion" => prefs.reduced_motion = parse_macos_universal_access_bool(value),
                "reduceTransparency" => {
                    prefs.reduced_transparency = parse_macos_universal_access_bool(value)
                }
                "increaseContrast" => {
                    prefs.high_contrast = parse_macos_universal_access_bool(value)
                }
                _ => {}
            }
        }
        let mut in_quotes = false;
        let mut escaped = false;
        for ch in trimmed.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && in_quotes {
                escaped = true;
                continue;
            }
            if ch == '"' {
                in_quotes = !in_quotes;
                continue;
            }
            if in_quotes {
                continue;
            }
            match ch {
                '{' => brace_depth = brace_depth.saturating_add(1),
                '}' => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    prefs
}

#[cfg(any(target_os = "macos", test))]
/// Parse the boolean text output of `defaults read com.apple.universalaccess` (`1`/`true`/`YES`).
/// In case of an exception or no text is set, the safe fallback value is `false`.
#[must_use]
pub(crate) fn parse_macos_universal_access_bool(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed == "1" || trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("yes")
}

#[cfg(all(unix, not(target_os = "macos")))]
const MAX_GTK_SETTINGS_BYTES: u64 = 64 * 1024;

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_config_dir() -> Option<std::path::PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let path = std::path::PathBuf::from(xdg);
        if path.is_absolute() {
            return Some(path);
        }
    }
    let home = std::env::var_os("HOME")?;
    let path = std::path::PathBuf::from(home).join(".config");
    path.is_absolute().then_some(path)
}

#[cfg(all(unix, not(target_os = "macos")))]
/// Limited reading of GTK `settings.ini` to prevent issues caused by extremely large files or invalid UTF-8 characters, thereby ensuring smooth startup and proper window creation.
fn read_bounded_utf8(path: &std::path::Path) -> Option<String> {
    use std::io::Read as _;

    let file = std::fs::File::open(path).ok()?;
    let mut buffer = Vec::new();
    file.take(MAX_GTK_SETTINGS_BYTES)
        .read_to_end(&mut buffer)
        .ok()?;
    String::from_utf8(buffer).ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
/// If `gsettings get` is directly called (without the shell), or if the command fails or returns a non-zero value, `None` will be returned.
fn run_gsettings_get(schema: &str, key: &str) -> Option<String> {
    let output = std::process::Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_snapshot() -> SystemVisualPreferences {
    let gtk_theme_env = std::env::var("GTK_THEME").ok();
    let config_dir = linux_config_dir();
    let gtk3_ini = config_dir
        .as_deref()
        .and_then(|dir| read_bounded_utf8(&dir.join("gtk-3.0").join("settings.ini")));
    let gtk4_ini = config_dir
        .as_deref()
        .and_then(|dir| read_bounded_utf8(&dir.join("gtk-4.0").join("settings.ini")));

    resolve_linux_preferences_with_probes(
        gtk_theme_env.as_deref(),
        gtk3_ini.as_deref(),
        gtk4_ini.as_deref(),
        || run_gsettings_get("org.gnome.desktop.interface", "enable-animations"),
        || run_gsettings_get("org.gnome.desktop.a11y.interface", "high-contrast"),
        || run_gsettings_get("org.gnome.desktop.interface", "gtk-theme"),
    )
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
/// Parse the Linux accessibility signals in the order of "Environment Variables -> GTK settings.ini -> gsettings to fall back as needed".
///
/// Prioritize the use of pure memory and local files for processing. Only trigger external `gsettings` checks when no clear results can be determined.
fn resolve_linux_preferences_with_probes<FA, FH, FT>(
    gtk_theme_env: Option<&str>,
    gtk3_ini: Option<&str>,
    gtk4_ini: Option<&str>,
    probe_gsettings_animations: FA,
    probe_gsettings_high_contrast: FH,
    probe_gsettings_theme: FT,
) -> SystemVisualPreferences
where
    FA: FnOnce() -> Option<String>,
    FH: FnOnce() -> Option<String>,
    FT: FnOnce() -> Option<String>,
{
    let mut reduced_motion = None;
    let mut high_contrast = gtk_theme_env
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(parse_linux_theme_high_contrast);

    for ini in [gtk3_ini, gtk4_ini].into_iter().flatten() {
        let (ini_motion, ini_contrast) = parse_gtk_settings_ini(ini);
        reduced_motion = reduced_motion.or(ini_motion);
        high_contrast = high_contrast.or(ini_contrast);
    }

    if reduced_motion.is_none() {
        reduced_motion = probe_gsettings_animations()
            .as_deref()
            .and_then(parse_gsettings_bool)
            .map(|enabled| !enabled);
    }

    if high_contrast.is_none() {
        high_contrast = probe_gsettings_high_contrast()
            .as_deref()
            .and_then(parse_gsettings_bool)
            .or_else(|| {
                probe_gsettings_theme()
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(parse_linux_theme_high_contrast)
            });
    }

    SystemVisualPreferences {
        reduced_motion: reduced_motion.unwrap_or(false),
        reduced_transparency: false,
        high_contrast: high_contrast.unwrap_or(false),
    }
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
/// Parsed the `[Settings]` section in GTK `settings.ini`, and returned `(reduced_motion, high_contrast)`.
#[must_use]
pub(crate) fn parse_gtk_settings_ini(content: &str) -> (Option<bool>, Option<bool>) {
    let mut in_settings_section = true;
    let mut reduced_motion = None;
    let mut high_contrast = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            in_settings_section = section.trim().eq_ignore_ascii_case("Settings");
            continue;
        }
        if !in_settings_section {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if key.eq_ignore_ascii_case("gtk-enable-animations") {
            if let Some(enabled) = parse_gtk_ini_bool(value) {
                reduced_motion = Some(!enabled);
            }
        } else if key.eq_ignore_ascii_case("gtk-theme-name") {
            let trimmed = value.trim_matches(['"', '\'']).trim();
            if !trimmed.is_empty() {
                high_contrast = Some(parse_linux_theme_high_contrast(trimmed));
            }
        }
    }

    (reduced_motion, high_contrast)
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn parse_gtk_ini_bool(raw: &str) -> Option<bool> {
    let trimmed = raw.trim();
    if trimmed == "1" || trimmed.eq_ignore_ascii_case("true") || trimmed.eq_ignore_ascii_case("yes")
    {
        Some(true)
    } else if trimmed == "0"
        || trimmed.eq_ignore_ascii_case("false")
        || trimmed.eq_ignore_ascii_case("no")
    {
        Some(false)
    } else {
        None
    }
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
/// Parsing the boolean value returned by `gsettings get` (`true`/`false`). For invalid outputs, `None` is returned.
#[must_use]
pub(crate) fn parse_gsettings_bool(raw: &str) -> Option<bool> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("true") {
        Some(true)
    } else if trimmed.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
/// Determine whether the GTK/GNOME theme name is compatible with high-contrast themes (including different spellings of quotation marks, variant suffixes, and hyphens).
#[must_use]
pub(crate) fn parse_linux_theme_high_contrast(theme: &str) -> bool {
    let normalized = theme.trim().trim_matches(['\'', '"']).to_ascii_lowercase();
    normalized.contains("highcontrast")
        || normalized.contains("high-contrast")
        || normalized.contains("high_contrast")
}

#[cfg(not(any(target_os = "windows", unix)))]
fn platform_snapshot() -> SystemVisualPreferences {
    SystemVisualPreferences::default()
}

/// Platform-backed provider reading host OS visual accessibility settings.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PlatformSystemVisualPreferencesProvider;

impl gmark_ui::visual_preferences::SystemVisualPreferencesProvider
    for PlatformSystemVisualPreferencesProvider
{
    fn read(&self) -> SystemVisualPreferences {
        read_system_visual_preferences()
    }
}

/// Initializes [`gmark_ui::visual_preferences::VisualPreferencesManager`] with the host OS provider.
///
/// During the initial phase of production application deployment, it is necessary to send platform
/// callbacks through this interface. This ensures that `init` and subsequent versions like
/// `refresh_system()` can accurately access system settings. At the same time, `crates/gmark-ui`
/// should have no reverse dependencies on the platform layer.
pub(crate) fn init_platform(
    cx: &mut gpui::App,
    preferences: gmark_config::VisualAccessibilityPreferences,
) {
    gmark_ui::visual_preferences::VisualPreferencesManager::init_with_provider(
        cx,
        preferences,
        std::sync::Arc::new(PlatformSystemVisualPreferencesProvider),
    );
}

#[cfg(test)]
#[path = "../../tests/unit/visual_preferences.rs"]
mod tests;
