// @author kongweiguang

//! Thin root-package facade forwarding theme types and palettes to `gmark_ui::theme`.

pub use gmark_ui::theme::{
    FontWeightDef, MaterialStyle, Placeholders, SurfaceKind, Theme, ThemeAppearance, ThemeColors,
    ThemeDimensions, ThemeManager, ThemePalette, ThemePreference, ThemeTypography,
    WorkbenchThemeTokens, export_theme, resolved_theme_id, workbench,
};
