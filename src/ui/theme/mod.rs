// @author kongweiguang

//! Thin root-package facade forwarding theme types and palettes to `gmark_ui::theme`.

#[cfg(test)]
pub use gmark_ui::theme::FontWeightDef;
pub use gmark_ui::theme::{
    Theme, ThemeAppearance, ThemeDimensions, ThemeManager, ThemePalette, workbench,
};
