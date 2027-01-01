// @author kongweiguang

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
        gmark_config::export_contract::ExportThemeColors::default_highlight_background(
            gmark_config::export_contract::ExportColorScheme::Light,
        )
    );
}
