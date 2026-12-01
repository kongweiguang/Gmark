// @author kongweiguang

//! Thin root-package facade forwarding theme types and palettes to `gmark_ui::theme`.

pub use gmark_ui::theme::{
    FontWeightDef, Theme, ThemeAppearance, ThemeDimensions, ThemeManager, ThemePalette,
    init_gpui_kit, sync_current_gpui_kit_theme, workbench,
};
