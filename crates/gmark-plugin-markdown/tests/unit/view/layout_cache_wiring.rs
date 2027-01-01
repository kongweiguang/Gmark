// @author kongweiguang

//! Sensitivity tests of the `layout_cache_wiring` font-metrics hash to fallback-chain changes.

use super::*;

#[test]
fn frame_font_metrics_hash_changes_when_only_fallbacks_change() {
    let theme = Theme::default_theme();
    let window_font = gpui::font("Inter");
    let spec_a = resolve_gpui_font_stack("Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium'");
    let spec_b = resolve_gpui_font_stack("Liga SFMono Nerd Font, 'Sarasa Mono SC'");
    let spec_single = resolve_gpui_font_stack("Liga SFMono Nerd Font");

    let hash_a = frame_font_metrics_hash(&theme, &spec_a, &window_font, 16.0, 1.0);
    let hash_b = frame_font_metrics_hash(&theme, &spec_b, &window_font, 16.0, 1.0);
    let hash_single = frame_font_metrics_hash(&theme, &spec_single, &window_font, 16.0, 1.0);

    assert_ne!(hash_a, hash_b);
    assert_ne!(hash_a, hash_single);
    assert_ne!(hash_b, hash_single);
}
