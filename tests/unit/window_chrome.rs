// @author kongweiguang

use super::*;

#[test]
fn titlebar_options_enable_transparency_on_mac_and_windows() {
    assert!(titlebar_options_for_target_os("windows", "Gmark".into()).appears_transparent);
    assert!(titlebar_options_for_target_os("macos", "Gmark".into()).appears_transparent);
    assert!(!titlebar_options_for_target_os("linux", "Gmark".into()).appears_transparent);
}

#[test]
fn linux_and_freebsd_request_client_decorations() {
    assert_eq!(
        window_decorations_for_target_os("linux"),
        Some(WindowDecorations::Client)
    );
    assert_eq!(
        window_decorations_for_target_os("freebsd"),
        Some(WindowDecorations::Client)
    );
    assert_eq!(window_decorations_for_target_os("unknown"), None);
}

/// The client's shadow rendering relies on X11 to generate transparent pixels. Therefore, alpha blending cannot be enabled automatically through Wayland alone.
#[test]
fn linux_client_window_supports_transparent_shadows() {
    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1080.0), px(720.0)));
    for os in ["linux", "freebsd"] {
        let options = gmark_window_options_for_target_os(os, "GMark".into(), bounds);
        assert_eq!(
            options.window_background,
            WindowBackgroundAppearance::Transparent
        );
    }
    for os in ["windows", "macos"] {
        let options = gmark_window_options_for_target_os(os, "GMark".into(), bounds);
        assert_eq!(
            options.window_background,
            WindowBackgroundAppearance::Opaque
        );
    }
}

#[test]
fn restored_window_is_clamped_to_current_display() {
    let display = Bounds::new(point(px(100.0), px(50.0)), size(px(1920.0), px(1080.0)));
    let offscreen = Bounds::new(point(px(-5000.0), px(9000.0)), size(px(2600.0), px(200.0)));
    let restored = clamp_window_to_display(offscreen, display);
    assert_eq!(restored.origin, point(px(100.0), px(610.0)));
    assert_eq!(restored.size, size(px(1920.0), px(520.0)));
}

#[test]
fn restored_window_keeps_valid_position_and_size() {
    let display = Bounds::new(point(px(0.0), px(0.0)), size(px(2560.0), px(1440.0)));
    let saved = Bounds::new(point(px(240.0), px(120.0)), size(px(1180.0), px(780.0)));
    assert_eq!(clamp_window_to_display(saved, display), saved);
}

#[test]
fn window_options_enforce_minimum_size_to_preserve_titlebar_controls() {
    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1080.0), px(720.0)));
    let options = gmark_window_options_for_target_os("windows", "GMark".into(), bounds);
    assert_eq!(options.window_min_size, Some(size(px(640.0), px(420.0))));
}
