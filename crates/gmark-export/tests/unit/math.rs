// @author kongweiguang

use super::*;

#[test]
fn export_mermaid_accepts_frontmatter_and_injects_theme_colors() {
    let mut theme = ExportTheme {
        color_scheme: crate::ExportColorScheme::Dark,
        ..ExportTheme::default()
    };
    theme.colors.background = crate::ExportColor {
        red: 0x1e,
        green: 0x20,
        blue: 0x26,
        alpha: 1.0,
    };
    theme.colors.text = crate::ExportColor {
        red: 0xdc,
        green: 0xe1,
        blue: 0xea,
        alpha: 1.0,
    };

    let source = "---\ntitle: Pipeline\n---\nflowchart LR\nA[Edit] --> B[Export]";
    assert!(looks_like_mermaid(source));

    let svg = render_mermaid_to_svg(source, &theme).expect("themed export mermaid svg");
    assert!(svg.contains("#1e2026"));
    assert!(svg.contains("#dce1ea"));
    assert!(!svg.contains("#333333"));
}
